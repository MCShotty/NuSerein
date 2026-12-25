//! Explicit opt-in launch at Windows, macOS, or Linux sign-in. The OS entry is the only saved setting.
//! Call from a worker; demo mode must keep changes in memory instead.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
	pub enabled: bool,
	pub minimized: bool,
}

pub const fn available() -> bool {
	cfg!(any(
		target_os = "windows",
		target_os = "macos",
		target_os = "linux"
	))
}

#[cfg(target_os = "windows")]
pub use native::{load, save};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{load, save};

#[cfg(target_os = "linux")]
pub use linux::{load, save};

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub fn load() -> Result<Settings, &'static str> {
	Err("Automatic startup is currently available on Windows, macOS, and Linux only.")
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub fn save(_settings: Settings) -> Result<(), &'static str> {
	Err("Automatic startup is currently available on Windows, macOS, and Linux only.")
}

#[cfg(target_os = "linux")]
mod linux {
	use super::Settings;
	use std::{
		fs::{self, File, OpenOptions},
		io::{Read, Write},
		os::unix::fs::{DirBuilderExt, OpenOptionsExt},
		path::{Path, PathBuf},
	};

	const DESKTOP_FILE: &str = "cz.viceverse.serein.desktop";
	const MAX_BYTES: u64 = 16 * 1024;
	const READ_ERROR: &str = "Could not read the Linux startup setting.";
	const WRITE_ERROR: &str = "Could not update the Linux startup setting.";
	const PATH_ERROR: &str = "This executable path cannot be registered for Linux startup.";
	const FLATPAK_ERROR: &str =
		"Manage automatic startup for Flatpak apps in your desktop session settings.";
	const INVALID_ENTRY: &str = "The NuSerein startup entry does not match this application. Turn startup on to replace it.";

	fn is_flatpak() -> bool {
		Path::new("/.flatpak-info").is_file() || std::env::var_os("FLATPAK_ID").is_some()
	}

