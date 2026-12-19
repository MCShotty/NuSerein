//! Desktop ownership for watching one other participant's screen share. The choice is an
//! explicit click; frames are decoded off the render thread and never written to disk.
use client_core::{Command, Event, State, screen, voice};
use discord_voice::{Identity, Status};
use eframe::egui;
use model::Id;
use std::{
	collections::VecDeque,
	sync::{
		Arc, Mutex,
		atomic::{AtomicBool, Ordering},
	},
	time::{Duration, Instant},
};
use tokio::{runtime::Runtime, sync::watch, task::JoinHandle};
use zeroize::Zeroizing;

const SIGNAL_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_PRESENTATION_FRAMES: usize = 4;
const MAX_PRESENTATION_BYTES: usize = 16 * 1024 * 1024;
const MAX_STREAM_RECONNECTS: u8 = 2;

/// Latest stream picture and whether the UI still has to upload it.
#[cfg(test)]
type Slot = Option<(platform::video::Picture, bool)>;

/// Replace the latest picture in place: a plain copy of the decoder's planes into one reused
/// allocation. Colour conversion happens on the GPU when the UI uploads it.
#[cfg(test)]
fn store_frame(slot: &mut Slot, frame: discord_voice::RemoteFrame<'_>) -> bool {
	let Some(picture) = frame.picture.native() else {
		return false;
	};
	if !picture.is_valid() {
		return false;
	}
	let len = picture.data.len();
	let mut data = slot.take().map(|(old, _)| old.data).unwrap_or_default();
	if data.capacity() > 1024 * 1024 && data.capacity() > len.saturating_mul(4) {
		// Release a previous large resolution while keeping ordinary resize reuse.
		data = Vec::new();
	}
	data.clear();
	// Exact growth: never double a previous resolution's allocation beyond the frame.
	data.reserve_exact(len);
	data.extend_from_slice(picture.data);
	*slot = Some((picture.with_data(data), true));
	true
}

struct QueuedFrame {
	picture: platform::video::Picture,
	present_at: Option<Instant>,
}

/// Bounded presentation FIFO (`<= 4` frames & `<= 16 MiB`) with double-buffered plane recycling
/// so GPU texture staging runs completely outside the mutex.
#[derive(Default)]
struct FrameQueue {
	queued: VecDeque<QueuedFrame>,
	queued_bytes: usize,
	spare: Vec<Vec<u8>>,
	sync_generation: u64,
}

impl FrameQueue {
	fn clear(&mut self) {
		while let Some(item) = self.queued.pop_front() {
			self.recycle(item.picture.data);
		}
		self.queued_bytes = 0;
	}

	fn recycle(&mut self, mut buf: Vec<u8>) {
		if self.spare.len() >= MAX_PRESENTATION_FRAMES || buf.capacity() > MAX_PRESENTATION_BYTES {
			return;
		}
		buf.clear();
		self.spare.push(buf);
	}

	/// Store a decoded SDR picture; returns `Some(next_present_at)` when accepted.
	fn push(&mut self, frame: discord_voice::RemoteFrame<'_>) -> Option<Option<Instant>> {
		let picture = frame.picture.native()?;
		if !picture.is_valid() {
			return None;
		}
		let len = picture.data.len();
		if frame.sync_generation != self.sync_generation {
			self.clear();
			self.sync_generation = frame.sync_generation;
		}
		// Immediate/unpaced frames and huge 4K frames bypass queueing to keep latency and RAM tight.
		if frame.present_at.is_none() || len > MAX_PRESENTATION_BYTES / 2 {
			self.clear();
		} else {
			while self.queued.len() >= MAX_PRESENTATION_FRAMES
				|| self.queued_bytes.saturating_add(len) > MAX_PRESENTATION_BYTES
			{
				let Some(old) = self.queued.pop_front() else {
					break;
				};
				self.queued_bytes = self.queued_bytes.saturating_sub(old.picture.data.len());
				self.recycle(old.picture.data);
			}
		}
		let mut data = self.spare.pop().unwrap_or_default();
		if data.capacity() > 1024 * 1024 && data.capacity() > len.saturating_mul(4) {
			data = Vec::new();
		}
		data.clear();
		data.reserve_exact(len);
		data.extend_from_slice(picture.data);
		self.queued_bytes = self.queued_bytes.saturating_add(len);
		self.queued.push_back(QueuedFrame {
			picture: picture.with_data(data),
			present_at: frame.present_at,
		});
		Some(self.queued.front().and_then(|front| front.present_at))
	}

