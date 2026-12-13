//! Device-local appearance, accessibility, chat display, and auto-idle preferences.

pub const MIN_CHAT_FONT_SIZE: u8 = 12;
pub const MAX_CHAT_FONT_SIZE: u8 = 24;
pub const DEFAULT_CHAT_FONT_SIZE: u8 = 15;

pub const ALLOWED_MESSAGE_GROUP_SPACING: [u8; 5] = [0, 4, 8, 16, 24];
pub const DEFAULT_MESSAGE_GROUP_SPACING: u8 = 8;

/// Allowed auto-idle inactivity thresholds in minutes (`0` disables auto-idle).
pub const ALLOWED_AUTO_IDLE_MINUTES: [u16; 5] = [0, 5, 10, 15, 30];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiDensity {
	Compact,
	#[default]
	Default,
	Spacious,
}

impl UiDensity {
	pub const ALL: [Self; 3] = [Self::Compact, Self::Default, Self::Spacious];

	/// Multiplier applied to sidebar rows, channel rows, and message padding.
	pub fn spacing_scale(self) -> f32 {
		match self {
			Self::Compact => 0.85,
			Self::Default => 1.0,
			Self::Spacious => 1.2,
		}
	}

	/// Extra vertical padding inside message rows.
	pub fn row_padding_delta(self) -> i8 {
		match self {
			Self::Compact => -1,
			Self::Default => 0,
			Self::Spacious => 3,
		}
	}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleColorMode {
	#[default]
	InNames,
	NextToNames,
	Hidden,
}

impl RoleColorMode {
	pub const ALL: [Self; 3] = [Self::InNames, Self::NextToNames, Self::Hidden];

	pub fn as_u8(self) -> u8 {
		match self {
			Self::InNames => 0,
			Self::NextToNames => 1,
			Self::Hidden => 2,
		}
	}

	pub fn from_u8(value: u8) -> Self {
		match value {
			1 => Self::NextToNames,
			2 => Self::Hidden,
			_ => Self::InNames,
		}
	}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationPolicy {
	#[default]
	Always,
	OnHover,
	Never,
}

impl AnimationPolicy {
	pub const ALL: [Self; 3] = [Self::Always, Self::OnHover, Self::Never];

	pub fn allows(self, hovered: bool) -> bool {
		match self {
			Self::Always => true,
			Self::OnHover => hovered,
			Self::Never => false,
		}
	}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpoilerPolicy {
	#[default]
	OnClick,
	ModeratedServers,
	Always,
}

impl SpoilerPolicy {
	pub const ALL: [Self; 3] = [Self::OnClick, Self::ModeratedServers, Self::Always];

	/// Whether a spoiler should be automatically revealed without clicking.
	pub fn auto_reveals(self, moderates_channel: bool) -> bool {
		match self {
			Self::OnClick => false,
			Self::ModeratedServers => moderates_channel,
			Self::Always => true,
		}
	}
}

/// Device-local appearance, accessibility, and chat media display settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AppearancePreferences {
	/// Message timeline body font size in logical pixels (`12..=24`).
	pub chat_font_size: u8,
	/// Vertical space between message groups (`0`, `4`, `8`, `16`, or `24` px).
	pub message_group_spacing: u8,
	/// Interface spacing density (`Compact`, `Default`, or `Spacious`).
	pub ui_density: UiDensity,
	/// Global UI color saturation percentage (`0..=100`).
	pub color_saturation: u8,
	/// How server role colors are rendered beside or inside usernames.
	pub role_color_mode: RoleColorMode,
	/// Always underline links in chat/embeds instead of underlining only on hover.
	pub always_underline_links: bool,
	/// Automatically sync reduced-motion preference with the operating system.
	pub sync_os_reduced_motion: bool,
	/// Animation policy for custom animated emojis in chat.
	pub emoji_animation: AnimationPolicy,
	/// Animation policy for animated stickers in chat and pickers.
	pub sticker_animation: AnimationPolicy,
	/// Display inline previews for uploaded image/video attachments.
	pub show_uploaded_media: bool,
	/// Display inline image/GIF previews linked via URL embeds.
	pub show_linked_images: bool,
	/// Display rich website previews and embed cards.
	pub show_embeds: bool,
	/// Display emoji reaction chips beneath messages.
	pub show_reactions: bool,
	/// When spoiler text and media reveal automatically.
	pub spoiler_policy: SpoilerPolicy,
}

impl Default for AppearancePreferences {
	fn default() -> Self {
		Self {
			chat_font_size: DEFAULT_CHAT_FONT_SIZE,
			message_group_spacing: DEFAULT_MESSAGE_GROUP_SPACING,
			ui_density: UiDensity::Default,
			color_saturation: 100,
			role_color_mode: RoleColorMode::InNames,
			always_underline_links: true,
			sync_os_reduced_motion: false,
			emoji_animation: AnimationPolicy::Always,
			sticker_animation: AnimationPolicy::Always,
			show_uploaded_media: true,
			show_linked_images: true,
			show_embeds: true,
			show_reactions: true,
			spoiler_policy: SpoilerPolicy::OnClick,
		}
	}
}

impl AppearancePreferences {
	pub fn is_valid(self) -> bool {
		(MIN_CHAT_FONT_SIZE..=MAX_CHAT_FONT_SIZE).contains(&self.chat_font_size)
			&& ALLOWED_MESSAGE_GROUP_SPACING.contains(&self.message_group_spacing)
			&& self.color_saturation <= 100
	}
}

pub fn valid_auto_idle_minutes(minutes: u16) -> bool {
	ALLOWED_AUTO_IDLE_MINUTES.contains(&minutes)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn appearance_preferences_validate_bounds_and_policies() {
		let mut prefs = AppearancePreferences::default();
		assert!(prefs.is_valid());
		prefs.chat_font_size = 11;
		assert!(!prefs.is_valid());
		prefs.chat_font_size = 24;
		assert!(prefs.is_valid());
		prefs.message_group_spacing = 12;
		assert!(!prefs.is_valid());
		prefs.message_group_spacing = 24;
		assert!(prefs.is_valid());
		prefs.color_saturation = 101;
		assert!(!prefs.is_valid());
		prefs.color_saturation = 0;
		assert!(prefs.is_valid());
		assert!(AnimationPolicy::Always.allows(false));
		assert!(!AnimationPolicy::OnHover.allows(false));
		assert!(AnimationPolicy::OnHover.allows(true));
		assert!(!AnimationPolicy::Never.allows(true));
		assert!(!SpoilerPolicy::OnClick.auto_reveals(true));
		assert!(SpoilerPolicy::ModeratedServers.auto_reveals(true));
		assert!(!SpoilerPolicy::ModeratedServers.auto_reveals(false));
		assert!(SpoilerPolicy::Always.auto_reveals(false));
		for minutes in ALLOWED_AUTO_IDLE_MINUTES {
			assert!(valid_auto_idle_minutes(minutes));
		}
		assert!(!valid_auto_idle_minutes(7));
	}
}