	fn current_executable() -> Result<PathBuf, &'static str> {
		if let (Some(appimage), Some(appdir)) =
			(std::env::var_os("APPIMAGE"), std::env::var_os("APPDIR"))
		{
			let appimage = PathBuf::from(appimage);
			let appdir = PathBuf::from(appdir);
			if appimage.is_absolute() && appdir.is_absolute() {
				return Ok(appimage);
			}
		}
		std::env::current_exe().map_err(|_| PATH_ERROR)
	}

	fn autostart_path(
		xdg_config_home: Option<std::ffi::OsString>,
		home: Option<std::ffi::OsString>,
	) -> Result<PathBuf, &'static str> {
		let config_dir = match xdg_config_home {
			Some(dir) if !dir.is_empty() && Path::new(&dir).is_absolute() => PathBuf::from(dir),
			_ => {
				let home = home
					.filter(|dir| !dir.is_empty() && Path::new(dir).is_absolute())
					.ok_or(PATH_ERROR)?;
				PathBuf::from(home).join(".config")
			}
		};
		Ok(config_dir.join("autostart").join(DESKTOP_FILE))
	}

	fn entry_path() -> Result<PathBuf, &'static str> {
		autostart_path(
			std::env::var_os("XDG_CONFIG_HOME"),
			std::env::var_os("HOME"),
		)
	}

	/// Escapes an executable path for an XDG Desktop Entry `Exec=` value.
	/// Double-quotes the path and escapes reserved characters per the Desktop Entry spec.
	fn escape_exec_arg(path: &str) -> String {
		let mut out = String::with_capacity(path.len() + 2);
		out.push('"');
		for ch in path.chars() {
			match ch {
				// Desktop entry string unescaping runs before Exec quoting, so backslashes
				// and quoted metacharacters need double-escaping.
				'\\' => out.push_str(r"\\\\"),
				'"' => out.push_str(r#"\\""#),
				'`' => out.push_str(r"\\`"),
				'$' => out.push_str(r"\\$"),
				'%' => out.push_str("%%"),
				_ => out.push(ch),
			}
		}
		out.push('"');
		out
	}

	fn desktop_entry(executable: &Path, minimized: bool) -> Result<String, &'static str> {
		let path = executable.to_str().ok_or(PATH_ERROR)?;
		if !executable.is_absolute()
			|| path.ends_with('/')
			|| path.len() > 4096
			|| path.chars().any(char::is_control)
		{
			return Err(PATH_ERROR);
		}
		let escaped = escape_exec_arg(path);
		let suffix = if minimized { " --start-minimized" } else { "" };
		let entry = format!(
			"[Desktop Entry]\n\
			Type=Application\n\
			Version=1.0\n\
			Name=NuSerein\n\
			Comment=Native Discord client\n\
			Exec={escaped} --autostart{suffix}\n\
			Icon=serein\n\
			Terminal=false\n\
			X-GNOME-Autostart-enabled=true\n"
		);
		if entry.len() as u64 > MAX_BYTES {
			return Err(PATH_ERROR);
		}
		Ok(entry)
	}

	fn load_at(path: &Path, executable: &Path) -> Result<Settings, &'static str> {
		let file = match File::open(path) {
			Ok(file) => file,
			Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
				return Ok(Settings::default());
			}
			Err(_) => return Err(READ_ERROR),
		};
		let mut data = String::new();
		file.take(MAX_BYTES + 1)
			.read_to_string(&mut data)
			.map_err(|_| READ_ERROR)?;
		if data.len() as u64 > MAX_BYTES {
			return Err(INVALID_ENTRY);
		}
		for minimized in [false, true] {
			if data == desktop_entry(executable, minimized)? {
				return Ok(Settings {
					enabled: true,
					minimized,
				});
			}
		}
		Err(INVALID_ENTRY)
	}

	fn save_at(path: &Path, executable: &Path, settings: Settings) -> Result<(), &'static str> {
		if !settings.enabled {
			return match fs::remove_file(path) {
				Ok(()) => Ok(()),
				Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
				Err(_) => Err(WRITE_ERROR),
			};
		}
		let data = desktop_entry(executable, settings.minimized)?;
		let parent = path.parent().ok_or(PATH_ERROR)?;
		fs::DirBuilder::new()
			.recursive(true)
			.mode(0o700)
			.create(parent)
			.map_err(|_| WRITE_ERROR)?;
		let mut nonce = [0_u8; 8];
		getrandom::fill(&mut nonce).map_err(|_| WRITE_ERROR)?;
		let temporary = path.with_extension(format!("{:016x}.tmp", u64::from_le_bytes(nonce)));
		let write = (|| -> std::io::Result<()> {
			let mut file = OpenOptions::new()
				.write(true)
				.create_new(true)
				.mode(0o600)
				.open(&temporary)?;
			file.write_all(data.as_bytes())?;
			file.sync_all()?;
			drop(file);
			fs::rename(&temporary, path)?;
			Ok(())
		})();
		if write.is_err() {
			let _ = fs::remove_file(&temporary);
			return Err(WRITE_ERROR);
		}
		Ok(())
	}

	pub fn load() -> Result<Settings, &'static str> {
		if is_flatpak() {
			return Err(FLATPAK_ERROR);
		}
		let path = entry_path()?;
		let executable = current_executable()?;
		load_at(&path, &executable)
	}

	pub fn save(settings: Settings) -> Result<(), &'static str> {
		if is_flatpak() {
			return Err(FLATPAK_ERROR);
		}
		let path = entry_path()?;
		let executable = current_executable()?;
		save_at(&path, &executable, settings)
	}

	#[cfg(test)]
	mod tests {
		use super::*;
		use std::ffi::OsString;
		use std::os::unix::fs::PermissionsExt;

		#[test]
		fn xdg_autostart_path_prefers_absolute_xdg_config_home_and_falls_back_to_home() {
			assert_eq!(
				autostart_path(
					Some(OsString::from("/custom/config")),
					Some(OsString::from("/home/alice")),
				),
				Ok(PathBuf::from(
					"/custom/config/autostart/cz.viceverse.serein.desktop"
				))
			);
			assert_eq!(
				autostart_path(
					Some(OsString::from("relative/config")),
					Some(OsString::from("/home/alice")),
				),
				Ok(PathBuf::from(
					"/home/alice/.config/autostart/cz.viceverse.serein.desktop"
				))
			);
			assert_eq!(
				autostart_path(None, Some(OsString::from("/home/alice"))),
				Ok(PathBuf::from(
					"/home/alice/.config/autostart/cz.viceverse.serein.desktop"
				))
			);
			assert!(autostart_path(None, None).is_err());
			assert!(autostart_path(None, Some(OsString::from("relative"))).is_err());
		}

		#[test]
		fn desktop_entry_escapes_exec_and_rejects_invalid_paths() {
			let spaced = Path::new("/opt/My Apps/serein");
			let entry = desktop_entry(spaced, false).unwrap();
			assert!(entry.contains("Exec=\"/opt/My Apps/serein\" --autostart\n"));
			let minimized = desktop_entry(spaced, true).unwrap();
			assert!(
				minimized.contains("Exec=\"/opt/My Apps/serein\" --autostart --start-minimized\n")
			);

			let special = Path::new(r#"/opt/a$b`c"d\e%f/serein"#);
			let escaped = desktop_entry(special, false).unwrap();
			assert!(escaped.contains(r#"Exec="/opt/a\\$b\\`c\\"d\\\\e%%f/serein" --autostart"#));

			for bad in [
				"relative/serein",
				"/opt/dir/",
				"/opt/bad\npath/serein",
				"/opt/bad\0path/serein",
			] {
				assert!(desktop_entry(Path::new(bad), false).is_err());
			}
			let oversized = format!("/opt/{}/serein", "x".repeat(4100));
			assert!(desktop_entry(Path::new(&oversized), false).is_err());
		}

		#[test]
		fn xdg_autostart_round_trip_foreign_rejection_and_removal() {
			let root = tempfile::tempdir().unwrap();
			let path = root.path().join("autostart").join(DESKTOP_FILE);
			let executable = Path::new("/opt/NuSerein/serein");

			assert_eq!(load_at(&path, executable), Ok(Settings::default()));
			save_at(&path, executable, Settings::default()).unwrap();

			for minimized in [false, true, false] {
				let settings = Settings {
					enabled: true,
					minimized,
				};
				save_at(&path, executable, settings).unwrap();
				assert_eq!(
					fs::symlink_metadata(&path).unwrap().permissions().mode() & 0o777,
					0o600
				);
				assert_eq!(load_at(&path, executable), Ok(settings));
			}

			// A modified or foreign entry is rejected rather than silently adopted.
			fs::write(&path, "[Desktop Entry]\nExec=/usr/bin/other\n").unwrap();
			assert_eq!(load_at(&path, executable), Err(INVALID_ENTRY));

			// Oversized files are rejected within MAX_BYTES.
			fs::write(&path, "x".repeat(MAX_BYTES as usize + 64)).unwrap();
			assert_eq!(load_at(&path, executable), Err(INVALID_ENTRY));

			// Disabling removes the entry cleanly and is idempotent.
			save_at(&path, executable, Settings::default()).unwrap();
			assert!(!path.exists());
			assert_eq!(load_at(&path, executable), Ok(Settings::default()));
			save_at(&path, executable, Settings::default()).unwrap();
		}
	}
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
mod native {
	use super::Settings;
	use std::path::Path;
	use windows::{
		Win32::{
			Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
			System::Registry::{
				HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
				RegSetKeyValueW,
			},
		},
		core::{PCWSTR, w},
	};

	const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
	const VALUE: PCWSTR = w!("Serein");
	// Windows documents a 260-character limit for Run commands, excluding the terminator.
	const MAX_COMMAND: usize = 260;
	const READ_ERROR: &str = "Could not read the Windows startup setting.";
	const WRITE_ERROR: &str = "Could not update the Windows startup setting.";
	const PATH_ERROR: &str = "This executable path cannot be registered for Windows startup.";
	const INVALID_ENTRY: &str = "The NuSerein startup entry does not match this application. Turn startup on to replace it.";

	pub fn load() -> Result<Settings, &'static str> {
		let executable = std::env::current_exe().map_err(|_| PATH_ERROR)?;
		load_at(RUN, &executable)
	}

	pub fn save(settings: Settings) -> Result<(), &'static str> {
		let command = if settings.enabled {
			let executable = std::env::current_exe().map_err(|_| PATH_ERROR)?;
			Some(startup_command(&executable, settings.minimized)?)
		} else {
			None
		};
		save_at(RUN, command.as_deref())
	}

	fn startup_command(executable: &Path, minimized: bool) -> Result<String, &'static str> {
		let path = executable.to_str().ok_or(PATH_ERROR)?;
		if !executable.is_absolute()
			|| path.ends_with(['\\', '/'])
			|| path.chars().any(|ch| ch == '"' || ch.is_control())
			|| path.encode_utf16().count() > MAX_COMMAND
		{
			return Err(PATH_ERROR);
		}
		let suffix = if minimized { " --start-minimized" } else { "" };
		let command = format!("\"{path}\" --autostart{suffix}");
		if command.encode_utf16().count() > MAX_COMMAND {
			return Err(
				"The executable path is too long for Windows startup. Move NuSerein to a shorter path.",
			);
		}
		Ok(command)
	}

	fn parse_command(command: &str, executable: &Path) -> Result<Settings, &'static str> {
		for minimized in [false, true] {
			if command == startup_command(executable, minimized)? {
				return Ok(Settings {
					enabled: true,
					minimized,
				});
			}
		}
		Err(INVALID_ENTRY)
	}

	fn load_at(subkey: PCWSTR, executable: &Path) -> Result<Settings, &'static str> {
		let mut data = [0_u16; MAX_COMMAND + 1];
		let mut bytes = std::mem::size_of_val(&data) as u32;
		// SAFETY: all names are terminated and live for the call; the writable buffer's
		// byte size is exact. RegGetValueW rejects oversized values without allocating.
		let status = unsafe {
			RegGetValueW(
				HKEY_CURRENT_USER,
				subkey,
				VALUE,
				RRF_RT_REG_SZ,
				None,
				Some(data.as_mut_ptr().cast()),
				Some(&mut bytes),
			)
		};
		if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
			return Ok(Settings::default());
		}
		if status != ERROR_SUCCESS {
			return Err(READ_ERROR);
		}
		let units = bytes as usize / 2;
		if !bytes.is_multiple_of(2) || units == 0 || units > data.len() || data[units - 1] != 0 {
			return Err(INVALID_ENTRY);
		}
		let command = String::from_utf16(&data[..units - 1]).map_err(|_| INVALID_ENTRY)?;
		parse_command(&command, executable)
	}

	fn save_at(subkey: PCWSTR, command: Option<&str>) -> Result<(), &'static str> {
		let status = if let Some(command) = command {
			let data: Vec<u16> = command.encode_utf16().chain(Some(0)).collect();
			// SAFETY: names and bounded REG_SZ data are terminated and live for the call.
			// This writes only our named value, creating the subkey if needed.
			unsafe {
				RegSetKeyValueW(
					HKEY_CURRENT_USER,
					subkey,
					VALUE,
					REG_SZ.0,
					Some(data.as_ptr().cast()),
					(data.len() * 2) as u32,
				)
			}
		} else {
			// SAFETY: names are terminated and live for the call. Other values are untouched.
			unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, subkey, VALUE) }
		};
		if status == ERROR_SUCCESS
			|| (command.is_none() && matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND))
		{
			Ok(())
		} else {
			Err(WRITE_ERROR)
		}
	}

	#[cfg(test)]
	mod tests {
		use super::*;
		use windows::Win32::System::Registry::RegDeleteKeyW;

		#[test]
		fn startup_commands_are_quoted_bounded_and_exact() {
			let executable = Path::new(r"C:\Program Files\Serein\serein.exe");
			for minimized in [false, true] {
				let command = startup_command(executable, minimized).unwrap();
				assert!(command.starts_with(r#""C:\Program Files\Serein\serein.exe" --autostart"#));
				assert_eq!(
					parse_command(&command, executable),
					Ok(Settings {
						enabled: true,
						minimized
					})
				);
				assert!(parse_command(&(command + " --other"), executable).is_err());
			}
			for path in [
				"serein.exe",
				"C:\\bad\"path.exe",
				"C:\\bad\0path.exe",
				"C:\\folder\\",
			] {
				assert!(startup_command(Path::new(path), false).is_err());
			}
			assert!(
				startup_command(Path::new(&format!("C:\\{}.exe", "x".repeat(260))), false).is_err()
			);
			let boundary = format!("C:\\{}.exe", "x".repeat(239));
			assert_eq!(
				startup_command(Path::new(&boundary), false).unwrap().len(),
				260
			);
			assert!(startup_command(Path::new(&boundary), true).is_err());
			assert!(startup_command(Path::new(&boundary.replace('x', "😀")), false).is_err());
			assert!(parse_command(r#""C:\Other\serein.exe" --autostart"#, executable).is_err());
		}

		#[test]
		fn isolated_registry_round_trip_and_removal() {
			// This key is outside every Windows startup location, including during test failures.
			struct TestKey(Vec<u16>);
			impl Drop for TestKey {
				fn drop(&mut self) {
					// SAFETY: owned terminated name identifies only this random synthetic test key.
					unsafe {
						let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(self.0.as_ptr()));
					}
				}
			}
			let mut nonce = [0_u8; 8];
			getrandom::fill(&mut nonce).unwrap();
			let name = format!(
				"Software\\SereinStartupTest-{:016x}",
				u64::from_le_bytes(nonce)
			);
			let key = TestKey(name.encode_utf16().chain(Some(0)).collect());
			let subkey = PCWSTR(key.0.as_ptr());
			let executable = Path::new(r"C:\Synthetic Folder\serein.exe");
			assert_eq!(load_at(subkey, executable), Ok(Settings::default()));
			save_at(subkey, None).unwrap();
			for minimized in [false, true, false] {
				let command = startup_command(executable, minimized).unwrap();
				save_at(subkey, Some(&command)).unwrap();
				assert_eq!(
					load_at(subkey, executable),
					Ok(Settings {
						enabled: true,
						minimized
					})
				);
			}
			save_at(subkey, Some(&"x".repeat(1024))).unwrap();
			assert!(load_at(subkey, executable).is_err());
			save_at(subkey, None).unwrap();
			assert_eq!(load_at(subkey, executable), Ok(Settings::default()));
			save_at(subkey, None).unwrap();
		}
	}
}
