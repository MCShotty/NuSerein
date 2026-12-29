//! One bounded, service-authoritative server settings snapshot.
use crate::{Id, Patch};

pub const MAX_SETTINGS_BYTES: usize = 32 * 1024;
pub const MAX_PNG_DATA_URI: usize = 22 + 4 * (256_usize * 1024).div_ceil(3);
/// Animated GIF server icons and profile images are bounded to 2 MiB raw GIF bytes.
pub const MAX_GIF_IMAGE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_GIF_DATA_URI: usize = 22 + 4 * MAX_GIF_IMAGE_BYTES.div_ceil(3);
pub const MAX_ICON_DATA_URI: usize = MAX_GIF_DATA_URI;
pub const SYSTEM_MESSAGE_MASK: u64 = 0b1111;
pub const ACTIVITY_ENABLED: &str = "ACTIVITY_FEED_ENABLED_BY_USER";
pub const ACTIVITY_DISABLED: &str = "ACTIVITY_FEED_DISABLED_BY_USER";
pub const RAID_ALERTS_DISABLED: &str = "RAID_ALERTS_DISABLED";
/// Community servers must keep a verification level of at least low and scan every member.
pub const COMMUNITY: &str = "COMMUNITY";
/// Highest documented guild verification level ("very high": verified phone).
pub const MAX_VERIFICATION_LEVEL: u8 = 4;
/// Highest documented explicit content filter level ("all members").
pub const MAX_CONTENT_FILTER: u8 = 2;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Trait {
	pub label: String,
	pub emoji: Option<String>,
}
impl Trait {
	pub fn valid(&self) -> bool {
		!self.label.trim().is_empty()
			&& text(&self.label, 100, false)
			&& self
				.emoji
				.as_ref()
				.is_none_or(|emoji| !emoji.is_empty() && text(emoji, 80, false))
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
	pub guild: Id,
	pub name: String,
	pub icon: Option<String>,
	pub banner: Option<String>,
	pub splash: Option<String>,
	pub banner_color: Option<u32>,
	pub traits: Vec<Trait>,
	pub description: String,
	pub online_count: Option<u64>,
	pub member_count: Option<u64>,
	pub system_channel_id: Option<Id>,
	pub system_channel_flags: u64,
	pub activity_feed: Option<bool>,
	pub default_message_notifications: u8,
	pub afk_channel_id: Option<Id>,
	pub afk_timeout: u32,
	pub verification_level: u8,
	pub explicit_content_filter: u8,
	pub premium_progress_bar_enabled: bool,
	pub preferred_locale: String,
	pub safety_alerts_channel_id: Option<Id>,
	pub raid_alerts_disabled: bool,
	pub features: Vec<String>,
}
impl Default for Settings {
	fn default() -> Self {
		Self {
			guild: Id(0),
			name: String::new(),
			icon: None,
			banner: None,
			splash: None,
			banner_color: None,
			traits: vec![],
			description: String::new(),
			online_count: None,
			member_count: None,
			system_channel_id: None,
			system_channel_flags: 0,
			activity_feed: None,
			default_message_notifications: 0,
			afk_channel_id: None,
			afk_timeout: 300,
			verification_level: 0,
			explicit_content_filter: 0,
			premium_progress_bar_enabled: false,
			preferred_locale: "en-US".into(),
			safety_alerts_channel_id: None,
			raid_alerts_disabled: false,
			features: vec![],
		}
	}
}
impl Settings {
	pub fn heap_bytes(&self) -> usize {
		self.name.capacity()
			+ self.icon.as_ref().map_or(0, String::capacity)
			+ self.banner.as_ref().map_or(0, String::capacity)
			+ self.splash.as_ref().map_or(0, String::capacity)
			+ self.description.capacity()
			+ self.preferred_locale.capacity()
			+ trait_bytes(&self.traits)
			+ self.features.capacity() * size_of::<String>()
			+ self.features.iter().map(String::capacity).sum::<usize>()
	}
	pub fn community(&self) -> bool {
		self.features.iter().any(|feature| feature == COMMUNITY)
	}
	pub fn has_feature(&self, name: &str) -> bool {
		self.features.iter().any(|feature| feature == name)
	}
	pub fn valid(&self) -> bool {
		self.guild.0 != 0
			&& self.heap_bytes() <= MAX_SETTINGS_BYTES
			&& valid_name(&self.name)
			&& text(&self.description, 300, true)
			&& self
				.icon
				.as_ref()
				.is_none_or(|hash| crate::valid_avatar_hash(hash))
			&& self
				.banner
				.as_ref()
				.is_none_or(|hash| crate::valid_avatar_hash(hash))
			&& self
				.splash
				.as_ref()
				.is_none_or(|hash| crate::valid_avatar_hash(hash))
			&& self.banner_color.is_none_or(|color| color <= 0xff_ffff)
			&& self.traits.len() <= 5
			&& self.traits.iter().all(Trait::valid)
			&& self.default_message_notifications <= 1
			&& valid_timeout(self.afk_timeout)
			&& self.verification_level <= MAX_VERIFICATION_LEVEL
			&& self.explicit_content_filter <= MAX_CONTENT_FILTER
			&& valid_locale(&self.preferred_locale)
			&& self.system_channel_id.is_none_or(|id| id.0 != 0)
			&& self.afk_channel_id.is_none_or(|id| id.0 != 0)
			&& self.safety_alerts_channel_id.is_none_or(|id| id.0 != 0)
			&& self.features.len() <= 256
			&& self.features.iter().all(|feature| {
				!feature.is_empty()
					&& feature.len() <= 128
					&& feature
						.bytes()
						.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
			})
	}
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Edit {
	pub name: Option<String>,
	pub icon: Patch<String>,
	pub banner: Patch<String>,
	pub splash: Patch<String>,
	pub banner_color: Option<u32>,
	pub traits: Option<Vec<Trait>>,
	pub description: Option<String>,
	pub system_channel_id: Patch<Id>,
	pub system_channel_flags: Option<u64>,
	pub activity_feed: Option<bool>,
	pub default_message_notifications: Option<u8>,
	pub afk_channel_id: Patch<Id>,
	pub afk_timeout: Option<u32>,
	pub verification_level: Option<u8>,
	pub explicit_content_filter: Option<u8>,
	pub premium_progress_bar_enabled: Option<bool>,
	pub preferred_locale: Option<String>,
	pub safety_alerts_channel_id: Patch<Id>,
	pub raid_alerts_disabled: Option<bool>,
}
impl Edit {
	pub fn heap_bytes(&self) -> usize {
		self.name.as_ref().map_or(0, String::capacity)
			+ self.description.as_ref().map_or(0, String::capacity)
			+ self.preferred_locale.as_ref().map_or(0, String::capacity)
			+ self.traits.as_ref().map_or(0, trait_bytes)
			+ patch_str_bytes(&self.icon)
			+ patch_str_bytes(&self.banner)
			+ patch_str_bytes(&self.splash)
	}
	pub fn between(before: &Settings, after: &Settings) -> Self {
		Self {
			name: (before.name != after.name).then(|| after.name.clone()),
			icon: if before.icon.is_some() && after.icon.is_none() {
				Patch::Null
			} else {
				Patch::Absent
			},
			banner: if before.banner.is_some() && after.banner.is_none() {
				Patch::Null
			} else {
				Patch::Absent
			},
			splash: if before.splash.is_some() && after.splash.is_none() {
				Patch::Null
			} else {
				Patch::Absent
			},
			banner_color: (before.banner_color != after.banner_color)
				.then_some(after.banner_color)
				.flatten(),
			traits: (before.traits != after.traits).then(|| after.traits.clone()),
			description: (before.description != after.description)
				.then(|| after.description.clone()),
			system_channel_id: changed_id(before.system_channel_id, after.system_channel_id),
			system_channel_flags: (before.system_channel_flags != after.system_channel_flags)
				.then_some(after.system_channel_flags),
			activity_feed: (before.activity_feed != after.activity_feed)
				.then_some(after.activity_feed)
				.flatten(),
			default_message_notifications: (before.default_message_notifications
				!= after.default_message_notifications)
				.then_some(after.default_message_notifications),
			afk_channel_id: changed_id(before.afk_channel_id, after.afk_channel_id),
			afk_timeout: (before.afk_timeout != after.afk_timeout).then_some(after.afk_timeout),
			verification_level: (before.verification_level != after.verification_level)
				.then_some(after.verification_level),
			explicit_content_filter: (before.explicit_content_filter
				!= after.explicit_content_filter)
				.then_some(after.explicit_content_filter),
			premium_progress_bar_enabled: (before.premium_progress_bar_enabled
				!= after.premium_progress_bar_enabled)
				.then_some(after.premium_progress_bar_enabled),
			preferred_locale: (before.preferred_locale != after.preferred_locale)
				.then(|| after.preferred_locale.clone()),
			safety_alerts_channel_id: changed_id(
				before.safety_alerts_channel_id,
				after.safety_alerts_channel_id,
			),
			raid_alerts_disabled: (before.raid_alerts_disabled != after.raid_alerts_disabled)
				.then_some(after.raid_alerts_disabled),
		}
	}
	pub fn is_empty(&self) -> bool {
		self == &Self::default()
	}
	pub fn valid(&self) -> bool {
		self.name
			.as_ref()
			.is_none_or(|name| name.capacity() <= 400 && valid_name(name))
			&& self
				.description
				.as_ref()
				.is_none_or(|value| value.capacity() <= 1200 && text(value, 300, true))
			&& self.banner_color.is_none_or(|value| value <= 0xff_ffff)
			&& self.traits.as_ref().is_none_or(|values| {
				values.len() <= 5 && trait_bytes(values) <= 4096 && values.iter().all(Trait::valid)
			}) && self
			.default_message_notifications
			.is_none_or(|value| value <= 1)
			&& self.afk_timeout.is_none_or(valid_timeout)
			&& self
				.verification_level
				.is_none_or(|value| value <= MAX_VERIFICATION_LEVEL)
			&& self
				.explicit_content_filter
				.is_none_or(|value| value <= MAX_CONTENT_FILTER)
			&& self
				.preferred_locale
				.as_deref()
				.is_none_or(|locale| locale.len() <= 16 && valid_locale(locale))
			&& !matches!(self.system_channel_id, Patch::Value(Id(0)))
			&& !matches!(self.afk_channel_id, Patch::Value(Id(0)))
			&& !matches!(self.safety_alerts_channel_id, Patch::Value(Id(0)))
			&& valid_image_patch(&self.icon)
			&& valid_image_patch(&self.banner)
			&& valid_image_patch(&self.splash)
	}
	/// Apply metadata for synthetic previews only; uploaded image data never becomes a CDN hash.
	pub fn apply(&self, settings: &mut Settings) {
		if let Some(value) = &self.name {
			settings.name.clone_from(value);
		}
		if matches!(self.icon, Patch::Null) {
			settings.icon = None;
		}
		if matches!(self.banner, Patch::Null) {
			settings.banner = None;
		}
		if matches!(self.splash, Patch::Null) {
			settings.splash = None;
		}
		if let Some(value) = self.banner_color {
			settings.banner_color = Some(value);
		}
		if let Some(value) = &self.traits {
			settings.traits.clone_from(value);
		}
		if let Some(value) = &self.description {
			settings.description.clone_from(value);
		}
		apply_id(&self.system_channel_id, &mut settings.system_channel_id);
		if let Some(value) = self.system_channel_flags {
			settings.system_channel_flags = (settings.system_channel_flags & !SYSTEM_MESSAGE_MASK)
				| (value & SYSTEM_MESSAGE_MASK);
		}
		if let Some(value) = self.activity_feed {
			settings.activity_feed = Some(value);
			settings
				.features
				.retain(|feature| feature != ACTIVITY_ENABLED && feature != ACTIVITY_DISABLED);
			settings.features.push(
				if value {
					ACTIVITY_ENABLED
				} else {
					ACTIVITY_DISABLED
				}
				.into(),
			);
		}
		if let Some(value) = self.default_message_notifications {
			settings.default_message_notifications = value;
		}
		apply_id(&self.afk_channel_id, &mut settings.afk_channel_id);
		if let Some(value) = self.afk_timeout {
			settings.afk_timeout = value;
		}
		if let Some(value) = self.verification_level {
			settings.verification_level = value;
		}
		if let Some(value) = self.explicit_content_filter {
			settings.explicit_content_filter = value;
		}
		if let Some(value) = self.premium_progress_bar_enabled {
			settings.premium_progress_bar_enabled = value;
		}
		if let Some(value) = &self.preferred_locale {
			settings.preferred_locale.clone_from(value);
		}
		apply_id(
			&self.safety_alerts_channel_id,
			&mut settings.safety_alerts_channel_id,
		);
		if let Some(disabled) = self.raid_alerts_disabled {
			settings.raid_alerts_disabled = disabled;
			settings
				.features
				.retain(|feature| feature != RAID_ALERTS_DISABLED);
			if disabled {
				settings.features.push(RAID_ALERTS_DISABLED.into());
			}
		}
	}
	/// Community servers reject a verification level of none and partial content scanning.
	pub fn keeps_community_requirements(&self, latest: &Settings) -> bool {
		!latest.community()
			|| self.verification_level.is_none_or(|value| value >= 1)
				&& self
					.explicit_content_filter
					.is_none_or(|value| value == MAX_CONTENT_FILTER)
	}
}
fn patch_str_bytes(patch: &Patch<String>) -> usize {
	match patch {
		Patch::Value(value) => value.capacity(),
		_ => 0,
	}
}
fn valid_image_patch(patch: &Patch<String>) -> bool {
	match patch {
		Patch::Value(uri) => uri.capacity() <= MAX_ICON_DATA_URI && crate::valid_avatar_uri(uri),
		_ => true,
	}
}
fn valid_locale(value: &str) -> bool {
	(2..=16).contains(&value.len())
		&& value
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
fn changed_id(before: Option<Id>, after: Option<Id>) -> Patch<Id> {
	if before == after {
		Patch::Absent
	} else {
		after.map_or(Patch::Null, Patch::Value)
	}
}
fn apply_id(patch: &Patch<Id>, value: &mut Option<Id>) {
	match patch {
		Patch::Value(id) => *value = Some(*id),
		Patch::Null => *value = None,
		Patch::Absent => {}
	}
}
fn trait_bytes(traits: &Vec<Trait>) -> usize {
	traits.capacity() * size_of::<Trait>()
		+ traits
			.iter()
			.map(|value| value.label.capacity() + value.emoji.as_ref().map_or(0, String::capacity))
			.sum::<usize>()
}
fn text(value: &str, max: usize, multiline: bool) -> bool {
	value.len() <= max * 4
		&& value.chars().count() <= max
		&& value
			.chars()
			.all(|c| !c.is_control() || (multiline && matches!(c, '\n' | '\r' | '\t')))
}
fn valid_name(value: &str) -> bool {
	value.trim().chars().count() >= 2 && text(value, 100, false)
}
fn valid_timeout(value: u32) -> bool {
	matches!(value, 60 | 300 | 900 | 1800 | 3600)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn trait_emoji_accepts_76_char_discord_shortcode_and_keeps_bounds() {
		let shortcode_76 =
			"couple_with_heart_person_person_medium_light_skin_tone_medium_dark_skin_tone";
		assert_eq!(shortcode_76.chars().count(), 76);
		let valid_trait = Trait {
			label: "Community".into(),
			emoji: Some(shortcode_76.into()),
		};
		assert!(valid_trait.valid());
		let settings = Settings {
			guild: Id(1),
			name: "Test Server".into(),
			traits: vec![valid_trait.clone()],
			..Settings::default()
		};
		assert!(settings.valid());
		let edit = Edit {
			traits: Some(vec![valid_trait]),
			..Edit::default()
		};
		assert!(edit.valid());

		let too_long = Trait {
			label: "Community".into(),
			emoji: Some("a".repeat(81)),
		};
		assert!(!too_long.valid());

		let empty = Trait {
			label: "Community".into(),
			emoji: Some(String::new()),
		};
		assert!(!empty.valid());
	}
}
