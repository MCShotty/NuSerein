//! One running client per user session. A second launch asks the running client to show its
//! window and exits, instead of starting another tray-resident instance. macOS bundles are
//! unique through LaunchServices, so there the Dock's reopen request shows the window.

use std::sync::{
	Arc,
	atomic::{AtomicBool, Ordering},
};

#[cfg(all(
	any(target_os = "windows", target_os = "linux"),
	not(feature = "development-data")
))]
const NAME: &str = "cz.viceverse.serein";
#[cfg(all(
	any(target_os = "windows", target_os = "linux"),
	feature = "development-data"
))]
const NAME: &str = "cz.viceverse.serein.development";

pub enum Launch {
	Primary(Instance),
	/// Another instance owns this session and was asked to show itself.
	Forwarded,
}

/// Owns this session's instance claim; pending show requests are read by the UI.
#[derive(Default)]
pub struct Instance {
	requested: Arc<AtomicBool>,
	#[cfg(target_os = "windows")]
	event: Option<win::Event>,
	#[cfg(target_os = "linux")]
	listener: Option<std::os::unix::net::UnixListener>,
	#[cfg(target_os = "macos")]
	reopen: Option<macos::Reopen>,
}

/// Claims this session. A failed claim never blocks startup; it only allows duplicates.
pub fn claim() -> Launch {
	#[cfg(target_os = "windows")]
	return match win::claim() {
		Some(event) => Launch::Primary(Instance {
			event,
			..Instance::default()
		}),
		None => Launch::Forwarded,
	};
	#[cfg(target_os = "linux")]
	return match linux::claim() {
		Some(listener) => Launch::Primary(Instance {
			listener,
			..Instance::default()
		}),
		None => Launch::Forwarded,
	};
	#[cfg(not(any(target_os = "windows", target_os = "linux")))]
	Launch::Primary(Instance::default())
}

impl Instance {
	/// Starts answering later launches. `restore` runs off the UI thread before `wake`, for
	/// compositors that send no frames to a hidden window.
	pub fn listen(
		&mut self,
		#[cfg_attr(not(target_os = "macos"), allow(unused_variables))] window: Arc<
			winit::window::Window,
		>,
		restore: impl Fn() + Send + Sync + 'static,
		wake: impl Fn() + Send + Sync + 'static,
	) {
		let requested = self.requested.clone();
		let request = move || {
			restore();
			requested.store(true, Ordering::Release);
			wake();
		};
		#[cfg(target_os = "windows")]
		if let Some(event) = self.event.take() {
			event.listen(request);
		}
		#[cfg(target_os = "linux")]
		if let Some(listener) = self.listener.take() {
			linux::listen(listener, request);
		}
		#[cfg(target_os = "macos")]
		{
			self.reopen = macos::Reopen::install(window, request);
		}
		#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
		let _ = request;
	}

