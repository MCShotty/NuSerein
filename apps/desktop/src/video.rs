//! One explicit inline player; native decoding and network reads stay on one lazy worker.
#[cfg(target_os = "macos")]
mod fallback;
pub(crate) mod output;
mod source;
use platform::video::ffmpeg::AttachmentDecoder;
use std::sync::{
	Arc, Condvar, Mutex,
	atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
};
use ui::{VideoCommand, VideoState, VideoUi};

#[derive(Default)]
struct Update {
	state: VideoState,
	position: f64,
	duration: f64,
	has_audio: Option<bool>,
	frame: Option<DisplayFrame>,
}
struct Session {
	cancelled: Arc<AtomicBool>,
	paused: Arc<AtomicBool>,
	volume: Arc<AtomicU32>,
	speed: Arc<AtomicU32>,
	looping: Arc<AtomicBool>,
	seek: Arc<AtomicU64>,
	wake: (Mutex<()>, Condvar),
	update: Mutex<Update>,
	startup: source::Startup,
	#[cfg(test)]
	synthetic_output: bool,
}
impl Session {
	fn new(volume: f32) -> Self {
		Self {
			cancelled: Arc::new(AtomicBool::new(false)),
			paused: Arc::new(AtomicBool::new(false)),
			volume: Arc::new(AtomicU32::new(volume.to_bits())),
			speed: Arc::new(AtomicU32::new(1.0_f32.to_bits())),
			looping: Arc::new(AtomicBool::new(false)),
			seek: Arc::new(AtomicU64::new(u64::MAX)),
			wake: (Mutex::new(()), Condvar::new()),
			startup: source::Startup::new(
				std::time::Instant::now() + std::time::Duration::from_secs(30),
			),
			#[cfg(test)]
			synthetic_output: false,
			update: Mutex::new(Update {
				state: VideoState::Loading,
				..Default::default()
			}),
		}
	}
	fn notify(&self) {
		let _guard = self.wake.0.lock().unwrap_or_else(|e| e.into_inner());
		self.wake.1.notify_all();
	}
}
#[derive(Clone)]
struct Request {
	output: Option<String>,
	session: Arc<Session>,
	url: Option<url::Url>,
	fallbacks: [Option<url::Url>; 2],
	size: usize,
	adapter: Option<model::VideoAdapter>,
}
/// One idle-stage poster: decode a single first frame, never playback.
struct PosterJob {
	id: model::Id,
	url: Option<url::Url>,
	size: usize,
	/// Set when the session ends; skips the job and aborts its range reads.
	cancelled: Arc<AtomicBool>,
	_permit: tokio::sync::OwnedSemaphorePermit,
}
const POSTER_WORKERS: usize = 4;

#[derive(Default)]
struct PosterQueue {
	stack: Vec<PosterJob>,
	active: usize,
	closed: bool,
}
struct PosterWorker {
	queue: Arc<(Mutex<PosterQueue>, Condvar)>,
	slots: Arc<tokio::sync::Semaphore>,
}
impl Drop for PosterWorker {
	fn drop(&mut self) {
		let mut guard = self.queue.0.lock().unwrap_or_else(|e| e.into_inner());
		guard.closed = true;
		self.queue.1.notify_all();
	}
}
/// Decoded poster answer waiting for UI delivery through `poll`.
struct PosterDone {
	id: model::Id,
	frame: Option<(u32, u32, Vec<u8>)>,
	cancelled: Arc<AtomicBool>,
}
fn provider_geometry(
	full: eframe::egui::Rect,
	clip: eframe::egui::Rect,
	scale: f32,
) -> Option<(
	platform::embed_player::Bounds,
	platform::embed_player::Bounds,
)> {
	if !full.is_finite() || !clip.is_finite() || !scale.is_finite() || scale <= 0.0 {
		return None;
	}
	let clip = full.intersect(clip);
	let bounds = |rect: eframe::egui::Rect, clipped: bool| {
		let edge = |value: f32, near: bool| {
			let n = value * scale;
			if clipped {
				if near { n.ceil() } else { n.floor() }
			} else {
				n.round()
			}
		};
		let x = edge(rect.left(), true) as i32;
		let y = edge(rect.top(), true) as i32;
		let (width, height) = if clipped {
			(
				u32::try_from(i64::from(edge(rect.right(), false) as i32) - i64::from(x)).ok()?,
				u32::try_from(i64::from(edge(rect.bottom(), false) as i32) - i64::from(y)).ok()?,
			)
		} else {
			(
				(rect.width() * scale).round() as u32,
				(rect.height() * scale).round() as u32,
			)
		};
		(width > 0 && height > 0).then_some(platform::embed_player::Bounds {
			x,
			y,
			width,
			height,
		})
	};
	Some((bounds(full, false)?, bounds(clip, true)?))
}

fn provider_occluded(
	ctx: &eframe::egui::Context,
	player_clip: Option<eframe::egui::Rect>,
	expanded: bool,
) -> bool {
	let provider_id = eframe::egui::Id::unique("provider-video");
	eframe::egui::Popup::is_any_open(ctx)
		|| ctx.memory(|memory| {
			if memory
				.top_modal_layer()
				.is_some_and(|layer| layer.id != provider_id)
			{
				return true;
			}
			let Some(clip) = player_clip else {
				return false;
			};
			memory.areas().visible_layer_ids().into_iter().any(|layer| {
				let above = if expanded {
					layer.order == eframe::egui::Order::Foreground
				} else {
					matches!(
						layer.order,
						eframe::egui::Order::Foreground | eframe::egui::Order::Middle
					)
				};
				if !above || layer.id == provider_id {
					return false;
				}
				if (0..8usize)
					.any(|index| layer.id == eframe::egui::Id::unique(("window-resize", index)))
				{
					return false;
				}
				memory
					.area_rect(layer.id)
					.is_some_and(|rect| rect.intersects(clip))
			})
		})
}

fn provider_repaint_interval(
	standalone: bool,
	state: VideoState,
	focused: bool,
) -> std::time::Duration {
	if cfg!(target_os = "linux") || standalone {
		if state == VideoState::Paused || (!standalone && !focused) {
			std::time::Duration::from_millis(250)
		} else {
			std::time::Duration::from_millis(33)
		}
	} else {
		std::time::Duration::from_secs(1)
	}
}

struct ProviderSession {
	generation: u64,
	message: model::Id,
	channel: model::Id,
	target: model::YouTubeVideo,
	view: platform::embed_player::ProviderPlayer,
}
pub struct Video {
	adapter: Option<model::VideoAdapter>,
	pub hardware_decode: bool,
	pub output: Option<String>,
	session: Option<Arc<Session>>,
	provider: Option<ProviderSession>,
	requests: Option<tokio::sync::watch::Sender<Option<Request>>>,
	poster_worker: Option<PosterWorker>,
	poster_results: Arc<Mutex<Vec<PosterDone>>>,
	/// Attachments with a queued or decoding poster; dedupes the per-frame UI
	/// queue and bounds it so a scroll storm cannot pile up stale downloads.
	poster_pending: std::collections::HashSet<model::Id>,
	/// Shared by every job of the current session; replaced by [`Video::cancel_posters`].
	poster_cancelled: Arc<AtomicBool>,
	/// GPU texture of the playing attachment.
	texture: crate::gpu_video::VideoTexture,
}
impl Default for Video {
	fn default() -> Self {
		Self {
			adapter: None,
			hardware_decode: true,
			output: None,
			session: None,
			provider: None,
			requests: None,
			poster_worker: None,
			poster_results: Default::default(),
			poster_pending: Default::default(),
			poster_cancelled: Default::default(),
			texture: Default::default(),
		}
	}
}

