//! Best-effort OS-wide user inactivity inspection for Auto-Idle.
//!
//! Returns `Some(Duration)` where the OS provides a lightweight, permission-free idle query
//! (currently Windows via `GetLastInputInfo`). On platforms where global input idle requires
//! extra permissions or compositor protocols (Linux Wayland, macOS), returns `None` so the
//! desktop shell seamlessly falls back to in-app activity tracking.

use std::time::Duration;

/// Returns elapsed time since the last OS-level keyboard or mouse input, if cheaply available.
#[cfg(target_os = "windows")]
pub fn system_idle_duration() -> Option<Duration> {
	use windows::Win32::{
		System::SystemInformation::GetTickCount,
		UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
	};
	let mut info = LASTINPUTINFO {
		cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
		dwTime: 0,
	};
	#[allow(unsafe_code)]
	let ok = unsafe { GetLastInputInfo(&mut info) }.as_bool();
	if !ok {
		return None;
	}
	#[allow(unsafe_code)]
	let now = unsafe { GetTickCount() };
	Some(Duration::from_millis(u64::from(
		now.wrapping_sub(info.dwTime),
	)))
}

#[cfg(not(target_os = "windows"))]
pub fn system_idle_duration() -> Option<Duration> {
	None
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn system_idle_query_never_panics() {
		let _ = system_idle_duration();
	}
}