	/// Whether another launch or a Dock reopen asked to show the window since the last call.
	pub fn take_show_request(&self) -> bool {
		self.requested.swap(false, Ordering::AcqRel)
	}
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
mod win {
	use windows::{
		Win32::{
			Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0},
			System::Threading::{
				CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent,
				WaitForSingleObject,
			},
			UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow},
		},
		core::HSTRING,
	};

	/// A named auto-reset event in this logon session; it disappears with its last handle.
	pub struct Event(HANDLE);
	// SAFETY: kernel event handles may be waited on and closed from any thread.
	unsafe impl Send for Event {}

	impl Drop for Event {
		fn drop(&mut self) {
			if !self.0.is_invalid() {
				// SAFETY: `Event` uniquely owns this kernel event handle; `Drop` closes it once.
				let _ = unsafe { CloseHandle(self.0) };
			}
		}
	}

	fn name() -> HSTRING {
		HSTRING::from(format!("Local\\{}.show", super::NAME))
	}

	/// `None` when another instance owns the event and was signalled.
	pub fn claim() -> Option<Option<Event>> {
		let name = name();
		// SAFETY: the name outlives the call; default security keeps the event per-session.
		let Ok(handle) = (unsafe { CreateEventW(None, false, false, &name) }) else {
			return Some(None);
		};
		if handle.is_invalid() {
			return Some(None);
		}
		// SAFETY: read immediately after the CreateEventW call that set it.
		if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
			return Some(Some(Event(handle)));
		}
		// SAFETY: closes only the duplicate handle opened above.
		let _ = unsafe { CloseHandle(handle) };
		// SAFETY: the name outlives the call and the returned handle is closed below.
		let Ok(existing) = (unsafe { OpenEventW(EVENT_MODIFY_STATE, false, &name) }) else {
			return Some(None);
		};
		// SAFETY: this launch was started by the user, so it may lend foreground rights to the
		// running instance before waking it; `existing` is a valid event handle.
		unsafe {
			let _ = AllowSetForegroundWindow(ASFW_ANY);
			let _ = SetEvent(existing);
			let _ = CloseHandle(existing);
		}
		None
	}

	impl Event {
		fn wait(&self) -> bool {
			// SAFETY: the handle stays open for the lifetime of this `Event` owned by the thread.
			unsafe { WaitForSingleObject(self.0, INFINITE) == WAIT_OBJECT_0 }
		}
		pub fn listen(self, request: impl Fn() + Send + 'static) {
			let _ = std::thread::Builder::new()
				.name("serein-instance".into())
				.spawn(move || {
					while self.wait() {
						request();
					}
				});
		}
	}

	#[cfg(test)]
	mod tests {
		use super::*;

		#[test]
		fn dropping_event_closes_kernel_handle_and_ignores_invalid_handles() {
			let unique = HSTRING::from(format!(
				"Local\\{}.test.drop.{}",
				super::super::NAME,
				std::process::id()
			));
			// SAFETY: unique event name outlives CreateEventW; Event takes unique ownership.
			let handle = unsafe { CreateEventW(None, false, false, &unique) }.unwrap();
			let event = Event(handle);
			// SAFETY: OpenEventW probes existence while the owned handle is alive.
			let probe = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, &unique) }.unwrap();
			// SAFETY: Close the temporary probe handle before dropping `event`.
			let _ = unsafe { CloseHandle(probe) };
			drop(event);
			// SAFETY: Once the last handle closes, the named kernel event disappears.
			assert!(unsafe { OpenEventW(EVENT_MODIFY_STATE, false, &unique) }.is_err());
			// Null/invalid handles are ignored safely on drop.
			drop(Event(HANDLE(std::ptr::null_mut())));
		}
	}
}

#[cfg(target_os = "linux")]
mod linux {
	use std::{
		fs::{self, Permissions},
		io::ErrorKind,
		os::unix::{
			fs::{FileTypeExt, MetadataExt, PermissionsExt},
			net::{UnixListener, UnixStream},
		},
		path::{Path, PathBuf},
	};

	#[allow(unsafe_code)]
	fn effective_uid() -> u32 {
		unsafe extern "C" {
			fn geteuid() -> u32;
		}
		// SAFETY: POSIX geteuid takes no arguments and always returns the effective user ID.
		unsafe { geteuid() }
	}

	fn socket_path_in(directory: &Path, expected_uid: u32) -> Option<PathBuf> {
		if !directory.is_absolute() {
			return None;
		}
		let metadata = fs::symlink_metadata(directory).ok()?;
		if !metadata.is_dir()
			|| metadata.file_type().is_symlink()
			|| metadata.uid() != expected_uid
			|| metadata.mode() & 0o077 != 0
		{
			return None;
		}
		Some(directory.join(format!("{}.sock", super::NAME)))
	}

	/// The per-user runtime directory is private to this user, so only their launches connect.
	fn path() -> Option<PathBuf> {
		let directory = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
		socket_path_in(&directory, effective_uid())
	}

	fn bind_private(path: &Path) -> std::io::Result<UnixListener> {
		let listener = UnixListener::bind(path)?;
		if let Err(error) = fs::set_permissions(path, Permissions::from_mode(0o600)) {
			let _ = fs::remove_file(path);
			return Err(error);
		}
		Ok(listener)
	}

	fn claim_at(path: &Path) -> Option<Option<UnixListener>> {
		match bind_private(path) {
			Ok(listener) => Some(Some(listener)),
			Err(error) if error.kind() == ErrorKind::AddrInUse => {
				if UnixStream::connect(path).is_ok() {
					return None;
				}
				// Only unlink a stale socket left by a crashed instance, never a file or symlink.
				let Ok(metadata) = fs::symlink_metadata(path) else {
					return Some(None);
				};
				if !metadata.file_type().is_socket() {
					return Some(None);
				}
				if fs::remove_file(path).is_err() {
					return Some(None);
				}
				Some(bind_private(path).ok())
			}
			Err(_) => Some(None),
		}
	}

