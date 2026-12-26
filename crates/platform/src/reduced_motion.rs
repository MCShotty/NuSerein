//! Cross-platform OS reduced-motion preference query and background watcher.
//!
//! - Linux: queries freedesktop Settings portal (`org.freedesktop.appearance` `reduced-motion`),
//!   falling back to bounded `gsettings get org.gnome.desktop.interface enable-animations`.
//! - Windows: queries `SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION)`.
//! - macOS: runs a bounded `/usr/bin/defaults read com.apple.universalaccess reduceMotion` query.

use std::sync::{
	Arc,
	atomic::{AtomicBool, AtomicU8, Ordering},
};

const UNKNOWN: u8 = 0;
const REDUCED: u8 = 1;
const NORMAL: u8 = 2;

struct RefreshGuard(Arc<AtomicBool>);

impl Drop for RefreshGuard {
	fn drop(&mut self) {
		self.0.store(false, Ordering::Release);
	}
}

/// Latest OS reduced-motion preference, queried off the UI thread.
pub struct ReducedMotion {
	state: Arc<AtomicU8>,
	refreshing: Arc<AtomicBool>,
	#[cfg(target_os = "linux")]
	task: tokio::task::JoinHandle<()>,
}

impl ReducedMotion {
	/// Starts reading the OS reduced-motion preference off the UI thread.
	pub fn watch(
		runtime: &tokio::runtime::Runtime,
		wake: impl Fn() + Send + Sync + 'static,
	) -> Self {
		let state = Arc::new(AtomicU8::new(UNKNOWN));
		let refreshing = Arc::new(AtomicBool::new(false));
		#[cfg(target_os = "linux")]
		let task = {
			let state = state.clone();
			runtime.spawn(async move {
				if let Some(reduced) = query_async().await {
					let value = if reduced { REDUCED } else { NORMAL };
					if state.swap(value, Ordering::Relaxed) != value {
						wake();
					}
				}
			})
		};
		#[cfg(not(target_os = "linux"))]
		{
			let state = state.clone();
			runtime.spawn(async move {
				if let Some(reduced) = query_async().await {
					let value = if reduced { REDUCED } else { NORMAL };
					if state.swap(value, Ordering::Relaxed) != value {
						wake();
					}
				}
			});
		}
		Self {
			state,
			refreshing,
			#[cfg(target_os = "linux")]
			task,
		}
	}

	/// Refreshes the OS preference off the UI thread (e.g. when the window regains focus).
	/// Deduplicates overlapping refresh calls so rapid focus changes never stack tasks.
	pub fn refresh(
		&self,
		runtime: &tokio::runtime::Runtime,
		wake: impl Fn() + Send + Sync + 'static,
	) {
		self.refresh_with(runtime, query_async, wake);
	}

	fn refresh_with<F, Fut>(
		&self,
		runtime: &tokio::runtime::Runtime,
		query: F,
		wake: impl Fn() + Send + Sync + 'static,
	) -> bool
	where
		F: FnOnce() -> Fut + Send + 'static,
		Fut: std::future::Future<Output = Option<bool>> + Send + 'static,
	{
		if self
			.refreshing
			.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
			.is_err()
		{
			return false;
		}
		let state = self.state.clone();
		let guard = RefreshGuard(self.refreshing.clone());
		runtime.spawn(async move {
			let _guard = guard;
			if let Some(reduced) = query().await {
				let value = if reduced { REDUCED } else { NORMAL };
				if state.swap(value, Ordering::Relaxed) != value {
					wake();
				}
			}
		});
		true
	}

	/// `Some(true)` if the OS requests reduced motion, `Some(false)` if normal motion, `None` if unknown.
	pub fn prefers_reduced_motion(&self) -> Option<bool> {
		match self.state.load(Ordering::Relaxed) {
			REDUCED => Some(true),
			NORMAL => Some(false),
			_ => None,
		}
	}
}

#[cfg(target_os = "linux")]
impl Drop for ReducedMotion {
	fn drop(&mut self) {
		self.task.abort();
	}
}

#[cfg(target_os = "linux")]
async fn query_async() -> Option<bool> {
	if let Some(reduced) = linux_portal_reduced_motion().await {
		return Some(reduced);
	}
	linux_gsettings_reduced_motion().await
}

#[cfg(target_os = "linux")]
async fn linux_portal_reduced_motion() -> Option<bool> {
	use ashpd::desktop::settings::Settings;
	use std::time::Duration;
	use tokio::time::timeout;
	const PORTAL_TIMEOUT: Duration = Duration::from_secs(3);
	let settings = timeout(PORTAL_TIMEOUT, async {
		let connection = ashpd::zbus::connection::Builder::session()
			.ok()?
			.max_queued(8)
			.build()
			.await
			.ok()?;
		Settings::with_connection(connection).await.ok()
	})
	.await
	.ok()
	.flatten()?;
	let raw = timeout(
		PORTAL_TIMEOUT,
		settings.read::<u32>("org.freedesktop.appearance", "reduced-motion"),
	)
	.await
	.ok()?
	.ok()?;
	parse_portal_reduced_motion(raw)
}