/// In-flight poster ceiling; excess requests retry while still visible.
const POSTER_JOBS_MAX: usize = 32;
impl Video {
	#[allow(clippy::field_reassign_with_default)] // Video implements Drop.
	pub fn for_adapter(adapter: model::VideoAdapter) -> Self {
		let mut video = Self::default();
		video.adapter = Some(adapter);
		video
	}
	pub fn stop(&mut self) {
		self.provider = None;
		if let Some(session) = self.session.take() {
			session.cancelled.store(true, Ordering::Release);
			session.notify();
		}
		self.texture = Default::default();
		if let Some(requests) = &self.requests {
			requests.send_replace(None);
		}
	}
	pub fn sync_provider(
		&mut self,
		player: &mut VideoUi,
		generation: u64,
		window: &Arc<winit::window::Window>,
		ctx: &eframe::egui::Context,
		allowed: bool,
	) {
		if !allowed
			|| self
				.provider
				.as_ref()
				.is_some_and(|session| session.generation != generation)
		{
			self.provider = None;
			player.provider = None;
			return;
		}
		let Some(request) = &mut player.provider else {
			self.provider = None;
			return;
		};
		if request.generation != generation {
			self.provider = None;
			player.provider = None;
			return;
		}
		if self.provider.as_ref().is_some_and(|session| {
			session.message != request.message
				|| session.channel != request.channel
				|| session.target != request.target
		}) {
			self.provider = None;
		}
		if request.error.is_some() {
			self.provider = None;
			return;
		}
		let overlay = provider_occluded(ctx, request.clip, request.expanded);
		let geometry = request
			.bounds
			.zip(request.clip)
			.and_then(|(full, clip)| provider_geometry(full, clip, ctx.pixels_per_point()));
		let mut visible = if request.standalone {
			true
		} else {
			geometry.is_some()
				&& player.seen
				&& request.bounds.is_some()
				&& request.clip.is_some()
				&& !overlay
		};
		if request.start_requested && visible {
			request.start_requested = false;
			self.provider = None;
			let wake = ctx.clone();
			match platform::embed_player::ProviderPlayer::open(
				window.clone(),
				&request.target,
				move || wake.request_repaint(),
			) {
				Ok(view) => {
					request.standalone = cfg!(target_os = "linux");
					visible = visible || request.standalone;
					self.provider = Some(ProviderSession {
						generation,
						message: request.message,
						channel: request.channel,
						target: request.target.clone(),
						view,
					});
				}
				Err(error) => {
					request.error = Some(error);
					ctx.request_repaint();
					return;
				}
			}
		} else if request.start_requested
			&& player.seen
			&& request.bounds.is_none()
			&& !overlay
			&& self.provider.is_none()
		{
			// Clicking Play on a poster sets `player.provider` before the provider card has
			// laid out its stage bounds; wake one frame so it opens without pointer motion.
			ctx.request_repaint();
		}
		let Some(session) = &self.provider else {
			return;
		};

		let result = (|| {
			if visible && let Some((full, clip)) = geometry {
				session.view.set_bounds(full, clip)?;
			}
			session.view.set_visible(visible)?;
			session.view.poll()
		})();
		request.state = match session.view.status().state {
			platform::embed_player::PlaybackState::Playing => VideoState::Playing,
			platform::embed_player::PlaybackState::Paused => VideoState::Paused,
			platform::embed_player::PlaybackState::Ended => VideoState::Ended,
			_ => VideoState::Loading,
		};

		match result {
			Ok(true) => ctx.request_repaint_after(provider_repaint_interval(
				request.standalone,
				request.state,
				ctx.input(|input| input.focused),
			)),
			Ok(false) => {
				self.provider = None;
				player.provider = None;
				ctx.request_repaint();
			}
			Err(error) => {
				self.provider = None;
				request.error = Some(error);
				ctx.request_repaint();
			}
		}
	}
	/// Session boundary: abandons queued and in-flight posters so none of their downloads
	/// continue or land in the next session's cache. Channel switches keep posters.
	pub fn cancel_posters(&mut self) {
		self.poster_cancelled.store(true, Ordering::Release);
		self.poster_cancelled = Arc::new(AtomicBool::new(false));
		self.poster_pending.clear();
		if let Ok(mut results) = self.poster_results.lock() {
			results.clear();
		}
	}
	pub fn poll(&mut self, player: &mut VideoUi, ctx: &eframe::egui::Context) {
		// Posters belong to idle stages, so they drain even with no active session.
		if let Ok(mut results) = self.poster_results.try_lock() {
			for done in results.drain(..) {
				if done.cancelled.load(Ordering::Acquire) {
					continue;
				}
				self.poster_pending.remove(&done.id);
				match done.frame {
					Some((width, height, rgba)) => {
						player.accept_poster(ctx, done.id, width as usize, height as usize, &rgba);
					}
					None => player.poster_failed(done.id),
				}
			}
		}
		let Some(session) = &self.session else {
			return;
		};
		if let Ok(mut update) = session.update.try_lock() {
			player.state = update.state;
			player.position = update.position;
			player.duration = update.duration;
			player.has_audio = update.has_audio;
			let frame = update.frame.take();
			drop(update);
			if let Some(frame) = frame
				&& player.active.is_some()
			{
				match frame {
					DisplayFrame::Native(picture) => {
						if let Some(texture) =
							self.texture.upload(ctx, "inline-video", picture.borrow())
						{
							player.show_frame(texture);
						}
					}
					DisplayFrame::Picture(frame) => {
						let view = media_view(frame, player.media.as_ref());
						self.texture = Default::default();
						player.show_media(view);
					}
				}
			}
		}
	}
	pub fn command(
		&mut self,
		command: VideoCommand,
		player: &mut VideoUi,
		runtime: &tokio::runtime::Handle,
		ctx: &eframe::egui::Context,
		demo: bool,
	) {
		match command {
			VideoCommand::Stop => self.stop(),
			VideoCommand::Play(attachment, post) => {
				self.stop();
				if let Err(error) = self.start(
					*attachment,
					post,
					player.volume,
					player.speed,
					player.looping,
					runtime,
					ctx,
					demo,
				) {
					player.state = VideoState::Failed(error);
				}
			}
			VideoCommand::Pause(paused) => {
				if let Some(s) = &self.session {
					s.paused.store(paused, Ordering::Release);
					s.notify();
				}
			}
			VideoCommand::Volume(volume) => {
				if volume.is_finite()
					&& let Some(s) = &self.session
				{
					s.volume
						.store(volume.clamp(0., 1.).to_bits(), Ordering::Release);
				}
			}
			VideoCommand::Speed(speed) => {
				if speed.is_finite()
					&& let Some(s) = &self.session
				{
					s.speed
						.store(speed.clamp(0.5, 2.0).to_bits(), Ordering::Release);
					s.notify();
				}
			}
			VideoCommand::Loop(looping) => {
				if let Some(s) = &self.session {
					s.looping.store(looping, Ordering::Release);
					s.notify();
				}
			}
			VideoCommand::Seek(seconds) => {
				if seconds.is_finite()
					&& let Some(s) = &self.session
				{
					s.seek
						.store((seconds.clamp(0., 7200.) * 1000.) as u64, Ordering::Release);
					s.notify();
				}
			}
		}
	}
	#[allow(clippy::too_many_arguments)]
	fn start(
		&mut self,
		attachment: model::Attachment,
		post: Option<url::Url>,
		volume: f32,
		speed: f32,
		looping: bool,
		runtime: &tokio::runtime::Handle,
		ctx: &eframe::egui::Context,
		demo: bool,
	) -> Result<(), &'static str> {
		if !attachment.is_video() || attachment.size > 100 * 1024 * 1024 {
			return Err("video-error-limit");
		}
		let (url, fallbacks) = if demo {
			(None, [None, None])
		} else if attachment.size == 0 {
			// Keep the exact public post as an alternative when both media URLs expire.
			let (url, fallbacks) = embed_sources(&attachment.media, post)?;
			(Some(url), fallbacks)
		} else {
			(
				Some(
					crate::downloads::original_url(&attachment)
						.ok_or("video-error-attachment-unavailable")?,
				),
				[None, None],
			)
		};
		if self.requests.is_none() {
			let (sender, mut receiver) = tokio::sync::watch::channel::<Option<Request>>(None);
			let runtime = runtime.clone();
			let ctx = ctx.clone();
			std::thread::Builder::new()
				.name("serein-attachment-video".into())
				.spawn(move || {
					while runtime.block_on(receiver.changed()).is_ok() {
						let Some(request) = receiver.borrow_and_update().clone() else {
							continue;
						};
						let result = play(&request, &runtime, &ctx);
						platform::memory::release_freed_memory();
						if let Err(error) = result
							&& !request.session.cancelled.load(Ordering::Acquire)
						{
							if let Ok(mut update) = request.session.update.lock() {
								update.state = VideoState::Failed(error);
							}
							ctx.request_repaint();
						}
					}
				})
				.map_err(|_| "Could not start video worker")?;
			self.requests = Some(sender);
		}
		let requests = self.requests.as_ref().expect("worker created");
		if requests.is_closed() {
			return Err("Video worker stopped; restart NuSerein");
		}
		let session = Arc::new(Session::new(volume));
		if speed.is_finite() {
			session
				.speed
				.store(speed.clamp(0.5, 2.0).to_bits(), Ordering::Release);
		}
		session.looping.store(looping, Ordering::Release);
		requests.send_replace(Some(Request {
			output: self.output.clone(),
			session: session.clone(),
			url,
			fallbacks,
			size: attachment.size as usize,
			adapter: self.hardware_decode.then_some(self.adapter).flatten(),
		}));
		self.session = Some(session);
		Ok(())
	}
	/// Queues one batch of idle-stage posters; failures surface through `poll`,
	/// never playback state. Already-pending attachments are skipped, and past
	/// the ceiling the rest retry while still visible.
	pub fn posters(
		&mut self,
		queue: Vec<model::Attachment>,
		player: &mut VideoUi,
		runtime: &tokio::runtime::Handle,
		ctx: &eframe::egui::Context,
		demo: bool,
	) {
		for attachment in queue {
			if self.poster_pending.contains(&attachment.id)
				|| self.poster_pending.len() >= POSTER_JOBS_MAX
			{
				continue;
			}
			self.poster(attachment, player, runtime, ctx, demo);
		}
	}
	/// Queues one idle-stage poster; failures surface through `poll`, never playback state.
	fn poster(
		&mut self,
		attachment: model::Attachment,
		player: &mut VideoUi,
		runtime: &tokio::runtime::Handle,
		ctx: &eframe::egui::Context,
		demo: bool,
	) {
		let id = attachment.id;
		if attachment.size == 0 || attachment.size > 100 * 1024 * 1024 {
			player.poster_failed(id);
			return;
		}
		let url = if demo {
			None
		} else {
			match crate::downloads::original_url(&attachment) {
				Some(url) => Some(url),
				None => {
					player.poster_failed(id);
					return;
				}
			}
		};
		if self.poster_worker.is_none() {
			let queue = Arc::new((Mutex::new(PosterQueue::default()), Condvar::new()));
			let mut spawned = 0usize;
			for worker_idx in 0..POSTER_WORKERS {
				let queue = queue.clone();
				let runtime = runtime.clone();
				let ctx = ctx.clone();
				let results = self.poster_results.clone();
				if std::thread::Builder::new()
					.name(format!("serein-video-poster-{worker_idx}"))
					.spawn(move || {
						// Newest first: after a scroll or channel switch the visible stages
						// decode before posters requested for stages already scrolled past.
						loop {
							let job = {
								let mut guard = queue.0.lock().unwrap_or_else(|e| e.into_inner());
								loop {
									if guard.closed {
										guard.stack.clear();
										return;
									}
									if let Some(job) = guard.stack.pop() {
										guard.active += 1;
										break job;
									}
									guard = queue.1.wait(guard).unwrap_or_else(|e| e.into_inner());
								}
							};
							if !job.cancelled.load(Ordering::Acquire) {
								let frame = decode_poster(&job, &runtime);
								if let Ok(mut results) = results.lock()
									&& !job.cancelled.load(Ordering::Acquire)
								{
									results.push(PosterDone {
										id: job.id,
										frame,
										cancelled: job.cancelled.clone(),
									});
								}
							}
							drop(job);
							let batch_done = {
								let mut guard = queue.0.lock().unwrap_or_else(|e| e.into_inner());
								guard.active = guard.active.saturating_sub(1);
								guard.active == 0 && guard.stack.is_empty()
							};
							if batch_done {
								// The batch is done: return its decoders' memory once.
								platform::memory::release_freed_memory();
							}
							ctx.request_repaint();
						}
					})
					.is_ok()
				{
					spawned += 1;
				}
			}
			if spawned == 0 {
				player.poster_failed(id);
				return;
			}
			self.poster_worker = Some(PosterWorker {
				queue,
				slots: Arc::new(tokio::sync::Semaphore::new(POSTER_JOBS_MAX)),
			});
		}
		let worker = self.poster_worker.as_ref().expect("poster worker created");
		// Retired jobs keep their slots until drained, including a decoder still running.
		let Ok(permit) = worker.slots.clone().try_acquire_owned() else {
			return;
		};
		let mut guard = worker.queue.0.lock().unwrap_or_else(|e| e.into_inner());
		if !guard.closed {
			guard.stack.push(PosterJob {
				id,
				url,
				size: attachment.size as usize,
				cancelled: self.poster_cancelled.clone(),
				_permit: permit,
			});
			drop(guard);
			worker.queue.1.notify_one();
			self.poster_pending.insert(id);
			return;
		}
		drop(guard);
		player.poster_failed(id);
	}
}

/// Opens the attachment and returns its first decoded video frame, downscaled for
/// a light poster; bounded reads only.
fn decode_poster(job: &PosterJob, runtime: &tokio::runtime::Handle) -> Option<(u32, u32, Vec<u8>)> {
	let source = source::source(
		job.url.clone(),
		job.size,
		job.cancelled.clone(),
		runtime.clone(),
	)
	.ok()?;
	poster_frame(source, &job.cancelled)
}

fn poster_frame(
	source: Box<dyn platform::video::ReadSeek>,
	cancelled: &AtomicBool,
) -> Option<(u32, u32, Vec<u8>)> {
	use platform::video::ffmpeg::Sample;
	use std::{
		task::Poll::Ready,
		time::{Duration, Instant},
	};
	if cancelled.load(Ordering::Acquire) {
		return None;
	}
	let mut decoder = AttachmentDecoder::open(source, None).ok()?;
	// Backends that signal `Pending` (Linux GStreamer) need waiting, not a poll
	// count: give the first frame a bounded ten seconds, then mark it failed.
	let deadline = Instant::now() + Duration::from_secs(10);
	loop {
		if Instant::now() >= deadline || cancelled.load(Ordering::Acquire) {
			return None;
		}
		match decoder.poll_video().ok()? {
			// Posters are converted once on the CPU, then cached as ordinary textures.
			Ready(Some(Sample::Picture { frame, .. })) => {
				return frame.thumbnail(POSTER_EDGE).ok();
			}
			Ready(Some(Sample::Video { picture, .. })) => {
				let (width, height, rgba) = picture.to_rgba()?;
				return Some(downscale_poster(width, height, rgba));
			}
			Ready(None) => return None,
			Ready(Some(_)) => {}
			std::task::Poll::Pending => {
				// Unsynchronised GStreamer sinks do not drop: drain queued audio
				// so a full audio branch cannot stall the first video sample.
				for _ in 0..64 {
					if !matches!(decoder.poll_audio(), Ok(Ready(Some(_)))) {
						break;
					}
				}
				std::thread::sleep(Duration::from_millis(5));
			}
		}
	}
}

