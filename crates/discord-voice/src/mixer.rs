//! One bounded decoder and reorder window per authenticated remote speaker.
use crate::{Frame, crypto::MAX_PARTICIPANTS, jitter::Jitter};
use opus2::{Channels, Decoder};

struct Speaker {
	user: u64,
	ssrc: u32,
	decoder: Decoder,
	jitter: Jitter,
	pcm: Box<[f32; 5760]>,
	offset: usize,
	length: usize,
	activity: u8,
	priority: bool,
	retiring: bool,
	/// Current smoothed per-user gain (initialized on first frame to avoid fade-in clicks).
	gain: Option<f32>,
	duck_gain: f32,
	/// Timestamp of the next sample in the current decoded packet.
	timestamp: Option<u32>,
	diagnostics: crate::connection_diagnostics::AudioMonitor,
}
pub(crate) struct Mixer {
	speakers: Vec<Speaker>,
	aux_duck_gain: f32,
}
impl Default for Mixer {
	fn default() -> Self {
		Self {
			speakers: Vec::new(),
			aux_duck_gain: 1.0,
		}
	}
}
impl Mixer {
	pub fn announce(&mut self, user: u64, ssrc: u32) -> Result<(), &'static str> {
		// SSRC 0 is never a valid audio source (Discord sends audio_ssrc: 0 in video-clear Op 12);
		// ignore it so existing speakers are never wiped or collided across participants.
		if ssrc == 0 {
			return Ok(());
		}
		if self
			.speakers
			.iter()
			.any(|s| s.ssrc == ssrc && s.user != user)
		{
			return Err("Voice SSRC belongs to another participant");
		}
		if let Some(existing) = self
			.speakers
			.iter_mut()
			.find(|s| s.user == user && s.ssrc == ssrc)
		{
			existing.retiring = false;
			return Ok(());
		}
		self.remove(user);
		if self.speakers.len() >= MAX_PARTICIPANTS - 1 {
			return Err("Voice decoder budget exceeded");
		}
		self.speakers.push(Speaker {
			user,
			ssrc,
			decoder: Decoder::new(48_000, Channels::Mono)
				.map_err(|_| "Opus decoder initialization failed")?,
			jitter: Jitter::default(),
			pcm: Box::new([0.0; 5760]),
			offset: 0,
			length: 0,
			activity: 0,
			priority: false,
			retiring: false,
			gain: None,
			duck_gain: 1.0,
			timestamp: None,
			diagnostics: Default::default(),
		});
		Ok(())
	}
	pub fn set_priority(&mut self, user: u64, priority: bool) {
		if let Some(speaker) = self.speakers.iter_mut().find(|s| s.user == user) {
			speaker.priority = priority;
		}
	}
	/// Mark a Stage speaker as retiring so buffered jitter/PCM drains smoothly before removal.
	pub fn retire(&mut self, user: u64) {
		if let Some(speaker) = self.speakers.iter_mut().find(|s| s.user == user) {
			speaker.retiring = true;
		}
	}
	/// Drop retiring speakers whose buffered PCM and jitter packets have finished draining,
	/// returning their user IDs so Stage source tracking stays in sync.
	pub fn prune_retired(&mut self) -> Vec<u64> {
		let mut removed = Vec::new();
		self.speakers.retain(|s| {
			if s.retiring && s.offset == s.length && s.jitter.is_empty() {
				removed.push(s.user);
				false
			} else {
				true
			}
		});
		removed
	}
	/// Apply smooth 5 ms (240 sample) auxiliary ducking ramp to watched stream / soundboard audio.
	pub fn ramp_aux_duck(&mut self, frame: &mut Frame, target_duck: f32) {
		let target = if target_duck.is_finite() {
			target_duck.clamp(0.0, 1.0)
		} else {
			1.0
		};
		let step = 1.0 / 240.0;
		for sample in frame.iter_mut() {
			if self.aux_duck_gain < target {
				self.aux_duck_gain = (self.aux_duck_gain + step).min(target);
			} else if self.aux_duck_gain > target {
				self.aux_duck_gain = (self.aux_duck_gain - step).max(target);
			}
			*sample = if sample.is_finite() {
				(*sample * self.aux_duck_gain).clamp(-1.0, 1.0)
			} else {
				0.0
			};
		}
	}
	/// Advance auxiliary ducking ramp smoothly when no auxiliary frame is currently playing.
	pub fn step_aux_duck(&mut self, target_duck: f32) {
		let target = if target_duck.is_finite() {
			target_duck.clamp(0.0, 1.0)
		} else {
			1.0
		};
		// One 20 ms tick (960 samples) covers 4x the 5 ms ramp window.
		self.aux_duck_gain = target;
	}
	pub fn remove(&mut self, user: u64) {
		self.speakers.retain(|s| s.user != user);
	}
	pub fn user(&self, ssrc: u32) -> Option<u64> {
		self.speakers
			.iter()
			.find(|s| s.ssrc == ssrc)
			.map(|s| s.user)
	}
	pub fn ssrc(&self, user: u64) -> Option<u32> {
		self.speakers
			.iter()
			.find(|s| s.user == user)
			.map(|s| s.ssrc)
	}
	pub fn received(
		&mut self,
		ssrc: u32,
		sequence: u16,
		timestamp: u32,
		bytes: usize,
		now: std::time::Instant,
	) {
		if let Some(speaker) = self.speakers.iter_mut().find(|s| s.ssrc == ssrc) {
			speaker
				.diagnostics
				.packet(sequence, Some(timestamp), bytes, now);
		}
	}
	pub fn diagnostics(
		&self,
	) -> impl Iterator<Item = (u64, model::voice_diagnostics::AudioStatistics)> + '_ {
		self.speakers
			.iter()
			.map(|speaker| (speaker.user, speaker.diagnostics.snapshot()))
	}

	pub fn push(&mut self, ssrc: u32, sequence: u16, opus: Vec<u8>) {
		if let Some(speaker) = self.speakers.iter_mut().find(|s| s.ssrc == ssrc) {
			speaker.jitter.push(sequence, opus);
		}
	}
	pub fn push_timed(&mut self, ssrc: u32, sequence: u16, timestamp: u32, opus: Vec<u8>) {
		if let Some(speaker) = self.speakers.iter_mut().find(|s| s.ssrc == ssrc) {
			speaker.jitter.push_timed(sequence, Some(timestamp), opus);
		}
	}
	pub fn clear(&mut self) {
		self.aux_duck_gain = 1.0;
		for speaker in &mut self.speakers {
			speaker.jitter.clear();
			speaker.pcm.fill(0.0);
			speaker.offset = 0;
			speaker.length = 0;
			speaker.activity = 0;
			speaker.priority = false;
			speaker.gain = None;
			speaker.duck_gain = 1.0;
			speaker.timestamp = None;
			speaker.diagnostics.reset_timing();
		}
	}
	pub fn speaking(&self) -> impl Iterator<Item = u64> + '_ {
		self.speakers
			.iter()
			.filter(|s| s.activity > 0)
			.map(|s| s.user)
	}
	/// Mix one 20ms frame, preserving up to 120ms packets without bursting playback queues.
	#[cfg(test)]
	pub fn pop(&mut self) -> (Option<Frame>, bool) {
		self.pop_with_volumes(&[])
	}
	#[cfg(test)]
	pub fn pop_with_volumes(&mut self, volumes: &[(u64, u16)]) -> (Option<Frame>, bool) {
		let (frame, heard, _, _) =
			self.pop_timed_with_attenuation(volumes, false, false, crate::Attenuation::default());
		(frame, heard)
	}
	/// Allocation-free mix with smooth attenuation (ducking) and Priority Speaker scaling.
	/// Returns `(mixed_frame, heard_remote_audio, auxiliary_duck_scale)`.
	pub fn pop_with_attenuation(
		&mut self,
		volumes: &[(u64, u16)],
		local_speaking: bool,
		local_priority: bool,
		attenuation: crate::Attenuation,
	) -> (Option<Frame>, bool, f32) {
		let (frame, heard, _, aux_duck) =
			self.pop_timed_with_attenuation(volumes, local_speaking, local_priority, attenuation);
		(frame, heard, aux_duck)
	}
	/// Timing is meaningful only when exactly one timestamped source contributes.
	pub fn pop_timed(&mut self) -> (Option<Frame>, bool, Option<(u64, u32)>) {
		let (frame, heard, timing, _) =
			self.pop_timed_with_attenuation(&[], false, false, crate::Attenuation::default());
		(frame, heard, timing)
	}
	fn pop_timed_with_attenuation(
		&mut self,
		volumes: &[(u64, u16)],
		local_speaking: bool,
		local_priority: bool,
		attenuation: crate::Attenuation,
	) -> (Option<Frame>, bool, Option<(u64, u32)>, f32) {
		let mut output = [0.0; 960];
		let mut active = false;
		let mut heard = false;
		let mut timing = None;
		let mut mixed_timing = false;
		let duck_percent = attenuation.percent.min(100);
		let duck_scale = 1.0 - f32::from(duck_percent) / 100.0;
		let any_remote_priority = self
			.speakers
			.iter()
			.any(|s| s.priority && (s.activity > 0 || s.length > s.offset || !s.jitter.is_empty()));
		let priority_active =
			attenuation.priority_speaker && (local_priority || any_remote_priority);
		let priority_duck_scale = if duck_percent > 0 { duck_scale } else { 0.5 };
		for speaker in &mut self.speakers {
			let base_gain = f32::from(
				volumes
					.iter()
					.take(64)
					.find(|(user, _)| *user == speaker.user)
					.map_or(100, |(_, percent)| (*percent).min(200)),
			) / 100.0;
			let current_gain = speaker.gain.get_or_insert(base_gain);
			let target_duck = if priority_active && !speaker.priority {
				priority_duck_scale
			} else if duck_percent > 0
				&& attenuation.when_i_speak
				&& local_speaking
				&& !speaker.priority
			{
				duck_scale
			} else {
				1.0
			};
			let mut energy = 0.0;
			let mut filled = 0;
			let mut decoded = 0;
			while filled < output.len() {
				if speaker.offset == speaker.length {
					// The shortest supported packet is 2.5ms: at most eight decodes per tick.
					if decoded == 8 {
						break;
					}
					if speaker.retiring && speaker.jitter.is_empty() {
						break;
					}
					let Some((opus, timestamp)) = speaker.jitter.pop_timed() else {
						break;
					};
					decoded += 1;
					if opus.is_empty() {
						speaker.diagnostics.concealed =
							speaker.diagnostics.concealed.saturating_add(1);
					}
					let limit = if opus.is_empty() {
						// Preserve the lost packet duration; long concealment drains over 20ms ticks.
						speaker
							.decoder
							.get_last_packet_duration()
							.unwrap_or(960)
							.clamp(120, 5760) as usize
					} else {
						speaker.pcm.len()
					};
					let Ok(length) =
						speaker
							.decoder
							.decode_float(&opus, &mut speaker.pcm[..limit], false)
					else {
						speaker.diagnostics.errors = speaker.diagnostics.errors.saturating_add(1);
						continue;
					};
					if !opus.is_empty() {
						speaker.diagnostics.decoded = speaker.diagnostics.decoded.saturating_add(1);
					}
					if timestamp.is_some() || !opus.is_empty() {
						speaker.timestamp = timestamp;
					}
					speaker.offset = 0;
					speaker.length = length;
					heard |= !opus.is_empty() && opus != davey::OPUS_SILENCE_PACKET;
				}
				let count = (output.len() - filled).min(speaker.length - speaker.offset);
				if count > 0 && filled == 0 {
					match (timing, speaker.timestamp) {
						(None, Some(timestamp)) => timing = Some((speaker.user, timestamp)),
						_ => mixed_timing = true,
					}
				}
				speaker.timestamp = speaker
					.timestamp
					.map(|timestamp| timestamp.wrapping_add(count as u32));
				for (mixed, sample) in output[filled..filled + count]
					.iter_mut()
					.zip(&speaker.pcm[speaker.offset..speaker.offset + count])
				{
					// Smooth 5 ms (240 sample) ramp prevents clicks on ducking and volume transitions.
					let step = 1.0 / 240.0;
					if speaker.duck_gain < target_duck {
						speaker.duck_gain = (speaker.duck_gain + step).min(target_duck);
					} else if speaker.duck_gain > target_duck {
						speaker.duck_gain = (speaker.duck_gain - step).max(target_duck);
					}
					let gain_step = 2.0 / 240.0;
					if *current_gain < base_gain {
						*current_gain = (*current_gain + gain_step).min(base_gain);
					} else if *current_gain > base_gain {
						*current_gain = (*current_gain - gain_step).max(base_gain);
					}
					if sample.is_finite() {
						*mixed += sample * *current_gain * speaker.duck_gain;
						energy += sample * sample;
					}
				}
				speaker.offset += count;
				filled += count;
				active |= count != 0;
			}
			speaker.activity = crate::activity::hold(energy, speaker.activity);
		}
		let any_remote_speaking = self.speakers.iter().any(|s| s.activity > 0);
		let aux_duck = if priority_active {
			priority_duck_scale
		} else if duck_percent > 0
			&& ((attenuation.when_i_speak && local_speaking)
				|| (attenuation.when_others_speak && any_remote_speaking))
		{
			duck_scale
		} else {
			1.0
		};
		// ponytail: hard limiting bounds simultaneous speakers; add a soft limiter if clipping is audible.
		output
			.iter_mut()
			.for_each(|sample| *sample = sample.clamp(-1.0, 1.0));
		(
			active.then_some(output),
			heard,
			timing.filter(|_| !mixed_timing),
			aux_duck,
		)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use opus2::{Application, Encoder};
	#[test]
	fn participant_audio_counters_follow_real_decode_and_concealment_without_crossing_sources() {
		let mut mixer = Mixer::default();
		mixer.announce(1, 11).unwrap();
		mixer.announce(2, 22).unwrap();
		let packet = opus(0.03);
		mixer.push(11, 7, packet);
		for _ in 0..4 {
			mixer.pop();
		}
		let peers: Vec<_> = mixer.diagnostics().collect();
		let first = peers.iter().find(|(user, _)| *user == 1).unwrap().1;
		assert_eq!(
			(first.decoded, first.concealed, first.decoder_errors),
			(1, 1, 0)
		);
		let second = peers.iter().find(|(user, _)| *user == 2).unwrap().1;
		assert_eq!(
			(second.decoded, second.concealed, second.decoder_errors),
			(0, 0, 0)
		);
		mixer.announce(1, 33).unwrap();
		let first = mixer.diagnostics().find(|(user, _)| *user == 1).unwrap().1;
		assert_eq!((first.decoded, first.concealed), (0, 0));
		mixer.remove(1);
		assert_eq!(mixer.diagnostics().count(), 1);
	}
	fn opus(frequency: f32) -> Vec<u8> {
		let mut encoder = Encoder::new(48_000, Channels::Mono, Application::Voip).unwrap();
		let pcm: Frame = std::array::from_fn(|i| (i as f32 * frequency).sin() * 0.2);
		let mut encoded = [0; 1275];
		let length = encoder.encode_float(&pcm, &mut encoded).unwrap();
		encoded[..length].to_vec()
	}
	#[test]
	fn initial_reordering_reaches_the_mixer_in_timestamp_order() {
		let mut mixer = Mixer::default();
		mixer.announce(1, 11).unwrap();
		let packet = opus(0.03);
		mixer.push_timed(11, 102, 1920, packet.clone());
		mixer.push_timed(11, 101, 960, packet);
		assert!(mixer.pop_timed().0.is_none());
		assert!(mixer.pop_timed().0.is_none());
		let (first, _, timing) = mixer.pop_timed();
		assert!(first.is_some());
		assert_eq!(timing, Some((1, 960)));
		let (second, _, timing) = mixer.pop_timed();
		assert!(second.is_some());
		assert_eq!(timing, Some((1, 1920)));
	}
	#[test]
	fn independent_streams_mix_on_one_clock_and_release_on_leave() {
		let mut together = Mixer::default();
		let mut alice = Mixer::default();
		let mut bob = Mixer::default();
		for (user, ssrc, single, frequency) in [(1, 11, &mut alice, 0.03), (2, 22, &mut bob, 0.08)]
		{
			together.announce(user, ssrc).unwrap();
			single.announce(user, ssrc).unwrap();
			// Same sequence from separate SSRCs must never collide or share decoder state.
			let packet = opus(frequency);
			together.push(ssrc, 7, packet.clone());
			single.push(ssrc, 7, packet);
		}
		assert!(together.announce(3, 11).is_err());
		for _ in 0..2 {
			assert!(together.pop().0.is_none());
			assert!(alice.pop().0.is_none());
			assert!(bob.pop().0.is_none());
		}
		let mixed = together.pop().0.unwrap();
		let a = alice.pop().0.unwrap();
		let b = bob.pop().0.unwrap();
		assert!(a.iter().any(|s| s.abs() > 0.01));
		assert!(b.iter().any(|s| s.abs() > 0.01));
		for i in 0..960 {
			assert!((mixed[i] - (a[i] + b[i]).clamp(-1.0, 1.0)).abs() < 0.0001);
		}
		together.remove(1);
		assert_eq!(together.user(11), None);
		together.clear();
		assert!(together.pop().0.is_none());
		for user in 3..65 {
			together.announce(user, user as u32 + 100).unwrap();
		}
		assert!(together.announce(65, 165).is_err());
		assert_eq!(together.speakers.len(), 63);

		{
			let mut mixer = Mixer::default();
			mixer.announce(1, 11).unwrap();
			mixer.announce(2, 22).unwrap();
			for (volumes, expected) in [
				(vec![], 0.3),
				(vec![(1, 0)], 0.2),
				(vec![(1, 50), (2, 200)], 0.45),
				(vec![(1, 200), (2, 0)], 0.2),
				(vec![(1, 0), (2, 0)], 0.0),
				(vec![(99, 0)], 0.3),
				(vec![(1, u16::MAX)], 0.4),
			] {
				for speaker in &mut mixer.speakers {
					speaker.pcm.fill(speaker.user as f32 * 0.1);
					speaker.timestamp = None;
					speaker.gain = None;
					speaker.diagnostics.reset_timing();
					speaker.offset = 0;
					speaker.length = 960;
				}
				let frame = mixer.pop_with_volumes(&volumes).0.unwrap();
				assert!(
					frame
						.iter()
						.all(|sample| (*sample - expected).abs() < 0.0001)
				);
				assert_eq!(mixer.speaking().count(), 2);
			}
			for speaker in &mut mixer.speakers {
				speaker.pcm.fill(0.8);
				speaker.offset = 0;
			}
			assert!(
				mixer
					.pop_with_volumes(&[(1, 200)])
					.0
					.unwrap()
					.iter()
					.all(|s| *s == 1.0)
			);
		}
	}
	#[test]
	fn stream_timestamps_follow_long_packets_wrap_loss_and_mixed_sources() {
		let mut mixer = Mixer::default();
		mixer.announce(1, 11).unwrap();
		let mut encoder = Encoder::new(48_000, Channels::Mono, Application::Audio).unwrap();
		let pcm: Vec<_> = (0..2880).map(|i| (i as f32 * 0.04).sin() * 0.2).collect();
		let mut packet = [0; 1275];
		let len = encoder.encode_float(&pcm, &mut packet).unwrap();
		let origin = u32::MAX - 1439;
		for (sequence, offset) in [(u16::MAX, 0), (1, 5760), (0, 2880)] {
			mixer.push_timed(
				11,
				sequence,
				origin.wrapping_add(offset),
				packet[..len].to_vec(),
			);
		}
		assert!(mixer.pop_timed().0.is_none());
		assert!(mixer.pop_timed().0.is_none());
		for tick in 0..12 {
			// The missing fourth packet uses bounded PLC and continues the last RTP clock.
			let (frame, _, timestamp) = mixer.pop_timed();
			assert!(frame.is_some());
			assert_eq!(timestamp, Some((1, origin.wrapping_add(tick * 960))));
		}
		mixer.announce(2, 22).unwrap();
		mixer.push_timed(22, 0, 55, opus(0.02));
		for _ in 0..2 {
			mixer.pop_timed();
		}
		assert!(
			mixer.pop_timed().2.is_none(),
			"mixed sources cannot claim one common clock"
		);
		mixer.clear();
		assert!(mixer.pop_timed().0.is_none());
		assert!(
			mixer
				.speakers
				.iter()
				.all(|speaker| speaker.timestamp.is_none())
		);
		mixer.remove(1);
		assert_eq!(mixer.user(11), None);
	}
	#[test]
	fn short_packets_fill_realtime_ticks_without_silence_or_reorder_starvation() {
		for samples in [120, 240, 480, 960, 2880] {
			let mut mixer = Mixer::default();
			mixer.announce(1, 11).unwrap();
			let mut encoder = Encoder::new(48_000, Channels::Mono, Application::Audio).unwrap();
			let mut reference = Decoder::new(48_000, Channels::Mono).unwrap();
			let mut expected = std::collections::VecDeque::new();
			let mut sequence = 0;
			let mut played = 0;
			for tick in 0..18 {
				// Packets arrive at their actual duration, before the shared 20ms playout tick.
				let packets = if samples <= 960 {
					960 / samples
				} else {
					usize::from(tick % 3 == 0)
				};
				for _ in 0..packets {
					let pcm: Vec<_> = (0..samples)
						.map(|index| {
							((usize::from(sequence) * samples + index) as f32 * 0.037).sin() * 0.2
						})
						.collect();
					let mut encoded = [0; 1275];
					let len = encoder.encode_float(&pcm, &mut encoded).unwrap();
					let packet = &encoded[..len];
					let mut decoded = [0.0; 5760];
					let length = reference.decode_float(packet, &mut decoded, false).unwrap();
					assert_eq!(length, samples);
					expected.extend(decoded[..length].iter().copied());
					mixer.push(11, sequence, packet.to_vec());
					sequence = sequence.wrapping_add(1);
				}
				if let Some(frame) = mixer.pop().0 {
					played += 1;
					for actual in frame {
						let expected = expected
							.pop_front()
							.expect("playout cannot outrun received PCM");
						assert!(
							(actual - expected).abs() < 0.0001,
							"duration={samples} tick={tick}"
						);
					}
				}
			}
			assert!(
				played >= 16,
				"duration={samples}: short packets must not starve"
			);
		}
	}

	#[test]
	fn long_opus_packet_above_single_frame_limit_plays_through_the_mixer() {
		let mut encoder = Encoder::new(48_000, Channels::Mono, Application::Audio).unwrap();
		encoder.set_bitrate(opus2::Bitrate::Bits(128_000)).unwrap();
		encoder.set_vbr(false).unwrap();
		let input: Vec<f32> = (0..2880).map(|i| (i as f32 * 0.037).sin() * 0.2).collect();
		let mut first = [0; 1275];
		let length = encoder.encode_float(&input, &mut first).unwrap();
		let mut packet = [0; crate::crypto::MAX_PACKET];
		let length = opus2::Repacketizer::new()
			.unwrap()
			.combine(&[&first[..length], &first[..length]], &mut packet)
			.unwrap();
		assert!((1276..=crate::crypto::MAX_PACKET).contains(&length));
		let mut expected = [0.0; 5760];
		assert_eq!(
			Decoder::new(48_000, Channels::Mono)
				.unwrap()
				.decode_float(&packet[..length], &mut expected, false)
				.unwrap(),
			expected.len()
		);
		let mut mixer = Mixer::default();
		mixer.announce(1, 11).unwrap();
		mixer.push_timed(11, 7, 12_000, packet[..length].to_vec());
		assert!(mixer.pop_timed().0.is_none());
		assert!(mixer.pop_timed().0.is_none());
		for (index, expected) in expected.as_chunks::<960>().0.iter().enumerate() {
			let (frame, _, timing) = mixer.pop_timed();
			let frame = frame.expect("each 20ms part must reach playback");
			assert_eq!(timing, Some((1, 12_000 + index as u32 * 960)));
			for (actual, expected) in frame.iter().zip(expected) {
				assert!((actual - expected.clamp(-1.0, 1.0)).abs() < 0.0001);
			}
		}
	}

	#[test]
	fn packet_loss_preserves_short_and_long_packet_timing() {
		for samples in [240, 2880, 5760] {
			let mut mixer = Mixer::default();
			mixer.announce(1, 11).unwrap();
			let mut encoder = Encoder::new(48_000, Channels::Mono, Application::Audio).unwrap();
			encoder.set_bitrate(opus2::Bitrate::Bits(32_000)).unwrap();
			let mut reference = Decoder::new(48_000, Channels::Mono).unwrap();
			let mut expected = Vec::new();
			for sequence in 0..4 {
				let mut encoded = [0; 1275];
				let input: Vec<f32> = (0..samples.min(2880))
					.map(|i| (i as f32 * 0.037).sin() * 0.2)
					.collect();
				let mut len = encoder.encode_float(&input, &mut encoded).unwrap();
				if samples == 5760 {
					// A valid 120ms Opus packet can aggregate two matching 60ms packets.
					let packet = encoded[..len].to_vec();
					len = opus2::Repacketizer::new()
						.unwrap()
						.combine(&[&packet, &packet], &mut encoded)
						.unwrap();
				}
				let mut decoded = vec![0.0; samples];
				let packet = if sequence == 1 {
					&[][..]
				} else {
					&encoded[..len]
				};
				assert_eq!(
					reference.decode_float(packet, &mut decoded, false).unwrap(),
					samples
				);
				expected.extend(decoded);
				if sequence != 1 {
					mixer.push(11, sequence, packet.to_vec());
				}
			}
			assert!(mixer.pop().0.is_none());
			assert!(mixer.pop().0.is_none());
			for expected in expected.as_chunks::<960>().0 {
				let frame = mixer.pop().0.expect("one 20ms frame per playout tick");
				for (actual, expected) in frame.iter().zip(expected) {
					assert!(
						(actual - expected).abs() < 0.0001,
						"packet duration={samples}"
					);
				}
			}
		}
	}

	#[test]
	#[ignore = "synthetic release workload; run with --release --ignored --nocapture"]
	fn synthetic_mix_workload() {
		let packet = opus(0.05);
		for peers in [1, 8, 63] {
			let mut mixer = Mixer::default();
			for user in 1..=peers {
				mixer.announce(user, user as u32).unwrap();
			}
			let mut sequence = 0u16;
			let mut samples = Vec::new();
			for run in 0..6 {
				let start = std::time::Instant::now();
				for _ in 0..1000 {
					for user in 1..=peers {
						mixer.push(user as u32, sequence, packet.clone());
					}
					std::hint::black_box(mixer.pop());
					sequence = sequence.wrapping_add(1);
				}
				if run > 0 {
					samples.push(start.elapsed().as_micros());
				}
			}
			samples.sort_unstable();
			println!(
				"synthetic_mix peers={peers} ticks=1000 samples=5 median_us={} us_per_tick={:.2}",
				samples[2],
				samples[2] as f64 / 1000.0
			);
		}
	}

	#[test]
	fn attenuation_ducks_peers_stream_and_non_priority_speakers() {
		let peak = |frame: &[f32; 960]| {
			frame
				.iter()
				.fold(0.0_f32, |acc, sample| acc.max(sample.abs()))
		};
		let encode_stream = |frequency: f32, count: usize| -> Vec<Vec<u8>> {
			let mut encoder = Encoder::new(48_000, Channels::Mono, Application::Voip).unwrap();
			(0..count)
				.map(|frame_idx| {
					let base = frame_idx * 960;
					let pcm: Frame =
						std::array::from_fn(|i| ((base + i) as f32 * frequency).sin() * 0.2);
					let mut encoded = [0; 1275];
					let length = encoder.encode_float(&pcm, &mut encoded).unwrap();
					encoded[..length].to_vec()
				})
				.collect()
		};
		let p1_stream = encode_stream(0.02, 16);
		let p2_stream = encode_stream(0.06, 16);
		let run = |attenuation: crate::Attenuation,
		           local_speaking: bool,
		           local_priority: bool,
		           priority_user: Option<u64>|
		 -> (f32, f32, f32) {
			let mut mixer = Mixer::default();
			mixer.announce(10, 100).unwrap();
			mixer.announce(20, 200).unwrap();
			if let Some(user) = priority_user {
				mixer.set_priority(user, true);
			}
			let mut max_frame = 0.0_f32;
			let mut last_aux = 1.0_f32;
			// Feed 16 sequential frames so smooth ducking gain converges cleanly.
			for seq in 0u16..16 {
				mixer.push(100, seq, p1_stream[seq as usize].clone());
				mixer.push(200, seq, p2_stream[seq as usize].clone());
				let (frame, _, aux_duck) =
					mixer.pop_with_attenuation(&[], local_speaking, local_priority, attenuation);
				if seq >= 12
					&& let Some(frame) = frame
				{
					max_frame = max_frame.max(peak(&frame));
					last_aux = aux_duck;
				}
			}
			let mut solo_non_priority = Mixer::default();
			solo_non_priority.announce(10, 100).unwrap();
			solo_non_priority.announce(20, 200).unwrap();
			if let Some(user) = priority_user {
				solo_non_priority.set_priority(user, true);
			}
			let mut non_prio_peak = 0.0_f32;
			for seq in 0u16..16 {
				if priority_user == Some(10) {
					solo_non_priority.push(100, seq, p1_stream[seq as usize].clone());
				}
				solo_non_priority.push(200, seq, p2_stream[seq as usize].clone());
				let (frame, _, _) = solo_non_priority.pop_with_attenuation(
					&[],
					local_speaking,
					local_priority,
					attenuation,
				);
				if seq >= 12
					&& let Some(frame) = frame
				{
					non_prio_peak = non_prio_peak.max(peak(&frame));
				}
			}
			(max_frame, last_aux, non_prio_peak)
		};

		let none = crate::Attenuation::default();
		let (base_mix, base_aux, base_solo) = run(none, false, false, None);
		assert!(base_mix > 0.05 && base_solo > 0.05);
		assert!((base_aux - 1.0).abs() < 1e-6);

		// When I speak: peers and auxiliary stream audio are both ducked by 60%.
		let i_speak = crate::Attenuation {
			percent: 60,
			when_i_speak: true,
			when_others_speak: false,
			priority_speaker: false,
		};
		let (ducked_mix, ducked_aux, _) = run(i_speak, true, false, None);
		assert!(
			ducked_mix < base_mix * 0.55,
			"expected ducked mix {ducked_mix} < {}",
			base_mix * 0.55
		);
		assert!((ducked_aux - 0.4).abs() < 0.05);

		// When others speak: remote peers stay full, auxiliary stream audio is ducked.
		let others_speak = crate::Attenuation {
			percent: 50,
			when_i_speak: false,
			when_others_speak: true,
			priority_speaker: false,
		};
		let (others_mix, others_aux, _) = run(others_speak, false, false, None);
		assert!((others_mix - base_mix).abs() < 0.05);
		assert!((others_aux - 0.5).abs() < 0.05);

		// Local priority speaker ducks remote non-priority peer 20 to 40%.
		let prio = crate::Attenuation {
			percent: 60,
			when_i_speak: false,
			when_others_speak: false,
			priority_speaker: true,
		};
		let (_, _, non_prio_ducked) = run(prio, true, true, None);
		assert!(
			non_prio_ducked < base_solo * 0.55,
			"expected non-priority peer ducked {non_prio_ducked} < {}",
			base_solo * 0.55
		);
		// Remote priority speaker (user 20) stays at full volume when local is not priority.
		let (_, _, prio_full) = run(prio, false, false, Some(20));
		assert!((prio_full - base_solo).abs() < 0.05);
	}

	#[test]
	fn announce_zero_ssrc_preserves_existing_speakers_and_never_collides() {
		let mut mixer = Mixer::default();
		mixer.announce(1, 101).unwrap();
		mixer.announce(2, 202).unwrap();
		// Discord video-clear Op 12 can send audio_ssrc: 0 for multiple participants.
		mixer.announce(1, 0).unwrap();
		mixer.announce(2, 0).unwrap();
		mixer.announce(3, 0).unwrap();
		assert_eq!(mixer.ssrc(1), Some(101));
		assert_eq!(mixer.ssrc(2), Some(202));
		assert_eq!(mixer.ssrc(3), None);
		assert_eq!(mixer.user(0), None);
	}

	#[test]
	fn volume_and_aux_duck_ramp_smoothly_without_step_clicks() {
		let mut mixer = Mixer::default();
		mixer.announce(1, 101).unwrap();
		mixer.speakers[0].pcm.fill(0.5);
		mixer.speakers[0].length = 960;
		let first = mixer.pop_with_volumes(&[(1, 100)]).0.unwrap();
		assert!((first[0] - 0.5).abs() < 1e-4);

		// Dropping user volume from 100% -> 0% ramps over ~120 samples (at 2.0/240 step) rather than a step click.
		mixer.speakers[0].pcm.fill(0.5);
		mixer.speakers[0].offset = 0;
		mixer.speakers[0].length = 960;
		let ramped = mixer.pop_with_volumes(&[(1, 0)]).0.unwrap();
		assert!(ramped[0] > 0.45 && ramped[0] < 0.5);
		assert!(ramped[60] > 0.1 && ramped[60] < 0.35);
		assert!(ramped[240].abs() < 1e-5);

		// Auxiliary ducking ramps smoothly over 240 samples (5 ms) instead of jumping on frame boundary.
		let mut aux = [1.0; 960];
		mixer.ramp_aux_duck(&mut aux, 0.2);
		assert!(aux[0] > 0.99);
		assert!(aux[120] > 0.45 && aux[120] < 0.55);
		assert!((aux[240] - 0.2).abs() < 1e-5);
		assert!((aux[959] - 0.2).abs() < 1e-5);
	}

	#[test]
	fn retiring_stage_speaker_drains_buffered_tail_before_removal() {
		let mut mixer = Mixer::default();
		mixer.announce(7, 700).unwrap();
		let mut encoder = Encoder::new(48_000, Channels::Mono, Application::Voip).unwrap();
		let tone: Vec<f32> = (0..960).map(|i| (i as f32 * 0.08).sin() * 0.2).collect();
		let mut encoded = [0u8; 4000];
		let len = encoder.encode_float(&tone, &mut encoded).unwrap();
		for seq in 1u16..=4 {
			mixer.push(700, seq, encoded[..len].to_vec());
		}
		// Start draining the first packet, then mark speaker retiring (Stage speaking=0).
		let _ = mixer.pop();
		mixer.retire(7);
		assert!(mixer.prune_retired().is_empty());
		// Remaining packets continue draining smoothly without abrupt drop.
		let mut drained = 0;
		for _ in 0..8 {
			if mixer.pop().0.is_some() {
				drained += 1;
			}
			if !mixer.prune_retired().is_empty() {
				break;
			}
		}
		assert!(drained >= 2, "expected buffered tail frames to drain");
		assert_eq!(mixer.user(700), None);
	}

	#[test]
	fn clear_preserves_retiring_state_so_prune_retired_removes_cleared_stage_speakers() {
		let mut mixer = Mixer::default();
		mixer.announce(7, 700).unwrap();
		mixer.announce(8, 800).unwrap();
		mixer.push(700, 1, vec![0xf8, 0xff, 0xfe]);
		mixer.push(800, 1, vec![0xf8, 0xff, 0xfe]);
		mixer.retire(7);
		// Before clear, buffered jitter keeps user 7 alive to drain its tail.
		assert!(mixer.prune_retired().is_empty());
		// Deafen/stall clears buffers; retiring must be preserved so prune_retired() removes user 7
		// immediately instead of leaving it leaked in mixer/stage_sources.
		mixer.clear();
		assert_eq!(mixer.prune_retired(), vec![7]);
		assert_eq!(mixer.user(700), None);
		assert_eq!(mixer.user(800), Some(8));
	}
}
