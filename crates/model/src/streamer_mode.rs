//! Local Streamer Mode configuration, streaming-app process matching, and text redaction helpers.

/// Device-local Streamer Mode preferences.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct StreamerModePreferences {
	/// Manual toggle to force Streamer Mode on.
	pub enabled: bool,
	/// Automatically enable/disable when OBS, Streamlabs, or XSplit is detected.
	pub auto_detect: bool,
	/// Mask email, phone, user notes, user IDs, approximate locations, and webhook URLs.
	pub hide_personal_info: bool,
	/// Mask invite codes and invite URLs across invite modals, lists, and cards.
	pub hide_invite_links: bool,
	/// Suppress notification and UI sound effects while active.
	pub disable_sounds: bool,
	/// Suppress desktop notifications while active.
	pub disable_notifications: bool,
}

impl Default for StreamerModePreferences {
	fn default() -> Self {
		Self {
			enabled: false,
			auto_detect: true,
			hide_personal_info: true,
			hide_invite_links: true,
			disable_sounds: true,
			disable_notifications: true,
		}
	}
}

impl StreamerModePreferences {
	/// Whether Streamer Mode is currently active given manual state, live process detection,
	/// and whether the user explicitly dismissed the current auto-detected session.
	pub fn effective_active(self, detected: bool, auto_dismissed: bool) -> bool {
		self.enabled || (self.auto_detect && detected && !auto_dismissed)
	}

	pub fn hides_personal_info(self, active: bool) -> bool {
		active && self.hide_personal_info
	}

	pub fn hides_invite_links(self, active: bool) -> bool {
		active && self.hide_invite_links
	}

	pub fn disables_sounds(self, active: bool) -> bool {
		active && self.disable_sounds
	}

	pub fn disables_notifications(self, active: bool) -> bool {
		active && self.disable_notifications
	}
}

/// Known streaming broadcaster executables detected for automatic Streamer Mode.
const STREAMING_EXES: &[&str] = &[
	"obs",
	"obs32",
	"obs64",
	"obs-studio",
	"streamlabs",
	"streamlabs obs",
	"streamlabs desktop",
	"xsplit",
	"xsplit.core",
	"xsplit.broadcaster",
	"xsplit.gamecaster",
];

/// Returns true if a running process path or executable name matches OBS, Streamlabs, or XSplit.
pub fn is_streaming_process(path_or_name: &str) -> bool {
	let trimmed = path_or_name.trim();
	if trimmed.is_empty() || trimmed.len() > 1024 {
		return false;
	}
	let basename = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed).trim();
	if basename.is_empty() {
		return false;
	}
	let lower = basename.to_ascii_lowercase();
	let normalized = lower
		.strip_suffix(".exe")
		.or_else(|| lower.strip_suffix(".appimage"))
		.or_else(|| lower.strip_suffix(".bin"))
		.unwrap_or(&lower);
	STREAMING_EXES.contains(&normalized)
}

/// Returns the first detected streaming app label from a bounded running-process snapshot.
pub fn detect_streaming_app<'a>(
	processes: impl IntoIterator<Item = &'a str>,
) -> Option<&'static str> {
	for process in processes.into_iter().take(4096) {
		if !is_streaming_process(process) {
			continue;
		}
		let lower = process
			.rsplit(['/', '\\'])
			.next()
			.unwrap_or(process)
			.to_ascii_lowercase();
		if lower.contains("streamlabs") {
			return Some("Streamlabs");
		}
		if lower.contains("xsplit") {
			return Some("XSplit");
		}
		return Some("OBS Studio");
	}
	None
}

/// Masked replacement for an invite link or code in Streamer Mode.
pub const REDACTED_INVITE_CODE: &str = "••••••••";
pub const REDACTED_INVITE_URL: &str = "https://discord.gg/••••••••";
pub const REDACTED_WEBHOOK_URL: &str = "https://discord.com/api/webhooks/••••••••/••••••••";

