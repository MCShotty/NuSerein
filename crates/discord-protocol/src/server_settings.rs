//! Guild metadata uses the documented guild route; profile metadata is unofficial.
//! Observed profile schema: https://docs.discord.food/resources/discovery#guild-profile-object
use crate::DecodeError;
use model::{
	Id, Patch,
	server_settings::{
		ACTIVITY_DISABLED, ACTIVITY_ENABLED, Edit, RAID_ALERTS_DISABLED, Settings, Trait,
	},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

pub const MAX_SETTINGS_WIRE: usize = 1024 * 1024;

#[derive(Deserialize)]
struct Guild {
	id: Id,
	#[serde(default)]
	banner: Option<String>,
	#[serde(default)]
	splash: Option<String>,
	system_channel_id: Option<Id>,
	system_channel_flags: u64,
	#[serde(deserialize_with = "crate::lossy::bounded_vec::<_, _, 256>")]
	features: Vec<String>,
	default_message_notifications: u8,
	afk_channel_id: Option<Id>,
	afk_timeout: u32,
	#[serde(default)]
	verification_level: u8,
	#[serde(default)]
	explicit_content_filter: u8,
	#[serde(default)]
	premium_progress_bar_enabled: bool,
	#[serde(default)]
	preferred_locale: Option<String>,
	#[serde(default)]
	safety_alerts_channel_id: Option<Id>,
}
#[derive(Deserialize)]
struct Profile {
	id: Id,
	name: String,
	#[serde(default)]
	icon_hash: Option<String>,
	#[serde(default)]
	description: Option<String>,
	#[serde(default)]
	brand_color_primary: Option<String>,
	#[serde(default, deserialize_with = "crate::lossy::opt_bounded_vec::<_, _, 5>")]
	traits: Option<Vec<ProfileTrait>>,
	#[serde(default)]
	online_count: Option<u64>,
	#[serde(default)]
	member_count: Option<u64>,
}
#[derive(Deserialize)]
struct ProfileTrait {
	label: String,
	#[serde(default)]
	emoji_name: Option<String>,
	#[serde(default)]
	emoji_id: Option<Id>,
	#[serde(default, deserialize_with = "crate::lossy::null_default")]
	emoji_animated: bool,
	#[serde(default, deserialize_with = "crate::lossy::null_default")]
	position: u8,
}
pub fn decode_settings(
	guild: Id,
	guild_bytes: &[u8],
	profile_bytes: &[u8],
) -> Result<Settings, DecodeError> {
	if guild_bytes.len() > MAX_SETTINGS_WIRE || profile_bytes.len() > MAX_SETTINGS_WIRE {
		return Err(DecodeError);
	}
	let metadata: Guild = crate::decode(guild_bytes)?;
	let profile: Profile = crate::decode(profile_bytes)?;
	if metadata.id != guild || profile.id != guild {
		return Err(DecodeError);
	}
	let mut raw_traits = profile.traits.unwrap_or_default();
	raw_traits.sort_by_key(|value| value.position);
	let banner_color = profile
		.brand_color_primary
		.filter(|color| !color.is_empty())
		.map(|color| {
			let hex = color.strip_prefix('#').ok_or(DecodeError)?;
			if hex.len() != 6 {
				return Err(DecodeError);
			}
			u32::from_str_radix(hex, 16).map_err(|_| DecodeError)
		})
		.transpose()?;
	let enabled = metadata
		.features
		.iter()
		.any(|value| value == ACTIVITY_ENABLED);
	let disabled = metadata
		.features
		.iter()
		.any(|value| value == ACTIVITY_DISABLED);
	if enabled && disabled {
		return Err(DecodeError);
	}
	let raid_alerts_disabled = metadata
		.features
		.iter()
		.any(|value| value == RAID_ALERTS_DISABLED);
	let settings = Settings {
		guild,
		name: profile.name,
		icon: profile.icon_hash,
		banner: metadata.banner,
		splash: metadata.splash,
		banner_color,
		traits: raw_traits
			.into_iter()
			.map(|value| Trait {
				label: value.label,
				emoji: if value.emoji_id.is_some() || value.emoji_animated {
					None
				} else {
					value.emoji_name
				},
			})
			.collect(),
		description: profile.description.unwrap_or_default(),
		online_count: profile.online_count,
		member_count: profile.member_count,
		system_channel_id: metadata.system_channel_id,
		system_channel_flags: metadata.system_channel_flags,
		activity_feed: if enabled {
			Some(true)
		} else if disabled {
			Some(false)
		} else {
			None
		},
		default_message_notifications: metadata.default_message_notifications,
		afk_channel_id: metadata.afk_channel_id,
		afk_timeout: metadata.afk_timeout,
		verification_level: metadata.verification_level,
		explicit_content_filter: metadata.explicit_content_filter,
		premium_progress_bar_enabled: metadata.premium_progress_bar_enabled,
		preferred_locale: metadata.preferred_locale.unwrap_or_else(|| "en-US".into()),
		safety_alerts_channel_id: metadata.safety_alerts_channel_id,
		raid_alerts_disabled,
		features: metadata.features,
	};
	if !settings.valid() {
		return Err(DecodeError);
	}
	Ok(settings)
}

/// Both bodies are partial. Unknown guild flags and features come from a fresh GET.
pub fn encode_edit(edit: &Edit, latest: &Settings) -> Result<(Value, Value), DecodeError> {
	if !edit.valid() || !latest.valid() || !edit.keeps_community_requirements(latest) {
		return Err(DecodeError);
	}
	let mut profile = Map::new();
	let mut guild = Map::new();
	if let Some(name) = &edit.name {
		profile.insert("name".into(), json!(name));
	}
	match &edit.icon {
		Patch::Null => {
			profile.insert("icon".into(), Value::Null);
		}
		Patch::Value(uri) => {
			if !crate::group_actions::valid_server_icon_data_uri(uri) {
				return Err(DecodeError);
			}
			profile.insert("icon".into(), json!(uri));
		}
		Patch::Absent => {}
	}
	match &edit.banner {
		Patch::Null => {
			guild.insert("banner".into(), Value::Null);
		}
		Patch::Value(uri) => {
			if !crate::group_actions::valid_server_icon_data_uri(uri) {
				return Err(DecodeError);
			}
			guild.insert("banner".into(), json!(uri));
		}
		Patch::Absent => {}
	}
	match &edit.splash {
		Patch::Null => {
			guild.insert("splash".into(), Value::Null);
		}
		Patch::Value(uri) => {
			if !crate::group_actions::valid_server_icon_data_uri(uri) {
				return Err(DecodeError);
			}
			guild.insert("splash".into(), json!(uri));
		}
		Patch::Absent => {}
	}
	if let Some(color) = edit.banner_color {
		profile.insert("brand_color_primary".into(), json!(format!("#{color:06x}")));
	}
	if let Some(description) = &edit.description {
		profile.insert("description".into(), json!(description));
	}
	if let Some(traits) = &edit.traits {
		profile.insert("traits".into(), Value::Array(traits.iter().enumerate().map(|(position, value)| json!({"label":value.label,"emoji_name":value.emoji,"emoji_id":null,"emoji_animated":false,"position":position})).collect()));
	}
	insert_id(&mut guild, "system_channel_id", &edit.system_channel_id);
	insert_id(&mut guild, "afk_channel_id", &edit.afk_channel_id);
	insert_id(
		&mut guild,
		"safety_alerts_channel_id",
		&edit.safety_alerts_channel_id,
	);
	if let Some(value) = edit.system_channel_flags {
		let mask = model::server_settings::SYSTEM_MESSAGE_MASK;
		guild.insert(
			"system_channel_flags".into(),
			json!((latest.system_channel_flags & !mask) | (value & mask)),
		);
	}
	if let Some(value) = edit.default_message_notifications {
		guild.insert("default_message_notifications".into(), json!(value));
	}
	if let Some(value) = edit.afk_timeout {
		guild.insert("afk_timeout".into(), json!(value));
	}
	if let Some(value) = edit.verification_level {
		guild.insert("verification_level".into(), json!(value));
	}
	if let Some(value) = edit.explicit_content_filter {
		guild.insert("explicit_content_filter".into(), json!(value));
	}
	if let Some(value) = edit.premium_progress_bar_enabled {
		guild.insert("premium_progress_bar_enabled".into(), json!(value));
	}
	if let Some(value) = &edit.preferred_locale {
		guild.insert("preferred_locale".into(), json!(value));
	}
	if edit.activity_feed.is_some() || edit.raid_alerts_disabled.is_some() {
		let mut features: Vec<&str> = latest.features.iter().map(String::as_str).collect();
		if let Some(value) = edit.activity_feed {
			features.retain(|f| *f != ACTIVITY_ENABLED && *f != ACTIVITY_DISABLED);
			features.push(if value {
				ACTIVITY_ENABLED
			} else {
				ACTIVITY_DISABLED
			});
		}
		if let Some(disabled) = edit.raid_alerts_disabled {
			features.retain(|f| *f != RAID_ALERTS_DISABLED);
			if disabled {
				features.push(RAID_ALERTS_DISABLED);
			}
		}
		guild.insert("features".into(), json!(features));
	}
	Ok((Value::Object(profile), Value::Object(guild)))
}
fn insert_id(body: &mut Map<String, Value>, key: &str, patch: &Patch<Id>) {
	match patch {
		Patch::Value(id) => {
			body.insert(key.into(), json!(id));
		}
		Patch::Null => {
			body.insert(key.into(), Value::Null);
		}
		Patch::Absent => {}
	}
}
pub fn confirm_guild(bytes: &[u8], guild: Id) -> Result<(), DecodeError> {
	#[derive(Deserialize)]
	struct Identity {
		id: Id,
	}
	let response: Identity = crate::decode(bytes)?;
	if response.id != guild {
		return Err(DecodeError);
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	const GUILD: &[u8] = br#"{"id":"10","system_channel_id":null,"system_channel_flags":0,"features":["COMMUNITY"],"default_message_notifications":1,"afk_channel_id":null,"afk_timeout":300,"verification_level":2,"explicit_content_filter":2}"#;
	const PROFILE: &[u8] = br#"{"id":"10","name":"Synthetic","icon_hash":null,"description":null,"brand_color_primary":null,"traits":[],"online_count":1,"member_count":2}"#;

	#[test]
	fn safety_levels_round_trip_and_keep_community_requirements() {
		let settings = decode_settings(Id(10), GUILD, PROFILE).unwrap();
		assert_eq!(settings.verification_level, 2);
		assert_eq!(settings.explicit_content_filter, 2);
		assert!(settings.community());

		let mut draft = settings.clone();
		draft.verification_level = 4;
		let (profile, guild) = encode_edit(&Edit::between(&settings, &draft), &settings).unwrap();
		assert_eq!(profile, json!({}));
		assert_eq!(guild, json!({"verification_level": 4}));

		draft.verification_level = 0;
		assert!(encode_edit(&Edit::between(&settings, &draft), &settings).is_err());
		draft.verification_level = 1;
		draft.explicit_content_filter = 1;
		assert!(encode_edit(&Edit::between(&settings, &draft), &settings).is_err());

		let mut plain = settings.clone();
		plain.features.clear();
		let (_, guild) = encode_edit(&Edit::between(&plain, &draft), &plain).unwrap();
		assert_eq!(
			guild,
			json!({"verification_level": 1, "explicit_content_filter": 1})
		);
		draft.verification_level = 5;
		assert!(!Edit::between(&plain, &draft).valid());

		let custom_traits_profile = br#"{"id":"10","name":"Synthetic","icon_hash":null,"description":null,"brand_color_primary":"","traits":[{"label":"Gaming","emoji_name":"custom_emoji","emoji_id":"99","emoji_animated":true,"position":2},{"label":"Chat","emoji_name":null,"emoji_id":null,"emoji_animated":null,"position":0}]}"#;
		let decoded = decode_settings(Id(10), GUILD, custom_traits_profile).unwrap();
		assert_eq!(decoded.banner_color, None);
		assert_eq!(decoded.traits.len(), 2);
		assert_eq!(decoded.traits[0].label, "Chat");
		assert_eq!(decoded.traits[1].label, "Gaming");
		assert_eq!(decoded.traits[1].emoji, None);

		let null_traits = br#"{"id":"10","name":"Synthetic","traits":null}"#;
		assert!(
			decode_settings(Id(10), GUILD, null_traits)
				.unwrap()
				.traits
				.is_empty()
		);
	}

	#[test]
	fn decode_settings_preserves_bare_shortcode_trait_names() {
		let profile = br#"{"id":"10","name":"Synthetic","icon_hash":null,"description":null,"brand_color_primary":null,"traits":[{"label":"pc","emoji_name":"desktop","emoji_id":null,"emoji_animated":false,"position":0},{"label":"gaming","emoji_name":"video_game","emoji_id":null,"emoji_animated":false,"position":1},{"label":"space","emoji_name":"telescope","emoji_id":null,"emoji_animated":null,"position":2},{"label":"mobile","emoji_name":"mobile_phone","position":3},{"label":"dev","emoji_name":"computer","emoji_id":null,"emoji_animated":false,"position":4}]}"#;
		let decoded = decode_settings(Id(10), GUILD, profile).unwrap();
		let emojis: Vec<Option<&str>> = decoded.traits.iter().map(|t| t.emoji.as_deref()).collect();
		assert_eq!(
			emojis,
			vec![
				Some("desktop"),
				Some("video_game"),
				Some("telescope"),
				Some("mobile_phone"),
				Some("computer"),
			]
		);
	}
}
