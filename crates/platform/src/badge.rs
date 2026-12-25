//! Native taskbar/Dock unread indicator; no message text or account identity leaves the app.
pub const fn supported() -> bool {
	cfg!(any(
		target_os = "windows",
		target_os = "macos",
		target_os = "linux"
	))
}
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub fn set(_window: &winit::window::Window, _count: u32) -> Result<(), &'static str> {
	Err("App icon badges are currently available on Windows, macOS, and Linux.")
}
#[cfg(target_os = "linux")]
pub fn set(_window: &winit::window::Window, count: u32) -> Result<(), &'static str> {
	linux::set(count)
}
#[cfg(target_os = "linux")]
mod linux {
	use std::{
		collections::HashMap,
		sync::{
			Arc, Condvar, Mutex, OnceLock,
			atomic::{AtomicBool, Ordering},
		},
	};
	use zbus::zvariant::Value;

	const ERROR: &str = "Desktop icon badge unavailable on this session bus.";
	const OBJECT_PATH: &str = "/cz/viceverse/serein";
	const INTERFACE: &str = "com.canonical.Unity.LauncherEntry";
	const SIGNAL: &str = "Update";
	const MAX_BADGE_COUNT: u32 = 9_999;

	struct Worker {
		pending: Arc<(Mutex<Option<u32>>, Condvar)>,
		unavailable: Arc<AtomicBool>,
	}

	impl Worker {
		fn start<F>(mut emit: F) -> Result<Self, &'static str>
		where
			F: FnMut(u32) -> Result<(), ()> + Send + 'static,
		{
			let pending = Arc::new((Mutex::new(None::<u32>), Condvar::new()));
			let unavailable = Arc::new(AtomicBool::new(false));
			let state = pending.clone();
			let failed = unavailable.clone();
			std::thread::Builder::new()
				.name("serein-badge".into())
				.spawn(move || {
					let (lock, signal) = &*state;
					loop {
						let count = {
							let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
							while guard.is_none() {
								guard = signal.wait(guard).unwrap_or_else(|e| e.into_inner());
							}
							guard.take().expect("checked Some")
						};
						if emit(count).is_err() {
							failed.store(true, Ordering::Release);
						} else {
							failed.store(false, Ordering::Release);
						}
					}
				})
				.map_err(|_| ERROR)?;
			Ok(Self {
				pending,
				unavailable,
			})
		}