	/// Pop the latest frame whose deadline has arrived, recycling any superseded earlier frames,
	/// and return the next pending deadline (if any) so the UI can schedule a precise wake-up.
	fn take_due(&mut self, now: Instant) -> (Option<platform::video::Picture>, Option<Instant>) {
		let mut ready: Option<platform::video::Picture> = None;
		while let Some(front) = self.queued.front() {
			if front.present_at.is_some_and(|due| due > now) {
				break;
			}
			let item = self.queued.pop_front().expect("checked front");
			self.queued_bytes = self.queued_bytes.saturating_sub(item.picture.data.len());
			if let Some(previous) = ready.replace(item.picture) {
				self.recycle(previous.data);
			}
		}
		let next_due = self.queued.front().and_then(|front| front.present_at);
		(ready, next_due)
	}
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Context {
	generation: u64,
	channel: Id,
	request: u64,
	stream_request: u64,
	streamer: Id,
}
struct Pending {
	video_adapter: Option<model::VideoAdapter>,
	hardware_decode: bool,
	context: Context,
	user: Id,
	peer: Option<Id>,
	session: Zeroizing<String>,
	identity: Arc<Identity>,
	audio: Option<std::sync::mpsc::SyncSender<discord_voice::Frame>>,
	rtc: Option<(Id, Id)>,
	server: Option<(voice::Secret, String)>,
	started: Instant,
}
#[derive(Clone, Copy)]
enum Notice {
	Status(&'static str),
	Failed(&'static str),
}
struct Live {
	context: Context,
	task: JoinHandle<()>,
	events: watch::Receiver<Option<Notice>>,
	diagnostics: watch::Receiver<Option<Arc<model::voice_diagnostics::ConnectionSnapshot>>>,
	frames: Arc<Mutex<FrameQueue>>,
	hdr: Arc<Mutex<Option<Arc<platform::video::ffmpeg::Frame>>>>,
	paused: Arc<AtomicBool>,
}
struct StreamReconnect {
	scope: (u64, Id, u64, Id),
	attempts: u8,
	at: Instant,
}

#[derive(Default)]
pub(super) struct Watch {
	output: Option<crate::media_output::StreamRoute>,
	output_start_failed: bool,
	retiring_output: Option<crate::media_output::StreamRoute>,
	pending: Option<Pending>,
	live: Option<Live>,
	/// The streamer stopped or Discord failed the view; the state choice is cleared next poll.
	ended: Option<&'static str>,
	/// True when `ended` came from a terminal gateway/codec failure that must not auto-reconnect.
	terminal_end: bool,
	reconnect: Option<StreamReconnect>,
	sequence: u64,
	status: &'static str,
	/// Stream/transport notice, independent of audio output availability.
	notice: &'static str,
	/// GPU texture behind `ui.voice_stream_view`.
	texture: crate::gpu_video::VideoTexture,
	window_visible: crate::voice::WindowVisible,
}
impl Watch {
	pub fn set_window_visible(&self, visible: bool) {
		self.window_visible.set(visible);
	}
	pub fn stop(&mut self) {
		if let Some(output) = self.output.take() {
			output.cancel();
			self.retiring_output = Some(output);
		}
		self.output_start_failed = false;
		self.pending = None;
		self.ended = None;
		self.terminal_end = false;
		if let Some(live) = self.live.take() {
			live.task.abort();
		}
		// Logout stops polling, so release the GPU picture here; disposal waits a frame.
		self.texture = Default::default();
	}
	fn stage_status(&self, watching: bool) -> &'static str {
		if !self.notice.is_empty() {
			self.notice
		} else if watching {
			self.status
		} else {
			""
		}
	}
	fn context(&self) -> Option<Context> {
		self.pending
			.as_ref()
			.map(|pending| pending.context)
			.or_else(|| self.live.as_ref().map(|live| live.context))
	}
	/// Take negotiation secrets before the UI reduces the event. Nothing is persisted.
	pub fn observe(&mut self, state: &State, event: &mut Event) {
		let Event::Voice(voice::Event::Watch {
			channel,
			request,
			stream_request,
			streamer,
			event,
		}) = event
		else {
			return;
		};
		let Some(context) = self.context() else {
			return;
		};
		if context.generation != state.generation
			|| (
				context.channel,
				context.request,
				context.stream_request,
				context.streamer,
			) != (*channel, *request, *stream_request, *streamer)
		{
			return;
		}
		match event {
			screen::Event::Created {
				rtc_server,
				rtc_channel,
			} => {
				if let Some(pending) = &mut self.pending {
					pending.rtc = Some((*rtc_server, *rtc_channel));
				}
			}
			screen::Event::Server { token, endpoint } => {
				if let Some(pending) = &mut self.pending {
					match (token.take(), endpoint.take()) {
						(Some(token), Some(endpoint)) => pending.server = Some((token, endpoint)),
						// A null endpoint means Discord is still allocating the stream server.
						(_, None) => pending.server = None,
						(None, Some(_)) => {
							self.ended = Some("Discord omitted the stream connection token");
							self.terminal_end = true;
						}
					}
				}
			}
			screen::Event::Updated { .. } => {}
			screen::Event::Deleted { reason } => {
				self.ended = Some(reason.unwrap_or("The stream ended"));
				self.terminal_end = true;
			}
			screen::Event::Failed(message) => {
				self.ended = Some(message);
				self.terminal_end = true;
			}
		}
	}
	pub fn poll(
		&mut self,
		runtime: &Runtime,
		state: &mut State,
		ui: &mut ui::MessagingUi,
		ctx: &egui::Context,
		call: Option<super::screen::Call<'_>>,
		audio: Option<std::sync::mpsc::SyncSender<discord_voice::Frame>>,
	) -> Option<Command> {
		// Project only this frame's still-owned connection; early returns retire old data.
		ui.voice_stream_picture_scope = None;
		if !state.demo {
			ui.voice_diagnostics
				.remove(model::voice_diagnostics::ConnectionKind::ScreenReceive);
		}
		let wanted = state.voice.active.as_ref().and_then(|active| {
			let streamer = active.watching?;
			// The separate stream transport survives call rekeys and voice resumption.
			(active.phase != voice::Phase::Failed).then_some((
				state.generation,
				active.channel,
				active.request,
				streamer,
			))
		});
		if self
			.reconnect
			.as_ref()
			.is_some_and(|retry| wanted != Some(retry.scope))
		{
			self.reconnect = None;
		}
		// Status is tied to the selected stream, even if no frame has been decoded yet.
		if wanted.is_some() && wanted != ui.voice_stream_status_scope {
			self.notice = "";
			ui.voice_stream_paused_local = false;
		}
		ui.voice_stream_status_scope = wanted;
		ui.voice_stream_audio_issue_scope = None;
		if self
			.retiring_output
			.as_ref()
			.is_some_and(|output| output.finished())
		{
			self.retiring_output = None;
		}
		if self.retiring_output.is_some() && wanted.is_some() {
			self.status = "Waiting for previous stream audio to stop";
			ctx.request_repaint_after(Duration::from_millis(200));
		}
		let deafened = ui.voice_deafened
			|| state
				.voice
				.active
				.as_ref()
				.is_some_and(|call| call.deafened || call.server_deafened);
		let effective_volume = if ui.voice_stream_paused_local {
			0
		} else if let Some((_, _, _, streamer)) = wanted {
			ui.voice_stream_volume_for(streamer)
		} else {
			ui.voice_stream_volume()
		};
		if let Some(output) = &self.output {
			output.configure(&None, effective_volume, deafened);
			// Report device failure independently of the video/transport status below.
		}
		let current = self.context();
		let mut command = None;
		if let Some(context) = current
			&& (state.demo
				|| wanted
					!= Some((
						context.generation,
						context.channel,
						context.request,
						context.streamer,
					))) {
			self.stop();
			self.reconnect = None;
			ui.voice_stream_view = None;
			ui.voice_stream_hdr = None;
			self.status = "Stopped watching";
			if context.generation == state.generation && !state.demo {
				command = Some(Command::Voice(voice::Command::StopWatching {
					channel: context.channel,
					request: context.request,
					stream_request: context.stream_request,
				}));
			}
		}
		if state.voice.active.is_none() {
			self.notice = "";
			self.reconnect = None;
		}
		if let Some(message) = self.ended.take() {
			let terminal = std::mem::take(&mut self.terminal_end);
			let was_live = self.live.is_some();
			let context = self.context();
			let streamer_still_live =
				wanted.is_some_and(|(_, _, _, streamer)| {
					state.voice.active.as_ref().is_some_and(|active| {
						active.participants.iter().any(|participant| {
							participant.user == streamer && participant.streaming
						}) || state.voice.roster.iter().any(|entry| {
							entry.channel == active.channel
								&& entry.participant.user == streamer
								&& entry.participant.streaming
						})
					})
				});
			let next_attempt = self
				.reconnect
				.as_ref()
				.filter(|retry| wanted == Some(retry.scope))
				.map_or(1, |retry| retry.attempts.saturating_add(1));
			self.stop();
			ui.voice_stream_view = None;
			ui.voice_stream_hdr = None;
			self.texture = Default::default();
			if !terminal
				&& was_live && !state.demo
				&& streamer_still_live
				&& next_attempt <= MAX_STREAM_RECONNECTS
				&& let Some(scope) = wanted
			{
				let backoff = Duration::from_secs(u64::from(next_attempt));
				self.reconnect = Some(StreamReconnect {
					scope,
					attempts: next_attempt,
					at: Instant::now() + backoff,
				});
				self.status = "Reconnecting to the stream…";
				self.notice = "";
				ui.voice_stream_status = self.status;
				ctx.request_repaint_after(backoff);
				return command.or_else(|| {
					let context =
						context.filter(|context| context.generation == state.generation)?;
					Some(Command::Voice(voice::Command::StopWatching {
						channel: context.channel,
						request: context.request,
						stream_request: context.stream_request,
					}))
				});
			}
			self.reconnect = None;
			self.status = message;
			self.notice = message;
			state.stop_watching();
			ui.voice_stream_status = self.status;
			ctx.request_repaint();
			if was_live && !state.demo {
				let cue = model::notification_preferences::Sound::StreamEnded;
				if ui.notification_options.allows(cue) {
					ui.notification_preview = Some(cue);
				}
			}
			return command.or_else(|| {
				let context = context.filter(|context| context.generation == state.generation)?;
				Some(Command::Voice(voice::Command::StopWatching {
					channel: context.channel,
					request: context.request,
					stream_request: context.stream_request,
				}))
			});
		}
		if state.demo {
			if wanted.is_none() {
				ui.voice_stream_view = None;
				ui.voice_stream_hdr = None;
			}
			ui.voice_stream_status = if wanted.is_some() {
				"Offline preview · no stream is received"
			} else {
				""
			};
			return command;
		}
		if let Some(retry) = &self.reconnect {
			let now = Instant::now();
			if now < retry.at {
				ui.voice_stream_status = "Reconnecting to the stream…";
				ctx.request_repaint_after(
					retry
						.at
						.saturating_duration_since(now)
						.max(Duration::from_millis(50)),
				);
				return command;
			}
		}
		if let Some((generation, channel, request, streamer)) = wanted
			&& self.context().is_none()
			&& self.retiring_output.is_none()
			&& command.is_none()
		{
			let Some(call) = call.filter(|call| {
				call.generation == generation && call.channel == channel && call.request == request
			}) else {
				ui.voice_stream_view = None;
				ui.voice_stream_hdr = None;
				ui.voice_stream_status = "Connect the call before watching a stream";
				return None;
			};
			self.sequence = self.sequence.wrapping_add(1);
			let context = Context {
				generation,
				channel,
				request,
				stream_request: self.sequence,
				streamer,
			};
			self.notice = "";
			self.output_start_failed = false;
			let audio = match audio {
				Some(fallback) => match crate::media_output::StreamRoute::new(fallback) {
					Ok(route) => {
						route.configure(&None, effective_volume, deafened);
						let sender = route.sender.clone();
						self.output = Some(route);
						Some(sender)
					}
					Err(_) => {
						self.output_start_failed = true;
						None
					}
				},
				None => None,
			};
			self.pending = Some(Pending {
				video_adapter: call.video_adapter,
				hardware_decode: ui.video_settings.hardware_decode,
				context,
				user: call.user,
				peer: call.peer,
				session: Zeroizing::new(call.session.to_owned()),
				identity: call.identity,
				audio,
				rtc: None,
				server: None,
				started: Instant::now(),
			});
			self.status = "Requesting the stream…";
			command = Some(Command::Voice(voice::Command::WatchStream {
				channel,
				request,
				stream_request: context.stream_request,
				streamer,
			}));
		}
		if let Some(pending) = &self.pending {
			if pending.started.elapsed() >= SIGNAL_TIMEOUT {
				self.ended = Some("Discord did not provide the stream connection; try again");
				self.terminal_end = true;
				ctx.request_repaint();
			} else {
				ctx.request_repaint_after(SIGNAL_TIMEOUT.saturating_sub(pending.started.elapsed()));
			}
		}
		if self
			.pending
			.as_ref()
			.is_some_and(|pending| pending.rtc.is_some() && pending.server.is_some())
		{
			let pending = self.pending.take().expect("complete stream negotiation");
			let context = pending.context;
			if let Err(error) = self.start(runtime, pending, ui.voice_stream_paused_local, ctx) {
				self.stop();
				self.reconnect = None;
				self.status = error;
				self.notice = error;
				state.stop_watching();
				ui.voice_stream_view = None;
				ui.voice_stream_hdr = None;
				ui.voice_stream_status = self.status;
				ctx.request_repaint();
				return command.or_else(|| {
					(context.generation == state.generation).then_some(Command::Voice(
						voice::Command::StopWatching {
							channel: context.channel,
							request: context.request,
							stream_request: context.stream_request,
						},
					))
				});
			}
		}
		if let Some(live) = &mut self.live {
			let picture = live.context;
			ui.voice_stream_picture_scope = Some((
				picture.generation,
				picture.channel,
				picture.request,
				picture.streamer,
			));
			let paused_local = ui.voice_stream_paused_local;
			live.paused.store(paused_local, Ordering::Release);
			if let Some(snapshot) = live.diagnostics.borrow_and_update().as_ref() {
				ui.voice_diagnostics.update(
					(
						live.context.generation,
						live.context.channel,
						live.context.request,
					),
					snapshot.clone(),
				);
			} else {
				ui.voice_diagnostics
					.remove(model::voice_diagnostics::ConnectionKind::ScreenReceive);
			}
			if live.events.has_changed().unwrap_or(false) {
				match *live.events.borrow_and_update() {
					Some(Notice::Status(status)) => self.status = status,
					Some(Notice::Failed(error)) => {
						self.ended = Some(error);
						ctx.request_repaint();
					}
					None => {}
				}
			}
			if live.task.is_finished() && self.ended.is_none() {
				self.ended = Some("The stream connection ended");
				ctx.request_repaint();
			}
			let window_visible = self.window_visible.is_visible();
			if window_visible && !paused_local {
				let hdr = live.hdr.try_lock().ok().and_then(|mut slot| slot.take());
				if let Some(frame) = hdr {
					ui.voice_stream_hdr = Some(crate::video::media_view(
						frame,
						ui.voice_stream_hdr.as_ref(),
					));
					ui.voice_stream_view = None;
					self.texture = Default::default();
					self.status = "Watching the stream";
					self.reconnect = None;
				}
				// Pop due picture under a short lock, upload to GPU outside the lock,
				// then recycle the plane buffer back to the decoder sink.
				let now = Instant::now();
				let (due_picture, next_due) = live
					.frames
					.try_lock()
					.map(|mut queue| queue.take_due(now))
					.unwrap_or((None, None));
				if let Some(picture) = due_picture {
					if let Some(texture) =
						self.texture.upload(ctx, "remote-stream", picture.borrow())
					{
						ui.voice_stream_hdr = None;
						ui.voice_stream_view = Some(texture);
						self.status = "Watching the stream";
						self.reconnect = None;
					}
					if let Ok(mut queue) = live.frames.lock() {
						queue.recycle(picture.data);
					}
				}
				if let Some(next_due) = next_due {
					ctx.request_repaint_after(
						next_due
							.saturating_duration_since(now)
							.max(Duration::from_millis(1)),
					);
				}
			}
		} else {
			ui.voice_stream_view = None;
			ui.voice_stream_hdr = None;
			self.texture = Default::default();
		}
		ui.voice_stream_status = self.stage_status(wanted.is_some());
		ui.voice_stream_audio_issue_scope = wanted.filter(|scope| {
			self.context().is_some_and(|current| {
				(
					current.generation,
					current.channel,
					current.request,
					current.streamer,
				) == *scope
			}) && (self.output_start_failed
				|| self.output.as_ref().is_some_and(|output| output.failed()))
		});
		command
	}
	fn start(
		&mut self,
		runtime: &Runtime,
		mut pending: Pending,
		paused_local: bool,
		ctx: &egui::Context,
	) -> Result<(), &'static str> {
		let (rtc_server, rtc_channel) = pending.rtc.take().ok_or("Missing stream RTC identity")?;
		let (token, endpoint) = pending.server.take().ok_or("Missing stream server")?;
		let session = voice::Secret::new(pending.session.to_string())
			.map_err(|_| "Invalid stream voice session")?;
		let credentials = voice::VoiceConnection {
			mode: Default::default(),
			channel: rtc_channel,
			guild: Some(rtc_server),
			user: pending.user,
			peer: pending.peer,
			session,
			token,
			endpoint,
			request: pending.context.stream_request,
		};
		let frames = Arc::new(Mutex::new(FrameQueue::default()));
		let hdr = Arc::new(Mutex::new(None));
		let paused = Arc::new(AtomicBool::new(paused_local));
		let hdr_slot = hdr.clone();
		let queue = frames.clone();
		let wake = ctx.clone();
		let sink_visible = self.window_visible.clone();
		let sink_paused = paused.clone();
		let streamer = pending.context.streamer.0;
		let sink: discord_voice::VideoSink = Arc::new(move |frame: discord_voice::RemoteFrame| {
			if frame.user != streamer || sink_paused.load(Ordering::Acquire) {
				return;
			}
			if let Some((picture, data)) = frame.picture.hdr() {
				if let Ok(owned) = platform::video::ffmpeg::Frame::copy(picture, data) {
					if let Ok(mut queue) = queue.lock() {
						queue.clear();
					}
					if let Ok(mut slot) = hdr_slot.lock() {
						*slot = Some(Arc::new(owned));
					}
					if sink_visible.is_visible() {
						wake.request_repaint();
					}
				}
				return;
			}
			if let Ok(mut slot) = hdr_slot.lock() {
				*slot = None;
			}
			let next_due = queue.lock().ok().and_then(|mut queue| queue.push(frame));
			if let Some(present_at) = next_due
				&& sink_visible.is_visible()
			{
				match present_at {
					Some(due) => {
						let wait = due.saturating_duration_since(Instant::now());
						if wait.is_zero() {
							wake.request_repaint();
						} else {
							wake.request_repaint_after(wait);
						}
					}
					None => wake.request_repaint(),
				}
			}
		});
		let (send, events) = watch::channel(None);
		let (diagnostics_send, diagnostics) = watch::channel(None);
		let wake = ctx.clone();
		let status_visible = self.window_visible.clone();
		let identity = pending.identity;
		let audio = pending.audio;
		let hardware_decode = pending.hardware_decode;
		let transport_paused = paused.clone();
		let task = runtime.spawn(async move {
			let (status_send, status_wake) = (send.clone(), wake.clone());
			let result = discord_voice::watch_stream_controlled(
				credentials,
				identity,
				sink,
				audio,
				pending.video_adapter,
				hardware_decode,
				Some(transport_paused),
				move |event| {
					let status = match event {
						Status::Diagnostics(snapshot) => {
							diagnostics_send.send_replace(Some(snapshot));
							if status_visible.is_visible() {
								status_wake.request_repaint();
							}
							return Ok(());
						}
						Status::Connecting => "Connecting to the stream…",
						Status::Discovering => "Checking the stream network…",
						Status::TransportReady | Status::Securing => "Securing the stream…",
						Status::WaitingForPeer => "Waiting for the streamer…",
						Status::Ready { .. } => "Stream secured · waiting for video",
						Status::RemoteVideoFailed { error, .. } => {
							status_send.send_replace(Some(Notice::Failed(error)));
							status_wake.request_repaint();
							return Ok(());
						}
						Status::RemoteAudio | Status::Speaking(_) | Status::CameraAvailable(_) => {
							return Ok(());
						}
					};
					status_send.send_replace(Some(Notice::Status(status)));
					status_wake.request_repaint();
					Ok(())
				},
			)
			.await;
			if let Err(error) = result {
				send.send_replace(Some(Notice::Failed(error)));
			}
			wake.request_repaint();
		});
		self.status = "Connecting to the stream…";
		self.live = Some(Live {
			context: pending.context,
			task,
			events,
			diagnostics,
			frames,
			hdr,
			paused,
		});
		Ok(())
	}
}
impl Drop for Watch {
	fn drop(&mut self) {
		self.stop();
	}
}

#[cfg(test)]
mod tests {
	#[test]
	fn stopped_watch_retires_diagnostics_even_on_the_early_return_path() {
		use model::voice_diagnostics::{ConnectionKind, ConnectionSnapshot};
		let runtime = tokio::runtime::Runtime::new().unwrap();
		let mut state = test_support::call_demo_state();
		state.demo = false;
		let call = state.voice.active.as_mut().unwrap();
		call.watching = None;
		let context = (state.generation, call.channel, call.request);
		let now = std::time::Instant::now();
		let mut view = ui::MessagingUi::default();
		view.voice_diagnostics.update(
			context,
			ConnectionSnapshot {
				server: None,
				kind: ConnectionKind::ScreenReceive,
				started: now,
				at: now,
				latency_generation: 0,
				udp_ping: None,
				websocket_ping: None,
				sent: Default::default(),
				received: Default::default(),
				send_errors: 0,
				send_bps: 0,
				receive_bps: 0,
				secure: true,
				reported_loss: None,
				media: Default::default(),
				video: None,
				received_video_codec: None,
				decoded_fps_milli: 0,
				participants: Vec::new(),
			},
		);
		let mut watching = super::Watch::default();
		assert!(
			watching
				.poll(
					&runtime,
					&mut state,
					&mut view,
					&eframe::egui::Context::default(),
					None,
					None
				)
				.is_none()
		);
		assert!(
			view.voice_diagnostics
				.get(context, ConnectionKind::ScreenReceive)
				.is_none()
		);
	}
	use super::*;