#[cfg(any(target_os = "linux", test))]
fn parse_portal_reduced_motion(raw: u32) -> Option<bool> {
	match raw {
		0 => Some(false),
		1 => Some(true),
		_ => None,
	}
}

#[cfg(target_os = "linux")]
async fn linux_gsettings_reduced_motion() -> Option<bool> {
	let mut command = std::process::Command::new("gsettings");
	command.args(["get", "org.gnome.desktop.interface", "enable-animations"]);
	let output =
		crate::processes::command_output_async(command, 64, std::time::Duration::from_secs(2))
			.await
			.ok()?;
	let text = String::from_utf8(output).ok()?;
	parse_gnome_enable_animations(&text)
}

#[cfg(any(target_os = "linux", test))]
fn parse_gnome_enable_animations(output: &str) -> Option<bool> {
	match output.trim() {
		"false" => Some(true),
		"true" => Some(false),
		_ => None,
	}
}

#[cfg(target_os = "windows")]
async fn query_async() -> Option<bool> {
	tokio::task::spawn_blocking(query_windows)
		.await
		.ok()
		.flatten()
}

#[cfg(target_os = "windows")]
fn query_windows() -> Option<bool> {
	use windows::Win32::UI::WindowsAndMessaging::{
		SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
	};
	let mut animations_enabled: i32 = 1;
	#[allow(unsafe_code)]
	let result = unsafe {
		SystemParametersInfoW(
			SPI_GETCLIENTAREAANIMATION,
			0,
			Some((&mut animations_enabled as *mut i32).cast()),
			SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
		)
	};
	result.ok().map(|()| animations_enabled == 0)
}

#[cfg(target_os = "macos")]
async fn query_async() -> Option<bool> {
	let mut command = std::process::Command::new("/usr/bin/defaults");
	command.args(["read", "com.apple.universalaccess", "reduceMotion"]);
	let output =
		crate::processes::command_output_async(command, 64, std::time::Duration::from_secs(2))
			.await
			.ok()?;
	let text = String::from_utf8(output).ok()?;
	parse_macos_reduce_motion(&text)
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_reduce_motion(output: &str) -> Option<bool> {
	match output.trim() {
		"1" => Some(true),
		"0" => Some(false),
		_ => None,
	}
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
async fn query_async() -> Option<bool> {
	None
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parsers_handle_linux_and_macos_reduced_motion_values() {
		assert_eq!(parse_portal_reduced_motion(0), Some(false));
		assert_eq!(parse_portal_reduced_motion(1), Some(true));
		assert_eq!(parse_portal_reduced_motion(2), None);
		assert_eq!(parse_gnome_enable_animations("false\n"), Some(true));
		assert_eq!(parse_gnome_enable_animations("true\n"), Some(false));
		assert_eq!(parse_gnome_enable_animations("unexpected"), None);
		assert_eq!(parse_macos_reduce_motion("1\n"), Some(true));
		assert_eq!(parse_macos_reduce_motion("0\n"), Some(false));
		assert_eq!(parse_macos_reduce_motion(""), None);
	}

	#[test]
	fn refresh_deduplicates_overlapping_queries_and_releases_guard() {
		let runtime = tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
			.unwrap();
		let watcher = ReducedMotion {
			state: Arc::new(AtomicU8::new(UNKNOWN)),
			refreshing: Arc::new(AtomicBool::new(false)),
			#[cfg(target_os = "linux")]
			task: runtime.spawn(std::future::pending()),
		};
		let (release_tx, release_rx) = tokio::sync::oneshot::channel::<bool>();
		let wakes = Arc::new(AtomicU8::new(0));
		let wake_first = wakes.clone();
		assert!(watcher.refresh_with(
			&runtime,
			move || async move { release_rx.await.ok() },
			move || {
				wake_first.fetch_add(1, Ordering::SeqCst);
			},
		));
		// While the first refresh is still in flight, a second refresh is deduplicated.
		assert!(!watcher.refresh_with(&runtime, || async { Some(false) }, || {}));
		release_tx.send(true).unwrap();
		runtime.block_on(async {
			for _ in 0..50 {
				if !watcher.refreshing.load(Ordering::Acquire) {
					break;
				}
				tokio::time::sleep(std::time::Duration::from_millis(5)).await;
			}
		});
		assert!(!watcher.refreshing.load(Ordering::Acquire));
		assert_eq!(watcher.prefers_reduced_motion(), Some(true));
		assert_eq!(wakes.load(Ordering::SeqCst), 1);
		// Once finished, subsequent refreshes run again.
		assert!(watcher.refresh_with(&runtime, || async { Some(false) }, || {}));
		runtime.block_on(async {
			for _ in 0..50 {
				if watcher.prefers_reduced_motion() == Some(false) {
					break;
				}
				tokio::time::sleep(std::time::Duration::from_millis(5)).await;
			}
		});
		assert_eq!(watcher.prefers_reduced_motion(), Some(false));
	}
}
