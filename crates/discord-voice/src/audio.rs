//! Device I/O starts only for an explicit call or a user-started local microphone preview.
//! CPAL callbacks use preallocated lock-free rings; codecs and channels stay off them.
use crate::diagnostics::{Metrics, Scope, Stage};
use crate::{CapturedFrame, Frame};
mod echo;
mod lavasr;
pub use lavasr::Status as SpeechStatus;
pub fn speech_worker_command() -> Option<i32> {
	lavasr::command()
}
pub mod recording;
use model::voice_settings::{NoiseSuppression, Processing, VoiceProcessing};
#[cfg(target_os = "macos")]
mod permission_macos;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::{
	Arc,
	atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU64, Ordering},
	mpsc,
};
use std::time::{Duration, Instant};

// One native microphone owner across calls, local previews and voice clips.
// Held by the worker until its actual device teardown, including failed opens.
static CAPTURE_ACTIVE: AtomicBool = AtomicBool::new(false);
struct CaptureLease;
impl CaptureLease {
	fn acquire() -> Result<Self, &'static str> {
		CAPTURE_ACTIVE
			.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
			.map(|_| Self)
			.map_err(|_| "Microphone is in use or previous audio is still closing")
	}
}
impl Drop for CaptureLease {
	fn drop(&mut self) {
		CAPTURE_ACTIVE.store(false, Ordering::Release);
	}
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Devices {
	pub input: Option<String>,
	pub output: Option<String>,
}
pub struct DeviceList {
	pub inputs: Vec<(String, String)>,
	pub outputs: Vec<(String, String)>,
	pub default_input: Option<String>,
	pub default_output: Option<String>,
}
/// Initializes COM on the calling thread on Windows before CPAL WASAPI device enumeration.
///
/// CPAL 0.18.2's `wasapi::Devices::new()` invokes `IMMDeviceEnumerator::EnumAudioEndpoints`
/// without initializing COM on the calling thread once its global enumerator has already been
/// created on another thread, causing `host.devices()` and `host.device_by_id()` to fail with
/// `CO_E_NOTINITIALIZED` on worker threads.
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn ensure_host_com() {
	use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

	struct ComGuard(bool);
	impl Drop for ComGuard {
		fn drop(&mut self) {
			if self.0 {
				// SAFETY: Paired with a successful `CoInitializeEx` call on this thread.
				unsafe { CoUninitialize() };
			}
		}
	}
	thread_local! {
		static AUDIO_COM: ComGuard = {
			// SAFETY: Matches CPAL's WASAPI STA initialization. If COM is already
			// initialized as MTA (`RPC_E_CHANGED_MODE`), `is_ok()` is false so `Drop`
			// leaves the existing apartment untouched.
			let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
			ComGuard(initialized)
		};
	}
	AUDIO_COM.with(|_| {});
}

/// No-op outside Windows where CPAL device enumeration does not depend on thread-local COM.
#[cfg(not(target_os = "windows"))]
pub fn ensure_host_com() {}

pub fn devices() -> Result<DeviceList, &'static str> {
	ensure_host_com();
	let host = cpal::default_host();
	let default_id = |device: Option<cpal::Device>| {
		device
			.and_then(|d| d.id().ok())
			.map(|id| id.to_string())
			.filter(|id| id.len() <= 512)
	};
	let mut list = DeviceList {
		inputs: vec![],
		outputs: vec![],
		default_input: default_id(host.default_input_device()),
		default_output: default_id(host.default_output_device()),
	};
	for device in host
		.devices()
		.map_err(|_| "Audio devices are unavailable")?
		.take(64)
	{
		let Ok(id) = device.id() else {
			continue;
		};
		let id = id.to_string();
		if id.len() > 512 {
			continue;
		}
		let name: String = device.to_string().chars().take(128).collect();
		if device.supports_input() && list.inputs.len() < 32 {
			list.inputs.push((id.clone(), name.clone()));
		}
		if device.supports_output() && list.outputs.len() < 32 {
			list.outputs.push((id, name));
		}
	}
	Ok(list)
}
pub struct Gate {
	pub ready: AtomicBool,
	pub muted: AtomicBool,
	pub deafened: AtomicBool,
	stopped: AtomicBool,
	failed_revision: AtomicU64,
	input_failed_revision: AtomicU64,
	/// A failed microphone is being retried; the warning stays up until the retry succeeds.
	input_retrying: AtomicBool,
	input_callbacks: AtomicU64,
	revision: AtomicU64,
	acknowledged_revision: AtomicU64,
	/// Bumped when the microphone gate changes; only capture drops partial PCM.
	capture_generation: AtomicU64,
	/// Bumped when the speaker gate changes; only playback drops queued audio.
	playback_generation: AtomicU64,
	input_enabled: AtomicBool,
	stage_revision: AtomicU64,
	input_gain: AtomicU16,
	output_gain: AtomicU16,
	echo_reset: AtomicBool,
	preview_level: AtomicU16,
	processing_ready: AtomicBool,
	speech_status: AtomicU8,
}
impl Default for Gate {
	fn default() -> Self {
		Self {
			ready: AtomicBool::new(false),
			muted: AtomicBool::new(false),
			deafened: AtomicBool::new(false),
			stopped: AtomicBool::new(false),
			failed_revision: AtomicU64::new(0),
			input_failed_revision: AtomicU64::new(0),
			input_retrying: AtomicBool::new(false),
			input_callbacks: AtomicU64::new(0),
			revision: AtomicU64::new(1),
			acknowledged_revision: AtomicU64::new(0),
			capture_generation: AtomicU64::new(0),
			playback_generation: AtomicU64::new(0),
			input_enabled: AtomicBool::new(true),
			stage_revision: AtomicU64::new(0),
			input_gain: AtomicU16::new(100),
			output_gain: AtomicU16::new(100),
			echo_reset: AtomicBool::new(false),
			preview_level: AtomicU16::new(0),
			processing_ready: AtomicBool::new(true),
			speech_status: AtomicU8::new(0),
		}
	}
}
impl Gate {
	#[cfg(test)]
	fn check_input_open(&self, revision: u64) -> Result<(), &'static str> {
		self.check_input_open_mode(revision, true)
	}
	fn check_input_open_mode(
		&self,
		revision: u64,
		require_enabled: bool,
	) -> Result<(), &'static str> {
		// Device opening precedes acknowledgement; requiring is_ready here would
		// prevent the worker from ever priming the first transport-ready revision.
		if self.stopped.load(Ordering::Acquire)
			|| !self.ready.load(Ordering::Acquire)
			|| (require_enabled && !self.input_enabled.load(Ordering::Acquire))
			|| self.revision.load(Ordering::Acquire) != revision
		{
			Err("Call changed before microphone could open")
		} else {
			Ok(())
		}
	}
	fn is_ready(&self) -> bool {
		let revision = self.revision.load(Ordering::Acquire);
		self.ready.load(Ordering::Acquire)
			&& !self.stopped.load(Ordering::Acquire)
			&& self.failed_revision.load(Ordering::Acquire) != revision
			&& self.acknowledged_revision.load(Ordering::Acquire) == revision
	}
	fn acknowledge(&self, revision: u64) -> bool {
		if self.revision.load(Ordering::Acquire) != revision
			|| !self.ready.load(Ordering::Acquire)
			|| self.stopped.load(Ordering::Acquire)
		{
			return false;
		}
		self.acknowledged_revision
			.store(revision, Ordering::Release);
		self.is_ready()
	}
	fn clear_input_failure(&self, revision: u64) {
		let _ = self.input_failed_revision.compare_exchange(
			revision,
			0,
			Ordering::AcqRel,
			Ordering::Acquire,
		);
	}
	fn open_input<T>(
		&self,
		revision: u64,
		open: impl FnOnce() -> Result<T, &'static str>,
	) -> Result<T, &'static str> {
		// Clear any stale failure from an aborted attempt at the same revision
		// before the replacement stream's callbacks can run.
		self.clear_input_failure(revision);
		open()
	}
	fn reopen_input<T>(
		&self,
		revision: u64,
		open: impl FnOnce() -> Result<T, &'static str>,
	) -> Result<T, &'static str> {
		// Clear the previous failure before callbacks from the replacement can run.
		let retrying = self.input_failed_revision.load(Ordering::Acquire) == revision;
		self.input_retrying.store(retrying, Ordering::Release);
		self.input_failed_revision.store(0, Ordering::Release);
		let result = open().inspect_err(|_| {
			self.input_failed_revision
				.fetch_max(revision, Ordering::AcqRel);
		});
		self.input_retrying.store(false, Ordering::Release);
		result
	}
	fn capture(&self) -> bool {
		self.is_ready()
			&& self.processing_ready.load(Ordering::Acquire)
			&& self.input_enabled.load(Ordering::Acquire)
			&& self.input_failed_revision.load(Ordering::Acquire)
				!= self.revision.load(Ordering::Acquire)
			&& !self.muted.load(Ordering::Acquire)
			&& !self.stopped.load(Ordering::Acquire)
	}
	fn capture_in_generation(&self, generation: u64) -> bool {
		self.capture() && self.capture_generation.load(Ordering::Acquire) == generation
	}
	fn playback(&self) -> bool {
		self.is_ready()
			&& !self.deafened.load(Ordering::Acquire)
			&& !self.stopped.load(Ordering::Acquire)
	}
}
pub struct Audio {
	pub gate: Arc<Gate>,
	settings: tokio::sync::watch::Sender<Devices>,
	processing: tokio::sync::watch::Sender<Processing>,
	thread: std::thread::Thread,
	done: Option<mpsc::Receiver<()>>,
}
impl Audio {
	pub fn start(
		settings: Devices,
		capture: mpsc::SyncSender<CapturedFrame>,
		playback: mpsc::Receiver<Frame>,
		emit: impl Fn(Result<(), &'static str>) + Send + 'static,
	) -> Result<Self, &'static str> {
		Self::start_inner(settings, capture, playback, emit, false)
	}
	/// Local loopback only: never creates a transport or retains a recording.
	pub fn preview(
		settings: Devices,
		emit: impl Fn(Result<(), &'static str>) + Send + 'static,
	) -> Result<Self, &'static str> {
		let (capture, _) = mpsc::sync_channel(1);
		let (_, playback) = mpsc::sync_channel(1);
		Self::start_inner(settings, capture, playback, emit, true)
	}
	pub fn preview_level_db(&self) -> f32 {
		if !self.gate.capture() {
			return -100.0;
		}
		f32::from(self.gate.preview_level.load(Ordering::Relaxed)) - 100.0
	}
	fn start_inner(
		settings: Devices,
		capture: mpsc::SyncSender<CapturedFrame>,
		playback: mpsc::Receiver<Frame>,
		emit: impl Fn(Result<(), &'static str>) + Send + 'static,
		preview: bool,
	) -> Result<Self, &'static str> {
		let lease = CaptureLease::acquire()?;
		let gate = Arc::new(Gate::default());
		let worker_gate = gate.clone();
		let (settings, mut selected) = tokio::sync::watch::channel(settings);
		let (processing, mut selected_processing) =
			tokio::sync::watch::channel(VoiceProcessing::from_legacy(false).effective());
		let (finished, done) = mpsc::sync_channel(1);
		let thread = std::thread::Builder::new()
			.name("voice-audio".into())
			.spawn(move || {
				let mut metrics = Metrics::new(Scope::Audio);
				let mut streams: Option<(u64, Streams)> = None;
				let mut echo = echo::Echo::new();
				let mut speech: Option<lavasr::Controller> = None;
				let mut speech_attempted = false;
				let mut previous_speech_status = None;
				let mut opened_at: Option<Instant> = None;
				let mut last_selection: Option<Devices> = None;
				let mut opened_once = false;
				// Unplugged headphones or a changed system default reopen devices instead of
				// ending the call; only a persistent failure is reported.
				let mut recovery_attempts = 0u8;
				let mut next_default_check = Instant::now();
				let mut next_input_retry = Instant::now() + Duration::from_secs(2);
				'audio: while !worker_gate.stopped.load(Ordering::Acquire) {
					let capture_generation = worker_gate.capture_generation.load(Ordering::Acquire);
					if let Some(speech) = &mut speech
						&& speech.generation() != capture_generation
					{
						speech.reset(capture_generation);
					}
					let revision = worker_gate.revision.load(Ordering::Acquire);
					let current = selected.borrow_and_update().clone();
					if last_selection.as_ref() != Some(&current) {
						last_selection = Some(current.clone());
						recovery_attempts = 0;
					}
					if streams.is_some()
						&& opened_at.is_some_and(|at| at.elapsed() >= Duration::from_secs(5))
					{
						recovery_attempts = 0;
					}
					if streams
						.as_ref()
						.is_some_and(|(opened, _)| *opened != revision)
					{
						streams = None;
					}
					if let Some((_, active)) = &streams
						&& Instant::now() >= next_default_check
					{
						next_default_check = Instant::now() + Duration::from_secs(1);
						if active.default_changed(&current) {
							worker_gate.revision.fetch_add(1, Ordering::AcqRel);
							streams = None;
							continue;
						}
					}
					if !worker_gate.ready.load(Ordering::Acquire) {
						// An established stream can stay open across a brief MLS rekey.
						// The callback gate silences it, and the generation flushes old PCM.
						for _ in 0..8 {
							if playback.try_recv().is_err() {
								break;
							}
						}
						metrics.poll(false, 0, false, 0);
						std::thread::park_timeout(Duration::from_millis(10));
						continue;
					}
					if worker_gate.failed_revision.load(Ordering::Acquire) == revision
						&& worker_gate.revision.load(Ordering::Acquire) == revision
					{
						if recovery_attempts >= MAX_RECOVERY_ATTEMPTS {
							emit(Err(
								"Audio device stopped or disconnected; choose a device and call again",
							));
							break;
						}
						recovery_attempts += 1;
						worker_gate.revision.fetch_add(1, Ordering::AcqRel);
						streams = None;
						std::thread::park_timeout(RECOVERY_DELAY);
						continue;
					}
					if streams.is_none() {
						match Streams::open_with_fallback(
							&current,
							worker_gate.clone(),
							revision,
							recovery_attempts > 0,
						) {
							Ok(value) => {
								if !worker_gate.acknowledge(revision) {
									continue;
								}
								streams = Some((revision, value));
								worker_gate.echo_reset.store(true, Ordering::Release);
								opened_at = Some(Instant::now());
								opened_once = true;
								emit(Ok(()));
							}
							Err(error) => {
								if worker_gate.revision.load(Ordering::Acquire) != revision
									|| !worker_gate.ready.load(Ordering::Acquire)
								{
									continue;
								}
								if opened_once && recovery_attempts < MAX_RECOVERY_ATTEMPTS {
									recovery_attempts += 1;
									std::thread::park_timeout(RECOVERY_DELAY);
									continue;
								}
								emit(Err(error));
								break;
							}
						}
					}
					let Some((_, active)) = &mut streams else {
						continue;
					};
					let callbacks = worker_gate.input_callbacks.load(Ordering::Acquire);
					if callbacks != active.input_callbacks {
						active.input_callbacks = callbacks;
						active.input_activity = Instant::now();
					}
					if active._input.is_some()
						&& active.input_activity.elapsed() >= Duration::from_secs(5)
					{
						worker_gate
							.input_failed_revision
							.fetch_max(revision, Ordering::AcqRel);
					}
					if worker_gate.input_failed_revision.load(Ordering::Acquire) == revision
						&& active._input.is_some()
					{
						active._input = None;
						active.input_id = None;
						next_input_retry = Instant::now() + Duration::from_secs(2);
						worker_gate.echo_reset.store(true, Ordering::Release);
						emit(Ok(())); // Wake the UI for the recoverable microphone warning.
					}
					if active._input.is_none()
						&& worker_gate.input_enabled.load(Ordering::Acquire)
						&& worker_gate.ready.load(Ordering::Acquire)
						&& Instant::now() >= next_input_retry
					{
						next_input_retry = Instant::now() + Duration::from_secs(2);
						if active.try_reopen_input(&current, &worker_gate, revision) {
							emit(Ok(()));
						}
					}
					let reset = worker_gate.echo_reset.swap(false, Ordering::AcqRel);
					let mut drops = 0;
					let mut noise_frames = 0;
					if reset {
						echo.reset();
						if let Some(speech) = &mut speech {
							speech.reset(capture_generation);
						}
						active.input_gate = crate::activity::InputGate::default();
						for _ in 0..8 {
							let _ = active.input.pop();
							let _ = active.reference.pop();
						}
					}
					let processing = *selected_processing.borrow_and_update();
					let use_speech = processing.suppression == NoiseSuppression::LavaSrV2;
					if !use_speech {
						speech = None;
						speech_attempted = false;
						previous_speech_status = None;
						worker_gate.speech_status.store(0, Ordering::Release);
					} else if !speech_attempted {
						speech_attempted = true;
						speech = lavasr::Controller::new().ok();
						if let Some(speech) = &mut speech {
							speech.reset(capture_generation);
						}
					}
					if active.processing != processing {
						active.input_gate = crate::activity::InputGate::default();
						active.processing = processing;
						if let Some(speech) = &mut speech {
							speech.reset(capture_generation);
						}
					}
					if let Err(error) = echo.configure(processing) {
						emit(Err(error));
						break 'audio;
					}
					if use_speech {
						let status = speech
							.as_ref()
							.map_or(SpeechStatus::Fallback, lavasr::Controller::status);
						if status.is_fallback() && previous_speech_status != Some(status) {
							echo.reset_noise();
						}
						previous_speech_status = Some(status);
						worker_gate
							.speech_status
							.store(status as u8, Ordering::Release);
					}
					// Publish readiness under the same watch lock as configuration changes.
					let latest_processing = selected_processing.borrow();
					let prepared = *latest_processing == processing;
					if !worker_gate
						.processing_ready
						.swap(prepared, Ordering::AcqRel)
						&& prepared
					{
						emit(Ok(()));
					}
					drop(latest_processing);
					let noise = processing.suppression != NoiseSuppression::Off;
					for _ in 0..8 {
						let Ok(frame) = active.reference.pop() else {
							break;
						};
						if worker_gate.capture_in_generation(frame.generation) {
							let start = metrics.start();
							let result = echo.render(&frame.pcm);
							metrics.finish(Stage::EchoRender, start);
							if let Err(error) = result {
								emit(Err(error));
								break 'audio;
							}
						}
					}
					for _ in 0..8 {
						let Ok(captured) = active.input.pop() else {
							break;
						};
						if worker_gate.capture_in_generation(captured.generation) {
							let mut frame = captured.pcm;
							let start = metrics.start();
							let result = if use_speech {
								echo.prepare_capture(&mut frame, start.is_some())
							} else {
								echo.capture(&mut frame, start.is_some())
							};
							metrics.finish(Stage::EchoCapture, start);
							noise_frames += u64::from(noise);
							match result {
								Ok(noise_time) => metrics.add(Stage::Noise, noise_time),
								Err(error) => {
									emit(Err(error));
									break 'audio;
								}
							}
							if use_speech {
								if let Some(speech) = &mut speech {
									speech.push(&CapturedFrame {
										generation: captured.generation,
										pcm: frame,
									});
								}
								let status = speech
									.as_ref()
									.map_or(SpeechStatus::Fallback, lavasr::Controller::status);
								if status == SpeechStatus::Active {
									continue;
								}
								let duration = echo.fallback_capture(&mut frame, start.is_some());
								metrics.add(Stage::Noise, duration);
								if let Err(error) = echo.finish_capture(&mut frame) {
									emit(Err(error));
									break 'audio;
								}
							}
							drops += publish_capture(
								&worker_gate,
								active,
								CapturedFrame {
									generation: captured.generation,
									pcm: frame,
								},
								processing,
								preview,
								&capture,
							);
						}
					}
					if let Some(speech) = &mut speech
						&& let Some(mut frame) = speech.poll()
						&& worker_gate.capture_in_generation(frame.generation)
					{
						if let Err(error) = echo.finish_capture(&mut frame.pcm) {
							emit(Err(error));
							break 'audio;
						}
						drops += publish_capture(
							&worker_gate,
							active,
							frame,
							processing,
							preview,
							&capture,
						);
					}
					for _ in 0..8 {
						let Ok(frame) = playback.try_recv() else {
							break;
						};
						if worker_gate.playback() {
							drops += u64::from(active.output.push(frame).is_err());
						}
					}
					metrics.poll(reset, drops, false, noise_frames);
					std::thread::park_timeout(Duration::from_millis(5));
				}
				worker_gate.stopped.store(true, Ordering::Release);
				drop(speech);
				drop(streams);
				drop(lease);
				let _ = finished.send(());
			})
			.map_err(|_| "Could not start audio device worker")?;
		Ok(Self {
			gate,
			settings,
			processing,
			thread: thread.thread().clone(),
			done: Some(done),
		})
	}
	/// The worker ended. A failing device alone is not final: the worker reopens it first.
	pub fn is_stopped(&self) -> bool {
		self.gate.stopped.load(Ordering::Acquire)
	}
	pub fn shutdown(mut self) -> mpsc::Receiver<()> {
		self.done.take().expect("audio owns completion")
	}
	pub fn set_devices(&self, settings: Devices) {
		self.settings.send_if_modified(|current| {
			if *current == settings {
				return false;
			}
			self.gate.revision.fetch_add(1, Ordering::AcqRel);
			*current = settings;
			true
		});
		self.thread.unpark();
	}
	pub fn set_ready(&self, ready: bool) {
		let established = self.gate.is_ready();
		if self.gate.ready.swap(ready, Ordering::AcqRel) && !ready {
			self.gate.capture_generation.fetch_add(1, Ordering::AcqRel);
			self.gate.playback_generation.fetch_add(1, Ordering::AcqRel);
			self.gate.echo_reset.store(true, Ordering::Release);
			if !established {
				// An in-flight open must not acknowledge a later security epoch.
				self.gate.revision.fetch_add(1, Ordering::AcqRel);
			}
		}
		self.thread.unpark();
	}
	/// Permission-driven microphone availability, independent of mute and push-to-talk.
	pub fn set_input_enabled(&self, enabled: bool) {
		if self.gate.input_enabled.swap(enabled, Ordering::AcqRel) != enabled {
			// Permission may disappear and return before the callback/transport runs.
			self.gate.capture_generation.fetch_add(1, Ordering::AcqRel);
			self.gate.echo_reset.store(true, Ordering::Release);
			self.gate.revision.fetch_add(1, Ordering::AcqRel);
			self.thread.unpark();
		}
	}
	/// Stage audience/invitation transitions retire queued PCM even when transitions coalesce.
	pub fn set_stage_authorization(&self, revision: u64, enabled: bool) {
		if self.gate.stage_revision.swap(revision, Ordering::AcqRel) != revision {
			self.gate.capture_generation.fetch_add(1, Ordering::AcqRel);
			self.gate.echo_reset.store(true, Ordering::Release);
		}
		self.set_input_enabled(enabled);
	}
	/// True only after streams for the current device/security revision have opened.
	pub fn is_ready(&self) -> bool {
		self.gate.is_ready() && self.gate.processing_ready.load(Ordering::Acquire)
	}
	pub fn microphone_unavailable(&self) -> bool {
		self.gate.input_enabled.load(Ordering::Acquire)
			&& (self.gate.input_retrying.load(Ordering::Acquire)
				|| self.gate.input_failed_revision.load(Ordering::Acquire)
					== self.gate.revision.load(Ordering::Acquire))
	}
	/// Idempotent: repeated calls with the same state change nothing. Each gate invalidates only
	/// its own direction, so a burst of mute clicks never drops what you hear and the echo
	/// canceller restarts only when the microphone resumes.
	pub fn set_controls(&self, muted: bool, deafened: bool) {
		let muted = muted || deafened;
		if self.gate.muted.swap(muted, Ordering::AcqRel) != muted {
			// A quick mute/unmute may happen between callbacks: invalidate partial PCM too.
			self.gate.capture_generation.fetch_add(1, Ordering::AcqRel);
			if !muted {
				// The canceller hears the far end only while capturing; restart it on resume.
				self.gate.echo_reset.store(true, Ordering::Release);
			}
		}
		if self.gate.deafened.swap(deafened, Ordering::AcqRel) != deafened {
			self.gate.playback_generation.fetch_add(1, Ordering::AcqRel);
		}
	}
	/// Privacy generation, independent of the worker's device-recovery revision.
	pub fn capture_generation(&self) -> u64 {
		self.gate.capture_generation.load(Ordering::Acquire)
	}
	/// Changes are coalesced and applied on the worker, never in device callbacks.
	pub fn set_processing(&self, mut settings: Processing) {
		settings.suppression_level = settings.suppression_level.min(3);
		settings.sensitivity_db = settings.sensitivity_db.map(|db| db.clamp(-80, 0));
		self.processing.send_if_modified(|current| {
			if *current == settings {
				return false;
			}
			self.gate.processing_ready.store(false, Ordering::Release);
			if current.suppression != settings.suppression {
				self.gate.capture_generation.fetch_add(1, Ordering::AcqRel);
				self.gate.echo_reset.store(true, Ordering::Release);
			}
			*current = settings;
			true
		});
		self.thread.unpark();
	}
	pub fn speech_status(&self) -> Option<SpeechStatus> {
		match self.gate.speech_status.load(Ordering::Acquire) {
			0 => None,
			status => Some(SpeechStatus::from_code(status)),
		}
	}
	/// Adjusts software gain without reopening devices. Defaults to 100%; clamps to 0..=200%.
	pub fn set_gain(&self, input_percent: u16, output_percent: u16) {
		self.gate
			.input_gain
			.store(input_percent.min(200), Ordering::Relaxed);
		self.gate
			.output_gain
			.store(output_percent.min(200), Ordering::Relaxed);
	}
}
impl Drop for Audio {
	fn drop(&mut self) {
		self.gate.stopped.store(true, Ordering::Release);
		self.gate.ready.store(false, Ordering::Release);
		self.thread.unpark();
	}
}