	#[test]
	fn watch_survives_call_recovery_until_its_selection_ends() {
		let runtime = tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
			.unwrap();
		let mut state = test_support::voice_demo_state();
		state.demo = false;
		state.watch_stream(Id(3)).unwrap();
		let call = state.voice.active.as_ref().unwrap();
		let context = Context {
			generation: state.generation,
			channel: call.channel,
			request: call.request,
			stream_request: 2,
			streamer: Id(3),
		};
		let mut ui = ui::MessagingUi::default();
		let ctx = egui::Context::default();
		for failed in [false, true] {
			state.voice.active.as_mut().unwrap().watching = Some(context.streamer);
			let (_send, events) = watch::channel(None);
			let mut watch = Watch {
				pending: None,
				live: Some(Live {
					context,
					task: runtime.spawn(std::future::pending()),
					events,
					diagnostics: watch::channel(None).1,
					frames: Arc::new(Mutex::new(FrameQueue::default())),
					hdr: Arc::new(Mutex::new(None)),
					paused: Arc::new(AtomicBool::new(false)),
				}),
				ended: None,
				terminal_end: false,
				reconnect: None,
				sequence: 0,
				status: "",
				notice: "",
				texture: Default::default(),
				output: None,
				output_start_failed: false,
				retiring_output: None,
				window_visible: Default::default(),
			};
			for phase in [
				voice::Phase::Connected,
				voice::Phase::Securing,
				voice::Phase::ConnectingTransport,
				voice::Phase::OpeningAudio,
				voice::Phase::Waiting,
				voice::Phase::Connected,
			] {
				state.voice.active.as_mut().unwrap().phase = phase;
				assert!(
					watch
						.poll(&runtime, &mut state, &mut ui, &ctx, None, None)
						.is_none()
				);
				assert!(watch.live.is_some());
			}
			if failed {
				state.voice.active.as_mut().unwrap().phase = voice::Phase::Failed;
			} else {
				state.stop_watching();
			}
			assert!(matches!(
				watch.poll(&runtime, &mut state, &mut ui, &ctx, None, None),
				Some(Command::Voice(voice::Command::StopWatching {
					channel, request, stream_request: 2,
				})) if channel == context.channel && request == context.request
			));
			assert!(watch.live.is_none());
		}
	}