		fn submit(&self, count: u32) -> Result<(), &'static str> {
			{
				let mut guard = self.pending.0.lock().unwrap_or_else(|e| e.into_inner());
				*guard = Some(count);
				self.pending.1.notify_one();
			}
			if self.unavailable.load(Ordering::Acquire) {
				Err(ERROR)
			} else {
				Ok(())
			}
		}
	}

	static WORKER: OnceLock<Result<Worker, &'static str>> = OnceLock::new();

	fn valid_app_id(id: &str) -> bool {
		!id.is_empty()
			&& id.len() <= 255
			&& id.starts_with(|first: char| first.is_ascii_alphanumeric())
			&& id
				.bytes()
				.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
	}

	fn app_uri_for(flatpak_id: Option<&str>) -> String {
		let id = flatpak_id
			.filter(|id| valid_app_id(id))
			.unwrap_or(crate::SERVICE);
		format!("application://{id}.desktop")
	}

	fn badge_properties(count: u32) -> HashMap<&'static str, Value<'static>> {
		let clamped = count.min(MAX_BADGE_COUNT);
		HashMap::from([
			("count", Value::from(i64::from(clamped))),
			("count-visible", Value::from(clamped > 0)),
		])
	}

	fn emit_dbus_update(
		connection: &mut Option<zbus::blocking::Connection>,
		app_uri: &str,
		count: u32,
	) -> Result<(), ()> {
		if connection.is_none() {
			*connection = Some(zbus::blocking::Connection::session().map_err(|_| ())?);
		}
		let properties = badge_properties(count);
		let bus = connection.as_ref().expect("initialized above");
		if bus
			.emit_signal(
				Option::<&str>::None,
				OBJECT_PATH,
				INTERFACE,
				SIGNAL,
				&(app_uri, properties),
			)
			.is_err()
		{
			// Drop broken connection so a later update can reconnect once.
			*connection = None;
			return Err(());
		}
		Ok(())
	}

	pub(super) fn set(count: u32) -> Result<(), &'static str> {
		let worker = WORKER
			.get_or_init(|| {
				let app_uri = app_uri_for(std::env::var("FLATPAK_ID").ok().as_deref());
				let mut connection = None;
				Worker::start(move |count| emit_dbus_update(&mut connection, &app_uri, count))
			})
			.as_ref()
			.map_err(|error| *error)?;
		worker.submit(count)
	}

	#[cfg(test)]
	mod tests {
		use super::*;
		use std::sync::mpsc;

		#[test]
		fn unity_launcher_payload_clamps_count_and_validates_app_uri() {
			assert_eq!(
				app_uri_for(None),
				"application://cz.viceverse.serein.desktop"
			);
			assert_eq!(
				app_uri_for(Some("cz.viceverse.serein")),
				"application://cz.viceverse.serein.desktop"
			);
			assert_eq!(
				app_uri_for(Some("../bad")),
				"application://cz.viceverse.serein.desktop"
			);

			let zero = badge_properties(0);
			assert_eq!(zero.get("count"), Some(&Value::from(0_i64)));
			assert_eq!(zero.get("count-visible"), Some(&Value::from(false)));

			let five = badge_properties(5);
			assert_eq!(five.get("count"), Some(&Value::from(5_i64)));
			assert_eq!(five.get("count-visible"), Some(&Value::from(true)));

			let capped = badge_properties(u32::MAX);
			assert_eq!(
				capped.get("count"),
				Some(&Value::from(i64::from(MAX_BADGE_COUNT)))
			);
			assert_eq!(capped.get("count-visible"), Some(&Value::from(true)));
		}

		#[test]
		fn badge_worker_coalesces_rapid_updates_off_ui_thread() {
			let (started_tx, started_rx) = mpsc::sync_channel(1);
			let (release_tx, release_rx) = mpsc::sync_channel(1);
			let (seen_tx, seen_rx) = mpsc::channel();
			let mut first = true;
			let worker = Worker::start(move |count| {
				if first {
					first = false;
					started_tx.send(()).unwrap();
					release_rx.recv().unwrap();
				}
				seen_tx.send(count).unwrap();
				Ok(())
			})
			.unwrap();

			worker.submit(1).unwrap();
			started_rx
				.recv_timeout(std::time::Duration::from_secs(2))
				.unwrap();
			for count in 2..=50 {
				worker.submit(count).unwrap();
			}
			release_tx.send(()).unwrap();
			assert_eq!(
				seen_rx
					.recv_timeout(std::time::Duration::from_secs(2))
					.unwrap(),
				1
			);
			assert_eq!(
				seen_rx
					.recv_timeout(std::time::Duration::from_secs(2))
					.unwrap(),
				50
			);
		}
	}
}
#[cfg(target_os = "macos")]
pub fn set(_window: &winit::window::Window, count: u32) -> Result<(), &'static str> {
	use objc2_app_kit::NSApplication;
	use objc2_foundation::{MainThreadMarker, NSString};
	let mtm = MainThreadMarker::new().ok_or("The Dock badge requires the main thread.")?;
	let label = match count {
		0 => None,
		1..=99 => Some(NSString::from_str(&count.to_string())),
		_ => Some(NSString::from_str("99+")),
	};
	NSApplication::sharedApplication(mtm)
		.dockTile()
		.setBadgeLabel(label.as_deref());
	Ok(())
}
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn set(window: &winit::window::Window, count: u32) -> Result<(), &'static str> {
	use windows::{
		Win32::{
			Foundation::HWND,
			System::Com::{
				CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
				CoUninitialize,
			},
			UI::{
				Shell::{ITaskbarList3, TaskbarList},
				WindowsAndMessaging::{CreateIcon, DestroyIcon, HICON},
			},
		},
		core::w,
	};
	use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
	const ERROR: &str = "Taskbar badge unavailable. Check your Windows taskbar settings.";
	let RawWindowHandle::Win32(handle) = window.window_handle().map_err(|_| ERROR)?.as_raw() else {
		return Err(ERROR);
	};
	// SAFETY: all COM operations and the retained winit handle stay on the UI thread.
	let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
	let result = (|| {
		let taskbar: ITaskbarList3 =
			unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) }
				.map_err(|_| ERROR)?;
		unsafe { taskbar.HrInit() }.map_err(|_| ERROR)?;
		let icon = if count > 0 {
			let (mask, pixels) = count_icon(count);
			// SAFETY: buffers contain exactly a 16x16 1-bit AND mask and 32-bit BGRA pixels.
			unsafe { CreateIcon(None, 16, 16, 1, 32, mask.as_ptr(), pixels.as_ptr()) }
				.map_err(|_| ERROR)?
		} else {
			HICON::default()
		};
		// SAFETY: SetOverlayIcon copies the icon; its owned handle is destroyed immediately after.
		let result = unsafe {
			taskbar.SetOverlayIcon(HWND(handle.hwnd.get() as *mut _), icon, w!("Direct pings"))
		}
		.map_err(|_| ERROR);
		if count > 0 {
			let _ = unsafe { DestroyIcon(icon) };
		}
		result
	})();
	// Balance only successful apartment initialization; an existing different apartment is untouched.
	if initialized {
		unsafe { CoUninitialize() };
	}
	result
}
#[cfg(any(target_os = "windows", test))]
fn count_icon(count: u32) -> ([u8; 32], [u8; 1024]) {
	const DIGITS: [[u8; 7]; 10] = [
		[14, 17, 19, 21, 25, 17, 14],
		[4, 12, 4, 4, 4, 4, 14],
		[14, 17, 1, 2, 4, 8, 31],
		[30, 1, 1, 14, 1, 1, 30],
		[2, 6, 10, 18, 31, 2, 2],
		[31, 16, 16, 30, 1, 1, 30],
		[14, 16, 16, 30, 17, 17, 14],
		[31, 1, 2, 4, 8, 8, 8],
		[14, 17, 17, 14, 17, 17, 14],
		[14, 17, 17, 15, 1, 1, 14],
	];
	let mut mask = [255; 32];
	let mut pixels = [0; 1024];
	let mut paint = |x: usize, y: usize, color: [u8; 4]| {
		mask[y * 2 + x / 8] &= !(1 << (7 - x % 8));
		pixels[(y * 16 + x) * 4..(y * 16 + x + 1) * 4].copy_from_slice(&color);
	};
	// Sample around the actual 16-pixel center; the previous offset clipped the right edge.
	// HICON expects premultiplied BGRA for partially transparent edge pixels.
	for y in 0..16 {
		for x in 0..16 {
			let coverage = (0..4)
				.flat_map(|sy| (0..4).map(move |sx| (sx, sy)))
				.filter(|(sx, sy)| {
					let dx = (2 * (x * 4 + sx) + 1) as i32 - 64;
					let dy = (2 * (y * 4 + sy) + 1) as i32 - 64;
					dx * dx + dy * dy <= 58 * 58
				})
				.count();
			if coverage > 0 {
				let alpha = (coverage * 255 / 16) as u8;
				paint(
					x,
					y,
					[
						(67 * u32::from(alpha) / 255) as u8,
						(63 * u32::from(alpha) / 255) as u8,
						(242 * u32::from(alpha) / 255) as u8,
						alpha,
					],
				);
			}
		}
	}
	let mut digit = |value: usize, start_x: usize| {
		for (y, row) in DIGITS[value].iter().enumerate() {
			for x in 0..5 {
				if row & (1 << (4 - x)) != 0 {
					paint(start_x + x, y + 4, [255, 255, 255, 255]);
				}
			}
		}
	};
	if count < 10 {
		digit(count as usize, 5);
	} else if count < 100 {
		digit((count / 10) as usize, 2);
		digit((count % 10) as usize, 9);
	} else {
		// Three 3x5 glyphs fit inside the same circle for 99+.
		for start_x in [2, 6] {
			for (y, row) in [7u8, 5, 7, 1, 7].iter().enumerate() {
				for x in 0..3 {
					if row & (1 << (2 - x)) != 0 {
						paint(start_x + x, y + 5, [255, 255, 255, 255]);
					}
				}
			}
		}
		for (y, row) in [2u8, 2, 7, 2, 2].iter().enumerate() {
			for x in 0..3 {
				if row & (1 << (2 - x)) != 0 {
					paint(10 + x, y + 5, [255, 255, 255, 255]);
				}
			}
		}
	}
	(mask, pixels)
}
#[cfg(test)]
mod tests {
	#[test]
	fn badge_has_transparent_corners_and_round_red_background() {
		let (mask, pixels) = super::count_icon(4);
		assert_eq!(pixels[..4], [0; 4]);
		assert_eq!(
			pixels[(2 * 16 + 7) * 4..(2 * 16 + 7) * 4 + 4],
			[67, 63, 242, 255]
		);
		assert_ne!(mask[0] & 128, 0);
		assert_eq!(pixels[(8 * 16 + 7) * 4..(8 * 16 + 7) * 4 + 4], [255; 4]);
	}
}
