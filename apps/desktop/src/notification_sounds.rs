//! One bounded, lazy audio worker. Bundled cues never interrupt attachment playback.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use model::notification_preferences::Sound;
use std::{
	io::Cursor,
	sync::{
		Arc, Mutex,
		atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
		mpsc::{self, SyncSender},
	},
	time::{Duration, Instant},
};

// Each complete ringtone plus a short gap; shared with the automatic call timers.
pub const RING_INTERVAL: Duration = Duration::from_secs(6);
pub const OUTGOING_RING_INTERVAL: Duration = Duration::from_secs(3);

/// A bundled cue, or a slice of already decoded 48 kHz mono PCM (a local preview).
#[derive(Clone)]
pub enum Source {
	Cue(Sound),
	Clip(Arc<[f32]>, std::ops::Range<usize>),
}

type PendingCue = (u64, Source, u8);

/// One replaceable pending cue and one wake token remain buffered while audio work runs.
struct Worker {
	latest: Arc<Mutex<Option<PendingCue>>>,
	wake: SyncSender<()>,
}

fn spawn_worker_with(
	generation: Arc<AtomicU64>,
	status: Arc<AtomicU8>,
	mut play: impl FnMut(u64, Source, u8, &Arc<AtomicU64>, &Arc<AtomicU8>) + Send + 'static,
) -> std::io::Result<Worker> {
	let (wake, receive) = mpsc::sync_channel::<()>(1);
	let latest = Arc::new(Mutex::new(None::<PendingCue>));
	let pending = latest.clone();
	std::thread::Builder::new()
		.name("serein-notification-audio".into())
		.spawn(move || {
			while receive.recv().is_ok() {
				while let Some((request, sound, volume)) =
					pending.lock().ok().and_then(|mut slot| slot.take())
				{
					if generation.load(Ordering::Acquire) != request {
						continue;
					}
					play(request, sound, volume, &generation, &status);
				}
			}
		})?;
	Ok(Worker { latest, wake })
}

#[derive(Default)]
pub struct Sounds {
	worker: Option<Worker>,
	generation: Arc<AtomicU64>,
	status: Arc<AtomicU8>,
}
impl Sounds {
	pub fn status(&self) -> &'static str {
		match self.status.load(Ordering::Acquire) {
			1 => "Playing notification sound...",
			2 => "Audio output unavailable. Check your system sound settings.",
			_ => "",
		}
	}
	pub fn stop(&mut self) {
		self.generation.fetch_add(1, Ordering::AcqRel);
		if let Some(worker) = &self.worker
			&& let Ok(mut slot) = worker.latest.lock()
		{
			*slot = None;
		}
		self.status.store(0, Ordering::Release);
	}
	pub fn play(&mut self, sound: Sound, volume: u8, ctx: &eframe::egui::Context) {
		self.play_source(Source::Cue(sound), volume, ctx);
	}
	/// Replace playback with one source; a newer request or `stop` ends it.
	pub fn play_source(&mut self, sound: Source, volume: u8, ctx: &eframe::egui::Context) {
		if self.worker.is_none() {
			let context = ctx.clone();
			let Ok(worker) = spawn_worker_with(
				self.generation.clone(),
				self.status.clone(),
				move |request, sound, volume, generation, status| {
					let finished = Arc::new(AtomicBool::new(false));
					match open(
						sound,
						volume,
						generation.clone(),
						request,
						status.clone(),
						finished.clone(),
					) {
						Ok((stream, duration)) => {
							let deadline = Instant::now() + duration + Duration::from_secs(2);
							while !finished.load(Ordering::Acquire) && Instant::now() < deadline {
								if generation.load(Ordering::Acquire) != request {
									break;
								}
								std::thread::sleep(Duration::from_millis(20));
							}
							drop(stream);
							if generation.load(Ordering::Acquire) == request {
								let _ = status.compare_exchange(
									1,
									if finished.load(Ordering::Acquire) {
										0
									} else {
										2
									},
									Ordering::AcqRel,
									Ordering::Acquire,
								);
							}
						}
						Err(()) => {
							if generation.load(Ordering::Acquire) == request {
								status.store(2, Ordering::Release);
							}
						}
					}
					context.request_repaint();
				},
			) else {
				self.status.store(2, Ordering::Release);
				return;
			};
			self.worker = Some(worker);
		}
		self.enqueue(sound, volume);
	}
	fn enqueue(&mut self, sound: Source, volume: u8) {
		let request = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
		self.status.store(1, Ordering::Release);
		let worker = self.worker.as_ref().expect("worker started");
		if let Ok(mut slot) = worker.latest.lock() {
			*slot = Some((request, sound, volume));
		} else {
			self.status.store(0, Ordering::Release);
			return;
		}
		if matches!(
			worker.wake.try_send(()),
			Err(mpsc::TrySendError::Disconnected(_))
		) {
			if let Ok(mut slot) = worker.latest.lock() {
				*slot = None;
			}
			self.worker = None;
			self.status.store(0, Ordering::Release);
		}
	}
}
impl Drop for Sounds {
	fn drop(&mut self) {
		self.stop();
	}
}