	#[test]
	fn failed_start_emits_stop_watching_and_clears_watch_state() {
		let runtime = tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
			.unwrap();
		let mut state = test_support::voice_demo_state();
		state.demo = false;
		state.watch_stream(Id(3)).unwrap();
		let call = state.voice.active.as_ref().unwrap();
		let context = Context {
			generation: state.generation,
			channel: call.channel,
			request: call.request,
			stream_request: 7,
			streamer: Id(3),
		};
		let mut ui = ui::MessagingUi::default();
		let ctx = egui::Context::default();
		let mut watch = Watch::default();
		watch.pending = Some(Pending {
			video_adapter: None,
			hardware_decode: false,
			context,
			user: Id(1),
			peer: None,
			session: Zeroizing::new(String::new()),
			identity: Identity::generate(),
			audio: None,
			rtc: Some((Id(10), Id(11))),
			server: Some((
				voice::Secret::new("token".into()).unwrap(),
				"example.invalid".into(),
			)),
			started: Instant::now(),
		});
		assert!(matches!(
			watch.poll(&runtime, &mut state, &mut ui, &ctx, None, None),
			Some(Command::Voice(voice::Command::StopWatching {
				channel,
				request,
				stream_request: 7,
			})) if channel == context.channel && request == context.request
		));
		assert!(watch.pending.is_none());
		assert!(watch.live.is_none());
		assert!(state.voice.active.as_ref().unwrap().watching.is_none());
		assert_eq!(ui.voice_stream_status, "Invalid stream voice session");
	}