	/// `None` when a running instance accepted the connection, which is its show request.
	pub fn claim() -> Option<Option<UnixListener>> {
		let Some(path) = path() else {
			return Some(None);
		};
		claim_at(&path)
	}

	fn accept_backoff(error: &std::io::Error) -> Option<std::time::Duration> {
		use std::time::Duration;
		match error.kind() {
			ErrorKind::Interrupted => Some(Duration::from_millis(10)),
			ErrorKind::WouldBlock | ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset => {
				Some(Duration::from_millis(25))
			}
			_ => match error.raw_os_error() {
				// EMFILE (24), ENFILE (23), ENOBUFS (105), ENOMEM (12), EAGAIN (11)
				Some(11 | 12 | 23 | 24 | 105) => Some(Duration::from_millis(100)),
				// Fatal descriptor/socket errors (e.g. EBADF, EINVAL, ENOTSOCK, EOPNOTSUPP).
				_ => None,
			},
		}
	}

	pub fn listen(listener: UnixListener, request: impl Fn() + Send + 'static) {
		let _ = std::thread::Builder::new()
			.name("serein-instance".into())
			.spawn(move || {
				// Connections carry no data; accepting one is the request.
				for stream in listener.incoming() {
					match stream {
						Ok(_) => request(),
						Err(error) => {
							if let Some(delay) = accept_backoff(&error) {
								std::thread::sleep(delay);
							} else {
								break;
							}
						}
					}
				}
			});
	}

	#[cfg(test)]
	mod tests {
		use super::*;
		use std::os::unix::fs::symlink;

		#[test]
		fn validates_runtime_directory_ownership_permissions_and_symlink_safety() {
			let root = tempfile::tempdir().unwrap();
			let private = root.path().join("runtime");
			fs::create_dir(&private).unwrap();
			fs::set_permissions(&private, Permissions::from_mode(0o700)).unwrap();
			let uid = effective_uid();

			assert_eq!(
				socket_path_in(&private, uid),
				Some(private.join(format!("{}.sock", super::super::NAME)))
			);
			assert_eq!(socket_path_in(Path::new("relative"), uid), None);
			assert_eq!(socket_path_in(&private, uid.wrapping_add(1)), None);

			let link = root.path().join("runtime-link");
			symlink(&private, &link).unwrap();
			assert_eq!(socket_path_in(&link, uid), None);

			fs::set_permissions(&private, Permissions::from_mode(0o755)).unwrap();
			assert_eq!(socket_path_in(&private, uid), None);
			fs::set_permissions(&private, Permissions::from_mode(0o750)).unwrap();
			assert_eq!(socket_path_in(&private, uid), None);
		}

		#[test]
		fn enforces_private_socket_mode_and_only_unlinks_stale_sockets() {
			let root = tempfile::tempdir().unwrap();
			fs::set_permissions(root.path(), Permissions::from_mode(0o700)).unwrap();

			// Existing ordinary file or symlink must never be unlinked on AddrInUse.
			let regular = root.path().join("regular.sock");
			fs::write(&regular, b"preserve").unwrap();
			assert!(matches!(claim_at(&regular), Some(None)));
			assert_eq!(fs::read(&regular).unwrap(), b"preserve");

			let link = root.path().join("link.sock");
			symlink(&regular, &link).unwrap();
			assert!(matches!(claim_at(&link), Some(None)));
			assert!(
				fs::symlink_metadata(&link)
					.unwrap()
					.file_type()
					.is_symlink()
			);
			assert_eq!(fs::read(&regular).unwrap(), b"preserve");

			// Fresh bind sets 0o600 permissions; live listener forwards a second claim.
			let socket = root.path().join("instance.sock");
			let listener = claim_at(&socket).unwrap().unwrap();
			assert_eq!(fs::symlink_metadata(&socket).unwrap().mode() & 0o777, 0o600);
			assert!(claim_at(&socket).is_none());

			// Dropping the listener leaves a stale socket that a subsequent claim replaces.
			drop(listener);
			let rebound = claim_at(&socket).unwrap().unwrap();
			assert_eq!(fs::symlink_metadata(&socket).unwrap().mode() & 0o777, 0o600);
			drop(rebound);
		}

