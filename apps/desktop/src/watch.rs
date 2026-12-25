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

const MAX_SLOTS: usize = client_core::voice::MAX_WATCHED_STREAMS;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Context {
	generation: u64,
	channel: Id,
	request: u64,
	stream_request: u64,
	streamer: Id,
}
impl Context {
	fn scope(self) -> ui::StreamScope {
		(self.generation, self.channel, self.request, self.streamer)
	}
}
struct Pending {
	video_adapter: Option<model::VideoAdapter>,
	hardware_decode: bool,
	context: Context,
	user: Id,
	peer: Option<Id>,
	session: Zeroizing<String>,
	identity: Arc<Identity>,
	audio: Option<discord_voice::StreamAudioSink>,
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
	scope: ui::StreamScope,
	attempts: u8,
	at: Instant,
}

struct WatchSlot {
	audio_slot: usize,
	epoch: u64,
	pending: Option<Pending>,
	live: Option<Live>,
	/// The streamer stopped or Discord failed the view; handled on next poll.
	ended: Option<&'static str>,
	/// True when `ended` came from a terminal gateway/codec failure that must not auto-reconnect.
	terminal_end: bool,
	reconnect: Option<StreamReconnect>,
	status: &'static str,
	/// GPU texture behind this slot's `WatchedStreamUi.view`.
	texture: crate::gpu_video::VideoTexture,
}

impl WatchSlot {
	fn new(audio_slot: usize, epoch: u64) -> Self {
		Self {
			audio_slot,
			epoch,
			pending: None,
			live: None,
			ended: None,
			terminal_end: false,
			reconnect: None,
			status: "",
			texture: Default::default(),
		}
	}

	fn active_context(&self) -> Option<Context> {
		self.pending
			.as_ref()
			.map(|pending| pending.context)
			.or_else(|| self.live.as_ref().map(|live| live.context))
	}

	fn scope(&self) -> Option<ui::StreamScope> {
		self.active_context()
			.map(Context::scope)
			.or_else(|| self.reconnect.as_ref().map(|retry| retry.scope))
	}

	fn stop_transport(&mut self) {
		self.pending = None;
		self.ended = None;
		self.terminal_end = false;
		if let Some(live) = self.live.take() {
			live.task.abort();
		}
		self.texture = Default::default();
	}