/// Masks any Discord invite URL segments (`discord.gg/<code>`, `discord.com/invite/<code>`,
/// `discordapp.com/invite/<code>`) within a bounded text snippet.
pub fn redact_invite_links(text: &str) -> String {
	const SCHEME_PREFIXES: &[&str] = &[
		"https://discord.gg/",
		"http://discord.gg/",
		"https://discord.com/invite/",
		"http://discord.com/invite/",
		"https://discordapp.com/invite/",
		"http://discordapp.com/invite/",
	];
	const BARE_PREFIXES: &[&str] = &[
		"discord.gg/",
		"discord.com/invite/",
		"discordapp.com/invite/",
	];
	let mut out = String::with_capacity(text.len());
	let bytes = text.as_bytes();
	let mut cursor = 0;
	while cursor < text.len() {
		let remaining = &text[cursor..];
		let matched = SCHEME_PREFIXES
			.iter()
			.find(|prefix| {
				remaining.len() >= prefix.len()
					&& remaining.is_char_boundary(prefix.len())
					&& remaining[..prefix.len()].eq_ignore_ascii_case(prefix)
			})
			.or_else(|| {
				let at_boundary = cursor == 0
					|| !(bytes[cursor - 1].is_ascii_alphanumeric()
						|| matches!(bytes[cursor - 1], b'-' | b'.' | b'_'));
				at_boundary.then(|| {
					BARE_PREFIXES.iter().find(|prefix| {
						remaining.len() >= prefix.len()
							&& remaining.is_char_boundary(prefix.len())
							&& remaining[..prefix.len()].eq_ignore_ascii_case(prefix)
					})
				})?
			});
		if let Some(prefix) = matched {
			out.push_str(&remaining[..prefix.len()]);
			cursor += prefix.len();
			let start = cursor;
			while cursor < bytes.len()
				&& (bytes[cursor].is_ascii_alphanumeric() || matches!(bytes[cursor], b'-' | b'_'))
			{
				cursor += 1;
			}
			if cursor > start {
				out.push_str(REDACTED_INVITE_CODE);
			}
		} else if let Some(ch) = remaining.chars().next() {
			out.push(ch);
			cursor += ch.len_utf8();
		} else {
			break;
		}
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn streaming_process_detection_matches_broadcasters_without_false_positives() {
		for matched in [
			"obs",
			"obs64.exe",
			"/usr/bin/obs",
			"C:\\Program Files\\obs-studio\\bin\\64bit\\obs64.exe",
			"/Applications/OBS.app/Contents/MacOS/obs",
			"Streamlabs Desktop.exe",
			"streamlabs",
			"XSplit.Broadcaster.exe",
			"xsplit.core.exe",
		] {
			assert!(
				is_streaming_process(matched),
				"expected match for {matched}"
			);
		}
		for rejected in [
			"",
			"observer",
			"obs_helper",
			"notepad.exe",
			"firefox",
			"serein",
		] {
			assert!(
				!is_streaming_process(rejected),
				"unexpected match for {rejected}"
			);
		}
		assert_eq!(
			detect_streaming_app(["firefox", "/usr/bin/obs"]),
			Some("OBS Studio")
		);
		assert_eq!(
			detect_streaming_app(["Streamlabs Desktop.exe"]),
			Some("Streamlabs")
		);
		assert_eq!(
			detect_streaming_app(["XSplit.Broadcaster.exe"]),
			Some("XSplit")
		);
		assert_eq!(detect_streaming_app(["firefox", "serein"]), None);
	}

	#[test]
	fn effective_state_respects_manual_auto_detect_and_dismissal() {
		let mut prefs = StreamerModePreferences::default();
		assert!(!prefs.effective_active(false, false));
		assert!(prefs.effective_active(true, false));
		assert!(!prefs.effective_active(true, true));
		prefs.auto_detect = false;
		assert!(!prefs.effective_active(true, false));
		prefs.enabled = true;
		assert!(prefs.effective_active(false, true));
	}

	#[test]
	fn invite_redaction_masks_codes_and_preserves_surrounding_text() {
		assert_eq!(
			redact_invite_links("Join https://discord.gg/AbC-123_xy now!"),
			"Join https://discord.gg/•••••••• now!"
		);
		assert_eq!(
			redact_invite_links("Use https://DISCORD.COM/invite/secret99 or plain text."),
			"Use https://DISCORD.COM/invite/•••••••• or plain text."
		);
		assert_eq!(
			redact_invite_links("Try discord.gg/bareCode12 and (discord.com/invite/xyz_9)!"),
			"Try discord.gg/•••••••• and (discord.com/invite/••••••••)!"
		);
		assert_eq!(
			redact_invite_links("Not matching notdiscord.gg/keepme or sub.discord.gg/keepme."),
			"Not matching notdiscord.gg/keepme or sub.discord.gg/keepme."
		);
	}
}
