//! Display-only activity; never gates or changes transmitted audio.
// ponytail: a -45 dBFS level threshold detects sound, not speech; use VAD if noise lights it up.
pub(crate) fn hold(energy: f32, previous: u8) -> u8 {
	if energy.is_finite() && energy > 960.0 * 0.000_031_623 {
		10 // 200 ms at the transport's 20 ms cadence.
	} else {
		previous.saturating_sub(1)
	}
}

/// Finite RMS level for the local preview meter, clamped to its display range.
pub(crate) fn level_db(frame: &[f32; 960]) -> f32 {
	let energy: f32 = frame
		.iter()
		.filter(|s| s.is_finite())
		.map(|s| s.clamp(-1.0, 1.0).powi(2))
		.sum();
	(10.0 * (energy / 960.0).max(1e-10).log10()).clamp(-100.0, 0.0)
}

/// Manual sensitivity or O(1)-state adaptive speech-aware Auto-VAD with 5 ms click-free ramp.
/// Strictly allocation-free for real-time audio threads.
pub(crate) struct InputGate {
	remaining: u8,
	gain: f32,
	noise_floor_db: f32,
	hp_prev_in: f32,
	hp_prev_out: f32,
	lp_prev_out: f32,
}
impl Default for InputGate {
	fn default() -> Self {
		Self {
			remaining: 0,
			gain: 0.0,
			noise_floor_db: -62.0,
			hp_prev_in: 0.0,
			hp_prev_out: 0.0,
			lp_prev_out: 0.0,
		}
	}
}
impl InputGate {
	#[cfg(any(test, debug_assertions))]
	pub fn apply(&mut self, frame: &mut [f32; 960], threshold: Option<i16>) -> bool {
		self.apply_mode(frame, threshold, false)
	}

	pub fn apply_mode(
		&mut self,
		frame: &mut [f32; 960],
		threshold: Option<i16>,
		auto: bool,
	) -> bool {
		if !auto {
			let Some(threshold) = threshold else {
				self.gain = 1.0;
				self.remaining = 0;
				return true;
			};
			let closing = self.remaining > 0;
			let threshold = f32::from(threshold.clamp(-80, 0)) - if closing { 3.0 } else { 0.0 };
			if level_db(frame) > threshold {
				self.remaining = 10;
			} else {
				self.remaining = self.remaining.saturating_sub(1);
			}
			return self.apply_ramp(frame);
		}
		self.apply_auto(frame)
	}

	/// Adaptive noise-floor + 300–3400 Hz speech-band energy + zero-crossing gate.
	fn apply_auto(&mut self, frame: &mut [f32; 960]) -> bool {
		// One-pole HPF (~300 Hz at 48 kHz) and LPF (~3400 Hz at 48 kHz).
		const HP_ALPHA: f32 = 0.962;
		const LP_ALPHA: f32 = 0.308;

		let mut total_energy = 0.0_f32;
		let mut band_energy = 0.0_f32;
		let mut zero_crossings = 0_u32;
		let mut prev_sign = false;
		let mut has_prev_sign = false;

		for &raw in frame.iter() {
			let sample = if raw.is_finite() {
				raw.clamp(-1.0, 1.0)
			} else {
				0.0
			};
			total_energy += sample * sample;

			let hp = HP_ALPHA * (self.hp_prev_out + sample - self.hp_prev_in);
			self.hp_prev_in = sample;
			self.hp_prev_out = hp;

			let bp = self.lp_prev_out + LP_ALPHA * (hp - self.lp_prev_out);
			self.lp_prev_out = bp;
			band_energy += bp * bp;

			let sign = sample >= 0.0;
			if has_prev_sign && sign != prev_sign {
				zero_crossings += 1;
			}
			prev_sign = sign;
			has_prev_sign = true;
		}

		let db = (10.0 * (total_energy / 960.0).max(1e-10).log10()).clamp(-100.0, 0.0);
		let band_ratio = if total_energy > 1e-10 {
			(band_energy / total_energy).clamp(0.0, 1.0)
		} else {
			0.0
		};
		let zcr = zero_crossings as f32 / 960.0;

		let closing = self.remaining > 0;
		let snr = db - self.noise_floor_db;
		let required_snr = if closing { 5.0 } else { 8.0 };
		let speech_zcr = (0.008..=0.38).contains(&zcr);
		let speech_like = db > -62.0
			&& snr >= required_snr
			&& ((band_ratio >= 0.25 && speech_zcr) || (band_ratio >= 0.35 && snr >= 16.0));

		if speech_like {
			self.remaining = 12; // 240 ms hold at 20 ms frame cadence.
		} else {
			self.remaining = self.remaining.saturating_sub(1);
			// Adapt noise floor fast downward, gently upward on non-speech frames.
			let target = db.clamp(-75.0, -30.0);
			let rate = if target < self.noise_floor_db {
				0.15
			} else {
				0.04
			};
			self.noise_floor_db =
				(self.noise_floor_db + rate * (target - self.noise_floor_db)).clamp(-75.0, -30.0);
		}

		self.apply_ramp(frame)
	}