	fn frame(width: u32, height: u32, data: &[u8]) -> discord_voice::RemoteFrame<'_> {
		discord_voice::RemoteFrame {
			user: 7,
			picture: discord_voice::RemotePicture::Native(platform::video::Picture {
				width,
				height,
				layout: platform::video::Layout::I420,
				color: platform::video::Color::WEBRTC,
				rotation: 0,
				data,
			}),
			present_at: None,
			sync_generation: 0,
		}
	}

	#[test]
	fn media_output_failure_remains_visible_while_stream_video_continues() {
		let mut view = Watch::default();
		view.status = "Watching the stream";
		view.notice = "Stream media output unavailable; choose another device";
		assert_eq!(view.stage_status(true), view.notice);
		view.status = "Connecting to the stream…";
		assert_eq!(view.stage_status(true), view.notice);
		view.notice = ""; // Worker recovery after an explicit output selection change.
		assert_eq!(view.stage_status(true), view.status);
		assert_eq!(view.stage_status(false), "");
	}
	fn i420(width: u32, height: u32, value: u8) -> Vec<u8> {
		vec![value; platform::video::Layout::I420.len(width, height).unwrap()]
	}

	#[test]
	fn watch_reuses_the_frame_buffer_and_flags_only_updates() {
		let mut slot = None;
		assert!(store_frame(&mut slot, frame(2, 2, &i420(2, 2, 1))));
		let planes = slot.as_ref().unwrap().0.data.as_ptr();
		for value in 0..20 {
			slot.as_mut().unwrap().1 = false;
			assert!(store_frame(&mut slot, frame(2, 2, &i420(2, 2, value))));
			let (picture, fresh) = slot.as_ref().unwrap();
			assert!(*fresh);
			assert_eq!(picture.data.as_ptr(), planes);
			assert_eq!(picture.data, i420(2, 2, value));
		}
		// A smaller picture reuses the allocation too.
		assert!(store_frame(&mut slot, frame(1, 1, &i420(1, 1, 9))));
		let (picture, _) = slot.as_ref().unwrap();
		assert_eq!(picture.data.as_ptr(), planes);
		assert_eq!((picture.width, picture.height), (1, 1));
	}