/// Longest poster edge in pixels; a 1080p frame shrinks ~10x before caching.
const POSTER_EDGE: u32 = 320;

/// Area-average downscale to [`POSTER_EDGE`]; small frames pass through untouched.
fn downscale_poster(width: u32, height: u32, rgba: Vec<u8>) -> (u32, u32, Vec<u8>) {
	let edge = width.max(height);
	if edge <= POSTER_EDGE
		|| width == 0
		|| height == 0
		|| rgba.len() != width as usize * height as usize * 4
	{
		return (width, height, rgba);
	}
	let out_width = (u64::from(width) * u64::from(POSTER_EDGE) / u64::from(edge)).max(1) as u32;
	let out_height = (u64::from(height) * u64::from(POSTER_EDGE) / u64::from(edge)).max(1) as u32;
	let mut out = vec![0; out_width as usize * out_height as usize * 4];
	for y in 0..out_height {
		let y0 = y * height / out_height;
		let y1 = ((y + 1) * height / out_height).max(y0 + 1);
		for x in 0..out_width {
			let x0 = x * width / out_width;
			let x1 = ((x + 1) * width / out_width).max(x0 + 1);
			let mut sum = [0_u64; 4];
			let mut count = 0_u64;
			for sy in y0..y1 {
				for sx in x0..x1 {
					let pixel = &rgba[(sy as usize * width as usize + sx as usize) * 4..][..4];
					for (acc, byte) in sum.iter_mut().zip(pixel) {
						*acc += u64::from(*byte);
					}
					count += 1;
				}
			}
			let pixel = &mut out[(y as usize * out_width as usize + x as usize) * 4..][..4];
			for (slot, acc) in pixel.iter_mut().zip(sum) {
				*slot = (acc / count) as u8;
			}
		}
	}
	(out_width, out_height, out)
}
impl Drop for Video {
	fn drop(&mut self) {
		self.stop();
		self.poster_cancelled.store(true, Ordering::Release);
	}
}

type EmbedSources = (url::Url, [Option<url::Url>; 2]);
fn embed_sources(
	media: &model::EmbedMedia,
	post: Option<url::Url>,
) -> Result<EmbedSources, &'static str> {
	let page = post
		.as_ref()
		.and_then(|url| ui::social_video_page(url.as_str()))
		.or_else(|| media.url.as_deref().and_then(ui::social_video_page));
	let mut sources = ui::embedded_video_candidates(media);
	if let Some(page) = page
		&& !sources.contains(&page)
	{
		sources.push(page);
	}
	let mut sources = sources.into_iter();
	let primary = sources.next().ok_or("video-error-unavailable")?;
	Ok((primary, [sources.next(), sources.next()]))
}
fn play(
	request: &Request,
	runtime: &tokio::runtime::Handle,
	ctx: &eframe::egui::Context,
) -> Result<(), &'static str> {
	let mut result = play_candidate(request, runtime, ctx);
	for fallback in request.fallbacks.iter().flatten() {
		if result.is_ok()
			|| request.session.cancelled.load(Ordering::Acquire)
			|| request.session.startup.expired()
		{
			break;
		}
		let mut retry = request.clone();
		retry.url = Some(fallback.clone());
		retry.fallbacks = [None, None];
		let resume = if let Ok(mut update) = request.session.update.lock() {
			update.state = VideoState::Loading;
			update.position
		} else {
			0.0
		};
		if resume > 0.0 {
			let _ = request.session.seek.compare_exchange(
				u64::MAX,
				(resume * 1000.0) as u64,
				Ordering::AcqRel,
				Ordering::Acquire,
			);
		}
		ctx.request_repaint();
		result = play_candidate(&retry, runtime, ctx);
	}
	if result.is_err()
		&& request.session.startup.expired()
		&& !request.session.cancelled.load(Ordering::Acquire)
	{
		Err(request.session.startup.timeout_error())
	} else {
		result
	}
}

fn open_companion_audio(
	video_url: Option<&url::Url>,
	session: &Session,
	runtime: &tokio::runtime::Handle,
) -> Option<platform::video::ffmpeg::File> {
	let url = video_url?;
	let candidates = source::reddit_audio_candidates(url);
	if candidates.is_empty() {
		return None;
	}
	let audio_budget =
		source::Startup::new(std::time::Instant::now() + std::time::Duration::from_secs(3));
	for candidate in candidates {
		if session.cancelled.load(Ordering::Acquire)
			|| session.startup.expired()
			|| audio_budget.expired()
		{
			break;
		}
		let Ok(audio_source) = source::source_until(
			Some(candidate),
			0,
			session.cancelled.clone(),
			runtime.clone(),
			Some(audio_budget.clone()),
		) else {
			continue;
		};
		if let Ok(audio_file) = platform::video::ffmpeg::File::open_audio(audio_source) {
			return Some(audio_file);
		}
	}
	None
}

fn play_candidate(
	request: &Request,
	runtime: &tokio::runtime::Handle,
	ctx: &eframe::egui::Context,
) -> Result<(), &'static str> {
	let session = &request.session;
	let (source, resolved_url) = source::source_resolved(
		request.url.clone(),
		request.size,
		session.cancelled.clone(),
		runtime.clone(),
		Some(session.startup.clone()),
	)?;
	let audio_url = resolved_url.as_ref().or(request.url.as_ref());
	let result = AttachmentDecoder::open(source, request.adapter).and_then(|decoder| {
		let companion = (decoder.info().sample_rate == 0)
			.then(|| open_companion_audio(audio_url, session, runtime))
			.flatten();
		play_decoded_with_audio(decoder, companion, session, request.output.as_deref(), ctx)
	});
	#[cfg(target_os = "macos")]
	let result = match result {
		Err(error) if fallback::eligible(error) && !session.cancelled.load(Ordering::Acquire) => {
			// Native codecs can fail on the first packet or later in the movie, not just
			// while opening it. Retry conversion once, after releasing the old decoder
			// and audio output, and resume from the last displayed position.
			let resume = if let Ok(mut update) = session.update.lock() {
				update.state = VideoState::Loading;
				update.position
			} else {
				0.
			};
			ctx.request_repaint();
			let (source, resolved_url) = source::source_resolved(
				request.url.clone(),
				request.size,
				session.cancelled.clone(),
				runtime.clone(),
				Some(session.startup.clone()),
			)?;
			let audio_url = resolved_url.as_ref().or(request.url.as_ref());
			let decoder = fallback::open(source, &session.cancelled, request.adapter, || {
				session
					.startup
					.expired()
					.then(|| session.startup.timeout_error())
			})?;
			let companion = (decoder.info().sample_rate == 0)
				.then(|| open_companion_audio(audio_url, session, runtime))
				.flatten();
			// A seek made during conversion takes precedence over automatic resumption.
			let _ = session.seek.compare_exchange(
				u64::MAX,
				(resume * 1000.) as u64,
				Ordering::AcqRel,
				Ordering::Acquire,
			);
			play_decoded_with_audio(decoder, companion, session, request.output.as_deref(), ctx)
		}
		result => result,
	};
	// Cancellation aborts in-flight source reads; that is a clean stop, not a decode failure.
	if session.cancelled.load(Ordering::Acquire) {
		return Ok(());
	}
	result
}

#[cfg_attr(not(test), allow(dead_code))]
fn play_decoded(
	decoder: impl Into<AttachmentDecoder>,
	session: &Session,
	selected_output: Option<&str>,
	ctx: &eframe::egui::Context,
) -> Result<(), &'static str> {
	play_decoded_with_audio(decoder, None, session, selected_output, ctx)
}