	fn apply_ramp(&mut self, frame: &mut [f32; 960]) -> bool {
		let open = self.remaining > 0;
		let audible = open || self.gain > 0.0;
		for sample in frame {
			self.gain = (self.gain + if open { 1.0 / 240.0 } else { -1.0 / 240.0 }).clamp(0.0, 1.0);
			*sample *= self.gain;
		}
		audible
	}
}

pub(crate) fn hold_at(energy: f32, previous: u8, threshold: i16) -> u8 {
	if energy.is_finite()
		&& energy > 960.0 * 10.0_f32.powf(f32::from(threshold.clamp(-80, 0)) / 10.0)
	{
		10
	} else {
		previous.saturating_sub(1)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn sine_frame(freq_hz: f32, amp: f32) -> [f32; 960] {
		let mut frame = [0.0; 960];
		for (i, sample) in frame.iter_mut().enumerate() {
			let t = i as f32 / 48_000.0;
			*sample = amp * (std::f32::consts::TAU * freq_hz * t).sin();
		}
		frame
	}

	#[test]
	fn auto_vad_stays_closed_on_silence_and_adapts_to_steady_background_noise() {
		let mut gate = InputGate::default();
		for _ in 0..20 {
			let mut silence = [0.0; 960];
			assert!(!gate.apply_mode(&mut silence, Some(-55), true));
		}
		// Steady low-level 60 Hz hum should adapt into the noise floor and remain gated.
		for _ in 0..40 {
			let mut hum = sine_frame(60.0, 0.005);
			let _ = gate.apply_mode(&mut hum, Some(-55), true);
		}
		let mut hum = sine_frame(60.0, 0.005);
		assert!(!gate.apply_mode(&mut hum, Some(-55), true));
	}

	#[test]
	fn auto_vad_opens_on_speech_band_signal_and_closes_after_hold() {
		let mut gate = InputGate::default();
		for _ in 0..10 {
			let mut quiet = sine_frame(60.0, 0.001);
			let _ = gate.apply_mode(&mut quiet, Some(-55), true);
		}
		let mut speech = sine_frame(800.0, 0.08);
		assert!(gate.apply_mode(&mut speech, Some(-55), true));
		// Should stay open briefly during release hold, then close cleanly.
		let mut still_open = false;
		let mut eventually_closed = false;
		for tick in 0..25 {
			let mut silence = [0.0; 960];
			let audible = gate.apply_mode(&mut silence, Some(-55), true);
			if tick == 0 {
				still_open = audible;
			}
			if !audible {
				eventually_closed = true;
				break;
			}
		}
		assert!(still_open);
		assert!(eventually_closed);
	}

	#[test]
	fn auto_vad_opens_immediately_when_unmuting_mid_speech() {
		let mut gate = InputGate::default();
		// Even if the very first frame after unmuting is loud speech (-20 dBFS),
		// conservative noise-floor initialization must not latch onto it and gate out normal speech.
		let mut loud = sine_frame(800.0, 0.14);
		assert!(gate.apply_mode(&mut loud, None, true));
		let mut normal = sine_frame(800.0, 0.04);
		assert!(gate.apply_mode(&mut normal, None, true));
	}
}
