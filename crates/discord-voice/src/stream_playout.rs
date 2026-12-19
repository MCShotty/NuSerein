//! Keep up to `MAX_WATCHED_STREAMS` independent stream audio clocks bounded, epoch-fenced,
//! and cleanly mixed into the call playback output without OS helper threads or harsh clipping.
use super::{Frame, MAX_WATCHED_STREAMS, StreamAudioControl, StreamFrame};
use std::{collections::VecDeque, sync::mpsc::Receiver};

#[derive(Default)]
struct PlayoutSlot {
	active: (u64, u64),
	pending: VecDeque<Frame>,
}

impl PlayoutSlot {
	fn next(
		&mut self,
		source: &Receiver<StreamFrame>,
		control: StreamAudioControl,
		enabled: bool,
		stalled: bool,
	) -> Option<(Frame, f32)> {
		let key = (control.streamer, control.epoch);
		if self.active != key {
			self.active = key;
			self.pending.clear();
		}
		// Bound queue drift after the receiver's optional RTCP software-clock scheduling.
		// Each source queue holds eight 20 ms frames. Retain at most two per slot: absorb
		// small scheduling bursts without playing a stale backlog after a delayed tick.
		for _ in 0..8 {
			let Ok(frame) = source.try_recv() else { break };
			if control.streamer == 0 || (frame.streamer, frame.epoch) != key {
				continue;
			}
			if self.pending.len() == 2 {
				self.pending.pop_front();
			}
			self.pending.push_back(frame.pcm);
		}
		if !enabled || stalled || control.streamer == 0 || control.volume == 0 {
			self.pending.clear();
			return None;
		}
		let frame = self.pending.pop_front()?;
		let gain = f32::from(control.volume.min(200)) / 100.0;
		Some((frame, gain))
	}
}

/// Smooth soft limiter: bit-exact linear up to `0.85`, smooth `tanh` knee approaching `±1.0`.
#[inline]
fn soft_limit(sample: f32) -> f32 {
	if !sample.is_finite() {
		return 0.0;
	}
	const KNEE: f32 = 0.85;
	const HEADROOM: f32 = 1.0 - KNEE;
	let mag = sample.abs();
	if mag <= KNEE {
		sample
	} else {
		let excess = (mag - KNEE) / HEADROOM;
		sample.signum() * (KNEE + HEADROOM * excess.tanh()).min(1.0)
	}
}

/// Fixed 4-slot watched-stream audio bus mixed directly inside the call transport loop.
#[derive(Default)]
pub(crate) struct StreamAudioBus {
	slots: [PlayoutSlot; MAX_WATCHED_STREAMS],
}

impl StreamAudioBus {
	pub fn next(
		&mut self,
		sources: &[Receiver<StreamFrame>; MAX_WATCHED_STREAMS],
		controls: &[StreamAudioControl; MAX_WATCHED_STREAMS],
		enabled: bool,
		stalled: bool,
	) -> Option<Frame> {
		let mut mixed = [0.0f32; 960];
		let mut any = false;
		for ((slot, source), &control) in self
			.slots
			.iter_mut()
			.zip(sources.iter())
			.zip(controls.iter())
		{
			let Some((frame, gain)) = slot.next(source, control, enabled, stalled) else {
				continue;
			};
			any = true;
			for (out, sample) in mixed.iter_mut().zip(frame.iter()) {
				if sample.is_finite() {
					*out += *sample * gain;
				}
			}
		}
		if !any {
			return None;
		}
		for sample in &mut mixed {
			*sample = soft_limit(*sample);
		}
		Some(mixed)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::sync::mpsc::sync_channel;

	fn make_bus_channels() -> (
		[std::sync::mpsc::SyncSender<StreamFrame>; MAX_WATCHED_STREAMS],
		[Receiver<StreamFrame>; MAX_WATCHED_STREAMS],
	) {
		let (s0, r0) = sync_channel(8);
		let (s1, r1) = sync_channel(8);
		let (s2, r2) = sync_channel(8);
		let (s3, r3) = sync_channel(8);
		([s0, s1, s2, s3], [r0, r1, r2, r3])
	}

	#[test]
	fn four_slot_bus_mixes_independent_gains_filters_stale_epochs_and_soft_limits() {
		let (senders, receivers) = make_bus_channels();
		let mut bus = StreamAudioBus::default();
		let mut controls = [
			StreamAudioControl {
				streamer: 10,
				epoch: 1,
				volume: 50,
			},
			StreamAudioControl {
				streamer: 20,
				epoch: 2,
				volume: 100,
			},
			StreamAudioControl {
				streamer: 30,
				epoch: 3,
				volume: 0, // Muted slot
			},
			StreamAudioControl {
				streamer: 40,
				epoch: 4,
				volume: 150,
			},
		];
		senders[0]
			.try_send(StreamFrame {
				streamer: 10,
				epoch: 1,
				pcm: [0.2; 960],
			})
			.unwrap();
		senders[1]
			.try_send(StreamFrame {
				streamer: 20,
				epoch: 2,
				pcm: [0.3; 960],
			})
			.unwrap();
		senders[2]
			.try_send(StreamFrame {
				streamer: 30,
				epoch: 3,
				pcm: [0.9; 960],
			})
			.unwrap();
		senders[3]
			.try_send(StreamFrame {
				streamer: 40,
				epoch: 4,
				pcm: [0.1; 960],
			})
			.unwrap();
		// Expected linear sum: 0.2*0.5 + 0.3*1.0 + 0 + 0.1*1.5 = 0.55 (below 0.85 knee -> exact).
		let mixed = bus.next(&receivers, &controls, true, false).unwrap();
		assert!(
			(mixed[0] - 0.55).abs() < 1e-5,
			"expected 0.55, got {}",
			mixed[0]
		);

		// Instant slot reuse with a new epoch discards queued frames from the previous epoch.
		senders[0]
			.try_send(StreamFrame {
				streamer: 10,
				epoch: 1,
				pcm: [0.8; 960],
			})
			.unwrap();
		controls[0] = StreamAudioControl {
			streamer: 99,
			epoch: 5,
			volume: 100,
		};
		assert!(bus.next(&receivers, &controls, true, false).is_none());

		// Loud sum above 1.0 is smoothly soft-limited below 1.0 without NaN/Inf.
		for (slot, val) in [(0, 0.7), (1, 0.7), (3, f32::NAN)] {
			senders[slot]
				.try_send(StreamFrame {
					streamer: controls[slot].streamer,
					epoch: controls[slot].epoch,
					pcm: [val; 960],
				})
				.unwrap();
		}
		let limited = bus.next(&receivers, &controls, true, false).unwrap();
		assert!(
			limited[0].is_finite() && limited[0] > 0.85 && limited[0] <= 1.0,
			"expected smooth soft limit in (0.85, 1.0], got {}",
			limited[0]
		);

		// Stalled or disabled drains pending audio cleanly without replaying backlog.
		for _ in 0..4 {
			senders[1]
				.try_send(StreamFrame {
					streamer: 20,
					epoch: 2,
					pcm: [0.4; 960],
				})
				.unwrap();
		}
		assert!(bus.next(&receivers, &controls, false, false).is_none());
		assert!(bus.next(&receivers, &controls, true, false).is_none());
	}
}