	#[test]
	fn watch_invalid_frames_preserve_the_last_valid_picture() {
		let mut slot = None;
		assert!(store_frame(&mut slot, frame(1, 1, &i420(1, 1, 4))));
		let planes = slot.as_ref().unwrap().0.data.as_ptr();
		for invalid in [
			frame(0, 1, &[]),
			frame(1, 0, &[]),
			frame(1, 1, &[0; 2]),
			frame(u32::MAX, u32::MAX, &[]),
		] {
			assert!(!store_frame(&mut slot, invalid));
			let (picture, _) = slot.as_ref().unwrap();
			assert_eq!(picture.data.as_ptr(), planes);
			assert_eq!((picture.width, picture.height), (1, 1));
		}
	}

	#[test]
	fn watch_releases_large_capacity_after_a_resolution_drop() {
		let mut slot = None;
		assert!(store_frame(
			&mut slot,
			frame(1920, 1080, &i420(1920, 1080, 0))
		));
		assert!(store_frame(&mut slot, frame(16, 16, &i420(16, 16, 0))));
		let (picture, _) = slot.take().unwrap();
		assert_eq!(picture.data.len(), 16 * 16 * 3 / 2);
		assert!(picture.data.capacity() <= 16 * 16 * 6);
	}

	#[test]
	fn watch_resolution_growth_does_not_double_the_capacity() {
		let mut slot = None;
		assert!(store_frame(
			&mut slot,
			frame(1600, 900, &i420(1600, 900, 0))
		));
		assert!(store_frame(
			&mut slot,
			frame(1920, 1080, &i420(1920, 1080, 0))
		));
		let (picture, _) = slot.take().unwrap();
		assert_eq!(picture.data.len(), 1920 * 1080 * 3 / 2);
		assert!(picture.data.capacity() <= 1920 * 1080 * 3 / 2);
	}