/// Synthesizes a short, bounded (<= 220 ms) dual-tone or tri-tone stereo cue off the UI thread.
fn synthesize_cue(sound: Sound, rate: u32) -> Result<Vec<[f32; 2]>, ()> {
	if !(8000..=192000).contains(&rate) {
		return Err(());
	}
	// Each segment is (frequency_hz, duration_ms, peak_gain).
	let notes: &[(f32, u32, f32)] = match sound {
		Sound::PttActivate => &[(660.0, 45, 0.22), (880.0, 55, 0.24)],
		Sound::PttDeactivate => &[(620.0, 45, 0.20), (440.0, 55, 0.18)],
		Sound::Disconnect => &[(494.0, 65, 0.26), (370.0, 75, 0.24), (277.0, 80, 0.20)],
		Sound::StreamStarted => &[(523.25, 55, 0.22), (659.25, 55, 0.24), (783.99, 85, 0.26)],
		Sound::StreamEnded => &[(783.99, 55, 0.22), (587.33, 60, 0.20), (440.0, 80, 0.18)],
		Sound::ViewerJoin => &[(587.33, 50, 0.20), (880.0, 70, 0.22)],
		Sound::ViewerLeave => &[(783.99, 50, 0.18), (523.25, 70, 0.18)],
		Sound::Moved => &[(440.0, 55, 0.22), (659.25, 65, 0.24), (587.33, 65, 0.22)],
		Sound::StageInvite => &[(587.33, 60, 0.24), (739.99, 60, 0.25), (880.0, 90, 0.26)],
		_ => return Err(()),
	};
	let total_ms: u32 = notes.iter().map(|(_, ms, _)| *ms).sum();
	let total_frames = ((u64::from(rate) * u64::from(total_ms)) / 1000) as usize;
	let mut out = Vec::with_capacity(total_frames.min(rate as usize));
	for &(freq, ms, gain) in notes {
		let frames = ((u64::from(rate) * u64::from(ms)) / 1000).max(1) as usize;
		let attack = (frames / 8).max(1);
		let release = (frames / 3).max(1);
		for i in 0..frames {
			let env = if i < attack {
				i as f32 / attack as f32
			} else if i + release >= frames {
				(frames - i) as f32 / release as f32
			} else {
				1.0
			};
			let t = i as f32 / rate as f32;
			let phase = 2.0 * std::f32::consts::PI * freq * t;
			// Soft fundamental + gentle second harmonic for a warm notification tone.
			let sample =
				((phase.sin() * 0.82 + (phase * 2.0).sin() * 0.18) * gain * env).clamp(-1.0, 1.0);
			out.push([sample, sample]);
		}
	}
	if out.is_empty() { Err(()) } else { Ok(out) }
}