fn play_decoded_with_audio(
	decoder: impl Into<AttachmentDecoder>,
	mut companion_audio: Option<platform::video::ffmpeg::File>,
	session: &Session,
	selected_output: Option<&str>,
	ctx: &eframe::egui::Context,
) -> Result<(), &'static str> {
	let mut decoder = decoder.into();
	use platform::video::ffmpeg::Sample;
	use std::{
		collections::VecDeque,
		task::Poll::{Pending, Ready},
		time::{Duration, Instant},
	};
	let info = decoder.info();
	let sample_rate = if info.sample_rate > 0 {
		info.sample_rate
	} else {
		companion_audio
			.as_ref()
			.map_or(0, |audio| audio.info().sample_rate)
	};
	if let Ok(mut update) = session.update.lock() {
		update.has_audio = Some(sample_rate > 0);
	}
	let mut target = 0.;
	let mut seeking = false;
	'seek: loop {
		if session.cancelled.load(Ordering::Acquire) {
			return Ok(());
		}
		if seeking {
			decoder.seek(target)?;
			if let Some(audio) = &mut companion_audio {
				let audio_target = target.min((audio.info().duration - 0.001).max(0.0));
				if audio.seek(audio_target).is_err() {
					companion_audio = None;
				}
			}
		}
		let position = Arc::new(AtomicU64::new(0));
		let eof = Arc::new(AtomicBool::new(false));
		let failed = Arc::new(AtomicBool::new(false));
		let active_sample_rate = if info.sample_rate > 0 {
			info.sample_rate
		} else {
			companion_audio
				.as_ref()
				.map_or(0, |audio| audio.info().sample_rate)
		};
		let mut output = if active_sample_rate > 0 {
			let controls = output::Controls {
				cancelled: session.cancelled.clone(),
				paused: session.paused.clone(),
				seek: session.seek.clone(),
				volume: session.volume.clone(),
				position: position.clone(),
				eof: eof.clone(),
				failed: failed.clone(),
				revision: Arc::new(AtomicU64::new(0)),
			};
			#[cfg(test)]
			let synthetic = session.synthetic_output;
			#[cfg(not(test))]
			let synthetic = false;
			if synthetic {
				#[cfg(test)]
				{
					Some(output::synthetic(
						active_sample_rate,
						active_sample_rate as usize,
						controls,
					))
				}
				#[cfg(not(test))]
				{
					unreachable!()
				}
			} else {
				Some(output::open(
					active_sample_rate,
					selected_output,
					active_sample_rate as usize,
					controls,
				)?)
			}
		} else {
			None
		};

		let active_speed =
			f64::from(f32::from_bits(session.speed.load(Ordering::Acquire)).clamp(0.5, 2.0));
		let mut stretcher = (output.is_some() && (active_speed - 1.0).abs() > 0.01)
			.then(|| crate::audio::stretch::Stretch::new(active_speed, active_sample_rate, 0));
		let mut stretch_out: Vec<crate::audio::stretch::Frame> = Vec::new();
		let mut frames = VecDeque::new();
		let mut seek_preview = None;
		let mut pending_audio: Option<(Vec<[f32; 2]>, usize)> = None;
		let mut silence_audio = 0usize;
		let mut queued_audio = 0u64;
		let mut source_audio_frames = 0u64;
		let mut video_ended = false;
		let mut audio_ended = output.is_none();
		let mut preview_needed = true;
		let preview_started = Instant::now();
		let mut wall = target;
		let mut last_tick = Instant::now();
		let mut last_progress = Instant::now();
		let mut previous_position = target;
		loop {
			if session.cancelled.load(Ordering::Acquire) {
				return Ok(());
			}
			if decoder.take_restart() {
				// The shared decoder rewound both tracks after hardware rejected its
				// first picture. Retire queued audio before restarting the same seek.
				drop(output);
				seeking = true;
				continue 'seek;
			}
			let seek = session.seek.swap(u64::MAX, Ordering::AcqRel);
			if seek != u64::MAX {
				// Release the old device/ring before a potentially blocking native seek.
				drop(output);
				target = (seek as f64 / 1000.).min((info.duration - 0.001).max(0.));
				seeking = true;
				if let Ok(mut update) = session.update.lock() {
					update.frame = None;
					update.state = VideoState::Loading;
					update.position = target;
				}
				ctx.request_repaint();
				continue 'seek;
			}
			if failed.load(Ordering::Acquire) {
				return Err("video-error-audio-stopped");
			}
			let requested_speed =
				f64::from(f32::from_bits(session.speed.load(Ordering::Acquire)).clamp(0.5, 2.0));
			if (requested_speed - active_speed).abs() > 0.01 {
				let resume_at = if output.is_some() && !audio_ended {
					target
						+ position.load(Ordering::Acquire) as f64 * active_speed
							/ f64::from(active_sample_rate.max(1))
				} else {
					wall
				};
				drop(output);
				target = resume_at.min((info.duration - 0.001).max(0.));
				seeking = true;
				continue 'seek;
			}
			let now = Instant::now();
			let elapsed = now.duration_since(last_tick).as_secs_f64();
			last_tick = now;
			let paused = session.paused.load(Ordering::Acquire);
			if !paused && !preview_needed {
				wall += elapsed * active_speed;
			}
			let audio_position = target
				+ position.load(Ordering::Acquire) as f64 * active_speed
					/ f64::from(active_sample_rate.max(1));
			let audio_drained = audio_ended
				&& silence_audio == 0
				&& pending_audio.is_none()
				&& position.load(Ordering::Acquire) >= queued_audio;
			let current = if output.is_some() && !audio_drained {
				wall = audio_position;
				audio_position
			} else {
				wall
			};
			// A wall clock alone is not decoder progress. Silent video must have a
			// decoded picture queued before its presentation clock can extend the deadline.
			if current > previous_position
				&& ((output.is_some() && !audio_drained) || !frames.is_empty())
			{
				last_progress = now;
				session.startup.progressed();
				previous_position = current;
			}
			let mut frame = None;
			while frames
				.front()
				.is_some_and(|(pts, _)| *pts <= current + 0.01 || preview_needed)
			{
				let (_, picture) = frames.pop_front().expect("front exists");
				frame = Some(picture);
				preview_needed = false;
			}
			let finished = video_ended && audio_drained && frames.is_empty();
			if finished && preview_needed {
				return Err("video-error-no-pictures");
			}
			if finished && session.looping.load(Ordering::Acquire) && info.duration > 0.05 {
				drop(output);
				target = 0.0;
				seeking = true;
				continue 'seek;
			}
			let mut changed = false;
			if let Ok(mut update) = session.update.lock() {
				let state = if finished {
					VideoState::Ended
				} else if paused {
					VideoState::Paused
				} else if preview_needed
					|| now.duration_since(last_progress) > Duration::from_millis(250)
				{
					VideoState::Loading
				} else {
					VideoState::Playing
				};
				let display_position = if info.duration > 0.0 {
					current.min(info.duration)
				} else {
					current.max(0.0)
				};
				changed = update.state != state
					|| (update.position * 10.) as u64 != (display_position * 10.) as u64
					|| frame.is_some();
				update.state = state;
				update.position = display_position;
				update.duration = info.duration;
				update.has_audio = Some(active_sample_rate > 0);
				if frame.is_some() {
					session.startup.progressed();
					session.startup.first_picture.store(true, Ordering::Release);
					update.frame = frame;
				}
			}
			if changed {
				ctx.request_repaint();
			}
			if finished {
				return Ok(());
			}
			if paused && !preview_needed {
				session.startup.progressed();
				let mut guard = session.wake.0.lock().unwrap_or_else(|e| e.into_inner());
				while session.paused.load(Ordering::Acquire)
					&& !session.cancelled.load(Ordering::Acquire)
					&& session.seek.load(Ordering::Acquire) == u64::MAX
					&& !failed.load(Ordering::Acquire)
				{
					// Wait with a 1s fallback only to observe audio device failure; otherwise 0 Hz.
					let (next, _) = session
						.wake
						.1
						.wait_timeout(guard, Duration::from_secs(1))
						.unwrap_or_else(|e| e.into_inner());
					guard = next;
				}
				last_tick = Instant::now();
				last_progress = last_tick;
				session.startup.progressed();
				continue;
			}
			if session.startup.expired() {
				return Err(session.startup.timeout_error());
			}
			if (preview_needed
				&& session.startup.first_picture.load(Ordering::Acquire)
				&& now.duration_since(preview_started) > Duration::from_secs(15))
				|| (!preview_needed && now.duration_since(last_progress) > Duration::from_secs(15))
			{
				return Err(source::STALL_TIMEOUT);
			}
			if silence_audio > 0 {
				let output = output.as_mut().ok_or("Unexpected video audio track")?;
				while silence_audio > 0 && output.producer.push([0.; 2]).is_ok() {
					silence_audio -= 1;
					queued_audio += 1;
				}
			}
			if silence_audio == 0
				&& let Some((samples, offset)) = &mut pending_audio
			{
				let output = output.as_mut().ok_or("Unexpected video audio track")?;
				while *offset < samples.len() && output.producer.push(samples[*offset]).is_ok() {
					*offset += 1;
					queued_audio += 1;
				}
				if *offset == samples.len() {
					pending_audio = None;
				}
			}
			let mut decoded = false;
			// Request each track independently so short/missing audio cannot hold video EOF hostage.
			if !audio_ended && !paused && silence_audio == 0 && pending_audio.is_none() {
				let sample = if let Some(audio) = &mut companion_audio {
					match audio.poll_audio() {
						Ok(sample) => sample,
						Err(_) => {
							companion_audio = None;
							Ready(None)
						}
					}
				} else {
					decoder.poll_audio()?
				};
				decoded |= sample.is_ready();
				match sample {
					Ready(Some(Sample::Audio {
						pts,
						frames: samples,
					})) => {
						let packet_start =
							((pts - target) * f64::from(active_sample_rate)).round() as i64;
						let skip = (source_audio_frames as i64 - packet_start).max(0) as usize;
						if packet_start
							> source_audio_frames as i64 + active_sample_rate as i64 * 30
						{
							if companion_audio.is_some() {
								companion_audio = None;
								audio_ended = true;
								eof.store(true, Ordering::Release);
							} else {
								return Err("Unsupported video audio timing");
							}
						} else {
							let gap = (packet_start - source_audio_frames as i64).max(0) as usize;
							if gap > 0 {
								source_audio_frames += gap as u64;
								// Stream silence directly into the ring without allocating a gap buffer.
								silence_audio = if stretcher.is_some() {
									(gap as f64 / active_speed).round() as usize
								} else {
									gap
								};
							}
							let aligned = if gap > 0 {
								(!samples.is_empty()).then_some((samples, 0))
							} else if skip < samples.len() {
								Some((samples, skip))
							} else {
								None
							};
							if let Some((chunk, offset)) = aligned {
								source_audio_frames += (chunk.len() - offset) as u64;
								if let Some(stretch) = &mut stretcher {
									stretch_out.clear();
									for &frame in &chunk[offset..] {
										stretch.push(frame, &mut stretch_out);
									}
									if !stretch_out.is_empty() {
										let stretched: Vec<[f32; 2]> =
											stretch_out.iter().map(|(f, _)| *f).collect();
										pending_audio = Some((stretched, 0));
									}
								} else {
									pending_audio = Some((chunk, offset));
								}
							}
						}
					}
					Ready(None) => {
						if let Some(mut stretch) = stretcher.take() {
							stretch_out.clear();
							stretch.finish(&mut stretch_out);
							if !stretch_out.is_empty() {
								let tail: Vec<[f32; 2]> =
									stretch_out.iter().map(|(f, _)| *f).collect();
								pending_audio = Some((tail, 0));
							}
						}
						audio_ended = true;
						eof.store(true, Ordering::Release);
					}
					Pending => {}
					_ => return Err("Unexpected video audio track"),
				}
			}
			// Two byte-accounted pictures ahead, plus one bounded audio packet and one second of PCM.
			if !video_ended && frames.len() < 2 {
				let read_started = Instant::now();
				let sample = decoder.poll_video()?;
				decoded |= sample.is_ready();
				match sample {
					Ready(Some(Sample::Video { pts, picture })) => {
						if pts >= target - 0.01 {
							seek_preview = None;
							frames.push_back((pts, DisplayFrame::Native(picture)));
						} else {
							seek_preview = Some((target, DisplayFrame::Native(picture)));
						}
					}
					Ready(Some(Sample::Picture { pts, frame })) => {
						let frame = DisplayFrame::Picture(Arc::new(frame));
						if pts >= target - 0.01 {
							seek_preview = None;
							frames.push_back((pts, frame));
						} else {
							seek_preview = Some((target, frame));
						}
					}
					Ready(None) => {
						video_ended = true;
						if preview_needed && let Some(frame) = seek_preview.take() {
							frames.push_back(frame);
						}
					}
					Pending => {}
					_ => return Err("Unexpected video track"),
				}
				// Freeze the silent/finished-audio clock across a blocking buffer refill.
				if (output.is_none() || audio_drained)
					&& read_started.elapsed() > Duration::from_millis(100)
				{
					last_tick = Instant::now();
				}
			}
			if !decoded {
				std::thread::sleep(Duration::from_millis(5));
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::time::{Duration, Instant};

	#[test]
	fn cancelled_poster_jobs_hold_capacity_until_the_worker_retires_them() {
		let runtime = tokio::runtime::Builder::new_current_thread()
			.build()
			.unwrap();
		let ctx = eframe::egui::Context::default();
		let queue = Arc::new((Mutex::new(PosterQueue::default()), Condvar::new()));
		let mut video = Video::for_adapter(model::VideoAdapter::default());
		video.poster_worker = Some(PosterWorker {
			queue: queue.clone(),
			slots: Arc::new(tokio::sync::Semaphore::new(POSTER_JOBS_MAX)),
		});
		let mut player = VideoUi::default();
		let attachment = |id| model::Attachment {
			id: model::Id(id),
			filename: "fixture.mov".into(),
			description: None,
			content_type: Some("video/quicktime".into()),
			size: 1024,
			media: Default::default(),
			spoiler: false,
			duration_ms: None,
			waveform: vec![],
		};
		for id in 1..=POSTER_JOBS_MAX as u64 {
			video.poster(attachment(id), &mut player, runtime.handle(), &ctx, true);
		}
		for _ in 0..100 {
			video.cancel_posters();
			video.poster(attachment(100), &mut player, runtime.handle(), &ctx, true);
			assert!(video.poster_pending.is_empty());
		}
		let retired: Vec<_> = std::mem::take(&mut queue.0.lock().unwrap().stack);
		assert_eq!(retired.len(), POSTER_JOBS_MAX);
		assert!(
			retired
				.iter()
				.all(|job| job.cancelled.load(Ordering::Acquire))
		);
		drop(retired);
		video.poster(attachment(100), &mut player, runtime.handle(), &ctx, true);
		let current = queue.0.lock().unwrap().stack.pop().unwrap();
		assert_eq!(current.id, model::Id(100));
		assert!(!current.cancelled.load(Ordering::Acquire));
		drop(video);
		assert!(current.cancelled.load(Ordering::Acquire));
	}

	#[test]
	fn provider_clipping_rounds_inward_at_fractional_display_scales() {
		let full = eframe::egui::Rect::from_min_size(
			eframe::egui::pos2(-2.25, 10.25),
			eframe::egui::vec2(640.0, 360.0),
		);
		let clip = eframe::egui::Rect::from_min_size(
			eframe::egui::pos2(0.0, 80.1),
			eframe::egui::vec2(600.4, 240.3),
		);
		for scale in [1.0, 1.25, 1.5, 2.0] {
			let (page, visible) = provider_geometry(full, clip, scale).unwrap();
			assert_eq!(page.width, (full.width() * scale).round() as u32);
			assert!(visible.y as f32 >= clip.top() * scale);
			assert!(
				(visible.y + i32::try_from(visible.height).unwrap()) as f32
					<= clip.bottom() * scale
			);
		}
		assert!(provider_geometry(full, clip, 0.0).is_none());
	}

	#[test]
	fn exact_social_post_is_kept_after_two_media_candidates() {
		let proxy = "https://media.discordapp.net/external/hash/video.mp4";
		for (direct, post) in [
			(
				"https://scontent.cdninstagram.com/video.mp4",
				"https://www.instagram.com/reel/Fixture/",
			),
			(
				"https://v.redd.it/fixture/DASH_720.mp4",
				"https://www.reddit.com/comments/fixture/",
			),
		] {
			let media = model::EmbedMedia {
				url: Some(direct.into()),
				proxy_url: Some(proxy.into()),
				..Default::default()
			};
			let (first, [second, third]) =
				embed_sources(&media, Some(url::Url::parse(post).unwrap())).unwrap();
			assert_eq!(first.as_str(), proxy);
			assert_eq!(second.unwrap().as_str(), direct);
			assert_eq!(third.unwrap().as_str(), post);
			let unrelated = url::Url::parse("https://example.org/reel/Fixture/").unwrap();
			assert!(embed_sources(&media, Some(unrelated)).unwrap().1[1].is_none());
		}
	}

	#[test]
	fn failed_proxy_and_expired_original_try_one_final_candidate() {
		use std::{
			io::{Read, Write},
			net::TcpListener,
		};
		let listener = TcpListener::bind("127.0.0.1:0").unwrap();
		listener.set_nonblocking(true).unwrap();
		let base = format!("http://{}", listener.local_addr().unwrap());
		let stop = Arc::new(AtomicBool::new(false));
		let stopped = stop.clone();
		let server = std::thread::spawn(move || {
			let deadline = Instant::now() + Duration::from_secs(15);
			let mut count = 0;
			while !stopped.load(Ordering::Acquire) && Instant::now() < deadline {
				let (mut socket, _) = match listener.accept() {
					Ok(s) => s,
					Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
						std::thread::sleep(Duration::from_millis(5));
						continue;
					}
					Err(e) => panic!("{e}"),
				};
				socket.set_nonblocking(false).unwrap();
				socket
					.set_read_timeout(Some(Duration::from_secs(5)))
					.unwrap();
				let mut headers = Vec::new();
				while !headers.ends_with(b"\r\n\r\n") {
					assert!(headers.len() < 8192);
					let mut b = [0];
					socket.read_exact(&mut b).unwrap();
					headers.push(b[0]);
				}
				let wire = String::from_utf8(headers).unwrap();
				let headers = wire.to_ascii_lowercase();
				assert!(!headers.contains("authorization:") && !headers.contains("cookie:"));
				assert!(headers.contains("user-agent: serein/"));
				count += 1;
				if headers.starts_with("get /proxy ") || headers.starts_with("get /expired.mov ") {
					write!(
						socket,
						"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
					)
					.unwrap();
					continue;
				}
				assert!(wire.starts_with("GET /original.mov?sig=synthetic%2Fvalue "));
				let range = headers
					.lines()
					.find_map(|l| l.strip_prefix("range: bytes="))
					.unwrap();
				let (start, end) = range.split_once('-').unwrap();
				let movie = include_bytes!("../tests/fixtures/video.mov");
				let start: usize = start.parse().unwrap();
				let end: usize = end.parse::<usize>().unwrap().min(movie.len() - 1);
				write!(socket,"HTTP/1.1 206 Partial Content\r\nContent-Type: video/quicktime\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",movie.len(),end-start+1).unwrap();
				socket.write_all(&movie[start..=end]).unwrap();
			}
			count
		});
		let runtime = tokio::runtime::Runtime::new().unwrap();
		let mut session = Session::new(0.0);
		session.synthetic_output = true;
		let session = Arc::new(session);
		let request = Request {
			output: None,
			session: session.clone(),
			url: Some(url::Url::parse(&format!("{base}/proxy")).unwrap()),
			fallbacks: [
				Some(url::Url::parse(&format!("{base}/expired.mov")).unwrap()),
				Some(
					url::Url::parse(&format!("{base}/original.mov?sig=synthetic%2Fvalue")).unwrap(),
				),
			],
			size: 0,
			adapter: None,
		};
		let result = play(
			&request,
			runtime.handle(),
			&eframe::egui::Context::default(),
		);
		stop.store(true, Ordering::Release);
		assert_eq!(
			server.join().unwrap(),
			3,
			"one failed proxy, one expired original and one cached probe range"
		);
		assert_eq!(result, Ok(()));
		assert_eq!(session.update.lock().unwrap().state, VideoState::Ended);
	}

	#[test]
	fn compressed_packet_queue_exhaustion_is_explicit_and_seek_retires_it() {
		// Synthetic 32x16 black H.264 at 240fps + silent AAC, generated with FFmpeg:
		// -f lavfi -i color=c=black:s=32x16:r=240 -f lavfi -i anullsrc=r=48000:cl=mono
		// -t 3 -c:v libx264 -preset ultrafast -crf 40 -c:a aac -b:a 16k -movflags +faststart
		let bytes = test_support::reorder_video_fixture(
			include_bytes!("../../../crates/test-support/fixtures/queued-video.mov"),
			Some(true),
		);
		let mut decoder =
			AttachmentDecoder::open(Box::new(std::io::Cursor::new(bytes)), None).unwrap();
		let mut error = None;
		for _ in 0..128 {
			if let Err(failure) = decoder.poll_audio() {
				error = Some(failure);
				break;
			}
		}
		assert_eq!(
			error,
			Some("Video buffering exceeds the playback memory limit")
		);
		decoder.seek(0.0).unwrap();
		assert!(matches!(
			decoder.poll_video(),
			Ok(std::task::Poll::Ready(Some(_)))
		));
	}
	#[test]
	fn oversized_compressed_sample_reports_the_byte_budget() {
		// Expand one synthetic MOV sample without changing its coded dimensions.
		fn word(bytes: &[u8], at: usize) -> usize {
			u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
		}
		fn tables(
			bytes: &[u8],
			start: usize,
			end: usize,
			offsets: &mut Vec<usize>,
			sample: &mut Option<usize>,
		) {
			let mut at = start;
			while at < end {
				let size = word(bytes, at);
				assert!(size >= 8 && at + size <= end);
				match &bytes[at + 4..at + 8] {
					b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => {
						tables(bytes, at + 8, at + size, offsets, sample)
					}
					b"stco" => offsets.extend((0..word(bytes, at + 12)).map(|i| at + 16 + i * 4)),
					b"stsz" if sample.is_none() => {
						assert_eq!(word(bytes, at + 12), 0);
						*sample = Some(at + 20);
					}
					_ => {}
				}
				at += size;
			}
		}
		let mut bytes =
			include_bytes!("../../../crates/test-support/fixtures/queued-video.mov").to_vec();
		let (mut offsets, mut sample) = (Vec::new(), None);
		tables(&bytes, 0, bytes.len(), &mut offsets, &mut sample);
		let sample = sample.unwrap();
		let size = word(&bytes, sample);
		let insertion = word(&bytes, offsets[0]) + size;
		let padding = 8 * 1024 * 1024;
		for offset in offsets {
			let value = word(&bytes, offset);
			if value >= insertion {
				bytes[offset..offset + 4]
					.copy_from_slice(&((value + padding) as u32).to_be_bytes());
			}
		}
		bytes[sample..sample + 4].copy_from_slice(&((size + padding) as u32).to_be_bytes());
		let mut mdat = 0;
		while &bytes[mdat + 4..mdat + 8] != b"mdat" {
			mdat += word(&bytes, mdat);
		}
		let size = word(&bytes, mdat) + padding;
		bytes[mdat..mdat + 4].copy_from_slice(&(size as u32).to_be_bytes());
		bytes.splice(insertion..insertion, std::iter::repeat_n(0, padding));
		let mut decoder =
			AttachmentDecoder::open(Box::new(std::io::Cursor::new(bytes)), None).unwrap();
		let mut error = None;
		for _ in 0..32 {
			if let Err(failure) = decoder.poll_audio() {
				error = Some(failure);
				break;
			}
		}
		assert_eq!(
			error,
			Some("Video buffering exceeds the playback memory limit")
		);
	}

	#[test]
	fn ffmpeg_packet_layouts_deliver_pictures_audio_and_eof() {
		for order in [None, Some(true), Some(false)] {
			let bytes = test_support::video_fixture(order);
			let mut session = Session::new(0.0);
			session.synthetic_output = true;
			let session = Arc::new(session);
			let playing = session.clone();
			let worker = std::thread::spawn(move || {
				let decoder = AttachmentDecoder::open(Box::new(std::io::Cursor::new(bytes)), None)?;
				play_decoded(decoder, &playing, None, &eframe::egui::Context::default())
			});
			let started = Instant::now();
			let mut progressed = started;
			let mut saw_picture = false;
			let mut maximum = 0.0_f64;
			while !worker.is_finished()
				&& started.elapsed() < Duration::from_secs(40)
				&& (!saw_picture || progressed.elapsed() < Duration::from_secs(5))
			{
				let mut update = session.update.lock().unwrap();
				let picture = update.frame.take().is_some();
				if (picture && !saw_picture) || update.position > maximum {
					progressed = Instant::now();
				}
				saw_picture |= picture;
				maximum = maximum.max(update.position);
				drop(update);
				std::thread::sleep(Duration::from_millis(10));
			}
			if !worker.is_finished() {
				session.cancelled.store(true, Ordering::Release);
				let _ = worker.join();
				panic!("packet layout {order:?} stalled at {maximum}");
			}
			assert_eq!(worker.join().unwrap(), Ok(()));
			let update = session.update.lock().unwrap();
			assert!(
				saw_picture && maximum > 2.8,
				"{order:?}: no presentation progress"
			);
			assert_eq!(update.state, VideoState::Ended);
		}
	}
	#[test]
	fn ffmpeg_synthetic_output_preserves_pause_seek_and_cancellation() {
		let mut session = Session::new(0.0);
		session.synthetic_output = true;
		let session = Arc::new(session);
		let playing = session.clone();
		let worker = std::thread::spawn(move || {
			let decoder = AttachmentDecoder::open(
				Box::new(std::io::Cursor::new(test_support::video_fixture(Some(
					true,
				)))),
				None,
			)?;
			play_decoded(decoder, &playing, None, &eframe::egui::Context::default())
		});
		let wait = |predicate: &dyn Fn(&Update) -> bool| {
			let deadline = Instant::now() + Duration::from_secs(5);
			loop {
				if predicate(&session.update.lock().unwrap()) {
					break;
				}
				assert!(Instant::now() < deadline, "playback condition timed out");
				std::thread::sleep(Duration::from_millis(10));
			}
		};
		wait(&|s| s.position > 0.2 && s.frame.is_some());
		session.paused.store(true, Ordering::Release);
		wait(&|s| s.state == VideoState::Paused);
		let before = session.update.lock().unwrap().position;
		std::thread::sleep(Duration::from_millis(80));
		assert!((session.update.lock().unwrap().position - before).abs() < 0.03);
		session.seek.store(1500, Ordering::Release);
		wait(&|s| s.position >= 1.5 && s.frame.is_some());
		session.paused.store(false, Ordering::Release);
		wait(&|s| s.position > 1.7);
		session.cancelled.store(true, Ordering::Release);
		assert_eq!(worker.join().unwrap(), Ok(()));
	}
	/// Synthetic local clip only; zero-volume output, no account or microphone access.
	#[test]
	#[ignore = "SEREIN_VIDEO_SAMPLE supplies an offline clip; opens muted local output"]
	fn local_video_keeps_up_with_realtime() {
		let path = std::env::var("SEREIN_VIDEO_SAMPLE").expect("SEREIN_VIDEO_SAMPLE path");
		assert!(std::fs::metadata(&path).unwrap().len() <= 100 * 1024 * 1024);
		let bytes = std::fs::read(path).unwrap();
		let session = Arc::new(Session::new(0.));
		let worker_session = session.clone();
		let started = Instant::now();
		let thread = std::thread::spawn(move || {
			let decoder = platform::video::Decoder::open(Box::new(std::io::Cursor::new(bytes)))?;
			play_decoded(
				decoder,
				&worker_session,
				None,
				&eframe::egui::Context::default(),
			)
		});
		while !thread.is_finished() {
			let update = session.update.lock().unwrap();
			let deadline = update.duration + 5.;
			drop(update);
			if started.elapsed().as_secs_f64() > deadline {
				session.cancelled.store(true, Ordering::Release);
				let _ = thread.join();
				panic!("playback could not keep up with realtime");
			}
			std::thread::sleep(Duration::from_millis(20));
		}
		assert_eq!(thread.join().unwrap(), Ok(()));
		let update = session.update.lock().unwrap();
		assert_eq!(update.state, VideoState::Ended);
		assert!(update.position >= update.duration - 0.1);
		eprintln!(
			"{:.3}s clip played in {:.3}s",
			update.duration,
			started.elapsed().as_secs_f64()
		);
	}

	#[cfg(feature = "demo")]
	#[test]
	#[ignore = "opens the local audio output device at zero volume; explicit offline playback check"]
	fn inline_video_plays_pauses_seeks_and_cancels() {
		let runtime = tokio::runtime::Runtime::new().unwrap();
		let session = Arc::new(Session::new(0.));
		let request = Request {
			output: None,
			session: session.clone(),
			url: None,
			fallbacks: [None, None],
			size: 120000,
			adapter: None,
		};
		let handle = runtime.handle().clone();
		let thread =
			std::thread::spawn(move || play(&request, &handle, &eframe::egui::Context::default()));
		let wait = |predicate: &dyn Fn(&Update) -> bool| {
			let start = Instant::now();
			loop {
				let update = session.update.lock().unwrap();
				assert!(
					!matches!(update.state, VideoState::Failed(_)),
					"{:?}",
					update.state
				);
				if predicate(&update) {
					break;
				}
				drop(update);
				assert!(
					start.elapsed() < Duration::from_secs(8),
					"playback timed out"
				);
				std::thread::sleep(Duration::from_millis(20));
			}
		};
		wait(&|s| s.position > 0.2 && s.frame.is_some());
		session.paused.store(true, Ordering::Release);
		wait(&|s| s.state == VideoState::Paused);
		let before = session.update.lock().unwrap().position;
		std::thread::sleep(Duration::from_millis(100));
		assert!((session.update.lock().unwrap().position - before).abs() < 0.03);
		session.seek.store(2990, Ordering::Release);
		wait(&|s| s.position >= 2.98 && s.frame.is_some());
		session.seek.store(1500, Ordering::Release);
		wait(&|s| (1.49..1.6).contains(&s.position) && s.frame.is_some());
		session.paused.store(false, Ordering::Release);
		wait(&|s| s.position > 1.7);
		session.cancelled.store(true, Ordering::Release);
		let result = thread.join().unwrap();
		assert!(result.is_ok(), "{result:?}");
		for bytes in [
			include_bytes!("../tests/fixtures/video-silent.mov").as_slice(),
			include_bytes!("../tests/fixtures/video-short-audio.mov").as_slice(),
		] {
			let session = Arc::new(Session::new(0.));
			let worker_session = session.clone();
			let thread = std::thread::spawn(move || {
				let decoder =
					platform::video::Decoder::open(Box::new(std::io::Cursor::new(bytes))).unwrap();
				play_decoded(
					decoder,
					&worker_session,
					None,
					&eframe::egui::Context::default(),
				)
			});
			let start = Instant::now();
			while !thread.is_finished() {
				assert!(
					start.elapsed() < Duration::from_secs(8),
					"video tail stalled"
				);
				std::thread::sleep(Duration::from_millis(20));
			}
			assert!(thread.join().unwrap().is_ok());
			assert_eq!(session.update.lock().unwrap().state, VideoState::Ended);
			assert!(session.update.lock().unwrap().position > 2.8);
		}
	}

	#[test]
	fn provider_occlusion_hides_under_overlapping_popouts_and_standalone_keeps_33ms_pump() {
		let ctx = eframe::egui::Context::default();
		let clip = eframe::egui::Rect::from_min_size(
			eframe::egui::pos2(100.0, 100.0),
			eframe::egui::vec2(400.0, 225.0),
		);
		let mut occluded_overlapping = false;
		let mut occluded_disjoint = false;
		let mut occluded_middle_inline = false;
		let mut occluded_middle_expanded = false;
		let mut occluded_resize = false;
		ctx.run_ui(
			eframe::egui::RawInput {
				screen_rect: Some(eframe::egui::Rect::from_min_size(
					eframe::egui::Pos2::ZERO,
					eframe::egui::vec2(1200.0, 800.0),
				)),
				..Default::default()
			},
			|_| {
				eframe::egui::Area::new(eframe::egui::Id::unique("user-profile-popout"))
					.order(eframe::egui::Order::Foreground)
					.fixed_pos(eframe::egui::pos2(200.0, 150.0))
					.show(&ctx, |ui| {
						ui.allocate_exact_size(
							eframe::egui::vec2(260.0, 300.0),
							eframe::egui::Sense::hover(),
						);
					});
				occluded_overlapping = provider_occluded(&ctx, Some(clip), false);
				let disjoint = eframe::egui::Rect::from_min_size(
					eframe::egui::pos2(800.0, 500.0),
					eframe::egui::vec2(200.0, 150.0),
				);
				occluded_disjoint = provider_occluded(&ctx, Some(disjoint), false);
			},
		)
		.drop_without_applying_deltas();
		assert!(occluded_overlapping);
		assert!(!occluded_disjoint);

		let ctx2 = eframe::egui::Context::default();
		ctx2.run_ui(
			eframe::egui::RawInput {
				screen_rect: Some(eframe::egui::Rect::from_min_size(
					eframe::egui::Pos2::ZERO,
					eframe::egui::vec2(1200.0, 800.0),
				)),
				..Default::default()
			},
			|_| {
				eframe::egui::Area::new(eframe::egui::Id::unique("floating-window"))
					.order(eframe::egui::Order::Middle)
					.fixed_pos(eframe::egui::pos2(120.0, 120.0))
					.show(&ctx2, |ui| {
						ui.allocate_exact_size(
							eframe::egui::vec2(200.0, 150.0),
							eframe::egui::Sense::hover(),
						);
					});
				eframe::egui::Area::new(eframe::egui::Id::unique(("window-resize", 0usize)))
					.order(eframe::egui::Order::Foreground)
					.fixed_pos(eframe::egui::pos2(0.0, 0.0))
					.show(&ctx2, |ui| {
						ui.allocate_exact_size(
							eframe::egui::vec2(1200.0, 8.0),
							eframe::egui::Sense::hover(),
						);
					});
				occluded_middle_inline = provider_occluded(&ctx2, Some(clip), false);
				occluded_middle_expanded = provider_occluded(&ctx2, Some(clip), true);
				let top_edge = eframe::egui::Rect::from_min_size(
					eframe::egui::pos2(600.0, 0.0),
					eframe::egui::vec2(200.0, 100.0),
				);
				occluded_resize = provider_occluded(&ctx2, Some(top_edge), false);
			},
		)
		.drop_without_applying_deltas();
		assert!(occluded_middle_inline);
		assert!(!occluded_middle_expanded);
		assert!(!occluded_resize);

		assert_eq!(
			provider_repaint_interval(true, VideoState::Playing, false),
			Duration::from_millis(33)
		);
		assert_eq!(
			provider_repaint_interval(true, VideoState::Loading, false),
			Duration::from_millis(33)
		);
		assert_eq!(
			provider_repaint_interval(true, VideoState::Paused, true),
			Duration::from_millis(250)
		);
	}
}

