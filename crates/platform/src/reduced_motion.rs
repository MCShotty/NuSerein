//! Cross-platform OS reduced-motion preference query and background watcher.
//!
//! - Linux: queries freedesktop Settings portal (`org.freedesktop.appearance` `reduced-motion`),
//!   falling back to bounded `gsettings get org.gnome.desktop.interface enable-animations`.
//! - Windows: queries `SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION)`.
//! - macOS: runs a bounded `/usr/bin/defaults read com.apple.universalaccess reduceMotion` query.

use std::sync::{
	Arc,
	atomic::{AtomicU8, Ordering},
};

const UNKNOWN: u8 = 0;
const REDUCED: u8 = 1;
const NORMAL: u8 = 2;

/// Latest OS reduced-motion preference, queried off the UI thread.
pub struct ReducedMotion {
	state: Arc<AtomicU8>,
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
		#[cfg(target_os = "linux")]
		let task = {
			let state = state.clone();
			runtime.spawn(async move {
				let publish = |reduced: bool| {
					let value = if reduced { REDUCED } else { NORMAL };
					if state.swap(value, Ordering::Relaxed) != value {
						wake();
					}
				};
				if let Some(reduced) = linux_portal_reduced_motion().await {
					publish(reduced);
					return;
				}
				if let Ok(Some(reduced)) =
					tokio::task::spawn_blocking(linux_gsettings_reduced_motion).await
				{
					publish(reduced);
				}
			})
		};
		#[cfg(not(target_os = "linux"))]
		{
			let state = state.clone();
			runtime.spawn(async move {
				if let Ok(Some(reduced)) = tokio::task::spawn_blocking(query_once).await {
					let value = if reduced { REDUCED } else { NORMAL };
					if state.swap(value, Ordering::Relaxed) != value {
						wake();
					}
				}
			});
		}
		Self {
			state,
			#[cfg(target_os = "linux")]
			task,
		}
	}

	/// Refreshes the OS preference off the UI thread (e.g. when the window regains focus).
	pub fn refresh(
		&self,
		runtime: &tokio::runtime::Runtime,
		wake: impl Fn() + Send + Sync + 'static,
	) {
		let state = self.state.clone();
		runtime.spawn(async move {
			let observed = {
				#[cfg(target_os = "linux")]
				{
					if let Some(reduced) = linux_portal_reduced_motion().await {
						Some(reduced)
					} else {
						tokio::task::spawn_blocking(linux_gsettings_reduced_motion)
							.await
							.ok()
							.flatten()
					}
				}
				#[cfg(not(target_os = "linux"))]
				{
					tokio::task::spawn_blocking(query_once).await.ok().flatten()
				}
			};
			if let Some(reduced) = observed {
				let value = if reduced { REDUCED } else { NORMAL };
				if state.swap(value, Ordering::Relaxed) != value {
					wake();
				}
			}
		});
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
fn linux_gsettings_reduced_motion() -> Option<bool> {
	let mut command = std::process::Command::new("gsettings");
	command.args(["get", "org.gnome.desktop.interface", "enable-animations"]);
	let output =
		crate::processes::command_output(command, 64, std::time::Duration::from_secs(2)).ok()?;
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
fn query_once() -> Option<bool> {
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
fn query_once() -> Option<bool> {
	let mut command = std::process::Command::new("/usr/bin/defaults");
	command.args(["read", "com.apple.universalaccess", "reduceMotion"]);
	let output =
		crate::processes::command_output(command, 64, std::time::Duration::from_secs(2)).ok()?;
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
fn query_once() -> Option<bool> {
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
}