fn samples(sound: Sound, rate: u32, current: &impl Fn() -> bool) -> Result<Vec<[f32; 2]>, ()> {
	let bytes: &[u8] = match sound {
		Sound::Message => include_bytes!("../../../assets/sounds/discord/message.mp3"),
		Sound::CurrentChannel => {
			include_bytes!("../../../assets/sounds/discord/current-channel.mp3")
		}
		Sound::IncomingRing => include_bytes!("../../../assets/sounds/discord/incoming-ring.mp3"),
		Sound::OutgoingRing => include_bytes!("../../../assets/sounds/discord/outgoing-ring.mp3"),
		Sound::Mute => include_bytes!("../../../assets/sounds/discord/mute.mp3"),
		Sound::Unmute => include_bytes!("../../../assets/sounds/discord/unmute.mp3"),
		Sound::Deafen => include_bytes!("../../../assets/sounds/discord/deafen.mp3"),
		Sound::Undeafen => include_bytes!("../../../assets/sounds/discord/undeafen.mp3"),
		Sound::CameraOn => include_bytes!("../../../assets/sounds/discord/camera-on.mp3"),
		Sound::ScreenShareOn => {
			include_bytes!("../../../assets/sounds/discord/screen-share-on.mp3")
		}
		Sound::UserJoin => include_bytes!("../../../assets/sounds/discord/user-join.mp3"),
		Sound::UserLeave => include_bytes!("../../../assets/sounds/discord/user-leave.mp3"),
		Sound::PttActivate
		| Sound::PttDeactivate
		| Sound::Disconnect
		| Sound::StreamStarted
		| Sound::StreamEnded
		| Sound::ViewerJoin
		| Sound::ViewerLeave
		| Sound::Moved
		| Sound::StageInvite => return synthesize_cue(sound, rate),
	};
	if bytes.len() > 128 * 1024 || !(8000..=192000).contains(&rate) {
		return Err(());
	}
	let mut pcm = Vec::new();
	let mut source_rate = 0;
	crate::audio::decode_stream(
		Box::new(Cursor::new(bytes)),
		current,
		&mut |chunk, channels, rate, _| {
			if channels != 2
				|| !matches!(rate, 44100 | 48000)
				|| (source_rate != 0 && source_rate != rate)
				|| pcm.len() + chunk.len() > rate as usize * 2 * 6
			{
				return Err("Invalid bundled notification sound");
			}
			source_rate = rate;
			pcm.extend(chunk.iter().map(|sample| {
				if sample.is_finite() {
					sample.clamp(-1.0, 1.0)
				} else {
					0.0
				}
			}));
			Ok(())
		},
	)
	.map_err(|_| ())?;
	if !current() || pcm.is_empty() {
		return Err(());
	}
	let frames = pcm.len() / 2;
	// ponytail: linear rate conversion; use a band-limited resampler if quality measurements require it.
	Ok((0..(frames * rate as usize).div_ceil(source_rate as usize))
		.map(|frame| {
			let position = frame as f64 * f64::from(source_rate) / f64::from(rate);
			let index = (position as usize).min(frames - 1);
			let next = (index + 1).min(frames - 1);
			std::array::from_fn(|channel| {
				let a = pcm[index * 2 + channel];
				let b = pcm[next * 2 + channel];
				a + (b - a) * (position - index as f64) as f32
			})
		})
		.collect())
}
/// Convert a bounded slice of 48 kHz mono PCM to stereo frames at the device rate.
fn clip(pcm: &[f32], range: std::ops::Range<usize>, rate: u32) -> Result<Vec<[f32; 2]>, ()> {
	let source = pcm.get(range).ok_or(())?;
	// Ten seconds: previews are at most a 5.2-second selection.
	if source.is_empty() || source.len() > 480_000 || !(8000..=192000).contains(&rate) {
		return Err(());
	}
	let frames = source.len();
	Ok((0..(frames * rate as usize).div_ceil(48_000))
		.map(|frame| {
			let position = frame as f64 * 48_000.0 / f64::from(rate);
			let index = (position as usize).min(frames - 1);
			let next = (index + 1).min(frames - 1);
			let value =
				source[index] + (source[next] - source[index]) * (position - index as f64) as f32;
			let value = if value.is_finite() {
				value.clamp(-1.0, 1.0)
			} else {
				0.0
			};
			[value, value]
		})
		.collect())
}
fn open(
	sound: Source,
	volume: u8,
	generation: Arc<AtomicU64>,
	request: u64,
	status: Arc<AtomicU8>,
	finished: Arc<AtomicBool>,
) -> Result<(cpal::Stream, Duration), ()> {
	let device = cpal::default_host().default_output_device().ok_or(())?;
	let supported = device.default_output_config().map_err(|_| ())?;
	let config = supported.config();
	if !(8000..=192000).contains(&config.sample_rate) || !(1..=8).contains(&config.channels) {
		return Err(());
	}
	let samples = match sound {
		Source::Cue(sound) => samples(sound, config.sample_rate, &|| {
			generation.load(Ordering::Acquire) == request
		})?,
		Source::Clip(pcm, range) => clip(&pcm, range, config.sample_rate)?,
	};
	let duration = Duration::from_secs_f64(samples.len() as f64 / f64::from(config.sample_rate));
	let stream = match supported.sample_format() {
		cpal::SampleFormat::F32 => output::<f32>(
			&device,
			config,
			samples,
			volume,
			(generation, request),
			status,
			finished,
		),
		cpal::SampleFormat::I16 => output::<i16>(
			&device,
			config,
			samples,
			volume,
			(generation, request),
			status,
			finished,
		),
		cpal::SampleFormat::I32 => output::<i32>(
			&device,
			config,
			samples,
			volume,
			(generation, request),
			status,
			finished,
		),
		cpal::SampleFormat::U16 => output::<u16>(
			&device,
			config,
			samples,
			volume,
			(generation, request),
			status,
			finished,
		),
		_ => return Err(()),
	}
	.map_err(|_| ())?;
	stream.play().map_err(|_| ())?;
	Ok((stream, duration))
}
fn output<T: cpal::SizedSample + cpal::FromSample<f32>>(
	device: &cpal::Device,
	config: cpal::StreamConfig,
	samples: Vec<[f32; 2]>,
	volume: u8,
	(generation, request): (Arc<AtomicU64>, u64),
	status: Arc<AtomicU8>,
	finished: Arc<AtomicBool>,
) -> Result<cpal::Stream, cpal::Error> {
	let errors = generation.clone();
	let failed = finished.clone();
	device.build_output_stream(
		config,
		callback::<T>(config, samples, volume, generation, request, finished),
		move |_| {
			failed.store(true, Ordering::Release);
			if errors.load(Ordering::Acquire) == request {
				status.store(2, Ordering::Release);
			}
		},
		None,
	)
}
fn callback<T: cpal::SizedSample + cpal::FromSample<f32>>(
	config: cpal::StreamConfig,
	samples: Vec<[f32; 2]>,
	volume: u8,
	generation: Arc<AtomicU64>,
	request: u64,
	finished: Arc<AtomicBool>,
) -> impl FnMut(&mut [T], &cpal::OutputCallbackInfo) + Send + 'static {
	let mut position = 0;
	let mut end = None;
	let gain = (f32::from(volume) / 100.0).clamp(0.0, 1.0);
	move |data: &mut [T], info| {
		data.fill(T::from_sample(0.0));
		if generation.load(Ordering::Acquire) != request {
			return;
		}
		let timestamp = info.timestamp();
		if end.is_some_and(|end| timestamp.callback >= end) {
			finished.store(true, Ordering::Release);
			return;
		}
		for frame in data.chunks_exact_mut(usize::from(config.channels)) {
			let Some(sample) = samples.get(position) else {
				break;
			};
			if frame.len() == 1 {
				frame[0] = T::from_sample((sample[0] + sample[1]) * 0.5 * gain);
			} else {
				for (target, value) in frame.iter_mut().zip(sample) {
					*target = T::from_sample(*value * gain);
				}
			}
			position += 1;
		}
		if position == samples.len() && end.is_none() {
			// Wait until the final buffer reaches the device, including cold-start latency.
			end = timestamp.playback.checked_add(Duration::from_secs_f64(
				data.len() as f64 / f64::from(config.channels) / f64::from(config.sample_rate),
			));
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn callback_drains_delayed_output_and_cancellation_is_request_local() {
		let config = cpal::StreamConfig {
			channels: 4,
			sample_rate: 8000,
			buffer_size: cpal::BufferSize::Default,
		};
		let generation = Arc::new(AtomicU64::new(1));
		let finished = Arc::new(AtomicBool::new(false));
		let mut render = callback(
			config,
			vec![[0.2, 0.4]; 2],
			100,
			generation.clone(),
			1,
			finished.clone(),
		);
		let info = |callback_ms, playback_ms| {
			cpal::OutputCallbackInfo::new(cpal::OutputStreamTimestamp {
				callback: cpal::StreamInstant::from_millis(callback_ms),
				playback: cpal::StreamInstant::from_millis(playback_ms),
			})
		};
		let mut data = [1.0_f32; 8];
		render(&mut data, &info(0, 1000));
		assert_eq!(data, [0.2, 0.4, 0.0, 0.0, 0.2, 0.4, 0.0, 0.0]);
		render(&mut data, &info(500, 1500));
		assert_eq!(data, [0.0; 8]);
		assert!(!finished.load(Ordering::Acquire));
		render(&mut data, &info(1001, 2001));
		assert!(finished.load(Ordering::Acquire));

		let next_finished = Arc::new(AtomicBool::new(false));
		let mut next = callback(
			cpal::StreamConfig {
				channels: 1,
				..config
			},
			vec![[0.2, 0.4]; 2],
			100,
			generation.clone(),
			2,
			next_finished.clone(),
		);
		generation.store(2, Ordering::Release);
		let mut cancelled = callback(
			config,
			vec![[1.0, 1.0]; 2],
			100,
			generation.clone(),
			1,
			finished,
		);
		cancelled(&mut data, &info(2000, 3000));
		assert_eq!(data, [0.0; 8]);
		assert!(!next_finished.load(Ordering::Acquire));
		next(&mut data[..2], &info(2000, 3000));
		assert_eq!(&data[..2], &[0.3, 0.3]);
	}

	#[test]
	fn clips_resample_a_bounded_slice_and_reject_invalid_ranges() {
		let pcm: Arc<[f32]> = (0..96_000).map(|n| n as f32 / 96_000.0).collect();
		let same = clip(&pcm, 48_000..96_000, 48_000).unwrap();
		assert_eq!(same.len(), 48_000);
		assert_eq!(same[0], [0.5, 0.5]);
		assert_eq!(clip(&pcm, 0..48_000, 24_000).unwrap().len(), 24_000);
		assert_eq!(clip(&pcm, 0..48_000, 96_000).unwrap().len(), 96_000);
		assert!(clip(&pcm, 0..0, 48_000).is_err());
		assert!(clip(&pcm, 90_000..100_000, 48_000).is_err());
		assert!(clip(&vec![0.0; 480_001], 0..480_001, 48_000).is_err());
		assert!(clip(&[f32::NAN; 4], 0..4, 48_000).unwrap()[0][0] == 0.0);
	}

	#[test]
	fn bundled_cues_decode_in_full_at_supported_rates_and_cancel() {
		for rate in [8000, 44100, 48000, 192000] {
			let cues = [
				Sound::Message,
				Sound::CurrentChannel,
				Sound::IncomingRing,
				Sound::Mute,
				Sound::Unmute,
				Sound::Deafen,
				Sound::Undeafen,
				Sound::CameraOn,
				Sound::ScreenShareOn,
				Sound::OutgoingRing,
				Sound::UserJoin,
				Sound::UserLeave,
			]
			.map(|s| samples(s, rate, &|| true).unwrap());
			assert_ne!(cues[0], cues[1]);
			assert_ne!(cues[3], cues[4]);
			assert_ne!(cues[5], cues[6]);
			let expectations = [
				(0.2, 0.5),
				(0.5, 0.9),
				(5.0, 5.6),
				(0.3, 0.6),
				(0.3, 0.6),
				(0.6, 0.9),
				(0.6, 1.0),
				(0.9, 1.1),
				(1.6, 1.9),
				(2.3, 2.6),
				(1.0, 1.2),
				(0.9, 1.1),
			];
			assert!(
				Duration::from_secs_f64(cues[9].len() as f64 / f64::from(rate))
					+ Duration::from_millis(100)
					< OUTGOING_RING_INTERVAL
			);
			for (cue, (min, max)) in cues.iter().zip(expectations) {
				let seconds = cue.len() as f64 / f64::from(rate);
				assert!(
					(min..max).contains(&seconds),
					"unexpected cue duration {seconds}"
				);
				assert!(cue.len() <= rate as usize * 6);
				assert!(
					cue.iter()
						.flatten()
						.all(|s| s.is_finite() && s.abs() <= 1.0)
				);
				assert!(cue.iter().flatten().any(|s| s.abs() > 0.01));
				assert!(
					Duration::from_secs_f64(seconds) + Duration::from_millis(100) < RING_INTERVAL
				);
			}
		}
		assert!(samples(Sound::Message, 48000, &|| false).is_err());
		assert!(samples(Sound::Message, 0, &|| true).is_err());
	}

	#[test]
	fn synthesized_wave_c_cues_are_distinct_bounded_and_finite() {
		let wave_c = [
			Sound::PttActivate,
			Sound::PttDeactivate,
			Sound::Disconnect,
			Sound::StreamStarted,
			Sound::StreamEnded,
			Sound::ViewerJoin,
			Sound::ViewerLeave,
			Sound::Moved,
			Sound::StageInvite,
		];
		for rate in [8000, 44100, 48000, 192000] {
			let rendered: Vec<Vec<[f32; 2]>> = wave_c
				.iter()
				.map(|&cue| samples(cue, rate, &|| true).unwrap())
				.collect();
			for pcm in &rendered {
				let seconds = pcm.len() as f64 / f64::from(rate);
				assert!((0.05..=0.30).contains(&seconds), "cue duration {seconds}s");
				assert!(
					pcm.iter()
						.flatten()
						.all(|s| s.is_finite() && s.abs() <= 1.0)
				);
				assert!(pcm.iter().flatten().any(|s| s.abs() > 0.01));
			}
			// Activate/Deactivate, StreamStarted/Ended, and ViewerJoin/Leave must sound distinct.
			assert_ne!(rendered[0], rendered[1]);
			assert_ne!(rendered[3], rendered[4]);
			assert_ne!(rendered[5], rendered[6]);
		}
		assert!(samples(Sound::PttActivate, 0, &|| true).is_err());
	}

	#[test]
	fn rapid_back_to_back_cues_replace_pending_slot_without_dropping_latest() {
		let (started_send, started_recv) = mpsc::sync_channel(1);
		let (release_send, release_recv) = mpsc::sync_channel(1);
		let (played_send, played_recv) = mpsc::channel();
		let generation = Arc::new(AtomicU64::new(0));
		let status = Arc::new(AtomicU8::new(0));
		let mut first = true;
		let worker = spawn_worker_with(
			generation.clone(),
			status.clone(),
			move |request, sound, volume, _, _| {
				if first {
					first = false;
					started_send.send(request).unwrap();
					release_recv.recv_timeout(Duration::from_secs(3)).unwrap();
				}
				let cue = match sound {
					Source::Cue(cue) => cue,
					Source::Clip(..) => panic!("expected bundled cue"),
				};
				played_send.send((request, cue, volume)).unwrap();
			},
		)
		.unwrap();
		let mut sounds = Sounds {
			worker: Some(worker),
			generation,
			status,
		};
		sounds.enqueue(Source::Cue(Sound::Message), 50);
		assert_eq!(
			started_recv.recv_timeout(Duration::from_secs(3)).unwrap(),
			1
		);
		// Rapid back-to-back cues while cue 1 is active must keep the latest cue instead of dropping both.
		sounds.enqueue(Source::Cue(Sound::Mute), 60);
		sounds.enqueue(Source::Cue(Sound::Unmute), 70);
		sounds.enqueue(Source::Cue(Sound::Deafen), 80);
		sounds.enqueue(Source::Cue(Sound::Undeafen), 90);
		release_send.send(()).unwrap();
		let first_played = played_recv.recv_timeout(Duration::from_secs(3)).unwrap();
		assert_eq!(first_played, (1, Sound::Message, 50));
		let latest_played = played_recv.recv_timeout(Duration::from_secs(3)).unwrap();
		assert_eq!(latest_played, (5, Sound::Undeafen, 90));
		drop(sounds);
		assert_eq!(
			played_recv.recv_timeout(Duration::from_secs(3)),
			Err(mpsc::RecvTimeoutError::Disconnected)
		);
	}
}