enum DisplayFrame {
	Native(platform::video::Picture),
	Picture(Arc<platform::video::ffmpeg::Frame>),
}

pub(super) fn media_view(
	frame: Arc<platform::video::ffmpeg::Frame>,
	previous: Option<&ui::MediaView>,
) -> ui::MediaView {
	let picture = frame.picture();
	let (width, height) = if matches!(picture.rotation, 90 | 270) {
		(picture.height, picture.width)
	} else {
		(picture.width, picture.height)
	};
	let gpu = previous
		.and_then(|view| {
			view.resource
				.clone()
				.downcast::<Mutex<Option<MediaGpu>>>()
				.ok()
		})
		.unwrap_or_else(|| Arc::new(Mutex::new(None)));
	let resource = gpu.clone();
	let failure = previous
		.map(|view| view.failure.clone())
		.unwrap_or_default();
	let renderer = MediaPaint {
		frame,
		gpu,
		failure: failure.clone(),
	};
	ui::MediaView {
		size: eframe::egui::vec2(width as f32, height as f32),
		resource,
		failure,
		callback: Arc::new(move |rect| {
			eframe::egui_wgpu::Callback::new_paint_callback(rect, renderer.clone())
		}),
	}
}
#[derive(Clone)]
struct MediaPaint {
	frame: Arc<platform::video::ffmpeg::Frame>,
	gpu: Arc<Mutex<Option<MediaGpu>>>,
	failure: Arc<Mutex<Option<&'static str>>>,
}
struct MediaGpu {
	device: eframe::wgpu::Device,
	output: eframe::wgpu::TextureFormat,
	samples: u32,
	depth_format: Option<eframe::wgpu::TextureFormat>,
	pipeline: eframe::wgpu::RenderPipeline,
	group: eframe::wgpu::BindGroup,
	uniform: eframe::wgpu::Buffer,
	last_color: Option<[u32; 12]>,
	luma: eframe::wgpu::Texture,
	chroma: eframe::wgpu::Texture,
	uploaded: std::sync::Weak<platform::video::ffmpeg::Frame>,
	shape: (u32, u32, u32),
	_memory: platform::video::ffmpeg::MemoryLease,
}
// Arc wraps the per-view bounded resources; closing the view releases both its
// picture and GPU handles. Resources are recreated when the render device changes.
impl eframe::egui_wgpu::CallbackTrait for MediaPaint {
	fn prepare(
		&self,
		device: &eframe::wgpu::Device,
		queue: &eframe::wgpu::Queue,
		_: &eframe::egui_wgpu::ScreenDescriptor,
		_: &mut eframe::wgpu::CommandEncoder,
		resources: &mut eframe::egui_wgpu::CallbackResources,
	) -> Vec<eframe::wgpu::CommandBuffer> {
		let output = resources
			.get::<eframe::egui_wgpu::MediaOutput>()
			.copied()
			.unwrap_or_else(|| {
				eframe::egui_wgpu::MediaOutput::sdr(eframe::wgpu::TextureFormat::Bgra8Unorm)
			});
		let Ok(mut slot) = self.gpu.lock() else {
			return Vec::new();
		};
		if slot.as_ref().is_none_or(|gpu| {
			gpu.device != *device
				|| gpu.output != output.format
				|| gpu.samples != output.samples
				|| gpu.depth_format != output.depth_format
				|| gpu.shape
					!= (
						self.frame.picture().width,
						self.frame.picture().height,
						self.frame.picture().format,
					)
		}) {
			match MediaGpu::new(device, &self.frame, output) {
				Ok(gpu) => {
					*slot = Some(gpu);
					if let Ok(mut failure) = self.failure.lock() {
						*failure = None;
					}
				}
				Err(error) => {
					*slot = None;
					if let Ok(mut failure) = self.failure.lock() {
						*failure = Some(error);
					}
				}
			}
		}
		if let Some(gpu) = slot.as_mut() {
			gpu.upload(queue, &self.frame);
			gpu.color(queue, self.frame.picture(), output);
		}
		Vec::new()
	}
	fn paint(
		&self,
		_: eframe::egui::PaintCallbackInfo,
		pass: &mut eframe::wgpu::RenderPass<'static>,
		_: &eframe::egui_wgpu::CallbackResources,
	) {
		if let Ok(slot) = self.gpu.lock()
			&& let Some(gpu) = slot.as_ref()
		{
			pass.set_pipeline(&gpu.pipeline);
			pass.set_bind_group(0, &gpu.group, &[]);
			pass.draw(0..3, 0..1);
		}
	}
}
impl MediaGpu {
	fn new(
		device: &eframe::wgpu::Device,
		frame: &platform::video::ffmpeg::Frame,
		presentation: eframe::egui_wgpu::MediaOutput,
	) -> Result<Self, &'static str> {
		use eframe::wgpu as w;
		let p = frame.picture();
		let output = presentation.format;
		let limit = device.limits().max_texture_dimension_2d;
		if p.width > limit || p.height > limit {
			return Err("This GPU cannot display this video resolution");
		}
		let mut memory = platform::video::ffmpeg::MemoryLease::default();
		memory.resize(p.bytes)?;
		let texture = |width, height, format| {
			device.create_texture(&w::TextureDescriptor {
				label: Some("media plane"),
				size: w::Extent3d {
					width,
					height,
					depth_or_array_layers: 1,
				},
				mip_level_count: 1,
				sample_count: 1,
				dimension: w::TextureDimension::D2,
				format,
				usage: w::TextureUsages::TEXTURE_BINDING | w::TextureUsages::COPY_DST,
				view_formats: &[],
			})
		};
		let luma = texture(
			p.width,
			p.height,
			if p.hdr() {
				w::TextureFormat::R16Uint
			} else {
				w::TextureFormat::Rgba8Uint
			},
		);
		let chroma = texture(
			if p.hdr() { p.width.div_ceil(2) } else { 1 },
			if p.hdr() { p.height.div_ceil(2) } else { 1 },
			w::TextureFormat::Rg16Uint,
		);
		let entries: Vec<_> = (0..2)
			.map(|binding| w::BindGroupLayoutEntry {
				binding,
				visibility: w::ShaderStages::FRAGMENT,
				ty: w::BindingType::Texture {
					sample_type: w::TextureSampleType::Uint,
					view_dimension: w::TextureViewDimension::D2,
					multisampled: false,
				},
				count: None,
			})
			.chain(std::iter::once(w::BindGroupLayoutEntry {
				binding: 2,
				visibility: w::ShaderStages::FRAGMENT,
				ty: w::BindingType::Buffer {
					ty: w::BufferBindingType::Uniform,
					has_dynamic_offset: false,
					min_binding_size: std::num::NonZeroU64::new(48),
				},
				count: None,
			}))
			.collect();
		let layout = device.create_bind_group_layout(&w::BindGroupLayoutDescriptor {
			label: Some("media layout"),
			entries: &entries,
		});
		let uniform = device.create_buffer(&w::BufferDescriptor {
			label: Some("media color"),
			size: 48,
			usage: w::BufferUsages::UNIFORM | w::BufferUsages::COPY_DST,
			mapped_at_creation: false,
		});
		let group = device.create_bind_group(&w::BindGroupDescriptor {
			label: Some("media planes"),
			layout: &layout,
			entries: &[
				w::BindGroupEntry {
					binding: 0,
					resource: w::BindingResource::TextureView(
						&luma.create_view(&Default::default()),
					),
				},
				w::BindGroupEntry {
					binding: 1,
					resource: w::BindingResource::TextureView(
						&chroma.create_view(&Default::default()),
					),
				},
				w::BindGroupEntry {
					binding: 2,
					resource: uniform.as_entire_binding(),
				},
			],
		});
		let shader = device.create_shader_module(w::ShaderModuleDescriptor {
			label: Some("HDR video color"),
			source: w::ShaderSource::Wgsl(include_str!("video/media.wgsl").into()),
		});
		let pipeline_layout = device.create_pipeline_layout(&w::PipelineLayoutDescriptor {
			label: Some("media pipeline layout"),
			bind_group_layouts: &[Some(&layout)],
			immediate_size: 0,
		});
		let pipeline = device.create_render_pipeline(&w::RenderPipelineDescriptor {
			label: Some("HDR video"),
			layout: Some(&pipeline_layout),
			vertex: w::VertexState {
				module: &shader,
				entry_point: Some("vertex"),
				buffers: &[],
				compilation_options: Default::default(),
			},
			fragment: Some(w::FragmentState {
				module: &shader,
				entry_point: Some("fragment"),
				targets: &[Some(w::ColorTargetState {
					format: output,
					blend: None,
					write_mask: w::ColorWrites::ALL,
				})],
				compilation_options: Default::default(),
			}),
			primitive: Default::default(),
			depth_stencil: presentation
				.depth_format
				.map(|format| w::DepthStencilState {
					format,
					depth_write_enabled: Some(false),
					depth_compare: Some(w::CompareFunction::Always),
					stencil: Default::default(),
					bias: Default::default(),
				}),
			multisample: w::MultisampleState {
				count: presentation.samples,
				..Default::default()
			},
			multiview_mask: None,
			cache: None,
		});
		Ok(Self {
			device: device.clone(),
			output,
			samples: presentation.samples,
			depth_format: presentation.depth_format,
			pipeline,
			group,
			uniform,
			last_color: None,
			luma,
			chroma,
			shape: (p.width, p.height, p.format),
			uploaded: std::sync::Weak::new(),
			_memory: memory,
		})
	}
	fn color(
		&mut self,
		queue: &eframe::wgpu::Queue,
		p: platform::video::ffmpeg::Picture,
		output: eframe::egui_wgpu::MediaOutput,
	) {
		let words = [
			(if output.format == eframe::wgpu::TextureFormat::Rgba16Float {
				output.linear_unit_nits
			} else {
				203.0
			})
			.to_bits(),
			p.peak_nits.to_bits(),
			output.headroom.to_bits(),
			if output.format == eframe::wgpu::TextureFormat::Rgba16Float {
				1
			} else if output.format.is_srgb() {
				2
			} else {
				0
			},
			p.transfer,
			p.primaries,
			p.matrix,
			p.full_range | (p.chroma_location << 8),
			output.ui_white_scale.to_bits(),
			p.height,
			p.rotation,
			p.format,
		];
		if self.last_color == Some(words) {
			return;
		}
		let mut bytes = [0u8; 48];
		for (slot, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
			*slot = word.to_le_bytes();
		}
		queue.write_buffer(&self.uniform, 0, &bytes);
		self.last_color = Some(words);
	}
	fn upload(&mut self, queue: &eframe::wgpu::Queue, frame: &Arc<platform::video::ffmpeg::Frame>) {
		if std::sync::Weak::ptr_eq(&self.uploaded, &Arc::downgrade(frame)) {
			return;
		}
		use eframe::wgpu as w;
		let (y, stride, uv) = frame.planes();
		let write = |texture: &w::Texture, bytes: &[u8], stride: usize| {
			queue.write_texture(
				w::TexelCopyTextureInfo {
					texture,
					mip_level: 0,
					origin: w::Origin3d::ZERO,
					aspect: w::TextureAspect::All,
				},
				bytes,
				w::TexelCopyBufferLayout {
					offset: 0,
					bytes_per_row: Some(stride as u32),
					rows_per_image: Some(texture.height()),
				},
				texture.size(),
			);
		};
		write(&self.luma, y, stride);
		if let Some((bytes, stride)) = uv {
			write(&self.chroma, bytes, stride);
		}
		self.uploaded = Arc::downgrade(frame);
	}
}