fn publish_capture(
	gate: &Gate,
	streams: &mut Streams,
	mut frame: CapturedFrame,
	processing: Processing,
	preview: bool,
	capture: &mpsc::SyncSender<CapturedFrame>,
) -> u64 {
	let gain = f32::from(gate.input_gain.load(Ordering::Relaxed)) / 100.0;
	for sample in &mut frame.pcm {
		*sample = amplify(*sample, gain);
	}
	if !gate.capture_in_generation(frame.generation) || gate.echo_reset.load(Ordering::Acquire) {
		return 0;
	}
	gate.preview_level.store(
		(crate::activity::level_db(&frame.pcm) + 100.0) as u16,
		Ordering::Relaxed,
	);
	let audible = streams.input_gate.apply_mode(
		&mut frame.pcm,
		processing.sensitivity_db,
		processing.auto_sensitivity,
	);
	if preview {
		u64::from(streams.output.push(frame.pcm).is_err())
	} else if audible {
		u64::from(capture.try_send(frame).is_err())
	} else {
		0
	}
}

/// Six seconds of reopen attempts before a device loss ends the call.
const MAX_RECOVERY_ATTEMPTS: u8 = 24;
const RECOVERY_DELAY: Duration = Duration::from_millis(250);

struct Streams {
	// Reuse the connection that owns these streams for polling and microphone retries.
	// A new PulseAudio host opens a server connection and reactor thread.
	host: cpal::Host,
	processing: Processing,
	input_gate: crate::activity::InputGate,
	input_callbacks: u64,
	input_activity: Instant,
	_input: Option<cpal::Stream>,
	_output: cpal::Stream,
	input: rtrb::Consumer<CapturedFrame>,
	output: rtrb::Producer<Frame>,
	reference: rtrb::Consumer<CapturedFrame>,
	/// Devices actually opened, so a changed system default can be followed.
	output_id: Option<String>,
	input_id: Option<String>,
}
impl Streams {
	fn open_with_fallback(
		settings: &Devices,
		gate: Arc<Gate>,
		revision: u64,
		prefer_default: bool,
	) -> Result<Self, &'static str> {
		Self::open(settings, gate, revision, prefer_default)
	}
	/// True when the call follows the system default and that default now points elsewhere.
	fn default_changed(&self, settings: &Devices) -> bool {
		let id = |device: Option<cpal::Device>| {
			device.and_then(|d| d.id().ok()).map(|id| id.to_string())
		};
		default_device_changed(
			settings.output.as_deref(),
			self.output_id.as_deref(),
			|| id(self.host.default_output_device()),
		) || default_device_changed(settings.input.as_deref(), self.input_id.as_deref(), || {
			id(self.host.default_input_device())
		})
	}
	fn open(
		settings: &Devices,
		gate: Arc<Gate>,
		revision: u64,
		prefer_default: bool,
	) -> Result<Self, &'static str> {
		let check_open = || {
			if gate.stopped.load(Ordering::Acquire)
				|| !gate.ready.load(Ordering::Acquire)
				|| gate.revision.load(Ordering::Acquire) != revision
			{
				Err("Call changed before audio devices could open")
			} else {
				Ok(())
			}
		};
		check_open()?;
		let host = cpal::default_host();
		#[cfg(target_os = "linux")]
		let host_id = host.id();
		let ((output_stream, output_write, reference_read), opened_output_id) =
			open_device_with_fallback(
				&host,
				settings.output.as_deref(),
				false,
				prefer_default,
				check_open,
				|output| {
					let output_config = config(output, false)?;
					let stream_config = output_config.config();
					#[cfg(target_os = "linux")]
					let stream_config = {
						let mut config = stream_config;
						if host_id == cpal::HostId::PulseAudio {
							// Server-default playback buffers add seconds of latency and
							// desync the echo-cancellation reference from what is heard.
							config.buffer_size = cpal::BufferSize::Fixed(config.sample_rate / 50);
						}
						config
					};
					let (output_write, output_read) = rtrb::RingBuffer::new(8);
					let (reference_write, reference_read) = rtrb::RingBuffer::new(8);
					let render =
						Playback::new(output_config.sample_rate(), output_read, reference_write);
					let stream = match output_config.sample_format() {
						cpal::SampleFormat::F32 => output_stream::<f32>(
							output,
							&stream_config,
							render,
							gate.clone(),
							revision,
						),
						cpal::SampleFormat::I16 => output_stream::<i16>(
							output,
							&stream_config,
							render,
							gate.clone(),
							revision,
						),
						cpal::SampleFormat::I32 => output_stream::<i32>(
							output,
							&stream_config,
							render,
							gate.clone(),
							revision,
						),
						cpal::SampleFormat::U16 => output_stream::<u16>(
							output,
							&stream_config,
							render,
							gate.clone(),
							revision,
						),
						_ => Err("Speaker sample format is not supported"),
					}?;
					if !gate.ready.load(Ordering::Acquire)
						|| gate.stopped.load(Ordering::Acquire)
						|| gate.revision.load(Ordering::Acquire) != revision
					{
						return Err("Call ended before audio devices were ready");
					}
					stream
						.play()
						.map_err(|_| "Could not start speaker playback")?;
					Ok((stream, output_write, reference_read))
				},
			)?;
		let output_id = host
			.default_output_device()
			.and_then(|d| d.id().ok())
			.map(|id| id.to_string())
			.or(opened_output_id);
		let (input_stream, input_read, input_id, input_failed) =
			if gate.input_enabled.load(Ordering::Acquire) {
				match gate.open_input(revision, || {
					open_input_stream(&host, settings, &gate, revision)
				}) {
					Ok((stream, read, id)) => (Some(stream), read, id, false),
					Err(_) => (None, rtrb::RingBuffer::new(8).1, None, true),
				}
			} else {
				gate.clear_input_failure(revision);
				(None, rtrb::RingBuffer::new(8).1, None, false)
			};
		if !gate.ready.load(Ordering::Acquire)
			|| gate.stopped.load(Ordering::Acquire)
			|| gate.revision.load(Ordering::Acquire) != revision
		{
			return Err("Call ended before audio devices were ready");
		}
		if input_failed {
			gate.input_failed_revision
				.fetch_max(revision, Ordering::AcqRel);
		}
		Ok(Self {
			host,
			input_callbacks: gate.input_callbacks.load(Ordering::Acquire),
			input_activity: Instant::now(),
			_input: input_stream,
			_output: output_stream,
			input: input_read,
			output: output_write,
			reference: reference_read,
			processing: VoiceProcessing::from_legacy(false).effective(),
			input_gate: crate::activity::InputGate::default(),
			output_id,
			input_id,
		})
	}
	fn try_reopen_input(&mut self, settings: &Devices, gate: &Arc<Gate>, revision: u64) -> bool {
		match gate.reopen_input(revision, || {
			open_input_stream(&self.host, settings, gate, revision)
		}) {
			Ok((stream, input_read, id)) => {
				self._input = Some(stream);
				self.input = input_read;
				self.input_id = id;
				self.input_callbacks = gate.input_callbacks.load(Ordering::Acquire);
				self.input_activity = Instant::now();
				gate.echo_reset.store(true, Ordering::Release);
				gate.input_failed_revision.load(Ordering::Acquire) != revision
			}
			Err(_) => false,
		}
	}
}
// A failed lookup is not evidence that a healthy stream's default changed. Device
// callback failures still trigger recovery and replace the host along with the streams.
fn default_device_changed(
	selection: Option<&str>,
	opened: Option<&str>,
	lookup: impl FnOnce() -> Option<String>,
) -> bool {
	selection.is_none()
		&& opened.is_some_and(|opened| lookup().is_some_and(|current| current != opened))
}
fn open_input_stream(
	host: &cpal::Host,
	settings: &Devices,
	gate: &Arc<Gate>,
	revision: u64,
) -> Result<(cpal::Stream, rtrb::Consumer<CapturedFrame>, Option<String>), &'static str> {
	open_input_stream_inner(host, settings, gate, revision, true)
}
fn open_input_stream_for_recording(
	host: &cpal::Host,
	settings: &Devices,
	gate: &Arc<Gate>,
	revision: u64,
) -> Result<(cpal::Stream, rtrb::Consumer<CapturedFrame>, Option<String>), &'static str> {
	open_input_stream_inner(host, settings, gate, revision, false)
}
fn open_input_stream_inner(
	host: &cpal::Host,
	settings: &Devices,
	gate: &Arc<Gate>,
	revision: u64,
	require_enabled: bool,
) -> Result<(cpal::Stream, rtrb::Consumer<CapturedFrame>, Option<String>), &'static str> {
	gate.check_input_open_mode(revision, require_enabled)?;
	#[cfg(target_os = "macos")]
	permission_macos::authorize(gate, revision)?;
	gate.check_input_open_mode(revision, require_enabled)?;
	#[cfg(target_os = "linux")]
	let host_id = host.id();
	let ((stream, input_read), opened_input_id) = open_device_with_fallback(
		host,
		settings.input.as_deref(),
		true,
		false,
		|| gate.check_input_open_mode(revision, require_enabled),
		|input| {
			let input_config = config(input, true)?;
			let stream_config = input_config.config();
			#[cfg(target_os = "linux")]
			let stream_config = {
				let mut config = stream_config;
				if host_id == cpal::HostId::PulseAudio {
					// Server-default record fragments can exceed our 160 ms ring. An
					// overrun resets and drains it, repeatedly discarding captured speech.
					config.buffer_size = cpal::BufferSize::Fixed(config.sample_rate / 50);
				}
				config
			};
			let (input_write, input_read) = rtrb::RingBuffer::new(8);
			let capture = Capture::new(input_config.sample_rate(), input_write);
			gate.check_input_open_mode(revision, require_enabled)?;
			let stream = match input_config.sample_format() {
				cpal::SampleFormat::F32 => {
					input_stream::<f32>(input, &stream_config, capture, gate.clone(), revision)
				}
				cpal::SampleFormat::I16 => {
					input_stream::<i16>(input, &stream_config, capture, gate.clone(), revision)
				}
				cpal::SampleFormat::I32 => {
					input_stream::<i32>(input, &stream_config, capture, gate.clone(), revision)
				}
				cpal::SampleFormat::U16 => {
					input_stream::<u16>(input, &stream_config, capture, gate.clone(), revision)
				}
				_ => Err("Microphone sample format is not supported"),
			}?;
			gate.check_input_open_mode(revision, require_enabled)?;
			stream
				.play()
				.map_err(|_| "Could not start microphone; check system microphone permission")?;
			gate.check_input_open_mode(revision, require_enabled)?;
			Ok((stream, input_read))
		},
	)?;
	let input_id = host
		.default_input_device()
		.and_then(|d| d.id().ok())
		.map(|id| id.to_string())
		.or(opened_input_id);
	Ok((stream, input_read, input_id))
}
fn supports_direction(device: &cpal::Device, input: bool) -> bool {
	if input {
		device.supports_input()
	} else {
		device.supports_output()
	}
}
fn open_device_with_fallback<T>(
	host: &cpal::Host,
	selected: Option<&str>,
	input: bool,
	prefer_default: bool,
	still_valid: impl Fn() -> Result<(), &'static str>,
	open: impl FnMut(&cpal::Device) -> Result<T, &'static str>,
) -> Result<(T, Option<String>), &'static str> {
	ensure_host_com();
	open_from_candidates(
		selected,
		prefer_default,
		if input {
			"No microphone device is available"
		} else {
			"No speaker device is available"
		},
		still_valid,
		|selected| {
			let parsed = selected.parse().ok()?;
			host.device_by_id(&parsed)
				.filter(|device| supports_direction(device, input))
		},
		|| {
			if input {
				host.default_input_device()
			} else {
				host.default_output_device()
			}
			.filter(|device| supports_direction(device, input))
		},
		|| {
			host.devices()
				.ok()
				.into_iter()
				.flatten()
				.take(64)
				.filter(|device| supports_direction(device, input))
				.collect()
		},
		|device| device.id().ok().map(|id| id.to_string()),
		open,
	)
}
#[allow(clippy::too_many_arguments)]
fn open_from_candidates<D, T>(
	selected: Option<&str>,
	prefer_default: bool,
	empty_error: &'static str,
	still_valid: impl Fn() -> Result<(), &'static str>,
	lookup_selected: impl FnOnce(&str) -> Option<D>,
	lookup_default: impl FnOnce() -> Option<D>,
	enumerate: impl FnOnce() -> Vec<D>,
	device_id: impl Fn(&D) -> Option<String>,
	mut open: impl FnMut(&D) -> Result<T, &'static str>,
) -> Result<(T, Option<String>), &'static str> {
	still_valid()?;
	let mut tried_ids = Vec::<String>::with_capacity(16);
	let mut attempts = 0usize;
	let mut last_error = None;
	let mut try_device = |device: D| -> Result<Option<(T, Option<String>)>, &'static str> {
		still_valid()?;
		if attempts >= 16 {
			return Ok(None);
		}
		let id = device_id(&device);
		if let Some(id) = &id {
			if tried_ids.iter().any(|seen| seen == id) {
				return Ok(None);
			}
			tried_ids.push(id.clone());
		}
		attempts += 1;
		match open(&device) {
			Ok(value) => Ok(Some((value, id))),
			Err(error) => {
				still_valid()?;
				last_error = Some(error);
				Ok(None)
			}
		}
	};
	let selected = selected.filter(|id| id.len() <= 1024);
	if prefer_default {
		if let Some(device) = lookup_default()
			&& let Some(opened) = try_device(device)?
		{
			return Ok(opened);
		}
		if let Some(selected) = selected
			&& let Some(device) = lookup_selected(selected)
			&& let Some(opened) = try_device(device)?
		{
			return Ok(opened);
		}
	} else {
		if let Some(selected) = selected
			&& let Some(device) = lookup_selected(selected)
			&& let Some(opened) = try_device(device)?
		{
			return Ok(opened);
		}
		if let Some(device) = lookup_default()
			&& let Some(opened) = try_device(device)?
		{
			return Ok(opened);
		}
	}
	for device in enumerate() {
		if let Some(opened) = try_device(device)? {
			return Ok(opened);
		}
	}
	Err(last_error.unwrap_or(empty_error))
}
fn config(device: &cpal::Device, input: bool) -> Result<cpal::SupportedStreamConfig, &'static str> {
	let supported: Vec<_> = if input {
		device
			.supported_input_configs()
			.map_err(|_| "Microphone formats are unavailable")?
			.take(64)
			.collect()
	} else if cfg!(target_os = "windows") {
		// WASAPI advertises converted formats too; enumeration order can pick
		// 16-bit PCM that a driver rejects. Use its native shared-mode mix format
		// below and let Playback handle conversion from our 48 kHz frames.
		Vec::new()
	} else {
		device
			.supported_output_configs()
			.map_err(|_| "Speaker formats are unavailable")?
			.take(64)
			.collect()
	};
	if let Some(config) = supported
		.into_iter()
		.filter(|c| c.channels() > 0 && c.channels() <= 8)
		.filter(|c| supported_format(c.sample_format()))
		.filter_map(|c| c.try_with_sample_rate(48_000))
		.min_by_key(|c| c.channels())
	{
		return Ok(config);
	}
	let config = if input {
		device.default_input_config()
	} else {
		device.default_output_config()
	}
	.map_err(|_| "Default audio format is unavailable")?;
	if config.channels() == 0
		|| config.channels() > 8
		|| !(8_000..=192_000).contains(&config.sample_rate())
		|| !supported_format(config.sample_format())
	{
		return Err("Audio device format is unsupported; choose another device");
	}
	Ok(config)
}
fn supported_format(format: cpal::SampleFormat) -> bool {
	matches!(
		format,
		cpal::SampleFormat::F32
			| cpal::SampleFormat::I16
			| cpal::SampleFormat::I32
			| cpal::SampleFormat::U16
	)
}
fn is_fatal_error(error: &cpal::Error) -> bool {
	!matches!(
		error.kind(),
		cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged
	)
}
fn input_stream<T>(
	device: &cpal::Device,
	config: &cpal::StreamConfig,
	mut capture: Capture,
	gate: Arc<Gate>,
	revision: u64,
) -> Result<cpal::Stream, &'static str>
where
	T: cpal::SizedSample,
	f32: cpal::FromSample<T>,
{
	let channels = usize::from(config.channels);
	let failure = gate.clone();
	device
		.build_input_stream(
			*config,
			move |data: &[T], _| {
				if !data.is_empty() {
					gate.input_callbacks.fetch_add(1, Ordering::Release);
				}
				capture.process(data, channels, &gate);
			},
			move |error| {
				if is_fatal_error(&error) {
					failure
						.input_failed_revision
						.fetch_max(revision, Ordering::AcqRel);
				}
			},
			None,
		)
		.map_err(|_| "Could not open microphone; check device and microphone permission")
}
fn output_stream<T>(
	device: &cpal::Device,
	config: &cpal::StreamConfig,
	mut output: Playback,
	gate: Arc<Gate>,
	revision: u64,
) -> Result<cpal::Stream, &'static str>
where
	T: cpal::SizedSample + cpal::FromSample<f32>,
{
	let channels = usize::from(config.channels);
	let failure = gate.clone();
	device
		.build_output_stream(
			*config,
			move |data: &mut [T], _| {
				output.render(data, channels, &gate);
			},
			move |error| {
				if is_fatal_error(&error) {
					failure
						.failed_revision
						.fetch_max(revision, Ordering::AcqRel);
				}
			},
			None,
		)
		.map_err(|error| match error.kind() {
			cpal::ErrorKind::DeviceBusy => {
				"Could not open speaker device: device is busy; close other audio apps and retry"
			}
			cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated => {
				"Could not open speaker device: device disconnected or changed; select another output"
			}
			cpal::ErrorKind::UnsupportedConfig => {
				"Could not open speaker device: audio format is unsupported; check system sound settings"
			}
			cpal::ErrorKind::PermissionDenied => {
				"Could not open speaker device: system denied audio access"
			}
			_ => "Could not open speaker device: audio driver failed; check system sound settings",
		})
}
fn amplify(sample: f32, gain: f32) -> f32 {
	if sample.is_finite() {
		(sample * gain).clamp(-1.0, 1.0)
	} else {
		0.0
	}
}
// ponytail: linear conversion is a fallback for devices lacking 48 kHz; use a band-limited resampler if aliasing is measured to matter.
struct Capture {
	media_generation: u64,
	previous: Option<f32>,
	phase: f64,
	step: f64,
	frame: Frame,
	index: usize,
	output: rtrb::Producer<CapturedFrame>,
	overrun: bool,
}
impl Capture {
	fn process<T: cpal::SizedSample>(&mut self, data: &[T], channels: usize, gate: &Gate)
	where
		f32: cpal::FromSample<T>,
	{
		let generation = gate.capture_generation.load(Ordering::Acquire);
		if generation != self.media_generation {
			self.media_generation = generation;
			self.reset();
		}
		if !gate.capture() {
			self.reset();
			return;
		}
		for frame in data.chunks_exact(channels) {
			let sample = frame.iter().map(|v| v.to_sample::<f32>()).sum::<f32>() / channels as f32;
			// Keep microphone gain after AEC to avoid clipping the echo before cancellation.
			self.sample(amplify(sample, 1.0));
		}
		if std::mem::take(&mut self.overrun) {
			gate.echo_reset.store(true, Ordering::Release);
		}
	}
	fn new(rate: u32, output: rtrb::Producer<CapturedFrame>) -> Self {
		Self {
			media_generation: 0,
			previous: None,
			phase: 0.0,
			step: f64::from(rate) / 48_000.0,
			frame: [0.0; 960],
			index: 0,
			output,
			overrun: false,
		}
	}
	fn reset(&mut self) {
		self.previous = None;
		self.phase = 0.0;
		self.index = 0;
		self.frame.fill(0.0);
	}
	fn sample(&mut self, sample: f32) {
		if let Some(previous) = self.previous {
			while self.phase < 1.0 {
				self.frame[self.index] = previous + (sample - previous) * self.phase as f32;
				self.index += 1;
				if self.index == 960 {
					self.overrun |= self
						.output
						.push(CapturedFrame {
							generation: self.media_generation,
							pcm: self.frame,
						})
						.is_err();
					self.index = 0;
				}
				self.phase += self.step;
			}
			self.phase -= 1.0;
		}
		self.previous = Some(sample);
	}
}
struct Playback {
	media_generation: u64,
	input: rtrb::Consumer<Frame>,
	reference: Capture,
	frame: Frame,
	index: usize,
	previous: f32,
	next: f32,
	phase: f64,
	step: f64,
}
impl Playback {
	fn render<T: cpal::SizedSample + cpal::FromSample<f32>>(
		&mut self,
		data: &mut [T],
		channels: usize,
		gate: &Gate,
	) {
		let generation = gate.playback_generation.load(Ordering::Acquire);
		if generation != self.media_generation {
			self.media_generation = generation;
			self.reset();
		}
		// Echo reference belongs to the microphone epoch even though muting must not
		// flush playback. Never combine reference samples across capture gate changes.
		let capture_generation = gate.capture_generation.load(Ordering::Acquire);
		if capture_generation != self.reference.media_generation {
			self.reference.media_generation = capture_generation;
			self.reference.reset();
		}
		if !gate.playback() {
			self.reset();
			data.fill(T::from_sample(0.0));
			for _ in data.chunks_exact(channels) {
				self.reference.sample(0.0);
			}
		} else {
			let gain = f32::from(gate.output_gain.load(Ordering::Relaxed)) / 100.0;
			for frame in data.chunks_mut(channels) {
				let sample = amplify(self.sample(), gain);
				frame.fill(T::from_sample(sample));
				// Reference actual output, including gain, underrun silence and resampling.
				self.reference.sample(sample);
			}
		}
		if std::mem::take(&mut self.reference.overrun) {
			gate.echo_reset.store(true, Ordering::Release);
		}
	}
	fn new(
		rate: u32,
		input: rtrb::Consumer<Frame>,
		reference: rtrb::Producer<CapturedFrame>,
	) -> Self {
		Self {
			media_generation: 0,
			input,
			reference: Capture::new(rate, reference),
			frame: [0.0; 960],
			index: 960,
			previous: 0.0,
			next: 0.0,
			phase: 1.0,
			step: 48_000.0 / f64::from(rate),
		}
	}
	fn reset(&mut self) {
		for _ in 0..8 {
			if self.input.pop().is_err() {
				break;
			}
		}
		self.reference.reset();
		self.frame.fill(0.0);
		self.index = 960;
		self.previous = 0.0;
		self.next = 0.0;
		self.phase = 1.0;
	}
	fn pull(&mut self) -> f32 {
		if self.index == 960 {
			self.frame = self.input.pop().unwrap_or([0.0; 960]);
			self.index = 0;
		}
		let value = self.frame[self.index];
		self.index += 1;
		if value.is_finite() {
			value.clamp(-1.0, 1.0)
		} else {
			0.0
		}
	}
	fn sample(&mut self) -> f32 {
		while self.phase >= 1.0 {
			self.previous = self.next;
			self.next = self.pull();
			self.phase -= 1.0;
		}
		let value = self.previous + (self.next - self.previous) * self.phase as f32;
		self.phase += self.step;
		value
	}
}
/// Offline processing exercise: no audio host, native streams or Discord transport.
#[cfg(debug_assertions)]
pub fn debug_processing_check() {
	use model::voice_settings::InputProfile;
	let mut settings = VoiceProcessing::default();
	settings.custom.sensitivity_db = Some(-63);
	settings.profile = InputProfile::Studio;
	assert_eq!(settings.effective(), Processing::studio());
	settings.profile = InputProfile::Custom;
	assert_eq!(settings.effective().sensitivity_db, Some(-63));
	assert!(
		!Processing {
			sensitivity_db: Some(-1000),
			..Processing::default()
		}
		.is_valid()
	);
	for legacy in [false, true] {
		let migrated = VoiceProcessing::from_legacy(legacy).effective();
		assert_eq!(migrated.suppression == NoiseSuppression::RnNoise, legacy);
		assert!(
			migrated.echo_cancellation
				&& !migrated.automatic_gain
				&& migrated.sensitivity_db.is_none()
		);
	}
	let mut gate = crate::activity::InputGate::default();
	let mut quiet = [0.0001; 960];
	assert!(!gate.apply(&mut quiet, Some(-55)) && quiet == [0.0; 960]);
	let mut speech = [0.1; 960];
	assert!(gate.apply(&mut speech, Some(-55)));
	assert!(speech[0] < speech[959]);
	for _ in 0..11 {
		gate.apply(&mut [0.0; 960], Some(-55));
	}
	assert!(!gate.apply(&mut [0.0; 960], Some(-55)));
	let mut quiet = [0.0001; 960];
	assert!(gate.apply(&mut quiet, None) && quiet == [0.0001; 960]);
	let mut dsp = echo::Echo::new();
	dsp.configure(Processing::studio()).unwrap();
	let original = std::array::from_fn(|i| (i as f32 * 0.04).sin() * 0.2);
	let mut frame = original;
	dsp.capture(&mut frame, false).unwrap();
	assert_eq!(frame, original, "Studio must bypass DSP");
	for suppression in [
		NoiseSuppression::RnNoise,
		NoiseSuppression::WebRtc,
		NoiseSuppression::LavaSrV2,
	] {
		dsp.configure(Processing {
			suppression,
			..Processing::default()
		})
		.unwrap();
		for _ in 0..40 {
			let mut frame = original;
			dsp.render(&[0.0; 960]).unwrap();
			dsp.capture(&mut frame, false).unwrap();
			assert!(frame.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
		}
		dsp.reset();
		let mut first = original;
		dsp.capture(&mut first, false).unwrap();
		dsp.reset();
		let mut second = original;
		dsp.capture(&mut second, false).unwrap();
		assert_eq!(first, second, "Reset must discard processor history");
	}
	dsp.configure(Processing::studio()).unwrap();
	let mut frame = original;
	dsp.capture(&mut frame, false).unwrap();
	assert_eq!(
		frame, original,
		"Live switch back to Studio must bypass DSP"
	);
	println!(
		"Offline voice processing passed: profiles, legacy mapping, sensitivity/release, Studio bypass, RNNoise/WebRTC inference and history reset. No devices opened."
	);
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn native_capture_lease_survives_until_the_worker_releases_it() {
		let lease = CaptureLease::acquire().unwrap();
		assert!(CaptureLease::acquire().is_err());
		let (release, wait) = mpsc::sync_channel(1);
		let worker = std::thread::spawn(move || {
			wait.recv().unwrap();
			drop(lease);
		});
		assert!(CaptureLease::acquire().is_err());
		release.send(()).unwrap();
		worker.join().unwrap();
		assert!(CaptureLease::acquire().is_ok());
	}
	fn audio_without_devices() -> Audio {
		let (settings, _) = tokio::sync::watch::channel(Devices::default());
		let (processing, _) =
			tokio::sync::watch::channel(VoiceProcessing::from_legacy(false).effective());
		Audio {
			gate: Arc::new(Gate::default()),
			settings,
			processing,
			thread: std::thread::current(),
			done: None,
		}
	}

	#[test]
	fn shutdown_retains_a_stalled_workers_actual_completion() {
		let mut audio = audio_without_devices();
		let gate = audio.gate.clone();
		let (finished, completion) = mpsc::sync_channel(1);
		audio.done = Some(completion);
		audio.gate.ready.store(true, Ordering::Release);
		let closed = audio.shutdown();
		assert!(gate.stopped.load(Ordering::Acquire));
		assert!(!gate.ready.load(Ordering::Acquire));
		assert_eq!(closed.try_recv(), Err(mpsc::TryRecvError::Empty));
		finished.send(()).unwrap();
		closed.recv_timeout(Duration::from_secs(1)).unwrap();
	}

	#[test]
	fn microphone_open_checks_cancellation_without_requiring_device_acknowledgement() {
		for change in 0..4 {
			let gate = Gate::default();
			gate.ready.store(true, Ordering::Release);
			let revision = gate.revision.load(Ordering::Acquire);
			assert!(!gate.is_ready()); // Device acknowledgement happens after opening.
			assert!(gate.check_input_open(revision).is_ok());
			match change {
				0 => gate.stopped.store(true, Ordering::Release),
				1 => gate.ready.store(false, Ordering::Release),
				2 => gate.revision.store(revision + 1, Ordering::Release),
				_ => gate.input_enabled.store(false, Ordering::Release),
			}
			assert!(gate.check_input_open(revision).is_err());
			// Voice-message recording opens the mic even when PTT (input_enabled) is unheld,
			// while still honoring stop/unready/revision cancellations.
			assert_eq!(
				gate.check_input_open_mode(revision, false).is_ok(),
				change == 3
			);
		}
	}

	#[test]
	fn rapid_mute_toggles_never_flush_playback_and_end_in_the_latest_state() {
		let audio = audio_without_devices();
		let gate = &audio.gate;
		let generations = || {
			(
				gate.capture_generation.load(Ordering::Acquire),
				gate.playback_generation.load(Ordering::Acquire),
			)
		};
		for _ in 0..10 {
			audio.set_controls(true, false);
			audio.set_controls(false, false);
		}
		assert_eq!(generations(), (20, 0));
		assert!(!gate.muted.load(Ordering::Acquire) && !gate.deafened.load(Ordering::Acquire));
		// Repeating the current state is a no-op.
		gate.echo_reset.store(false, Ordering::Release);
		audio.set_controls(false, false);
		assert_eq!(generations(), (20, 0));
		assert!(!gate.echo_reset.load(Ordering::Acquire));
		// Muting never restarts the canceller; only resuming the microphone does.
		audio.set_controls(true, false);
		assert!(!gate.echo_reset.load(Ordering::Acquire));
		// Deafening implies muted; a deafen burst from muted leaves capture untouched.
		for _ in 0..3 {
			audio.set_controls(true, true);
			audio.set_controls(true, false);
		}
		assert_eq!(generations(), (21, 6));
		audio.set_controls(false, true);
		assert!(gate.muted.load(Ordering::Acquire) && gate.deafened.load(Ordering::Acquire));
		audio.set_controls(false, false);
		assert!(!gate.muted.load(Ordering::Acquire) && gate.echo_reset.load(Ordering::Acquire));
	}

	#[test]
	fn speech_mode_changes_retire_capture_but_preserve_playback_and_settings() {
		let audio = audio_without_devices();
		let before = audio.capture_generation();
		let settings = Processing {
			suppression: NoiseSuppression::LavaSrV2,
			..Processing::default()
		};
		audio.set_processing(settings);
		assert_eq!(audio.capture_generation(), before + 1);
		assert!(audio.gate.echo_reset.load(Ordering::Acquire));
		assert_eq!(audio.gate.playback_generation.load(Ordering::Acquire), 0);
		audio.set_processing(settings);
		assert_eq!(audio.capture_generation(), before + 1);
		let saved = serde_json::to_string(&settings).unwrap();
		assert_eq!(
			serde_json::from_str::<Processing>(&saved).unwrap(),
			settings
		);
		audio.set_processing(Processing::studio());
		assert_eq!(audio.capture_generation(), before + 2);
	}

	#[test]
	fn echo_reference_tracks_capture_epochs_without_flushing_playback() {
		let audio = audio_without_devices();
		audio.set_ready(true);
		assert!(
			audio
				.gate
				.acknowledge(audio.gate.revision.load(Ordering::Acquire))
		);
		let (mut send, input) = rtrb::RingBuffer::new(8);
		let (reference, mut received) = rtrb::RingBuffer::new(8);
		send.push([0.25; 960]).unwrap();
		send.push([0.25; 960]).unwrap();
		let mut playback = Playback::new(48_000, input, reference);
		let mut rendered = [0.0_f32; 481];
		playback.render(&mut rendered, 1, &audio.gate);
		assert!(rendered[1..].iter().all(|sample| *sample == 0.25));
		assert!(received.pop().is_err()); // A partial old reference remains buffered.

		audio.set_controls(true, false);
		audio.set_controls(false, false);
		assert_eq!(audio.gate.playback_generation.load(Ordering::Acquire), 0);
		assert_eq!(audio.capture_generation(), 2);
		audio.set_gain(100, 200);
		playback.render(&mut rendered, 1, &audio.gate);
		assert_eq!(rendered, [0.5; 481]); // Neither buffered playback nor queued PCM was flushed.
		assert!(received.pop().is_err()); // Old and new reference samples cannot combine.
		playback.render(&mut [0.0_f32; 480], 1, &audio.gate);
		let reference = received.pop().unwrap();
		assert_eq!(reference.generation, audio.capture_generation());
		assert!(audio.gate.capture_in_generation(reference.generation));
		assert_eq!(reference.pcm, [0.5; 960]);
		assert!(received.pop().is_err());
	}

	#[test]
	fn default_device_polling_preserves_ready_streams_until_a_confirmed_change() {
		let audio = audio_without_devices();
		audio.set_ready(true);
		let revision = audio.gate.revision.load(Ordering::Acquire);
		assert!(audio.gate.acknowledge(revision));
		let mut opened = "pulse:headphones".to_owned();
		let mut reopens = 0;
		// Ten minutes of one-second polls, including transient lookup failures,
		// must leave an established call ready. Then follow one real change once.
		for poll in 0..602 {
			let observed = match poll {
				600.. => Some("pulse:speakers"),
				_ if poll % 3 == 0 => None,
				_ => Some("pulse:headphones"),
			};
			if default_device_changed(None, Some(&opened), || observed.map(str::to_owned)) {
				reopens += 1;
				let next = audio.gate.revision.fetch_add(1, Ordering::AcqRel) + 1;
				assert!(!audio.is_ready());
				opened = observed.unwrap().to_owned();
				assert!(audio.gate.acknowledge(next));
			}
			assert!(audio.is_ready());
			assert_eq!(reopens, usize::from(poll >= 600));
		}
		assert_eq!(audio.gate.revision.load(Ordering::Acquire), revision + 1);
	}

	#[test]
	fn explicit_or_unopened_devices_do_not_query_system_defaults() {
		assert!(!default_device_changed(
			Some("selected"),
			Some("opened"),
			|| { panic!("Explicit device selection must not query the default") }
		));
		assert!(!default_device_changed(None, None, || {
			panic!("Disabled or unavailable input has no active default to follow")
		}));
	}

	#[test]
	fn device_readiness_rejects_stale_open_and_fast_security_transitions() {
		let audio = audio_without_devices();
		audio.set_ready(true);
		let first = audio.gate.revision.load(Ordering::Acquire);
		assert!(!audio.is_ready());
		assert!(audio.gate.acknowledge(first));
		assert!(audio.is_ready() && audio.gate.capture() && audio.gate.playback());
		audio.set_ready(false);
		assert!(!audio.is_ready() && !audio.gate.capture() && !audio.gate.playback());
		audio.set_ready(true); // Worker has not observed the intervening pause.
		let second = audio.gate.revision.load(Ordering::Acquire);
		assert_eq!(first, second); // Established devices survive a security pause.
		assert!(audio.is_ready());
		assert_eq!(audio.gate.capture_generation.load(Ordering::Acquire), 1);
		assert_eq!(audio.gate.playback_generation.load(Ordering::Acquire), 1);
		// A pause while devices are still opening must invalidate their late result.
		audio.gate.acknowledged_revision.store(0, Ordering::Release);
		audio.set_ready(false);
		audio.set_ready(true);
		let pending = audio.gate.revision.load(Ordering::Acquire);
		assert_ne!(second, pending);
		assert!(!audio.gate.acknowledge(second));
		assert!(audio.gate.acknowledge(pending));
		audio.set_ready(true);
		assert_eq!(audio.gate.revision.load(Ordering::Acquire), pending);
		audio.set_devices(Devices::default());
		assert_eq!(audio.gate.revision.load(Ordering::Acquire), pending);
		audio.set_devices(Devices {
			input: Some("synthetic-device".into()),
			output: None,
		});
		let third = audio.gate.revision.load(Ordering::Acquire);
		assert_ne!(pending, third);
		assert!(!audio.is_ready() && !audio.gate.capture());
		assert!(!audio.gate.acknowledge(pending));
		audio.gate.failed_revision.store(pending, Ordering::Release);
		assert!(!audio.is_stopped()); // A retired device cannot fail the new configuration.
		assert!(audio.gate.acknowledge(third));
		assert!(audio.is_ready());
		audio.gate.failed_revision.store(third, Ordering::Release);
		// A failing device pauses media for the reopen; only the worker ending is final.
		assert!(!audio.is_stopped());
		assert!(!audio.is_ready());
	}

	#[test]
	fn listen_only_keeps_playback_without_input_and_mute_does_not_reopen_devices() {
		let audio = audio_without_devices();
		audio.set_input_enabled(false);
		audio.set_ready(true);
		let revision = audio.gate.revision.load(Ordering::Acquire);
		assert!(audio.gate.acknowledge(revision));
		assert!(audio.is_ready() && audio.gate.playback());
		assert!(!audio.gate.capture());
		let (send, mut received) = rtrb::RingBuffer::new(8);
		let mut capture = Capture::new(48_000, send);
		capture.process(&[0.25_f32; 961], 1, &audio.gate);
		assert!(received.pop().is_err());
		audio.set_controls(true, false);
		audio.set_controls(false, false);
		audio.set_input_enabled(false);
		assert_eq!(audio.gate.revision.load(Ordering::Acquire), revision);
		assert!(!audio.gate.capture() && audio.gate.playback());
		audio.set_input_enabled(true);
		let next = audio.gate.revision.load(Ordering::Acquire);
		assert_ne!(next, revision);
		assert!(!audio.is_ready() && !audio.gate.capture());
		assert!(audio.gate.acknowledge(next));
		assert!(audio.gate.capture() && audio.gate.playback());
	}

	#[test]
	fn stage_audience_never_opens_input_and_coalesced_role_changes_retire_pcm() {
		let audio = audio_without_devices();
		audio.set_stage_authorization(0, false);
		audio.set_ready(true);
		let revision = audio.gate.revision.load(Ordering::Acquire);
		assert!(audio.gate.acknowledge(revision));
		assert!(audio.gate.check_input_open(revision).is_err());
		assert!(!audio.gate.capture());
		let (send, mut received) = rtrb::RingBuffer::new(8);
		Capture::new(48_000, send).process(&[0.5_f32; 961], 1, &audio.gate);
		assert!(received.pop().is_err());
		audio.set_stage_authorization(1, true);
		assert!(
			audio
				.gate
				.acknowledge(audio.gate.revision.load(Ordering::Acquire))
		);
		let captured_generation = audio.capture_generation();
		assert!(audio.gate.capture_in_generation(captured_generation));
		// A speaker -> audience -> speaker sequence can be consumed in one UI frame.
		audio.set_stage_authorization(3, true);
		assert!(!audio.gate.capture_in_generation(captured_generation));
		audio.set_stage_authorization(4, false);
		assert!(
			audio
				.gate
				.check_input_open(audio.gate.revision.load(Ordering::Acquire))
				.is_err()
		);
		assert!(!audio.gate.capture());
	}
	#[test]
	fn callback_gain_defaults_clamps_and_sanitizes_without_devices() {
		let audio = audio_without_devices();
		assert_eq!(audio.gate.input_gain.load(Ordering::Relaxed), 100);
		assert_eq!(audio.gate.output_gain.load(Ordering::Relaxed), 100);
		audio.set_ready(true);
		assert!(
			audio
				.gate
				.acknowledge(audio.gate.revision.load(Ordering::Acquire))
		);
		for (percent, expected) in [(0, 0.0), (100, 0.75), (200, 1.0), (u16::MAX, 1.0)] {
			audio.set_gain(percent, percent);
			for sample in [0.75_f32, -0.75] {
				let expected = expected * sample.signum();
				let (send, mut receive) = rtrb::RingBuffer::new(8);
				let mut capture = Capture::new(48_000, send);
				capture.process(&[sample; 961], 1, &audio.gate);
				assert!(receive.pop().unwrap().pcm.iter().all(|s| *s == sample));
				assert_eq!(
					amplify(sample, f32::from(percent.min(200)) / 100.0),
					expected
				);
				let (mut send, receive) = rtrb::RingBuffer::new(8);
				send.push([sample; 960]).unwrap();
				let mut playback = Playback::new(48_000, receive, rtrb::RingBuffer::new(8).0);
				let mut rendered = [0.0_f32; 1920];
				playback.render(&mut rendered, 2, &audio.gate);
				assert_eq!(&rendered[..2], &[0.0, 0.0]);
				assert!(rendered[2..].iter().all(|s| *s == expected));
			}
		}
		for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
			let (send, mut receive) = rtrb::RingBuffer::new(8);
			let mut capture = Capture::new(48_000, send);
			capture.process(&[invalid; 961], 1, &audio.gate);
			assert_eq!(receive.pop().unwrap().pcm, [0.0; 960]);
			let (mut send, receive) = rtrb::RingBuffer::new(8);
			send.push([invalid; 960]).unwrap();
			let mut playback = Playback::new(48_000, receive, rtrb::RingBuffer::new(8).0);
			let mut rendered = [1.0_f32; 960];
			playback.render(&mut rendered, 1, &audio.gate);
			assert_eq!(rendered, [0.0; 960]);
		}
	}

	#[test]
	fn runtime_gain_updates_preserve_gates_and_discard_buffered_audio() {
		let audio = audio_without_devices();
		let (capture_send, mut captured) = rtrb::RingBuffer::new(8);
		let mut capture = Capture::new(48_000, capture_send);
		let (mut playback_send, playback_receive) = rtrb::RingBuffer::new(8);
		let mut playback = Playback::new(48_000, playback_receive, rtrb::RingBuffer::new(8).0);
		let mut rendered = [1.0_f32; 2];
		playback_send.push([0.25; 960]).unwrap();
		capture.process(&[0.25; 961], 1, &audio.gate);
		playback.render(&mut rendered, 1, &audio.gate);
		assert!(captured.pop().is_err());
		assert_eq!(rendered, [0.0; 2]);
		audio.set_ready(true);
		assert!(
			audio
				.gate
				.acknowledge(audio.gate.revision.load(Ordering::Acquire))
		);
		playback.render(&mut rendered, 1, &audio.gate);
		assert_eq!(rendered, [0.0; 2]);

		// The same callback state observes new controls; no stream needs recreation.
		playback.reset();
		playback_send.push([0.25; 960]).unwrap();
		playback.render(&mut rendered, 1, &audio.gate);
		assert_eq!(rendered, [0.0, 0.25]);
		audio.set_gain(200, 0);
		capture.process(&[0.25; 961], 1, &audio.gate);
		assert_eq!(captured.pop().unwrap().pcm, [0.25; 960]);
		playback.render(&mut rendered, 1, &audio.gate);
		assert_eq!(rendered, [0.0; 2]);
		audio.set_gain(0, 200);
		capture.process(&[0.25; 960], 1, &audio.gate);
		let frame = captured.pop().unwrap().pcm;
		assert_eq!(frame, [0.25; 960]); // Microphone gain now follows AEC on the worker.
		playback.render(&mut rendered, 1, &audio.gate);
		assert_eq!(rendered, [0.5; 2]);

		audio.set_controls(true, false);
		capture.process(&[0.75; 961], 1, &audio.gate);
		assert!(captured.pop().is_err());
		playback.render(&mut rendered, 1, &audio.gate);
		// Muting the microphone never drops what you are hearing.
		assert_eq!(rendered, [0.5; 2]);
		audio.set_controls(false, true);
		playback_send.push([0.75; 960]).unwrap();
		capture.process(&[0.75; 961], 1, &audio.gate);
		playback.render(&mut rendered, 1, &audio.gate);
		assert!(captured.pop().is_err());
		assert_eq!(rendered, [0.0; 2]);
		audio.set_controls(false, false);
		audio.set_gain(100, 100);
		capture.process(&[0.25; 961], 1, &audio.gate);
		assert_eq!(captured.pop().unwrap().pcm, [0.25; 960]);
		playback.render(&mut rendered, 1, &audio.gate);
		assert_eq!(rendered, [0.0; 2]);
		audio.gate.stopped.store(true, Ordering::Release);
		capture.process(&[0.75; 961], 1, &audio.gate);
		playback_send.push([0.75; 960]).unwrap();
		playback.render(&mut rendered, 1, &audio.gate);
		assert!(captured.pop().is_err());
		assert_eq!(rendered, [0.0; 2]);
	}

	#[test]
	fn resampling_buffers_and_capture_gate_are_bounded_without_devices() {
		let gate = Gate::default();
		assert!(!gate.capture());
		gate.ready.store(true, Ordering::Release);
		assert!(gate.acknowledge(gate.revision.load(Ordering::Acquire)));
		assert!(gate.capture());
		gate.muted.store(true, Ordering::Release);
		assert!(!gate.capture());
		assert!(gate.playback());
		gate.deafened.store(true, Ordering::Release);
		assert!(!gate.playback());
		for rate in [44_100, 48_000, 96_000] {
			let (send, mut receive) = rtrb::RingBuffer::new(8);
			let mut capture = Capture::new(rate, send);
			let mut count = 0;
			for _ in 0..rate {
				capture.sample(0.25);
				while let Ok(frame) = receive.pop() {
					assert!(frame.pcm.iter().all(|s| (*s - 0.25).abs() < 0.0001));
					count += 960;
				}
			}
			assert!((47_040..=48_000).contains(&count));
		}
		let (mut send, receive) = rtrb::RingBuffer::new(8);
		for _ in 0..8 {
			send.push([0.5; 960]).unwrap();
		}
		assert!(send.push([0.5; 960]).is_err());
		let mut playback = Playback::new(44_100, receive, rtrb::RingBuffer::new(8).0);
		for _ in 0..7000 {
			assert!(playback.sample().is_finite());
		}
		playback.reset();
		assert_eq!(playback.sample(), 0.0);
	}

	#[test]
	fn privacy_generation_rejects_late_pcm_and_survives_device_recovery() {
		let audio = audio_without_devices();
		audio.set_ready(true);
		assert!(
			audio
				.gate
				.acknowledge(audio.gate.revision.load(Ordering::Acquire))
		);
		let (send, mut received) = rtrb::RingBuffer::new(8);
		let mut capture = Capture::new(48_000, send);
		capture.process(&[0.25_f32; 961], 1, &audio.gate);
		let old = received.pop().unwrap();
		assert_eq!(old.generation, audio.capture_generation());
		assert!(audio.gate.capture_in_generation(old.generation));
		audio.set_controls(true, false);
		audio.set_controls(false, false);
		assert!(!audio.gate.capture_in_generation(old.generation));
		capture.process(&[0.75_f32; 961], 1, &audio.gate);
		let current = received.pop().unwrap();
		assert_eq!(current.generation, audio.capture_generation());
		assert!(audio.gate.capture_in_generation(current.generation));
		assert_eq!(current.pcm, [0.75; 960]);
		// Coalesced microphone permission changes invalidate already processed/channel PCM.
		audio.set_input_enabled(false);
		audio.set_input_enabled(true);
		assert_ne!(current.generation, audio.capture_generation());
		assert!(!audio.gate.capture_in_generation(current.generation));
		assert!(
			audio
				.gate
				.acknowledge(audio.gate.revision.load(Ordering::Acquire))
		);
		capture.process(&[0.5_f32; 961], 1, &audio.gate);
		let current = received.pop().unwrap();
		assert_eq!(current.generation, audio.capture_generation());
		assert!(audio.gate.capture_in_generation(current.generation));
		// The worker's recovery revision is independent of the UI privacy generation.
		let revision = audio.gate.revision.fetch_add(1, Ordering::AcqRel) + 1;
		assert!(!audio.gate.capture_in_generation(current.generation));
		assert!(audio.gate.acknowledge(revision));
		assert_eq!(audio.capture_generation(), current.generation);
		assert!(audio.gate.capture_in_generation(current.generation));
		// A lost encryption gate advances privacy even if restored between callbacks.
		audio.set_ready(false);
		audio.set_ready(true);
		assert!(!audio.gate.capture_in_generation(current.generation));
	}

	#[test]
	fn microphone_recovery_preserves_startup_failures() {
		let audio = audio_without_devices();
		audio.set_ready(true);
		let revision = audio.gate.revision.load(Ordering::Acquire);
		assert!(audio.gate.acknowledge(revision));
		let gate = &audio.gate;
		assert!(
			gate.reopen_input::<()>(revision, || Err("unavailable"))
				.is_err()
		);
		assert!(audio.microphone_unavailable());
		assert!(
			gate.reopen_input::<()>(revision, || {
				assert!(
					audio.microphone_unavailable(),
					"A retry keeps the warning up"
				);
				Err("unavailable")
			})
			.is_err()
		);
		assert!(audio.microphone_unavailable());
		// A successful open can still report a fatal error through its callback.
		gate.reopen_input(revision, || {
			gate.input_failed_revision
				.fetch_max(revision, Ordering::AcqRel);
			Ok(())
		})
		.unwrap();
		assert!(audio.microphone_unavailable());
		gate.reopen_input(revision, || Ok(())).unwrap();
		assert!(!audio.microphone_unavailable());

		{
			for non_fatal in [
				cpal::ErrorKind::Xrun,
				cpal::ErrorKind::RealtimeDenied,
				cpal::ErrorKind::DeviceChanged,
			] {
				assert!(!is_fatal_error(&cpal::Error::from(non_fatal)));
			}
			for fatal in [
				cpal::ErrorKind::DeviceNotAvailable,
				cpal::ErrorKind::StreamInvalidated,
				cpal::ErrorKind::PermissionDenied,
				cpal::ErrorKind::DeviceBusy,
			] {
				assert!(is_fatal_error(&cpal::Error::from(fatal)));
			}
		}
	}

	#[test]
	fn stale_input_failure_on_same_revision_is_cleared_before_retry_open() {
		let audio = audio_without_devices();
		audio.set_ready(true);
		let revision = audio.gate.revision.load(Ordering::Acquire);
		assert!(audio.gate.acknowledge(revision));
		let gate = &audio.gate;

		// Simulate an earlier candidate/recovery attempt at the same revision recording
		// a microphone failure before output failed.
		gate.input_failed_revision
			.fetch_max(revision, Ordering::AcqRel);
		assert!(audio.microphone_unavailable());

		// A retry at the same revision clears the stale failure before opening the new input.
		gate.open_input(revision, || Ok(())).unwrap();
		assert_eq!(gate.input_failed_revision.load(Ordering::Acquire), 0);
		assert!(!audio.microphone_unavailable());

		// A real callback failure from the newly opened stream is preserved.
		gate.open_input(revision, || {
			gate.input_failed_revision
				.fetch_max(revision, Ordering::AcqRel);
			Ok(())
		})
		.unwrap();
		assert_eq!(gate.input_failed_revision.load(Ordering::Acquire), revision);
		assert!(audio.microphone_unavailable());

		// Clearing an older revision never wipes a failure recorded for a newer revision.
		let newer = gate.revision.fetch_add(1, Ordering::AcqRel) + 1;
		assert!(gate.acknowledge(newer));
		gate.input_failed_revision
			.fetch_max(newer, Ordering::AcqRel);
		gate.clear_input_failure(revision);
		assert_eq!(gate.input_failed_revision.load(Ordering::Acquire), newer);
		assert!(audio.microphone_unavailable());
	}

	#[test]
	fn unavailable_or_failing_speaker_and_mic_fall_back_to_available_device() {
		// Explicit device succeeds directly without touching default or enumeration.
		let opened = open_from_candidates(
			Some("mic-1"),
			false,
			"empty",
			|| Ok(()),
			|id| (id == "mic-1").then_some("mic-1"),
			|| panic!("default should not be queried when selected opens"),
			|| panic!("enumeration should not run when selected opens"),
			|d| Some((*d).to_owned()),
			|d| Ok(*d),
		);
		assert_eq!(opened, Ok(("mic-1", Some("mic-1".to_owned()))));

		// Missing or oversized selection falls back to default.
		let opened = open_from_candidates(
			Some("missing-mic"),
			false,
			"empty",
			|| Ok(()),
			|_| None::<&str>,
			|| Some("default-mic"),
			|| panic!("enumeration should not run when default opens"),
			|d| Some((*d).to_owned()),
			|d| Ok(*d),
		);
		assert_eq!(opened, Ok(("default-mic", Some("default-mic".to_owned()))));

		let oversized = "x".repeat(1025);
		let opened = open_from_candidates(
			Some(&oversized),
			false,
			"empty",
			|| Ok(()),
			|_| panic!("oversized ID should not reach lookup"),
			|| None::<&str>,
			|| vec!["fallback-1"],
			|d| Some((*d).to_owned()),
			|d| Ok(*d),
		);
		assert_eq!(opened, Ok(("fallback-1", Some("fallback-1".to_owned()))));

		// Failing selected + failing default deduplicate and fall back to first working enumerated device.
		let mut attempts = Vec::new();
		let opened = open_from_candidates(
			Some("broken-selected"),
			false,
			"empty",
			|| Ok(()),
			|_| Some("broken-selected"),
			|| Some("broken-default"),
			|| vec!["broken-selected", "broken-default", "working-device"],
			|d| Some((*d).to_owned()),
			|d| {
				attempts.push(*d);
				if *d == "working-device" {
					Ok(*d)
				} else {
					Err("device failed")
				}
			},
		);
		assert_eq!(
			opened,
			Ok(("working-device", Some("working-device".to_owned())))
		);
		assert_eq!(
			attempts,
			vec!["broken-selected", "broken-default", "working-device"]
		);

		// prefer_default tries default before explicit selection.
		let mut order = Vec::new();
		let opened = open_from_candidates(
			Some("selected-ok"),
			true,
			"empty",
			|| Ok(()),
			|_| Some("selected-ok"),
			|| Some("broken-default"),
			|| vec!["other"],
			|d| Some((*d).to_owned()),
			|d| {
				order.push(*d);
				if *d == "selected-ok" {
					Ok(*d)
				} else {
					Err("default failed")
				}
			},
		);
		assert_eq!(opened, Ok(("selected-ok", Some("selected-ok".to_owned()))));
		assert_eq!(order, vec!["broken-default", "selected-ok"]);

		// Cancellation aborts fallback immediately without trying further devices.
		let cancelled = std::cell::Cell::new(false);
		let mut tried = Vec::new();
		let aborted = open_from_candidates::<&str, &str>(
			Some("first"),
			false,
			"empty",
			|| {
				if cancelled.get() {
					Err("cancelled")
				} else {
					Ok(())
				}
			},
			|_| Some("first"),
			|| Some("second"),
			|| vec!["third"],
			|d| Some((*d).to_owned()),
			|d| {
				tried.push(*d);
				cancelled.set(true);
				Err("open failed")
			},
		);
		assert_eq!(aborted, Err("cancelled"));
		assert_eq!(tried, vec!["first"]);

		// No available devices returns the empty error.
		let none = open_from_candidates::<&str, &str>(
			Some("missing"),
			false,
			"No microphone device is available",
			|| Ok(()),
			|_| None,
			|| None,
			Vec::new,
			|d| Some((*d).to_owned()),
			|d| Ok(*d),
		);
		assert_eq!(none, Err("No microphone device is available"));
	}

	#[cfg(target_os = "windows")]
	#[test]
	fn device_enumeration_and_lookup_work_across_worker_threads() {
		// Mirror the desktop UI thread holding COM while short-lived discovery
		// threads initialize CPAL's global enumerator and exit.
		ensure_host_com();
		let first = std::thread::spawn(devices)
			.join()
			.expect("first device scan thread should not panic");
		if first.is_err() {
			return;
		}
		let selected = std::thread::spawn(|| {
			let list = devices().expect("second worker thread should enumerate audio devices");
			list.outputs.first().map(|(id, _)| id.clone())
		})
		.join()
		.expect("second device scan thread should not panic");
		let third = std::thread::spawn(move || {
			let host = cpal::default_host();
			ensure_host_com();
			assert!(
				host.devices().is_ok(),
				"fresh worker thread should enumerate WASAPI devices after ensure_host_com"
			);
			if let Some(id) = selected {
				let parsed: cpal::DeviceId = id.parse().expect("listed output id should parse");
				assert!(
					host.device_by_id(&parsed).is_some(),
					"listed output device should resolve on a fresh worker thread"
				);
			}
		})
		.join();
		assert!(third.is_ok(), "third worker thread panicked: {third:?}");
	}
}
