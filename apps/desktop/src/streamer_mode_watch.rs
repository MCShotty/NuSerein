//! Background process watcher for Streamer Mode auto-detection.
//! Runs on a 10-second interval only while enabled, and sleeps indefinitely (0% idle CPU) when disabled.
use std::{
	sync::{
		Arc,
		atomic::{AtomicU8, Ordering},
	},
	time::Duration,
};
use tokio::sync::watch;

const POLL_INTERVAL: Duration = Duration::from_secs(10);

fn encode(app: Option<&'static str>) -> u8 {
	match app {
		Some("OBS Studio") => 1,
		Some("Streamlabs") => 2,
		Some("XSplit") => 3,
		_ => 0,
	}
}

fn decode(code: u8) -> Option<&'static str> {
	match code {
		1 => Some("OBS Studio"),
		2 => Some("Streamlabs"),
		3 => Some("XSplit"),
		_ => None,
	}
}

pub struct Watcher {
	enabled: watch::Sender<bool>,
	detected: Arc<AtomicU8>,
}

impl Watcher {
	pub fn start(
		runtime: &tokio::runtime::Runtime,
		initial_enabled: bool,
		wake: impl Fn() + Send + Sync + 'static,
	) -> Self {
		let (enabled, mut rx) = watch::channel(initial_enabled);
		let detected = Arc::new(AtomicU8::new(0));
		let state = detected.clone();
		runtime.spawn(async move {
			loop {
				let active = *rx.borrow_and_update();
				if !active {
					if state.swap(0, Ordering::AcqRel) != 0 {
						wake();
					}
					if rx.changed().await.is_err() {
						break;
					}
					continue;
				}
				let observed = platform::processes::running_async()
					.await
					.ok()
					.and_then(|list| {
						model::streamer_mode::detect_streaming_app(list.iter().map(String::as_str))
					});
				let code = encode(observed);
				if state.swap(code, Ordering::AcqRel) != code {
					wake();
				}
				tokio::select! {
					_ = tokio::time::sleep(POLL_INTERVAL) => {}
					changed = rx.changed() => {
						if changed.is_err() {
							break;
						}
					}
				}
			}
		});
		Self { enabled, detected }
	}

	pub fn set_enabled(&self, enabled: bool) {
		self.enabled.send_if_modified(|current| {
			if *current == enabled {
				return false;
			}
			*current = enabled;
			true
		});
		if !enabled {
			self.detected.store(0, Ordering::Release);
		}
	}

	pub fn detected(&self) -> Option<&'static str> {
		decode(self.detected.load(Ordering::Acquire))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn streaming_app_code_roundtrip() {
		for value in [None, Some("OBS Studio"), Some("Streamlabs"), Some("XSplit")] {
			assert_eq!(decode(encode(value)), value);
		}
		assert_eq!(decode(99), None);
	}
}