#[cfg(test)]
mod render_tests {
	use super::*;
	use eframe::{egui_wgpu::MediaOutput, wgpu as w};
	use platform::video::ffmpeg::{Frame, Picture, hlg_nits, pq_nits, sdr_rgb};

	fn render(
		device: &w::Device,
		queue: &w::Queue,
		frame: Arc<Frame>,
		output: MediaOutput,
		width: u32,
		height: u32,
	) -> Vec<u8> {
		let mut gpu = MediaGpu::new(device, &frame, output).unwrap();
		gpu.upload(queue, &frame);
		gpu.color(queue, frame.picture(), output);
		let bpp = if output.format == w::TextureFormat::Rgba16Float {
			8
		} else {
			4
		};
		let stride = (width * bpp).next_multiple_of(256);
		let target = device.create_texture(&w::TextureDescriptor {
			label: Some("offline media target"),
			size: w::Extent3d {
				width,
				height,
				depth_or_array_layers: 1,
			},
			mip_level_count: 1,
			sample_count: 1,
			dimension: w::TextureDimension::D2,
			format: output.format,
			usage: w::TextureUsages::RENDER_ATTACHMENT | w::TextureUsages::COPY_SRC,
			view_formats: &[],
		});
		let buffer = device.create_buffer(&w::BufferDescriptor {
			label: Some("offline media readback"),
			size: u64::from(stride * height),
			usage: w::BufferUsages::COPY_DST | w::BufferUsages::MAP_READ,
			mapped_at_creation: false,
		});
		let view = target.create_view(&Default::default());
		let mut encoder = device.create_command_encoder(&Default::default());
		{
			let mut pass = encoder.begin_render_pass(&w::RenderPassDescriptor {
				label: Some("offline media"),
				color_attachments: &[Some(w::RenderPassColorAttachment {
					view: &view,
					depth_slice: None,
					resolve_target: None,
					ops: w::Operations {
						load: w::LoadOp::Clear(w::Color::BLACK),
						store: w::StoreOp::Store,
					},
				})],
				depth_stencil_attachment: None,
				timestamp_writes: None,
				occlusion_query_set: None,
				multiview_mask: None,
			});
			pass.set_pipeline(&gpu.pipeline);
			pass.set_bind_group(0, &gpu.group, &[]);
			pass.draw(0..3, 0..1);
		}
		encoder.copy_texture_to_buffer(
			w::TexelCopyTextureInfo {
				texture: &target,
				mip_level: 0,
				origin: w::Origin3d::ZERO,
				aspect: w::TextureAspect::All,
			},
			w::TexelCopyBufferInfo {
				buffer: &buffer,
				layout: w::TexelCopyBufferLayout {
					offset: 0,
					bytes_per_row: Some(stride),
					rows_per_image: Some(height),
				},
			},
			target.size(),
		);
		queue.submit([encoder.finish()]);
		let (send, receive) = std::sync::mpsc::sync_channel(1);
		buffer.slice(..).map_async(w::MapMode::Read, move |result| {
			let _ = send.send(result);
		});
		device.poll(w::PollType::wait_indefinitely()).unwrap();
		receive
			.recv_timeout(std::time::Duration::from_secs(10))
			.unwrap()
			.unwrap();
		let mapped = buffer.slice(..).get_mapped_range().unwrap();
		let result = mapped
			.chunks_exact(stride as usize)
			.flat_map(|row| row[..(width * bpp) as usize].iter().copied())
			.collect();
		drop(mapped);
		buffer.unmap();
		result
	}