		#[test]
		fn accept_backoff_sleeps_on_transient_errors_and_exits_on_fatal_errors() {
			assert!(accept_backoff(&std::io::Error::from(ErrorKind::Interrupted)).is_some());
			assert!(accept_backoff(&std::io::Error::from(ErrorKind::WouldBlock)).is_some());
			assert!(accept_backoff(&std::io::Error::from(ErrorKind::ConnectionAborted)).is_some());
			assert!(accept_backoff(&std::io::Error::from_raw_os_error(24)).is_some()); // EMFILE
			assert!(accept_backoff(&std::io::Error::from_raw_os_error(23)).is_some()); // ENFILE
			assert_eq!(accept_backoff(&std::io::Error::from_raw_os_error(9)), None); // EBADF
			assert_eq!(accept_backoff(&std::io::Error::from_raw_os_error(22)), None); // EINVAL
		}
	}
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod macos {
	use objc2::{
		DefinedClass, MainThreadOnly, class, define_class, msg_send, rc::Retained,
		runtime::AnyObject, sel,
	};
	use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol};
	use std::sync::Arc;

	/// `kCoreEventClass` / `kAEReopenApplication`: Dock clicks and relaunches of a running app.
	const CORE_EVENT_CLASS: u32 = u32::from_be_bytes(*b"aevt");
	const REOPEN_APPLICATION: u32 = u32::from_be_bytes(*b"rapp");

	struct State {
		window: Arc<winit::window::Window>,
		request: Box<dyn Fn()>,
	}

	define_class!(
		// SAFETY: NSObject has no subclassing requirements. The handler stays on the main
		// thread and is retained until it is unregistered on drop.
		#[unsafe(super = NSObject)]
		#[name = "SereinReopenHandler"]
		#[thread_kind = MainThreadOnly]
		#[ivars = State]
		struct Handler;

		// SAFETY: NSObjectProtocol has no additional requirements.
		unsafe impl NSObjectProtocol for Handler {}

		impl Handler {
			#[unsafe(method(handleReopen:withReplyEvent:))]
			fn reopen(&self, _event: &AnyObject, _reply: &AnyObject) {
				let state = self.ivars();
				// A hidden window may receive no frames, so show it before waking the UI.
				state.window.set_visible(true);
				state.window.set_minimized(false);
				state.window.focus_window();
				(state.request)();
			}
		}
	);

	pub struct Reopen {
		_handler: Retained<Handler>,
	}

	impl Reopen {
		/// Replaces AppKit's reopen handler, which only restores minimized windows.
		pub fn install(
			window: Arc<winit::window::Window>,
			request: impl Fn() + 'static,
		) -> Option<Self> {
			let mtm = MainThreadMarker::new()?;
			let handler = Handler::alloc(mtm).set_ivars(State {
				window,
				request: Box::new(request),
			});
			// SAFETY: NSObject init initializes this allocated NSObject subclass.
			let handler: Retained<Handler> = unsafe { msg_send![super(handler), init] };
			// SAFETY: the selector is implemented above with the Apple event handler signature,
			// and Reopen keeps the handler alive until it is unregistered.
			unsafe {
				let manager: Retained<AnyObject> =
					msg_send![class!(NSAppleEventManager), sharedAppleEventManager];
				let _: () = msg_send![
					&manager,
					setEventHandler: &*handler,
					andSelector: sel!(handleReopen:withReplyEvent:),
					forEventClass: CORE_EVENT_CLASS,
					andEventID: REOPEN_APPLICATION,
				];
			}
			Some(Self { _handler: handler })
		}
	}

	impl Drop for Reopen {
		fn drop(&mut self) {
			// SAFETY: unregisters the handler installed above before it is released.
			unsafe {
				let manager: Retained<AnyObject> =
					msg_send![class!(NSAppleEventManager), sharedAppleEventManager];
				let _: () = msg_send![
					&manager,
					removeEventHandlerForEventClass: CORE_EVENT_CLASS,
					andEventID: REOPEN_APPLICATION,
				];
			}
		}
	}
}