	/// Run this test executable directly under `/usr/bin/time -l` for process peak RSS.
	/// The synthetic 1080p I420 input is stored as the decoder sink does; no device or
	/// transport starts.
	#[test]
	#[ignore = "synthetic release CPU/RSS workload; run with --release --ignored --nocapture"]
	fn watch_frame_memory_workload() {
		let planes = i420(1920, 1080, 128);
		let mut samples = Vec::new();
		for run in 0..6 {
			let mut slot = None;
			let started = Instant::now();
			for _ in 0..120 {
				assert!(store_frame(&mut slot, frame(1920, 1080, &planes)));
				std::hint::black_box(&slot);
			}
			if run > 0 {
				samples.push(started.elapsed().as_secs_f64() * 1000.0);
			}
		}
		samples.sort_by(f64::total_cmp);
		println!(
			"watch_frame_memory_workload frames=120 samples_ms={samples:?} median_ms={:.3} frame_bytes={}",
			samples[2],
			planes.len()
		);
	}

	#[test]
	fn frame_queue_bounds_frames_and_invalidates_generation() {
		let mut queue = FrameQueue::default();
		let now = Instant::now();
		let data = i420(32, 16, 7);
		for i in 0..8u64 {
			let mut f = frame(32, 16, &data);
			f.present_at = Some(now + Duration::from_millis(20 * (i + 1)));
			f.sync_generation = 1;
			assert!(queue.push(f).is_some());
		}
		assert!(
			queue.queued.len() <= MAX_PRESENTATION_FRAMES,
			"presentation queue must stay capped at {MAX_PRESENTATION_FRAMES} frames"
		);
		assert!(queue.queued_bytes <= MAX_PRESENTATION_BYTES);
		// Generation change (e.g. DAVE rekey) drops stale queued frames immediately.
		let mut next = frame(32, 16, &data);
		next.present_at = Some(now);
		next.sync_generation = 2;
		assert!(queue.push(next).is_some());
		assert_eq!(queue.queued.len(), 1);
		let (due, next_due) = queue.take_due(now);
		assert!(due.is_some());
		assert!(next_due.is_none());
		queue.recycle(due.unwrap().data);
		assert_eq!(queue.spare.len(), MAX_PRESENTATION_FRAMES);
	}
}