	#[tokio::test]
	#[ignore = "offline render adapter required; no display, capture, audio or Discord access"]
	async fn media_shader_preserves_sdr_rotation_and_pq_hlg_highlights() {
		let instance = w::Instance::new(w::InstanceDescriptor::new_without_display_handle());
		let adapter = instance
			.request_adapter(&w::RequestAdapterOptions {
				force_fallback_adapter: true,
				..Default::default()
			})
			.await
			.expect("offline fallback render adapter");
		let (device, queue) = adapter
			.request_device(&w::DeviceDescriptor::default())
			.await
			.unwrap();
		check_artwork_mipmaps(&device, &queue).await;
		let sdr = MediaOutput::sdr(w::TextureFormat::Rgba8Unorm);
		let frame = Arc::new(
			Frame::new(
				Picture::sdr(2, 2),
				vec![
					0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255,
				],
			)
			.unwrap(),
		);
		let pixels = render(&device, &queue, frame, sdr, 4, 2);
		assert_eq!(
			[pixels[0], pixels[4], pixels[8], pixels[12]],
			[0, 64, 191, 255]
		);
		let frame = Arc::new(
			Frame::new(
				Picture {
					rotation: 90,
					..Picture::sdr(2, 2)
				},
				vec![
					255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
				],
			)
			.unwrap(),
		);
		assert_eq!(
			render(&device, &queue, frame, sdr, 2, 2),
			vec![
				0, 0, 255, 255, 255, 0, 0, 255, 255, 255, 255, 255, 0, 255, 0, 255
			]
		);
		for transfer in [16, 18] {
			let encoded: [f32; 4] = if transfer == 16 {
				[0.0, 0.5080784, 0.7518271, 1.0]
			} else {
				[0.0, 0.5, 0.75, 1.0]
			};
			let mut bytes = Vec::new();
			for _ in 0..2 {
				for code in encoded {
					bytes.extend_from_slice(
						&(((64.0 + 876.0 * code).round() as u16) << 6).to_le_bytes(),
					);
				}
			}
			bytes.extend((0..4).flat_map(|_| (512u16 << 6).to_le_bytes()));
			let frame = Arc::new(
				Frame::new(
					Picture {
						format: 1,
						transfer,
						primaries: 9,
						matrix: 9,
						depth: 10,
						peak_nits: 1000.0,
						bytes: bytes.len(),
						..Picture::sdr(4, 2)
					},
					bytes,
				)
				.unwrap(),
			);
			let pixels = render(&device, &queue, frame.clone(), sdr, 4, 2);
			for (i, code) in encoded.into_iter().enumerate() {
				let code = ((64.0 + 876.0 * code).round() - 64.0) / 876.0;
				let nits = if transfer == 16 {
					[pq_nits(code); 3]
				} else {
					hlg_nits([code; 3], 1000.0)
				};
				let expected = sdr_rgb(nits, 9, 1000.0, 203.0);
				for channel in 0..3 {
					assert!(
						(i16::from(pixels[i * 4 + channel]) - i16::from(expected[channel])).abs()
							<= 2
					);
				}
			}
			let hdr = MediaOutput {
				format: w::TextureFormat::Rgba16Float,
				headroom: 64.0,
				..sdr
			};
			let pixels = render(&device, &queue, frame.clone(), hdr, 4, 2);
			let high = platform::video::ffmpeg::half([pixels[3 * 8], pixels[3 * 8 + 1]]);
			assert!(
				high > 4.0,
				"HDR highlights must survive above SDR white: {high}"
			);
			let weak = Arc::downgrade(&frame);
			drop(frame);
			assert!(weak.upgrade().is_none());
		}
		// An odd crop uses the luma geometry for chroma interpolation. Rounding
		// the texture size up must not stretch its final sample across the crop.
		let bytes: Vec<_> = (0..9)
			.flat_map(|_| (512u16 << 6).to_le_bytes())
			.chain(
				[128u16, 512, 896, 512, 896, 512, 128, 512]
					.into_iter()
					.flat_map(|value| (value << 6).to_le_bytes()),
			)
			.collect();
		let hdr = MediaOutput {
			format: w::TextureFormat::Rgba16Float,
			headroom: 64.0,
			..sdr
		};
		for (chroma_location, u) in [
			(0, 320.0),
			(1, 320.0),
			(2, 416.0),
			(3, 128.0),
			(4, 320.0),
			(5, 512.0),
			(6, 512.0),
		] {
			let frame = Arc::new(
				Frame::new(
					Picture {
						format: 1,
						transfer: 16,
						primaries: 1,
						matrix: 1,
						depth: 10,
						peak_nits: 1000.0,
						bytes: bytes.len(),
						chroma_location,
						..Picture::sdr(3, 3)
					},
					bytes.clone(),
				)
				.unwrap(),
			);
			let pixels = render(&device, &queue, frame, hdr, 3, 3);
			let blue = platform::video::ffmpeg::half([pixels[68], pixels[69]]);
			let expected =
				pq_nits((512.0 - 64.0) / 876.0 + 2.0 * (1.0 - 0.0722) * (u - 512.0) / 896.0)
					/ 203.0;
			assert!(
				(blue - expected).abs() < 0.005,
				"odd crop chroma {chroma_location}: {blue} vs {expected}"
			);
		}
		// Recreating the render device recreates media resources without retaining frames.
		let (next_device, next_queue) = adapter
			.request_device(&w::DeviceDescriptor::default())
			.await
			.unwrap();
		let frame = Arc::new(Frame::new(Picture::sdr(2, 2), vec![128; 16]).unwrap());
		assert_eq!(render(&next_device, &next_queue, frame, sdr, 2, 2)[0], 128);
	}