	fn start(
		&mut self,
		runtime: &Runtime,
		mut pending: Pending,
		paused_local: bool,
		window_visible: &crate::voice::WindowVisible,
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
		let sink_visible = window_visible.clone();
		let sink_paused = paused.clone();
		let streamer_id = pending.context.streamer;
		let streamer = streamer_id.0;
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
		let status_visible = window_visible.clone();
		let identity = pending.identity;
		let audio = pending.audio;
		let hardware_decode = pending.hardware_decode;
		let transport_paused = paused.clone();
		let task = runtime.spawn(async move {
			let (status_send, status_wake) = (send.clone(), wake.clone());
			let result = discord_voice::watch_stream_controlled(
				credentials,
				identity,
				Some(streamer_id),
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

impl Drop for WatchSlot {
	fn drop(&mut self) {
		self.stop_transport();
	}
}

#[derive(Default)]
pub(super) struct WatchManager {
	slots: Vec<WatchSlot>,
	sequence: u64,
	epoch_counter: u64,
	window_visible: crate::voice::WindowVisible,
}

impl WatchManager {
	pub fn set_window_visible(&self, visible: bool) {
		self.window_visible.set(visible);
	}

	pub fn stop(&mut self) {
		for slot in &mut self.slots {
			slot.stop_transport();
			slot.reconnect = None;
		}
		self.slots.clear();
	}

	fn next_epoch(&mut self) -> u64 {
		self.epoch_counter = self.epoch_counter.wrapping_add(1);
		if self.epoch_counter == 0 {
			self.epoch_counter = 1;
		}
		self.epoch_counter
	}

	fn alloc_audio_slot(&self) -> Option<usize> {
		(0..MAX_SLOTS).find(|&idx| self.slots.iter().all(|slot| slot.audio_slot != idx))
	}

	/// Build the 4-slot stream audio control array for the active call transport.
	pub fn audio_controls(
		&self,
		ui: &ui::MessagingUi,
		deafened: bool,
	) -> [discord_voice::StreamAudioControl; MAX_SLOTS] {
		let mut controls = [discord_voice::StreamAudioControl::default(); MAX_SLOTS];
		if deafened {
			return controls;
		}
		for slot in &self.slots {
			let Some(context) = slot.active_context() else {
				continue;
			};
			if slot.audio_slot >= MAX_SLOTS {
				continue;
			}
			let scope = context.scope();
			let volume = if ui.voice_stream_paused_local_for(scope) {
				0
			} else {
				ui.voice_stream_volume_for(context.streamer)
			};
			controls[slot.audio_slot] = discord_voice::StreamAudioControl {
				streamer: context.streamer.0,
				epoch: slot.epoch,
				volume,
			};
		}
		controls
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
		let Some(slot) = self.slots.iter_mut().find(|slot| {
			slot.active_context().is_some_and(|context| {
				context.generation == state.generation
					&& (
						context.channel,
						context.request,
						context.stream_request,
						context.streamer,
					) == (*channel, *request, *stream_request, *streamer)
			})
		}) else {
			return;
		};
		match event {
			screen::Event::Created {
				rtc_server,
				rtc_channel,
			} => {
				if let Some(pending) = &mut slot.pending {
					pending.rtc = Some((*rtc_server, *rtc_channel));
				}
			}
			screen::Event::Server { token, endpoint } => {
				if let Some(pending) = &mut slot.pending {
					match (token.take(), endpoint.take()) {
						(Some(token), Some(endpoint)) => pending.server = Some((token, endpoint)),
						// A null endpoint means Discord is still allocating the stream server.
						(_, None) => pending.server = None,
						(None, Some(_)) => {
							slot.ended = Some("Discord omitted the stream connection token");
							slot.terminal_end = true;
						}
					}
				}
			}
			screen::Event::Updated { .. } => {}
			screen::Event::Deleted { reason } => {
				slot.ended = Some(reason.unwrap_or("The stream ended"));
				slot.terminal_end = true;
			}
			screen::Event::Failed(message) => {
				slot.ended = Some(message);
				slot.terminal_end = true;
			}
		}
	}

	#[allow(clippy::too_many_arguments)]
	pub fn poll(
		&mut self,
		runtime: &Runtime,
		state: &mut State,
		ui: &mut ui::MessagingUi,
		ctx: &egui::Context,
		call: Option<super::screen::Call<'_>>,
		audio: Option<&[std::sync::mpsc::SyncSender<discord_voice::StreamFrame>; MAX_SLOTS]>,
		commands: &mut Vec<Command>,
	) {
		let mut wanted: Vec<ui::StreamScope> = state
			.voice
			.active
			.as_ref()
			.filter(|active| active.phase != voice::Phase::Failed)
			.map(|active| {
				active
					.watched_streams
					.iter()
					.take(MAX_SLOTS)
					.map(|stream| {
						(
							state.generation,
							active.channel,
							active.request,
							stream.streamer,
						)
					})
					.collect()
			})
			.unwrap_or_default();

		if state.voice.active.is_none()
			|| wanted
				.iter()
				.any(|scope| ui.watched_stream_ui(*scope).is_none())
		{
			ui.voice_stream_notice = "";
		}

		if state.demo {
			self.stop();
			ui.retain_voice_streams(&wanted);
			for &scope in &wanted {
				if let Some(entry) = ui.ensure_watched_stream_ui(scope)
					&& entry.status.is_empty()
				{
					entry.status = "Offline preview · no stream is received";
				}
			}
			return;
		}

		// 1. Stop and remove slots that are no longer wanted.
		let mut index = 0;
		while index < self.slots.len() {
			let keep = self.slots[index]
				.scope()
				.is_some_and(|scope| wanted.contains(&scope));
			if keep {
				index += 1;
				continue;
			}
			let mut slot = self.slots.remove(index);
			if let Some(context) = slot.active_context()
				&& context.generation == state.generation
			{
				commands.push(Command::Voice(voice::Command::StopWatching {
					channel: context.channel,
					request: context.request,
					stream_request: context.stream_request,
					streamer: context.streamer,
				}));
			}
			if let Some(scope) = slot.scope() {
				ui.voice_diagnostics.remove_stream(scope.3);
			}
			slot.stop_transport();
		}

		// 2. Process transport/gateway endings independently per slot.
		let mut index = 0;
		while index < self.slots.len() {
			let Some(message) = self.slots[index].ended.take() else {
				index += 1;
				continue;
			};
			let terminal = std::mem::take(&mut self.slots[index].terminal_end);
			let was_live = self.slots[index].live.is_some();
			let context = self.slots[index].active_context();
			let scope = self.slots[index].scope();
			let streamer_still_live =
				scope.is_some_and(|(_, _, _, streamer)| {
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
			let next_attempt = self.slots[index]
				.reconnect
				.as_ref()
				.filter(|retry| scope == Some(retry.scope))
				.map_or(1, |retry| retry.attempts.saturating_add(1));
			self.slots[index].stop_transport();
			if let Some(scope) = scope {
				if let Some(entry) = ui.watched_stream_ui_mut(scope) {
					entry.view = None;
					entry.hdr = None;
					entry.picture_scope = None;
				}
				ui.voice_diagnostics.remove_stream(scope.3);
			}
			if let Some(context) = context.filter(|c| c.generation == state.generation) {
				commands.push(Command::Voice(voice::Command::StopWatching {
					channel: context.channel,
					request: context.request,
					stream_request: context.stream_request,
					streamer: context.streamer,
				}));
			}
			if !terminal
				&& was_live && streamer_still_live
				&& next_attempt <= MAX_STREAM_RECONNECTS
				&& let Some(scope) = scope
			{
				let backoff = Duration::from_secs(u64::from(next_attempt));
				self.slots[index].reconnect = Some(StreamReconnect {
					scope,
					attempts: next_attempt,
					at: Instant::now() + backoff,
				});
				self.slots[index].status = "Reconnecting to the stream…";
				ctx.request_repaint_after(backoff);
				index += 1;
			} else {
				self.slots.remove(index);
				ui.voice_stream_notice = message;
				if let Some(scope) = scope {
					state.stop_watching_stream(scope.3);
					wanted.retain(|item| *item != scope);
				}
				if was_live {
					let cue = model::notification_preferences::Sound::StreamEnded;
					if ui.notification_options.allows(cue) {
						ui.notification_preview = Some(cue);
					}
				}
				ctx.request_repaint();
			}
		}

		// 3. Ensure UI entries exist and start newly requested or reconnect-due streams.
		for &scope in &wanted {
			let (generation, channel, request, streamer) = scope;
			let existing = self
				.slots
				.iter()
				.position(|slot| slot.scope() == Some(scope));
			if let Some(slot_index) = existing {
				if self.slots[slot_index].active_context().is_some() {
					continue;
				}
				if let Some(retry_at) = self.slots[slot_index].reconnect.as_ref().map(|r| r.at) {
					let now = Instant::now();
					if now < retry_at {
						self.slots[slot_index].status = "Reconnecting to the stream…";
						ctx.request_repaint_after(
							retry_at
								.saturating_duration_since(now)
								.max(Duration::from_millis(50)),
						);
						continue;
					}
				}
			}
			let Some(call_info) = call.as_ref().filter(|call| {
				call.generation == generation && call.channel == channel && call.request == request
			}) else {
				if let Some(entry) = ui.ensure_watched_stream_ui(scope) {
					entry.view = None;
					entry.hdr = None;
					entry.picture_scope = None;
					entry.status = "Connect the call before watching a stream";
				}
				continue;
			};
			let slot_index = if let Some(slot_index) = existing {
				let epoch = self.next_epoch();
				self.slots[slot_index].epoch = epoch;
				slot_index
			} else {
				let Some(audio_slot) = self.alloc_audio_slot() else {
					continue;
				};
				let epoch = self.next_epoch();
				self.slots.push(WatchSlot::new(audio_slot, epoch));
				self.slots.len() - 1
			};
			self.sequence = self.sequence.wrapping_add(1);
			let context = Context {
				generation,
				channel,
				request,
				stream_request: self.sequence,
				streamer,
			};
			let audio_slot = self.slots[slot_index].audio_slot;
			let epoch = self.slots[slot_index].epoch;
			let audio_sink = audio.map(|senders| discord_voice::StreamAudioSink {
				sender: senders[audio_slot].clone(),
				streamer: streamer.0,
				epoch,
			});
			self.slots[slot_index].pending = Some(Pending {
				video_adapter: call_info.video_adapter,
				hardware_decode: ui.video_settings.hardware_decode,
				context,
				user: call_info.user,
				peer: call_info.peer,
				session: Zeroizing::new(call_info.session.to_owned()),
				identity: call_info.identity.clone(),
				audio: audio_sink,
				rtc: None,
				server: None,
				started: Instant::now(),
			});
			self.slots[slot_index].status = "Requesting the stream…";
			commands.push(Command::Voice(voice::Command::WatchStream {
				channel,
				request,
				stream_request: context.stream_request,
				streamer,
			}));
		}

		// 4. Advance pending negotiation timeouts and spawn ready watch transports.
		let mut index = 0;
		while index < self.slots.len() {
			if let Some(pending) = &self.slots[index].pending {
				if pending.started.elapsed() >= SIGNAL_TIMEOUT {
					self.slots[index].ended =
						Some("Discord did not provide the stream connection; try again");
					self.slots[index].terminal_end = true;
					ctx.request_repaint();
				} else {
					ctx.request_repaint_after(
						SIGNAL_TIMEOUT.saturating_sub(pending.started.elapsed()),
					);
				}
			}
			let ready = self.slots[index]
				.pending
				.as_ref()
				.is_some_and(|pending| pending.rtc.is_some() && pending.server.is_some());
			if ready {
				let pending = self.slots[index]
					.pending
					.take()
					.expect("complete stream negotiation");
				let context = pending.context;
				let scope = context.scope();
				let paused_local = ui.voice_stream_paused_local_for(scope);
				if let Err(error) = self.slots[index].start(
					runtime,
					pending,
					paused_local,
					&self.window_visible,
					ctx,
				) {
					self.slots.remove(index);
					ui.voice_stream_notice = error;
					state.stop_watching_stream(context.streamer);
					wanted.retain(|item| *item != scope);
					ui.voice_diagnostics.remove_stream(context.streamer);
					ctx.request_repaint();
					if context.generation == state.generation {
						commands.push(Command::Voice(voice::Command::StopWatching {
							channel: context.channel,
							request: context.request,
							stream_request: context.stream_request,
							streamer: context.streamer,
						}));
					}
					continue;
				}
			}
			index += 1;
		}

		// 5. Retain only active UI entries, upload frames outside locks, and project diagnostics.
		ui.retain_voice_streams(&wanted);
		let mut active_diag_streamers: Vec<Id> = Vec::with_capacity(MAX_SLOTS);
		let window_visible = self.window_visible.is_visible();
		for slot in &mut self.slots {
			let Some(scope) = slot.scope() else {
				continue;
			};
			if let Some(live) = &mut slot.live {
				let picture = live.context;
				if let Some(snapshot) = live.diagnostics.borrow_and_update().as_ref() {
					ui.voice_diagnostics.update(
						(picture.generation, picture.channel, picture.request),
						snapshot.clone(),
					);
					active_diag_streamers.push(picture.streamer);
				} else {
					ui.voice_diagnostics.remove_stream(picture.streamer);
				}
			}
			let Some(entry) = ui.ensure_watched_stream_ui(scope) else {
				continue;
			};
			entry.picture_scope = None;
			entry.audio_issue = false;
			if let Some(live) = &mut slot.live {
				let picture = live.context;
				entry.picture_scope = Some(picture.scope());
				let paused_local = entry.paused_local;
				live.paused.store(paused_local, Ordering::Release);
				if live.events.has_changed().unwrap_or(false) {
					match *live.events.borrow_and_update() {
						Some(Notice::Status(status)) => slot.status = status,
						Some(Notice::Failed(error)) => {
							slot.ended = Some(error);
							ctx.request_repaint();
						}
						None => {}
					}
				}
				if live.task.is_finished() && slot.ended.is_none() {
					slot.ended = Some("The stream connection ended");
					ctx.request_repaint();
				}
				if window_visible && !paused_local {
					let hdr = live.hdr.try_lock().ok().and_then(|mut slot| slot.take());
					if let Some(frame) = hdr {
						entry.hdr = Some(crate::video::media_view(frame, entry.hdr.as_ref()));
						entry.view = None;
						slot.texture = Default::default();
						slot.status = "Watching the stream";
						slot.reconnect = None;
					}
					let now = Instant::now();
					let (due_picture, next_due) = live
						.frames
						.try_lock()
						.map(|mut queue| queue.take_due(now))
						.unwrap_or((None, None));
					if let Some(picture) = due_picture {
						if let Some(texture) =
							slot.texture.upload(ctx, "remote-stream", picture.borrow())
						{
							entry.hdr = None;
							entry.view = Some(texture);
							slot.status = "Watching the stream";
							slot.reconnect = None;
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
				entry.view = None;
				entry.hdr = None;
				slot.texture = Default::default();
			}
			entry.status = slot.status;
		}
		if let Some(active) = state.voice.active.as_ref() {
			ui.voice_diagnostics.retain_streams(
				(state.generation, active.channel, active.request),
				&active_diag_streamers,
			);
		} else {
			ui.voice_diagnostics
				.remove(model::voice_diagnostics::ConnectionKind::ScreenReceive);
		}
	}
}

impl Drop for WatchManager {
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
		call.watched_streams.clear();
		let context = (state.generation, call.channel, call.request);
		let now = std::time::Instant::now();
		let mut view = ui::MessagingUi::default();
		view.voice_diagnostics.update(
			context,
			ConnectionSnapshot {
				server: None,
				kind: ConnectionKind::ScreenReceive,
				streamer: Some(Id(3)),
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
				video_decoder: None,
				decoded_fps_milli: 0,
				participants: Vec::new(),
			},
		);
		let mut watching = super::WatchManager::default();
		let mut commands = Vec::new();
		watching.poll(
			&runtime,
			&mut state,
			&mut view,
			&eframe::egui::Context::default(),
			None,
			None,
			&mut commands,
		);
		assert!(commands.is_empty());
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
			state.voice.active.as_mut().unwrap().watched_streams =
				vec![voice::WatchedStream::new(context.streamer)];
			let (_send, events) = watch::channel(None);
			let mut slot = WatchSlot::new(0, 1);
			slot.live = Some(Live {
				context,
				task: runtime.spawn(std::future::pending()),
				events,
				diagnostics: watch::channel(None).1,
				frames: Arc::new(Mutex::new(FrameQueue::default())),
				hdr: Arc::new(Mutex::new(None)),
				paused: Arc::new(AtomicBool::new(false)),
			});
			let mut watch = WatchManager {
				slots: vec![slot],
				sequence: 2,
				epoch_counter: 1,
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
				let mut commands = Vec::new();
				watch.poll(
					&runtime,
					&mut state,
					&mut ui,
					&ctx,
					None,
					None,
					&mut commands,
				);
				assert!(commands.is_empty());
				assert!(watch.slots.len() == 1 && watch.slots[0].live.is_some());
			}
			if failed {
				state.voice.active.as_mut().unwrap().phase = voice::Phase::Failed;
			} else {
				state.stop_watching();
			}
			let mut commands = Vec::new();
			watch.poll(
				&runtime,
				&mut state,
				&mut ui,
				&ctx,
				None,
				None,
				&mut commands,
			);
			assert!(matches!(
				commands.as_slice(),
				[Command::Voice(voice::Command::StopWatching {
					channel, request, stream_request: 2, streamer
				})] if *channel == context.channel && *request == context.request && *streamer == context.streamer
			));
			assert!(watch.slots.is_empty());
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
		let mut slot = WatchSlot::new(0, 1);
		slot.pending = Some(Pending {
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
		let mut watch = WatchManager {
			slots: vec![slot],
			sequence: 7,
			epoch_counter: 1,
			window_visible: Default::default(),
		};
		let mut commands = Vec::new();
		watch.poll(
			&runtime,
			&mut state,
			&mut ui,
			&ctx,
			None,
			None,
			&mut commands,
		);
		assert!(matches!(
			commands.as_slice(),
			[Command::Voice(voice::Command::StopWatching {
				channel,
				request,
				stream_request: 7,
				streamer,
			})] if *channel == context.channel && *request == context.request && *streamer == context.streamer
		));
		assert!(watch.slots.is_empty());
		assert!(
			state
				.voice
				.active
				.as_ref()
				.unwrap()
				.watched_streams
				.is_empty()
		);
		assert_eq!(ui.voice_stream_notice, "Invalid stream voice session");
	}

	#[test]
	fn multi_slot_watch_manager_stops_targeted_stream_and_bumps_audio_epoch_on_reuse() {
		let runtime = tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
			.unwrap();
		let mut state = test_support::voice_demo_state();
		state.demo = false;
		let call = state.voice.active.as_mut().unwrap();
		for id in [Id(3), Id(4), Id(5)] {
			if !call.participants.iter().any(|p| p.user == id) {
				call.participants.push(voice::Participant {
					user: id,
					muted: false,
					deafened: false,
					server_muted: false,
					server_deafened: false,
					stage: Default::default(),
					video: false,
					streaming: true,
				});
			} else if let Some(p) = call.participants.iter_mut().find(|p| p.user == id) {
				p.streaming = true;
			}
		}
		let (channel, request) = (call.channel, call.request);
		assert!(state.watch_stream(Id(3)).is_some());
		assert!(state.watch_stream(Id(4)).is_some());
		let mut ui = ui::MessagingUi::default();
		let ctx = egui::Context::default();
		let mut watch = WatchManager::default();
		let identity = Identity::generate();
		let call_info = crate::screen::Call {
			video_adapter: None,
			generation: state.generation,
			channel,
			request,
			user: Id(1),
			peer: None,
			session: "sess",
			identity: identity.clone(),
		};
		let mut commands = Vec::new();
		watch.poll(
			&runtime,
			&mut state,
			&mut ui,
			&ctx,
			Some(call_info),
			None,
			&mut commands,
		);
		assert_eq!(commands.len(), 2);
		assert_eq!(watch.slots.len(), 2);
		let first_epoch = watch.slots[0].epoch;
		let second_epoch = watch.slots[1].epoch;
		assert_ne!(watch.slots[0].audio_slot, watch.slots[1].audio_slot);
		// Pausing streamer 3 zeroes only streamer 3's audio slot while streamer 4 keeps 100%.
		let scope3 = (state.generation, channel, request, Id(3));
		ui.set_voice_stream_paused_local_for(scope3, true);
		let controls = watch.audio_controls(&ui, false);
		assert_eq!(controls[watch.slots[0].audio_slot].volume, 0);
		assert_eq!(controls[watch.slots[1].audio_slot].volume, 100);
		// Stop only streamer 3 and start streamer 5; audio slot 0 is reused with a strictly newer epoch.
		state.stop_watching_stream(Id(3));
		assert!(!state.voice.active.as_ref().unwrap().is_watching(Id(3)));
		assert!(state.watch_stream(Id(5)).is_some());
		commands.clear();
		let call_info = crate::screen::Call {
			video_adapter: None,
			generation: state.generation,
			channel,
			request,
			user: Id(1),
			peer: None,
			session: "sess",
			identity,
		};
		watch.poll(
			&runtime,
			&mut state,
			&mut ui,
			&ctx,
			Some(call_info),
			None,
			&mut commands,
		);
		assert!(commands.iter().any(|cmd| matches!(
			cmd,
			Command::Voice(voice::Command::StopWatching { streamer, .. }) if *streamer == Id(3)
		)));
		assert!(commands.iter().any(|cmd| matches!(
			cmd,
			Command::Voice(voice::Command::WatchStream { streamer, .. }) if *streamer == Id(5)
		)));
		assert_eq!(watch.slots.len(), 2);
		let slot5 = watch
			.slots
			.iter()
			.find(|s| s.active_context().is_some_and(|c| c.streamer == Id(5)))
			.unwrap();
		assert!(slot5.epoch > first_epoch && slot5.epoch > second_epoch);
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