	async fn check_artwork_mipmaps(device: &w::Device, queue: &w::Queue) {
		use eframe::egui::{Color32, ColorImage, TextureFilter, TextureId, TextureOptions};
		let mut renderer = eframe::egui_wgpu::Renderer::new(
			device,
			w::TextureFormat::Rgba8Unorm,
			Default::default(),
		);
		let mut image = ColorImage::filled([64, 64], Color32::BLACK);
		for y in 0..64 {
			for x in 0..64 {
				if (x + y) % 2 == 0 {
					image.pixels[y * 64 + x] = Color32::WHITE;
				}
			}
		}
		let id = TextureId::Managed(9001);
		renderer.update_texture(
			device,
			queue,
			id,
			&eframe::egui::epaint::ImageDelta::full(image, TextureOptions::LINEAR),
		);
		assert_eq!(
			renderer
				.texture(&id)
				.unwrap()
				.texture
				.as_ref()
				.unwrap()
				.mip_level_count(),
			1
		);
		let options = TextureOptions {
			mipmap_mode: Some(TextureFilter::Linear),
			..TextureOptions::LINEAR
		};
		renderer.update_texture(
			device,
			queue,
			id,
			&eframe::egui::epaint::ImageDelta::partial(
				[0, 0],
				ColorImage::filled([64, 32], Color32::WHITE),
				options,
			),
		);
		let texture = renderer.texture(&id).unwrap().texture.as_ref().unwrap();
		assert_eq!(texture.mip_level_count(), 7);
		let buffer = device.create_buffer(&w::BufferDescriptor {
			label: Some("offline icon mip readback"),
			size: 256,
			usage: w::BufferUsages::COPY_DST | w::BufferUsages::MAP_READ,
			mapped_at_creation: false,
		});
		let mut encoder = device.create_command_encoder(&Default::default());
		encoder.copy_texture_to_buffer(
			w::TexelCopyTextureInfo {
				texture,
				mip_level: 6,
				origin: w::Origin3d::ZERO,
				aspect: w::TextureAspect::All,
			},
			w::TexelCopyBufferInfo {
				buffer: &buffer,
				layout: w::TexelCopyBufferLayout {
					offset: 0,
					bytes_per_row: Some(256),
					rows_per_image: Some(1),
				},
			},
			w::Extent3d {
				width: 1,
				height: 1,
				depth_or_array_layers: 1,
			},
		);
		queue.submit([encoder.finish()]);
		let (send, receive) = std::sync::mpsc::sync_channel(1);
		buffer.slice(..).map_async(w::MapMode::Read, move |result| {
			let _ = send.send(result);
		});
		device.poll(w::PollType::wait_indefinitely()).unwrap();
		receive
			.recv_timeout(std::time::Duration::from_secs(10))
			.unwrap()
			.unwrap();
		let data = buffer.slice(..).get_mapped_range().unwrap();
		assert!(
			(190..=193).contains(&data[0])
				&& data[0] == data[1]
				&& data[1] == data[2]
				&& data[3] == 255,
			"the final mip must average both the updated white half and the unchanged checkerboard half: {:?}",
			&data[..4]
		);
		drop(data);
		buffer.unmap();
		renderer.free_texture(&id);
		assert!(renderer.texture(&id).is_none());
	}
}

#[cfg(test)]
mod poster_tests {
	use super::*;
	#[test]
	fn posters_use_ffmpeg_and_honor_cancellation() {
		let source = || {
			Box::new(std::io::Cursor::new(
				include_bytes!("../tests/fixtures/video.mov").as_slice(),
			)) as Box<dyn platform::video::ReadSeek>
		};
		assert!(matches!(
			AttachmentDecoder::open(source(), None).unwrap(),
			AttachmentDecoder::Ffmpeg(_)
		));
		let (width, height, rgba) = poster_frame(source(), &AtomicBool::new(false)).unwrap();
		assert!(width > 0 && height > 0 && width.max(height) <= POSTER_EDGE);
		assert_eq!(rgba.len(), width as usize * height as usize * 4);
		assert!(poster_frame(source(), &AtomicBool::new(true)).is_none());
		assert!(
			poster_frame(
				Box::new(std::io::Cursor::new(b"broken video")),
				&AtomicBool::new(false)
			)
			.is_none()
		);
	}
	/// Small frames pass through untouched; large ones shrink to the poster edge averaged.
	#[test]
	fn downscale_shrinks_and_averages() {
		// 4x2 gradient: left half black, right half white.
		let mut rgba = vec![0; 4 * 2 * 4];
		for pixel in rgba.as_chunks_mut::<4>().0.iter_mut().skip(4) {
			pixel.copy_from_slice(&[255, 255, 255, 255]);
		}
		let (width, height, small) = downscale_poster(4, 2, rgba);
		assert_eq!((width, height, small.len()), (4, 2, 4 * 2 * 4));
		// A 640x480 frame lands on a 320px edge with averaged texels.
		let wide = vec![128; 640 * 480 * 4];
		let (width, height, small) = downscale_poster(640, 480, wide);
		assert_eq!((width, height), (320, 240));
		assert_eq!(small.len(), 320 * 240 * 4);
		assert!(small.iter().all(|&byte| byte == 128));
		let tall = vec![64; 720 * 1280 * 4];
		let (width, height, small) = downscale_poster(720, 1280, tall);
		assert_eq!((width, height), (180, 320));
		assert_eq!(small.len(), 180 * 320 * 4);
	}
}
