//! Discord wire DTOs. JSON values never become application state.

mod boost_goal;
mod users;
pub use users::{PrimaryGuildDto, UserDto};
mod channels;
pub use channels::{ChannelDto, ChannelPatchDto, pins_update};
pub mod account_settings;
pub mod activity_sessions;
pub mod activity_sharing;
pub mod application_commands;
pub mod archives;
mod attachments;
pub mod automod;
pub mod badges;
pub mod collectibles;
pub mod command_permissions;
pub mod community_admin;

pub mod community;
mod diagnostics;
mod embeds;
mod extra_content;
pub mod forum;
pub mod gif_favorites;
pub mod gifs;
pub mod group_actions;
pub mod guild_folders;
pub mod history;
pub mod inbox;
pub mod invites;
mod lossy;
pub mod member_guide;
pub mod member_identity;
pub mod messaging_permissions;
pub mod moderation;
pub mod notifications;
pub mod onboarding;
pub mod permissions;
pub mod pins;
pub mod polls;
pub mod presence;
pub mod profile;
pub mod profile_cosmetics;
mod reactions;
pub mod read_state;
pub mod ready;
mod ready_project;
pub mod relationships;
pub mod reporting;
pub mod rpc;
pub mod search;
pub mod server_access;
pub mod server_admin;
pub mod server_audit_log;
pub mod server_extras;
pub mod server_integrations;
pub mod server_invites;
pub mod server_profile;
pub mod server_roles;
pub mod server_settings;
pub mod settings_update;
pub mod soundboard;
pub mod soundboard_settings;
pub mod spotify;
pub mod stickers;
pub mod stream;
pub mod thread_members;
pub mod threads;
pub mod typing;
use attachments::AttachmentList;
use embeds::EmbedList;
use model::{Channel, Guild, Id, Message, MessagePatch, Patch, User};
pub use reactions::account_frecency as reaction_preferences;

/// The ordinary member-readable guild emoji catalog, with the same bounds as Gateway updates.
pub fn guild_emojis(bytes: &[u8]) -> Result<Vec<model::CustomEmoji>, DecodeError> {
	decode::<reactions::CustomEmojiList>(bytes).map(|items| items.0)
}
pub use reactions::{GuildEmojisUpdate, ReactionDelta, ReactionEmojiTarget, ReactionTarget};
use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Deserialize, Debug, PartialEq, Eq)]
#[serde(try_from = "String")]
pub struct Timestamp(i128);
impl TryFrom<String> for Timestamp {
	type Error = &'static str;
	fn try_from(value: String) -> Result<Self, Self::Error> {
		time::OffsetDateTime::parse(&value, &time::format_description::well_known::Rfc3339)
			.map(|t| Self(t.unix_timestamp_nanos()))
			.map_err(|_| "Invalid service timestamp")
	}
}
pub const MAX_WIRE: usize = 4 * 1024 * 1024;
/// A normal account's READY carries every joined server's channels, roles, emojis and settings,
/// and legitimately exceeds the per-event/REST bound. Retained projections keep their own limits.
pub const MAX_GATEWAY_WIRE: usize = 64 * 1024 * 1024;
#[derive(Debug, thiserror::Error)]
#[error("Unsupported or oversized Discord payload")]
pub struct DecodeError;
pub fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, DecodeError> {
	decode_limited(bytes, MAX_WIRE)
}
/// Whole Gateway packets and login snapshots (READY, READY_SUPPLEMENTAL).
pub fn decode_gateway<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, DecodeError> {
	decode_limited(bytes, MAX_GATEWAY_WIRE)
}
/// Zero-copy Gateway packet decoding that borrows `t` and raw `d` directly from the input slice,
/// avoiding duplicating multi-megabyte `READY` payloads in memory.
pub fn decode_gateway_borrowed<'a, T: serde::Deserialize<'a>>(
	bytes: &'a [u8],
) -> Result<T, DecodeError> {
	if bytes.len() > MAX_GATEWAY_WIRE {
		return Err(DecodeError);
	}
	serde_json::from_slice(bytes).map_err(|_| DecodeError)
}
fn decode_limited<T: serde::de::DeserializeOwned>(
	bytes: &[u8],
	limit: usize,
) -> Result<T, DecodeError> {
	if bytes.len() > limit {
		return Err(DecodeError);
	}
	serde_json::from_slice(bytes).map_err(|_| DecodeError)
}
/// User-account DM spam classification; independent of pending request consent.
pub const CHANNEL_FLAG_SPAM: u64 = 1 << 5;
#[cfg(test)]
mod channel_tests {
	use super::*;
	#[test]
	fn group_icon_hash_and_patches_keep_absent_null_and_value_distinct() {
		{
			let channel = decode::<ChannelDto>(
				br#"{"id":"3","type":3,"icon":"0123456789abcdef0123456789abcdef"}"#,
			)
			.unwrap()
			.into_model();
			assert_eq!(
				channel.icon.as_deref(),
				Some("0123456789abcdef0123456789abcdef")
			);
			assert!(matches!(
				decode::<ChannelPatchDto>(br#"{"id":"3"}"#)
					.unwrap()
					.into_model()
					.icon,
				Patch::Absent
			));
			assert!(matches!(
				decode::<ChannelPatchDto>(br#"{"id":"3","icon":null}"#)
					.unwrap()
					.into_model()
					.icon,
				Patch::Null
			));
			assert!(matches!(
				decode::<ChannelPatchDto>(br#"{"id":"3","icon":"../invalid"}"#)
					.unwrap()
					.into_model()
					.icon,
				Patch::Null
			));
		}
		{
			let channel = decode::<ChannelDto>(
				br#"{"id":"3","guild_id":"1","type":0,"name":"general","position":12,"parent_id":"2"}"#,
			)
			.unwrap()
			.into_model();
			assert_eq!(channel.parent_id, Some(Id(2)));
			assert_eq!(channel.position, 12);
			assert!(channel.supports_text());
			let category =
				decode::<ChannelDto>(br#"{"id":"2","guild_id":"1","type":4,"name":"Category"}"#)
					.unwrap()
					.into_model();
			assert!(!category.supports_text());
			let patch = decode::<ChannelPatchDto>(br#"{"id":"3","position":0,"parent_id":null}"#)
				.unwrap()
				.into_model();
			assert_eq!(patch.parent_id, Patch::Null);
			assert_eq!(patch.position, Patch::Value(0));
			assert_eq!(patch.name, Patch::Absent);
			assert_eq!(patch.kind, Patch::Absent);
			assert_eq!(
				decode::<ChannelPatchDto>(br#"{"id":"3"}"#)
					.unwrap()
					.into_model()
					.parent_id,
				Patch::Absent
			);
			assert!(decode::<ChannelDto>(br#"{"id":"3","type":0,"position":4294967296}"#).is_err());
		}
	}
	#[test]
	fn ready_omits_obfuscated_channels_and_their_threads_without_inventing_child_permissions() {
		let mut ready: Ready = decode(br#"{
            "user":{"id":"9","username":"Synthetic"},"session_id":"synthetic",
            "resume_gateway_url":"wss://gateway.discord.gg", "private_channels":[{"id":"8","type":1}],
            "guilds":[{"id":"1","name":"Synthetic","channels":[
                {"id":"2","type":0,"flags":131072,"name":"not-a-placeholder"},
                {"id":"7","type":4,"flags":131072,"name":"hidden category"},
                {"id":"5","type":0,"parent_id":"7","name":"___hidden___"}
            ],"threads":[
                {"id":"3","type":11,"parent_id":"2","name":"Hidden parent's thread"},
                {"id":"4","type":11,"parent_id":"5","name":"Visible thread"},
                {"id":"6","type":11,"parent_id":"5","flags":131072}
            ]}]}"#).unwrap();
		let (guilds, channels) = ready.navigation().unwrap();
		assert_eq!(guilds.len(), 1);
		assert_eq!(
			channels.iter().map(|c| c.id).collect::<Vec<_>>(),
			vec![Id(8), Id(5), Id(4)]
		);
		assert_eq!(
			channels[1].name, "___hidden___",
			"Names never imply visibility"
		);
		let flags = decode::<ChannelDto>(br#"{"id":"3","type":0,"flags":16}"#).unwrap();
		assert!(!flags.is_obfuscated());
		let payload = serde_json::json!({"user":{"id":"9","username":"Synthetic"},"session_id":"s","resume_gateway_url":"wss://gateway.discord.gg","guilds":[{"id":"1","channels":[{"id":"2","type":0,"flags":131072},{"id":"2","type":0}]}]});
		let mut ready: Ready = decode(&serde_json::to_vec(&payload).unwrap()).unwrap();
		let (_, channels) = ready.navigation().unwrap();
		assert!(
			ready.skipped && channels.is_empty(),
			"A duplicate never replaces the first (hidden) channel"
		);
	}
}
/// Malformed optional presentation metadata must not reject a guild or its channels.
pub(crate) fn sidebar_field<'de, D, T>(d: D) -> Result<Patch<T>, D::Error>
where
	D: serde::Deserializer<'de>,
	T: serde::de::DeserializeOwned,
{
	let value = Option::<Box<serde_json::value::RawValue>>::deserialize(d)?;
	Ok(match value {
		None => Patch::Null,
		Some(value) => serde_json::from_str(value.get()).map_or(Patch::Absent, Patch::Value),
	})
}

#[derive(Deserialize)]
pub struct GuildDto {
	#[serde(default, deserialize_with = "server_access::incident_patch")]
	pub incidents_data: Patch<model::server_access::Incident>,
	#[serde(default, deserialize_with = "sidebar_field")]
	pub banner: Patch<String>,
	#[serde(default, deserialize_with = "sidebar_field")]
	pub premium_subscription_count: Patch<u32>,
	#[serde(default, deserialize_with = "sidebar_field")]
	pub premium_tier: Patch<u8>,
	#[serde(default, deserialize_with = "sidebar_field")]
	pub premium_progress_bar_enabled: Patch<bool>,
	#[serde(skip)]
	pub boost_game_servers: Patch<bool>,
	#[serde(
		default,
		rename = "features",
		deserialize_with = "boost_goal::features_mask"
	)]
	pub features_mask: Patch<u32>,
	#[serde(default)]
	pub default_message_notifications: Patch<u8>,
	#[serde(default)]
	pub stickers: Option<stickers::Catalog>,
	#[serde(default)]
	pub emojis: Option<reactions::CustomEmojiList>,
	pub id: Id,
	#[serde(default)]
	pub properties: Option<GuildProperties>,
	#[serde(default)]
	pub icon: Patch<String>,
	#[serde(default)]
	pub name: Patch<String>,
	#[serde(
		default,
		deserialize_with = "lossy::bounded_vec::<_, _, { model::account::MAX_ENTRIES + 1 }>"
	)]
	pub channels: Vec<ChannelDto>,
	#[serde(default, deserialize_with = "threads::list")]
	pub threads: Vec<ChannelDto>,
	#[serde(
		default,
		deserialize_with = "lossy::bounded_vec::<_, _, { model::account::MAX_ENTRIES + 1 }>"
	)]
	pub roles: Vec<RoleDto>,
	#[serde(
		default,
		deserialize_with = "lossy::bounded_vec::<_, _, { model::account::MAX_ENTRIES + 1 }>"
	)]
	pub voice_states: Vec<VoiceStateDto>,
	#[serde(
		default,
		deserialize_with = "lossy::strict_voice_members::<_, { model::account::MAX_ENTRIES + 1 }>"
	)]
	pub members: Vec<VoiceMemberDto>,
	#[serde(
		default,
		deserialize_with = "lossy::bounded_vec::<_, _, { model::community::MAX_EVENTS }>"
	)]
	pub guild_scheduled_events: Vec<GuildScheduledEventSummaryDto>,
}
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct GuildScheduledEventSummaryDto {
	pub id: Id,
	#[serde(default)]
	pub status: u8,
}
impl GuildDto {
	/// Display fields from nested normal-user properties override flat fields only when present.
	/// Keep explicit null separate from absence so cached values cannot restore removed icons.
	pub fn display_patch(&self) -> model::GuildPatch {
		fn choose<'a>(
			nested: Option<&'a Patch<String>>,
			flat: &'a Patch<String>,
		) -> Option<Option<&'a String>> {
			match nested {
				Some(Patch::Value(value)) => Some(Some(value)),
				Some(Patch::Null) => Some(None),
				_ => match flat {
					Patch::Value(value) => Some(Some(value)),
					Patch::Null => Some(None),
					Patch::Absent => None,
				},
			}
		}
		let name = match choose(self.properties.as_ref().map(|p| &p.name), &self.name) {
			Some(Some(value)) => Patch::Value(value.chars().take(128).collect()),
			Some(None) => Patch::Null,
			None => Patch::Absent,
		};
		let icon = match choose(self.properties.as_ref().map(|p| &p.icon), &self.icon) {
			Some(Some(value)) if model::valid_avatar_hash(value) => Patch::Value(value.clone()),
			Some(_) => Patch::Null,
			None => Patch::Absent,
		};
		let features_mask = match self.properties.as_ref().map(|p| &p.features_mask) {
			Some(Patch::Value(mask)) => Patch::Value(*mask),
			Some(Patch::Null) => Patch::Null,
			_ => self.features_mask.clone(),
		};
		let boost_tier_override = match &features_mask {
			Patch::Value(mask) => {
				Patch::Value(*mask & model::GUILD_FEATURE_PREMIUM_TIER_3_OVERRIDE != 0)
			}
			Patch::Null => Patch::Null,
			Patch::Absent => Patch::Absent,
		};
		model::GuildPatch {
			banner: match choose(self.properties.as_ref().map(|p| &p.banner), &self.banner) {
				Some(Some(hash)) if model::valid_avatar_hash(hash) => Patch::Value(hash.clone()),
				Some(_) => Patch::Null,
				None => Patch::Absent,
			},
			boost_count: match self
				.properties
				.as_ref()
				.map(|p| &p.premium_subscription_count)
			{
				Some(Patch::Value(count)) => Patch::Value(*count),
				Some(Patch::Null) => Patch::Null,
				_ => self.premium_subscription_count.clone(),
			},
			boost_tier: match self.properties.as_ref().map(|p| &p.premium_tier) {
				Some(Patch::Value(tier)) => Patch::Value(*tier),
				Some(Patch::Null) => Patch::Null,
				_ => self.premium_tier.clone(),
			},
			boost_progress_visible: match self
				.properties
				.as_ref()
				.map(|p| &p.premium_progress_bar_enabled)
			{
				Some(Patch::Value(visible)) => Patch::Value(*visible),
				Some(Patch::Null) => Patch::Null,
				_ => self.premium_progress_bar_enabled.clone(),
			},
			boost_tier_override,
			boost_game_servers: self.boost_game_servers.clone(),
			features_mask,
			id: self.id,
			name,
			icon,
			default_message_notifications: self.default_notification_patch(),
		}
	}
	pub fn incident_patch(&self) -> Patch<model::server_access::Incident> {
		match self.properties.as_ref().map(|v| &v.incidents_data) {
			Some(Patch::Value(v)) => Patch::Value(*v),
			Some(Patch::Null) => Patch::Null,
			_ => self.incidents_data.clone(),
		}
	}
	pub fn default_notification_level(&self) -> Option<u8> {
		match self.default_notification_patch() {
			Patch::Value(level) => Some(level),
			Patch::Absent | Patch::Null => None,
		}
	}
	pub fn default_notification_patch(&self) -> Patch<u8> {
		let value = match self
			.properties
			.as_ref()
			.map(|p| &p.default_message_notifications)
		{
			Some(Patch::Value(level)) => Patch::Value(*level),
			Some(Patch::Null) => Patch::Null,
			_ => self.default_message_notifications.clone(),
		};
		match value {
			Patch::Value(level) if level > 1 => Patch::Null,
			other => other,
		}
	}
}
#[derive(Deserialize)]
pub struct GuildProperties {
	#[serde(default, deserialize_with = "server_access::incident_patch")]
	pub incidents_data: Patch<model::server_access::Incident>,
	#[serde(default, deserialize_with = "sidebar_field")]
	pub banner: Patch<String>,
	#[serde(default, deserialize_with = "sidebar_field")]
	pub premium_subscription_count: Patch<u32>,
	#[serde(default, deserialize_with = "sidebar_field")]
	pub premium_tier: Patch<u8>,
	#[serde(default, deserialize_with = "sidebar_field")]
	pub premium_progress_bar_enabled: Patch<bool>,
	#[serde(
		default,
		rename = "features",
		deserialize_with = "boost_goal::features_mask"
	)]
	pub features_mask: Patch<u32>,
	#[serde(default)]
	pub default_message_notifications: Patch<u8>,
	#[serde(default)]
	pub name: Patch<String>,
	#[serde(default)]
	pub icon: Patch<String>,
}
// Unlike nested READY properties, GUILD_UPDATE fields are read directly from the JSON map.
// Serde's flatten buffer cannot deserialize the raw JSON used by the bounded field parsers.
#[derive(Deserialize)]
pub struct GuildPatchDto {
	pub id: Id,
	#[serde(default, deserialize_with = "sidebar_field")]
	banner: Patch<String>,
	#[serde(default, deserialize_with = "sidebar_field")]
	premium_subscription_count: Patch<u32>,
	#[serde(default, deserialize_with = "sidebar_field")]
	premium_tier: Patch<u8>,
	#[serde(default, deserialize_with = "sidebar_field")]
	premium_progress_bar_enabled: Patch<bool>,
	#[serde(
		default,
		rename = "features",
		deserialize_with = "boost_goal::features_mask"
	)]
	features_mask: Patch<u32>,
	#[serde(default)]
	default_message_notifications: Patch<u8>,
	#[serde(default)]
	name: Patch<String>,
	#[serde(default)]
	icon: Patch<String>,
}
impl GuildPatchDto {
	pub fn into_model(self) -> model::GuildPatch {
		let boost_tier_override = match &self.features_mask {
			Patch::Value(mask) => {
				Patch::Value(*mask & model::GUILD_FEATURE_PREMIUM_TIER_3_OVERRIDE != 0)
			}
			Patch::Null => Patch::Null,
			Patch::Absent => Patch::Absent,
		};
		model::GuildPatch {
			banner: match self.banner {
				Patch::Value(hash) if !model::valid_avatar_hash(&hash) => Patch::Null,
				value => value,
			},
			boost_count: self.premium_subscription_count,
			boost_tier: self.premium_tier,
			boost_progress_visible: self.premium_progress_bar_enabled,
			boost_tier_override,
			boost_game_servers: Patch::Absent,
			features_mask: self.features_mask,
			default_message_notifications: match self.default_message_notifications {
				Patch::Value(level) if level > 1 => Patch::Null,
				value => value,
			},
			id: self.id,
			name: match self.name {
				Patch::Value(value) => Patch::Value(value.chars().take(128).collect()),
				other => other,
			},
			icon: match self.icon {
				Patch::Value(hash) if !model::valid_avatar_hash(&hash) => Patch::Null,
				other => other,
			},
		}
	}
}
#[derive(Deserialize)]
pub struct Ready {
	#[serde(default)]
	pub relationships: Option<relationships::Snapshot>,
	#[serde(default)]
	pub presences: Option<Box<RawValue>>,
	#[serde(default)]
	pub merged_presences: Option<presence::MergedPresences>,
	#[serde(
		default,
		deserialize_with = "lossy::bounded_vec::<_, _, { model::account::MAX_ENTRIES + 1 }>"
	)]
	pub users: Vec<UserDto>,
	#[serde(default)]
	pub read_state: Option<read_state::Snapshot>,
	#[serde(default)]
	pub user_guild_settings: Option<notifications::Snapshot>,
	#[serde(default)]
	pub sessions: Option<notifications::Sessions>,
	pub user: UserDto,
	pub session_id: String,
	#[serde(default)]
	pub auth_session_id_hash: Option<String>,
	pub resume_gateway_url: String,
	#[serde(
		default,
		deserialize_with = "lossy::bounded_vec::<_, _, { model::account::MAX_ENTRIES + 1 }>"
	)]
	pub guilds: Vec<GuildDto>,
	#[serde(
		default,
		deserialize_with = "lossy::bounded_vec::<_, _, { model::account::MAX_ENTRIES + 1 }>"
	)]
	pub private_channels: Vec<ChannelDto>,
	/// Set when decoding or [`Ready::navigation`] dropped malformed or conflicting entries.
	#[serde(skip)]
	pub skipped: bool,
}
impl Ready {
	pub fn navigation(&mut self) -> Result<(Vec<Guild>, Vec<Channel>), DecodeError> {
		let incoming = self.private_channels.len()
			+ self.guilds.len()
			+ self
				.guilds
				.iter()
				.map(|g| g.channels.len() + g.threads.len())
				.sum::<usize>();
		if incoming > threads::MAX_ITEMS {
			return Err(DecodeError);
		}
		if self.user.id.0 == 0 {
			return Err(DecodeError);
		}
		// Zero, repeated or cross-server entries are dropped individually; the first one wins.
		let mut skipped = false;
		let mut guild_ids = std::collections::BTreeSet::new();
		self.guilds.retain(|g| {
			let keep = g.id.0 != 0 && guild_ids.insert(g.id);
			skipped |= !keep;
			keep
		});
		let mut ids = std::collections::BTreeSet::new();
		self.private_channels.retain(|c| {
			let keep = c.id.0 != 0 && ids.insert(c.id);
			skipped |= !keep;
			keep
		});
		for g in &mut self.guilds {
			let guild = g.id;
			for list in [&mut g.channels, &mut g.threads] {
				list.retain(|c| {
					let keep =
						c.id.0 != 0 && c.guild_id.is_none_or(|id| id == guild) && ids.insert(c.id);
					skipped |= !keep;
					keep
				});
			}
		}
		drop(ids);
		let mut channels: Vec<_> = std::mem::take(&mut self.private_channels)
			.into_iter()
			.filter(|c| !c.is_obfuscated())
			.map(ChannelDto::into_model)
			.collect();
		let guilds = std::mem::take(&mut self.guilds)
			.into_iter()
			.map(|mut g| {
				let display = g.display_patch();
				// Normal-user READY may wrap guild identity in `properties`; public bot objects
				// are flat. The nested values override only fields actually present there.
				if let Some(properties) = g.properties {
					match properties.default_message_notifications {
						Patch::Value(level) => {
							g.default_message_notifications = Patch::Value(level)
						}
						Patch::Null => g.default_message_notifications = Patch::Null,
						Patch::Absent => {}
					}
				}
				let everyone = g
					.roles
					.iter()
					.find(|r| r.id == g.id)
					.and_then(|r| r.permissions.parse::<u128>().ok());
				let hidden: std::collections::BTreeSet<_> = g
					.channels
					.iter()
					.filter(|c| c.is_obfuscated())
					.map(|c| c.id)
					.collect();
				channels.extend(
					g.channels
						.into_iter()
						.filter(|c| {
							!c.is_obfuscated()
								&& !(matches!(c.kind, 10..=12)
									&& c.parent_id.is_some_and(|id| hidden.contains(&id)))
						})
						.map(|mut c| {
							c.guild_id = Some(g.id);
							let list_id = everyone.and_then(|permissions| {
								c.permission_overwrites
									.as_ref()
									.and_then(|o| member_list_id(permissions, o))
							});
							let mut channel = c.into_model();
							channel.member_list_id = list_id;
							channel
						}),
				);
				for thread in g.threads {
					if thread.is_obfuscated()
						|| thread.parent_id.is_some_and(|id| hidden.contains(&id))
					{
						continue;
					}
					match threads::into_thread(thread, g.id) {
						Ok(thread) => channels.push(thread),
						Err(_) => skipped = true,
					}
				}
				Guild {
					default_message_notifications: match g.default_message_notifications {
						Patch::Value(level) if level <= 1 => Some(level),
						_ => None,
					},
					emojis: g.emojis.map(|emojis| emojis.0),
					stickers: g.stickers.and_then(|list| {
						let stickers = stickers::guild_catalog(list.0, g.id).ok();
						skipped |= stickers.is_none();
						stickers
					}),
					id: g.id,
					name: match display.name {
						Patch::Value(name) => name.chars().take(128).collect(),
						Patch::Absent | Patch::Null => String::new(),
					},
					icon: match display.icon {
						Patch::Value(icon) if model::valid_avatar_hash(&icon) => Some(icon),
						_ => None,
					},
				}
			})
			.collect::<Vec<_>>();
		self.skipped |= skipped;
		let bytes = channels.iter().map(Channel::bytes).sum::<usize>()
			+ guilds.iter().map(Guild::bytes).sum::<usize>();
		if channels.len() + guilds.len() > threads::MAX_ITEMS || bytes > model::account::MAX_BYTES {
			return Err(DecodeError);
		}
		Ok((guilds, channels))
	}
}
#[derive(Deserialize, Default)]
pub struct MentionList(#[serde(deserialize_with = "model::deserialize_mentions")] pub Vec<UserDto>);
fn mention_roles<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Id>, D::Error> {
	struct Roles;
	impl<'de> serde::de::Visitor<'de> for Roles {
		type Value = Vec<Id>;
		fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
			f.write_str("at most 100 unique role IDs")
		}
		fn visit_seq<A: serde::de::SeqAccess<'de>>(
			self,
			mut seq: A,
		) -> Result<Self::Value, A::Error> {
			let mut roles = Vec::new();
			while let Some(role) = seq.next_element::<Id>()? {
				if roles.len() == model::MAX_MENTION_ROLES || roles.contains(&role) {
					return Err(serde::de::Error::custom(
						"Invalid or excessive role mentions",
					));
				}
				roles.push(role);
			}
			Ok(roles.into_boxed_slice().into_vec())
		}
	}
	d.deserialize_seq(Roles)
}
#[derive(Deserialize)]
pub struct RecentMentions(
	#[serde(deserialize_with = "search::list::<_,_,25>")] pub Vec<MessageDto>,
);
/// Ordinary reads and mutations use the strict attachment decoder.
pub type MessageDto = WireMessage<false>;
#[derive(Deserialize)]
pub struct WireMessage<const HISTORY: bool> {
	#[serde(default)]
	pub guild_id: Option<Id>,
	#[serde(default)]
	pub application_id: Option<Id>,
	#[serde(default)]
	pub webhook_id: Option<Id>,
	#[serde(default)]
	pub poll: Option<polls::PollDto>,
	#[serde(default)]
	pub sticker_items: Patch<stickers::MessageStickers>,
	#[serde(default)]
	pub stickers: Patch<stickers::MessageStickers>,
	#[serde(default)]
	pub components: Option<model::ComponentList>,
	#[serde(default)]
	pub reactions: reactions::ReactionList,
	pub id: Id,
	pub channel_id: Id,
	pub author: UserDto,
	#[serde(default)]
	pub member: Option<MessageMemberDto>,
	#[serde(default, deserialize_with = "lossy::null_default")]
	pub content: String,
	#[serde(default)]
	pub mentions: MentionList,
	#[serde(default, deserialize_with = "mention_roles")]
	pub mention_roles: Vec<Id>,
	#[serde(default, deserialize_with = "lossy::null_default")]
	pub mention_everyone: bool,
	#[serde(default, deserialize_with = "lossy::null_default")]
	pub tts: bool,
	#[serde(default)]
	pub edited_timestamp: Option<Timestamp>,
	#[serde(default)]
	pub nonce: Option<Nonce>,
	#[serde(default)]
	pub message_reference: Option<Reference>,
	/// Legacy invocation summary; still the only field carrying the command name.
	#[serde(default)]
	pub interaction: Option<InteractionDto>,
	#[serde(default)]
	pub interaction_metadata: Option<InteractionDto>,
	#[serde(default)]
	pub message_snapshots: Snapshots<HISTORY>,
	#[serde(default, deserialize_with = "reply_preview_field")]
	pub referenced_message: model::Patch<ReplyPreviewDto>,
	#[serde(default)]
	pub attachments: AttachmentList<HISTORY>,
	#[serde(default)]
	pub embeds: EmbedList<true>,
	#[serde(default, deserialize_with = "lossy::null_default")]
	pub flags: u64,
	#[serde(rename = "type", default, deserialize_with = "lossy::null_default")]
	pub kind: u8,
	#[serde(default)]
	pub call: Option<CallMessageDto>,
}
#[derive(Deserialize)]
pub struct CallMessageDto {
	#[serde(
		default,
		deserialize_with = "lossy::opt_truncating_vec::<_, _, { model::MAX_CALL_PARTICIPANTS }>"
	)]
	pub participants: Option<Vec<Id>>,
	#[serde(default, deserialize_with = "lossy_call_timestamp")]
	pub ended_timestamp: Option<i128>,
}
fn lossy_call_timestamp<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<i128>, D::Error> {
	let raw = Option::<String>::deserialize(d)?;
	Ok(raw.and_then(|value| {
		time::OffsetDateTime::parse(&value, &time::format_description::well_known::Rfc3339)
			.ok()
			.map(time::OffsetDateTime::unix_timestamp_nanos)
	}))
}
impl CallMessageDto {
	fn into_model(self) -> Box<model::CallInfo> {
		let mut participants = Vec::new();
		if let Some(raw) = self.participants {
			for id in raw {
				if id.0 != 0 && !participants.contains(&id) {
					participants.push(id);
				}
			}
		}
		participants.shrink_to_fit();
		Box::new(model::CallInfo {
			participants,
			ended_at: self.ended_timestamp,
		})
	}
}
#[derive(Deserialize)]
pub struct MessageMemberDto {
	#[serde(default, deserialize_with = "member_identity::avatar_patch")]
	pub avatar: Patch<String>,
	#[serde(default)]
	pub avatar_decoration_data: collectibles::DecorationField,
	#[serde(default)]
	pub collectibles: collectibles::CollectiblesField,
	#[serde(default)]
	pub display_name_styles: collectibles::NameStyleField,
	#[serde(default)]
	pub nick: Option<String>,
	#[serde(default, deserialize_with = "permissions::member_roles")]
	pub roles: Vec<Id>,
}

/// Deliberately one level: nested replies are ignored; embeds are reduced to a URL-free summary.
#[derive(Deserialize)]
pub struct ReplyPreviewDto {
	#[serde(default)]
	id: Option<Id>,
	#[serde(default)]
	channel_id: Option<Id>,
	#[serde(default)]
	author: Option<UserDto>,
	#[serde(default, deserialize_with = "lossy::null_default")]
	content: String,
	#[serde(default)]
	mentions: MentionList,
	#[serde(default)]
	attachments: AttachmentList<true>,
	#[serde(default)]
	embeds: EmbedList<true>,
	#[serde(default)]
	member: Option<MessageMemberDto>,
	#[serde(default, deserialize_with = "lossy::null_default")]
	flags: u64,
	#[serde(default, rename = "type", deserialize_with = "lossy::null_default")]
	kind: u8,
}
fn reply_preview_field<'de, D: serde::Deserializer<'de>>(
	d: D,
) -> Result<model::Patch<ReplyPreviewDto>, D::Error> {
	struct Bounded(ReplyPreviewDto);
	impl<'de> serde::Deserialize<'de> for Bounded {
		fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
			struct Fields<A> {
				inner: A,
				count: usize,
			}
			impl<'de, A: serde::de::MapAccess<'de>> serde::de::MapAccess<'de> for Fields<A> {
				type Error = A::Error;
				fn next_key_seed<K: serde::de::DeserializeSeed<'de>>(
					&mut self,
					seed: K,
				) -> Result<Option<K::Value>, Self::Error> {
					let key = self.inner.next_key_seed(seed)?;
					if key.is_some() {
						self.count += 1;
						if self.count > 256 {
							return Err(serde::de::Error::custom("Too many reply preview fields"));
						}
					}
					Ok(key)
				}
				fn next_value_seed<V: serde::de::DeserializeSeed<'de>>(
					&mut self,
					seed: V,
				) -> Result<V::Value, Self::Error> {
					self.inner.next_value_seed(seed)
				}
			}
			struct Object;
			impl<'de> serde::de::Visitor<'de> for Object {
				type Value = Bounded;
				fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
					f.write_str("one bounded reply preview object")
				}
				fn visit_map<A: serde::de::MapAccess<'de>>(
					self,
					map: A,
				) -> Result<Self::Value, A::Error> {
					ReplyPreviewDto::deserialize(serde::de::value::MapAccessDeserializer::new(
						Fields {
							inner: map,
							count: 0,
						},
					))
					.map(Bounded)
				}
			}
			d.deserialize_map(Object)
		}
	}
	Ok(match model::Patch::<Bounded>::deserialize(d)? {
		model::Patch::Absent => model::Patch::Absent,
		model::Patch::Null => model::Patch::Null,
		model::Patch::Value(Bounded(preview)) => model::Patch::Value(preview),
	})
}
impl ReplyPreviewDto {
	pub(crate) fn into_model(self, channel: Id, target: Id) -> Option<Box<model::ReplyPreview>> {
		if self.id != Some(target) || self.channel_id.is_some_and(|id| id != channel) {
			return None;
		}
		let author = self.author?.into_model();
		let message = Message {
			id: target,
			channel,
			author,
			content: self.content,
			mentions: self
				.mentions
				.0
				.into_iter()
				.map(UserDto::into_model)
				.collect(),
			author_nick: self.member.as_ref().and_then(|member| {
				member
					.nick
					.as_ref()
					.map(|nick| nick.chars().take(128).collect())
			}),
			author_roles: self.member.map_or_else(Vec::new, |member| member.roles),
			attachments: self.attachments.0,
			flags: self.flags,
			kind: self.kind,
			poll: None,
			sticker_items: Vec::new(),
			components: Vec::new(),
			application_id: None,
			reactions: None,
			ephemeral: false,
			mention_roles: Vec::new(),
			mention_everyone: false,
			suppress_notifications: true,
			tts: false,
			edited: false,
			edited_at: None,
			call: None,
			revision: 0,
			nonce: None,
			reply_to: None,
			reply_preview: None,
			reply_deleted: false,
			forwarded: false,
			forward_origin: None,
			interaction: None,
			unsupported: false,
			extra_content: Default::default(),
			embeds: embeds::bounded(self.embeds.0),
			embeds_suppressed: self.flags & 4 != 0,
		};
		model::ReplyPreview::from_message(message).map(Box::new)
	}
}
#[derive(Deserialize)]
#[serde(untagged)]
pub enum Nonce {
	Text(String),
	Number(u64),
}
#[derive(Deserialize)]
pub struct InteractionDto {
	#[serde(rename = "type", default)]
	pub kind: u8,
	#[serde(default)]
	pub name: Option<String>,
	#[serde(default)]
	pub user: Option<UserDto>,
}
impl InteractionDto {
	/// Application command invocations only (type 2); components and modals show no header.
	fn into_model(self, name: Option<String>) -> Option<model::Interaction> {
		if self.kind != 2 {
			return None;
		}
		let user = self.user?.into_model();
		let command = name
			.or(self.name)
			.map(|name| name.trim().chars().take(64).collect())
			.unwrap_or_default();
		Some(model::Interaction { user, command })
	}
}
#[derive(Deserialize)]
pub struct Reference {
	#[serde(default)]
	pub guild_id: Option<Id>,
	pub message_id: Option<Id>,
	pub channel_id: Option<Id>,
	#[serde(rename = "type", default)]
	pub kind: u64,
}
#[derive(Default)]
pub struct Snapshots<const HISTORY: bool = false>(pub(crate) Option<Snapshot<HISTORY>>);
impl<'de, const HISTORY: bool> Deserialize<'de> for Snapshots<HISTORY> {
	fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		struct Visitor<const HISTORY: bool>;
		impl<'de, const HISTORY: bool> serde::de::Visitor<'de> for Visitor<HISTORY> {
			type Value = Snapshots<HISTORY>;
			fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
				f.write_str("a bounded message snapshot array or null")
			}
			fn visit_none<E>(self) -> Result<Self::Value, E> {
				Ok(Snapshots(None))
			}
			fn visit_unit<E>(self) -> Result<Self::Value, E> {
				Ok(Snapshots(None))
			}
			fn visit_some<D: serde::Deserializer<'de>>(
				self,
				d: D,
			) -> Result<Self::Value, D::Error> {
				d.deserialize_seq(self)
			}
			fn visit_seq<A: serde::de::SeqAccess<'de>>(
				self,
				mut seq: A,
			) -> Result<Self::Value, A::Error> {
				let first = seq.next_element::<Snapshot<HISTORY>>()?;
				let mut extra = false;
				for _ in 0..100 {
					if seq.next_element::<serde::de::IgnoredAny>()?.is_none() {
						return Ok(Snapshots(if extra { None } else { first }));
					}
					extra = true;
				}
				Err(serde::de::Error::custom("Too many message snapshots"))
			}
		}
		d.deserialize_option(Visitor::<HISTORY>)
	}
}
#[derive(Deserialize)]
pub(crate) struct Snapshot<const HISTORY: bool> {
	pub(crate) message: SnapshotBody<HISTORY>,
}
#[derive(Deserialize)]
pub(crate) struct SnapshotBody<const HISTORY: bool> {
	#[serde(rename = "type", default, deserialize_with = "lossy::null_default")]
	pub(crate) kind: u8,
	#[serde(default, deserialize_with = "lossy::null_default")]
	pub(crate) content: String,
	#[serde(default)]
	pub(crate) mentions: MentionList,
	#[serde(default)]
	pub(crate) attachments: AttachmentList<HISTORY>,
	#[serde(default)]
	pub(crate) embeds: EmbedList<true>,
	#[serde(default, deserialize_with = "lossy::null_default")]
	pub(crate) flags: u64,
	#[serde(default)]
	pub(crate) timestamp: Option<Timestamp>,
	#[serde(default)]
	pub(crate) edited_timestamp: Option<Timestamp>,
	#[serde(default)]
	poll: Option<polls::PollDto>,
	#[serde(default)]
	pub(crate) sticker_items: Patch<stickers::MessageStickers>,
	#[serde(default)]
	pub(crate) stickers: Patch<stickers::MessageStickers>,
	#[serde(default)]
	components: Option<model::ComponentList>,
}
impl<const HISTORY: bool> WireMessage<HISTORY> {
	pub fn into_model(mut self) -> Message {
		let snapshot = self.message_snapshots.0.take().filter(|snapshot| {
			self.kind == 0
				&& self.message_reference.as_ref().is_some_and(|r| r.kind == 1)
				&& matches!(snapshot.message.kind, 0 | 19 | 20 | 21 | 23 | 46)
				&& snapshot.message.content.len() <= 64 * 1024
		});
		let forwarded = snapshot.is_some();
		let mut snapshot_flags = None;
		let mut forward_origin = None;
		if let Some(Snapshot { message }) = snapshot {
			let reference = self.message_reference.as_ref();
			forward_origin = Some(Box::new(model::ForwardOrigin {
				guild_id: reference.and_then(|r| r.guild_id).filter(|id| id.0 != 0),
				channel_id: reference.and_then(|r| r.channel_id).filter(|id| id.0 != 0),
				message_id: reference.and_then(|r| r.message_id).filter(|id| id.0 != 0),
				timestamp: message.timestamp.map(|t| t.0),
				edited_at: message.edited_timestamp.map(|t| t.0),
			}));
			self.content = message.content;
			self.mentions = message.mentions;
			self.attachments = message.attachments;
			self.embeds = message.embeds;
			self.poll = message.poll;
			self.sticker_items = message.sticker_items;
			self.stickers = message.stickers;
			self.components = message.components;
			snapshot_flags = Some(message.flags);
		}
		// Reply navigation is confined to this conversation. Crossposts and
		// incomplete/unknown references without a supported snapshot retain the ordinary unsupported-content fallback.
		let reply_to = self
			.message_reference
			.as_ref()
			.filter(|reference| {
				// Poll results (46) reference the closed poll for "View Poll".
				matches!(self.kind, 19 | 23 | 46)
					&& self.flags & (1 << 1) == 0
					&& reference.kind == 0
					&& reference.channel_id == Some(self.channel_id)
			})
			.and_then(|reference| reference.message_id)
			.filter(|id| id.0 > 0 && id.0 < self.id.0);
		let unsupported_reference =
			self.message_reference.is_some() && reply_to.is_none() && !forwarded;
		// Poll results can link to the poll, but are not replies. A missing poll preview
		// must not generate a reply-deletion marker or invalidate its history page.
		let reply_deleted = matches!(self.kind, 19 | 23)
			&& reply_to.is_some()
			&& matches!(self.referenced_message, model::Patch::Null);
		let reply_preview = match (reply_to, self.referenced_message) {
			(Some(target), model::Patch::Value(preview)) => {
				preview.into_model(self.channel_id, target)
			}
			_ => None,
		};
		let interaction = match (self.interaction.take(), self.interaction_metadata.take()) {
			(Some(legacy), Some(metadata)) if metadata.user.is_some() => {
				metadata.into_model(legacy.name)
			}
			(Some(legacy), _) => legacy.into_model(None),
			(None, Some(metadata)) => metadata.into_model(None),
			(None, None) => None,
		}
		.map(Box::new);
		let mut author = self.author.into_model();
		if let Some(member) = self.member.as_mut() {
			collectibles::apply_member(
				&mut author,
				member.avatar_decoration_data.take(),
				member.collectibles.take(),
			);
			collectibles::apply_member_style(&mut author, member.display_name_styles.take());
			if let Some(guild) = self.guild_id.filter(|guild| guild.0 != 0) {
				author.member_avatar = match &member.avatar {
					Patch::Absent => None,
					Patch::Null => Some(Box::new(model::GuildAvatar { guild, hash: None })),
					Patch::Value(hash) => Some(Box::new(model::GuildAvatar {
						guild,
						hash: Some(hash.clone()),
					})),
				};
			}
		}
		author.webhook = self.webhook_id.is_some();
		if self.application_id.is_some()
			&& (author.webhook || author.kind == model::AccountKind::Bot)
		{
			author.kind = model::AccountKind::App;
		}
		let has_poll = self.poll.is_some();
		Message {
			reply_preview,
			poll: self.poll.and_then(|poll| poll.0),
			flags: self.flags | (snapshot_flags.unwrap_or(0) & (1 << 13)),
			ephemeral: self.flags & (1 << 6) != 0,
			extra_content: model::ExtraContent {
				poll: has_poll,
				sticker_items: matches!(&self.sticker_items, Patch::Value(a) if a.1),
				stickers: matches!(&self.stickers, Patch::Value(a) if a.1),
				components: self.components.as_ref().is_some_and(|a| !a.0.is_empty()),
				components_v2: snapshot_flags.unwrap_or(self.flags) & (1 << 15) != 0,
			},
			sticker_items: match stickers::preferred(self.sticker_items, self.stickers) {
				Patch::Value(a) => a.0,
				_ => Vec::new(),
			},
			components: self.components.map_or_else(Vec::new, |a| a.0),
			application_id: self.application_id,
			reactions: Some(self.reactions.0),
			id: self.id,
			channel: self.channel_id,
			author,
			content: self.content,
			author_nick: self.member.as_ref().and_then(|member| {
				member
					.nick
					.as_ref()
					.map(|nick| nick.chars().take(128).collect())
			}),
			author_roles: self.member.map_or_else(Vec::new, |member| member.roles),
			mention_roles: self.mention_roles,
			mention_everyone: self.mention_everyone,
			suppress_notifications: self.flags & (1 << 12) != 0,
			tts: self.tts,
			mentions: self
				.mentions
				.0
				.into_iter()
				.map(UserDto::into_model)
				.collect(),
			edited: self.edited_timestamp.is_some(),
			edited_at: self.edited_timestamp.map(|t| t.0),
			revision: 0,
			nonce: self.nonce.map(|n| match n {
				Nonce::Text(s) => s,
				Nonce::Number(n) => n.to_string(),
			}),
			kind: self.kind,
			reply_to,
			reply_deleted,
			forwarded,
			forward_origin,
			call: self.call.map(CallMessageDto::into_model),
			interaction,
			unsupported: !matches!(self.kind, 0 | 19 | 20 | 23) || unsupported_reference,
			attachments: self.attachments.0,
			embeds: embeds::bounded(self.embeds.0),
			embeds_suppressed: (snapshot_flags.unwrap_or(0) | self.flags) & 4 != 0,
		}
	}
}
#[derive(Deserialize)]
pub struct PatchDto {
	#[serde(default)]
	pub application_id: Patch<Id>,
	#[serde(default)]
	pub poll: Patch<polls::PollDto>,
	#[serde(default)]
	pub sticker_items: Patch<stickers::MessageStickers>,
	#[serde(default)]
	pub stickers: Patch<stickers::MessageStickers>,
	#[serde(default)]
	pub components: Patch<model::ComponentList>,
	#[serde(default)]
	pub reactions: Patch<reactions::ReactionList>,
	pub id: Id,
	pub channel_id: Id,
	#[serde(default)]
	pub content: Patch<String>,
	#[serde(default)]
	pub mentions: Patch<MentionList>,
	#[serde(default)]
	pub edited_timestamp: Patch<Timestamp>,
	#[serde(default)]
	pub call: Patch<CallMessageDto>,
	#[serde(default)]
	pub embeds: Patch<EmbedList<true>>,
	#[serde(default)]
	pub attachments: Patch<AttachmentList<true>>,
	#[serde(default)]
	pub flags: Patch<u64>,
}
impl PatchDto {
	pub fn into_model(self) -> MessagePatch {
		MessagePatch {
			poll: match &self.poll {
				Patch::Absent => Patch::Absent,
				Patch::Null => Patch::Null,
				Patch::Value(poll) => Patch::Value(poll.0.clone()),
			},
			sticker_items: stickers::items_patch(&self.sticker_items, &self.stickers),
			flags: self.flags.clone(),
			application_id: self.application_id,
			extra_content: model::ExtraContentPatch {
				poll: match self.poll {
					Patch::Absent => Patch::Absent,
					Patch::Null => Patch::Null,
					Patch::Value(_) => Patch::Value(true),
				},
				sticker_items: match &self.sticker_items {
					Patch::Absent => Patch::Absent,
					Patch::Null => Patch::Null,
					Patch::Value(s) => Patch::Value(s.1),
				},
				stickers: match &self.stickers {
					Patch::Absent => Patch::Absent,
					Patch::Null => Patch::Null,
					Patch::Value(s) => Patch::Value(s.1),
				},
				components: match &self.components {
					Patch::Absent => Patch::Absent,
					Patch::Null => Patch::Null,
					Patch::Value(c) => Patch::Value(!c.0.is_empty()),
				},
				components_v2: match &self.flags {
					Patch::Absent => Patch::Absent,
					Patch::Null => Patch::Null,
					Patch::Value(flags) => Patch::Value(flags & (1 << 15) != 0),
				},
			},
			components: match self.components {
				Patch::Absent => Patch::Absent,
				Patch::Null => Patch::Null,
				Patch::Value(c) => Patch::Value(c.0),
			},
			reactions: match self.reactions {
				Patch::Absent => Patch::Absent,
				Patch::Null => Patch::Null,
				Patch::Value(list) => Patch::Value(list.0),
			},
			id: self.id,
			channel: self.channel_id,
			content: self.content,
			mentions: match self.mentions {
				Patch::Absent => Patch::Absent,
				Patch::Null => Patch::Null,
				Patch::Value(users) => {
					Patch::Value(users.0.into_iter().map(UserDto::into_model).collect())
				}
			},
			attachments: match self.attachments {
				Patch::Absent => Patch::Absent,
				Patch::Null => Patch::Null,
				Patch::Value(values) => Patch::Value(values.0),
			},
			embeds: match self.embeds {
				Patch::Absent => Patch::Absent,
				Patch::Null => Patch::Null,
				Patch::Value(values) => Patch::Value(embeds::bounded(values.0)),
			},
			embeds_suppressed: match self.flags {
				Patch::Absent => Patch::Absent,
				Patch::Null => Patch::Null,
				Patch::Value(flags) => Patch::Value(flags & 4 != 0),
			},
			edited: match self.edited_timestamp {
				Patch::Absent => Patch::Absent,
				Patch::Null => Patch::Null,
				Patch::Value(t) => Patch::Value(t.0),
			},
			call: match self.call {
				Patch::Absent => Patch::Absent,
				Patch::Null => Patch::Null,
				Patch::Value(call) => Patch::Value(call.into_model()),
			},
		}
	}
}
#[derive(Deserialize)]
pub struct Deleted {
	pub id: Id,
	pub channel_id: Id,
}
#[derive(Deserialize)]
pub struct BulkDeleted {
	#[serde(deserialize_with = "lossy::bounded_vec::<_, _, 1024>")]
	pub ids: Vec<Id>,
	pub channel_id: Id,
}
/// Redacted decode cause of a whole Gateway packet, for a user-copyable failure report.
pub fn diagnose_packet(bytes: &[u8]) -> String {
	if bytes.len() > MAX_GATEWAY_WIRE {
		return format!(
			"Gateway packet is {} bytes; limit is {MAX_GATEWAY_WIRE}",
			bytes.len()
		);
	}
	diagnostics::trace::<GatewayPacket>("packet", bytes)
		.unwrap_or_else(|| "Gateway packet decoded; a later check failed".into())
}
fn null_raw_value() -> &'static RawValue {
	serde_json::from_str("null").expect("constant JSON null")
}
fn null_raw_value_owned() -> Box<RawValue> {
	null_raw_value().to_owned()
}
#[derive(Deserialize)]
pub struct GatewayPacket {
	pub op: u8,
	#[serde(default)]
	pub s: Option<u64>,
	#[serde(default)]
	pub t: Option<String>,
	#[serde(default = "null_raw_value_owned")]
	pub d: Box<RawValue>,
}
/// Zero-copy counterpart of [`GatewayPacket`] borrowing `t` and raw `d` from the WebSocket frame.
#[derive(Deserialize)]
pub struct BorrowedGatewayPacket<'a> {
	pub op: u8,
	#[serde(default)]
	pub s: Option<u64>,
	#[serde(default, borrow)]
	pub t: Option<std::borrow::Cow<'a, str>>,
	#[serde(default = "null_raw_value", borrow)]
	pub d: &'a RawValue,
}
#[derive(Deserialize)]
pub struct Hello {
	pub heartbeat_interval: u64,
}
#[derive(Deserialize)]
pub struct GatewayLocation {
	pub url: String,
}
#[derive(Deserialize, Default)]
pub struct ErrorBody {
	#[serde(default)]
	pub code: Option<u64>,
	#[serde(default)]
	pub retry_after: Option<f64>,
	#[serde(default)]
	pub global: bool,
	#[serde(default)]
	pub captcha_key: Option<Box<RawValue>>,
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn webhook_authors_require_explicit_message_metadata() {
		{
			let mut wire = serde_json::json!({"id":"100","channel_id":"2","author":{"id":"3","username":"Synthetic webhook","bot":true},"content":"webhook"});
			let read =
				|wire: &serde_json::Value| decode::<MessageDto>(&serde_json::to_vec(wire).unwrap());
			assert!(!read(&wire).unwrap().into_model().author.webhook);
			wire["webhook_id"] = serde_json::json!("3");
			let author = read(&wire).unwrap().into_model().author;
			assert!(author.webhook);
			assert_eq!(author.name, "Synthetic webhook");
			wire["webhook_id"] = serde_json::Value::Null;
			assert!(!read(&wire).unwrap().into_model().author.webhook);
			wire["webhook_id"] = serde_json::json!("invalid");
			assert!(read(&wire).is_err());
		}
		{
			let mut wire = serde_json::json!({"id":"100","channel_id":"2","author":{"id":"3","username":"BOT WEBHOOK APP"},"content":"synthetic"});
			let label = |wire: &serde_json::Value| {
				decode::<MessageDto>(&serde_json::to_vec(wire).unwrap())
					.unwrap()
					.into_model()
					.author
					.account_label()
			};
			assert_eq!(label(&wire), None, "Names are not account metadata");
			wire["author"]["bot"] = serde_json::json!(true);
			assert_eq!(label(&wire), Some("BOT"));
			wire["author"]["public_flags"] = serde_json::json!(1 << 16);
			assert_eq!(label(&wire), Some("APP"));
			wire["author"]["public_flags"] = serde_json::json!(0);
			wire["author"]["flags"] = serde_json::json!(1 << 16);
			assert_eq!(label(&wire), Some("APP"));
			wire["webhook_id"] = serde_json::json!("3");
			assert_eq!(label(&wire), Some("WEBHOOK"));
			wire["application_id"] = serde_json::json!("4");
			assert_eq!(label(&wire), Some("APP"));
			wire["webhook_id"] = serde_json::Value::Null;
			assert_eq!(label(&wire), Some("APP"));
			wire["author"]["bot"] = serde_json::json!(false);
			assert_eq!(
				label(&wire),
				None,
				"Human rich-presence/game messages are not apps"
			);
			let user: UserDto =
				decode(br#"{"id":"3","username":"Synthetic member","bot":true}"#).unwrap();
			assert_eq!(user.into_model().account_label(), Some("BOT"));
		}
	}
	#[test]
	fn message_nickname_is_bounded_and_keeps_global_identity() {
		{
			let mut message = decode::<MessageDto>(
				&serde_json::to_vec(&serde_json::json!({
					"id":"100", "channel_id":"20", "author":{"id":"3","username":"Global"},
					"member":{"nick":"界".repeat(200)}
				}))
				.unwrap(),
			)
			.unwrap()
			.into_model();
			assert_eq!(message.author.name, "Global");
			assert_eq!(
				message.author_nick.as_deref(),
				Some("界".repeat(128).as_str())
			);
			let bytes = message.bytes();
			let nick = message.author_nick.take().unwrap();
			assert_eq!(bytes - message.bytes(), nick.capacity());
		}
		{
			let mut wire = serde_json::json!({
				"id":"100", "channel_id":"20", "author":{"id":"3","username":"Synthetic"},
				"member":{"roles":["12", "11"]}
			});
			let read = |value: &serde_json::Value| {
				decode::<MessageDto>(&serde_json::to_vec(value).unwrap())
			};
			let mut message = read(&wire).unwrap().into_model();
			assert_eq!(message.author_roles, vec![Id(11), Id(12)]);
			let bytes = message.bytes();
			let roles = std::mem::take(&mut message.author_roles);
			assert_eq!(bytes - message.bytes(), roles.capacity() * size_of::<Id>());
			for roles in [
				serde_json::json!(["0"]),
				serde_json::json!(["11", "11"]),
				serde_json::json!(
					(1..=model::permissions::MAX_MEMBER_ROLES + 1)
						.map(|id| id.to_string())
						.collect::<Vec<_>>()
				),
			] {
				wire["member"]["roles"] = roles;
				assert!(read(&wire).is_err());
			}
			wire["member"] = serde_json::Value::Null;
			assert!(read(&wire).unwrap().into_model().author_roles.is_empty());
		}
	}
	#[test]
	fn notification_metadata_is_service_derived_and_role_mentions_are_bounded() {
		{
			let wire = || {
				serde_json::json!({
					"id":"100", "channel_id":"2", "author":{"id":"3","username":"Synthetic"},
					"content":"@everyone <@&4>",
				})
			};
			let read = |value: &serde_json::Value| {
				decode::<MessageDto>(&serde_json::to_vec(value).unwrap())
			};
			let plain = read(&wire()).unwrap().into_model();
			assert!(plain.mention_roles.is_empty());
			assert!(!plain.mention_everyone && !plain.suppress_notifications);
			let mut value = wire();
			value["mention_roles"] = serde_json::json!(["4", "5"]);
			value["mention_everyone"] = true.into();
			value["flags"] = (4096 | 4 | 32768).into();
			let message = read(&value).unwrap().into_model();
			assert_eq!(message.mention_roles, vec![Id(4), Id(5)]);
			assert!(message.mention_everyone && message.suppress_notifications);
			assert!(message.embeds_suppressed && message.extra_content.components_v2);
			assert!(model::valid_mention_roles(&message.mention_roles));
			let bytes = message.bytes();
			let role_bytes = message.mention_roles.capacity() * size_of::<Id>();
			let mut without_roles = message;
			without_roles.mention_roles = Vec::new();
			assert_eq!(bytes - without_roles.bytes(), role_bytes);
			value["mention_roles"] = (1..=100)
				.map(|id| id.to_string())
				.collect::<Vec<_>>()
				.into();
			assert!(model::valid_mention_roles(
				&read(&value).unwrap().into_model().mention_roles
			));
			for roles in [
				serde_json::json!(null),
				serde_json::json!({}),
				serde_json::json!(["0"]),
				serde_json::json!([1]),
				serde_json::json!(["4", "4"]),
				serde_json::json!((1..=101).map(|id| id.to_string()).collect::<Vec<_>>()),
			] {
				value["mention_roles"] = roles;
				assert!(read(&value).is_err());
			}
			value["mention_roles"] = serde_json::json!([]);
			value["mention_everyone"] = serde_json::json!("true");
			assert!(read(&value).is_err());
		}
		{
			let message=decode::<MessageDto>(br#"{"id":"1","channel_id":"2","author":{"id":"3","username":"author"},"content":"<@4>","mentions":[{"id":"4","username":"user","global_name":"Display name"}]}"#).unwrap().into_model();
			assert_eq!(message.mentions[0].id, Id(4));
			assert_eq!(message.mentions[0].name, "Display name");
			assert_eq!(message.mentions[0].username.as_deref(), Some("user"));
			let disk = serde_json::to_value(&message.mentions[0]).unwrap();
			assert!(
				disk.get("username").is_none(),
				"real usernames remain session-local"
			);
			assert!(
				serde_json::from_value::<User>(disk)
					.unwrap()
					.username
					.is_none()
			);
			assert!(matches!(
				decode::<PatchDto>(br#"{"id":"1","channel_id":"2"}"#)
					.unwrap()
					.into_model()
					.mentions,
				Patch::Absent
			));
			assert!(matches!(
				decode::<PatchDto>(br#"{"id":"1","channel_id":"2","mentions":null}"#)
					.unwrap()
					.into_model()
					.mentions,
				Patch::Null
			));
			let large = serde_json::json!({"id":"1","channel_id":"2","mentions":(1..=101).map(|id|serde_json::json!({"id":id.to_string(),"username":"synthetic"})).collect::<Vec<_>>()});
			assert!(decode::<PatchDto>(&serde_json::to_vec(&large).unwrap()).is_err());
		}
	}
	#[test]
	fn reply_previews_keep_one_bounded_level_and_validate_identity() {
		let mut wire = serde_json::json!({"id":"100","channel_id":"2","type":19,"author":{"id":"3","username":"reply-author"},"message_reference":{"channel_id":"2","message_id":"50"},"referenced_message":{"id":"50","channel_id":"2","author":{"id":"4","username":"original"},"content":"Original 😀 text","referenced_message":{"content":"must not retain nested content"},"embeds":[{"title":"must not retain embed"}]}});
		let read = |wire: &serde_json::Value| {
			decode::<MessageDto>(&serde_json::to_vec(wire).unwrap())
				.unwrap()
				.into_model()
		};
		let message = read(&wire);
		let preview = message.reply_preview.unwrap();
		assert_eq!(preview.message().content, "Original 😀 text");
		assert_eq!(preview.message().author.id, Id(4));
		assert!(
			preview.message().reply_preview.is_none()
				&& preview.message().reply_to.is_none()
				&& preview.message().embeds.is_empty()
		);
		assert!(preview.bytes() <= model::MAX_REPLY_PREVIEW_BYTES);
		wire["referenced_message"]["content"] = "😀".repeat(10000).into();
		assert!(read(&wire).reply_preview.unwrap().bytes() <= model::MAX_REPLY_PREVIEW_BYTES);
		wire["referenced_message"]["id"] = "49".into();
		assert!(read(&wire).reply_preview.is_none());
		wire["referenced_message"]["id"] = "50".into();
		wire["referenced_message"]["channel_id"] = "9".into();
		assert!(read(&wire).reply_preview.is_none());
	}

	#[test]
	fn forwarded_snapshot_uses_bounded_audio_body_and_outer_identity() {
		{
			let mut wire = serde_json::json!({
				"id":"100", "channel_id":"2", "author":{"id":"3","username":"Forwarder"},
				"type":0, "content":"", "message_reference":{"type":1,"channel_id":"99","message_id":"50"},
				"message_snapshots":[{"message":{"type":0,"content":"Frozen text", "mention_everyone":true,
					"attachments":[{"id":"60","filename":"Samsung.mp3","size":3850000,"content_type":"audio/mpeg", "url":"https://cdn.discordapp.com/attachments/99/60/Samsung.mp3"}],
					"embeds":[{"type":"rich","title":"Snapshot embed"}]}}]
			});
			let read = |wire: &serde_json::Value| {
				decode::<MessageDto>(&serde_json::to_vec(wire).unwrap())
					.unwrap()
					.into_model()
			};
			let message = read(&wire);
			assert!(message.forwarded && !message.unsupported);
			assert_eq!(message.content, "Frozen text");
			assert_eq!(message.author.id, Id(3));
			assert_eq!(message.channel, Id(2));
			assert_eq!(message.id, Id(100));
			assert!(message.reply_to.is_none() && !message.mention_everyone);
			assert!(message.attachments[0].is_audio());
			assert_eq!(message.embeds[0].title.as_deref(), Some("Snapshot embed"));
			let snapshot = wire["message_snapshots"][0].clone();
			for snapshots in [
				serde_json::json!([]),
				serde_json::json!([snapshot.clone(), snapshot]),
			] {
				wire["message_snapshots"] = snapshots;
				let message = read(&wire);
				assert!(
					!message.forwarded && message.unsupported && message.attachments.is_empty()
				);
			}
		}
		{
			let wire = || {
				serde_json::json!({
					"id":"100", "channel_id":"2", "author":{"id":"3","username":"Synthetic"},
					"type":19, "message_reference":{"message_id":"50","channel_id":"2"}
				})
			};
			let read = |value: serde_json::Value| {
				decode::<MessageDto>(&serde_json::to_vec(&value).unwrap())
					.unwrap()
					.into_model()
			};
			let unknown = read(wire());
			assert_eq!(unknown.reply_to, Some(Id(50)));
			assert!(!unknown.reply_deleted && !unknown.unsupported);
			for kind in [19, 23] {
				let mut value = wire();
				value["type"] = kind.into();
				value["referenced_message"] = serde_json::Value::Null;
				let deleted = read(value);
				assert_eq!(deleted.reply_to, Some(Id(50)));
				assert!(deleted.reply_deleted && !deleted.unsupported);
			}
			let mut result = wire();
			result["type"] = 46.into();
			result["referenced_message"] = serde_json::Value::Null;
			let result = read(result);
			assert_eq!(
				result.reply_to,
				Some(Id(50)),
				"Keep the poll navigation target"
			);
			assert!(!result.reply_deleted && result.reply_preview.is_none());
			let mut value = wire();
			// An incomplete preview is discarded; nested reply chains are never decoded.
			value["referenced_message"] = serde_json::json!({"content":"nested secret marker", "referenced_message":{"content":"nested"}});
			let resolved = read(value);
			assert!(!resolved.reply_deleted);
			assert!(resolved.content.is_empty());
			for invalid in 0..9 {
				let mut value = wire();
				value["referenced_message"] = serde_json::Value::Null;
				match invalid {
					0 => {
						value["message_reference"]["channel_id"] = "9".into();
					}
					1 => {
						value["message_reference"]
							.as_object_mut()
							.unwrap()
							.remove("channel_id");
					}
					2 => {
						value["message_reference"]["type"] = 1.into();
					}
					3 => {
						value["message_reference"]["type"] = 999.into();
					}
					4 => {
						value["message_reference"]["message_id"] = "0".into();
						assert!(
							decode::<MessageDto>(&serde_json::to_vec(&value).unwrap()).is_err()
						);
						continue;
					}
					5 => {
						value["message_reference"]["message_id"] = "100".into();
					}
					6 => {
						value["message_reference"]["message_id"] = "101".into();
					}
					7 => {
						value["type"] = 21.into();
					}
					_ => {
						value["flags"] = 2.into();
					}
				}
				let message = read(value);
				assert!(
					message.reply_to.is_none() && !message.reply_deleted && message.unsupported
				);
			}
			for invalid in [
				serde_json::json!([]),
				serde_json::json!("invalid"),
				serde_json::Value::Object(
					(0..257)
						.map(|i| (i.to_string(), serde_json::Value::Null))
						.collect(),
				),
			] {
				let mut value = wire();
				value["referenced_message"] = invalid;
				assert!(decode::<MessageDto>(&serde_json::to_vec(&value).unwrap()).is_err());
			}
		}
	}
	#[test]
	fn command_responses_keep_bounded_invoker_and_command_name() {
		let read = |value: serde_json::Value| {
			decode::<MessageDto>(&serde_json::to_vec(&value).unwrap())
				.unwrap()
				.into_model()
		};
		let mut wire = serde_json::json!({
			"id":"100", "channel_id":"2", "type":20, "application_id":"7",
			"author":{"id":"3","username":"Synthetic bot","bot":true},
			"interaction":{"id":"90","type":2,"name":"ping","user":{"id":"4","username":"Invoker"}},
			"interaction_metadata":{"id":"90","type":2,"user":{"id":"4","username":"Invoker","avatar":"a1b2c3d4e5f60718293a4b5c6d7e8f90"}}
		});
		let message = read(wire.clone());
		let interaction = message.interaction.as_deref().unwrap();
		assert_eq!(interaction.command, "ping");
		assert_eq!(interaction.user.id, Id(4));
		assert_eq!(
			interaction.user.avatar.as_deref(),
			Some("a1b2c3d4e5f60718293a4b5c6d7e8f90")
		);
		wire["interaction"]["name"] = "x".repeat(500).into();
		assert_eq!(read(wire.clone()).interaction.unwrap().command.len(), 64);
		wire.as_object_mut().unwrap().remove("interaction");
		assert_eq!(read(wire.clone()).interaction.unwrap().command, "");
		wire["interaction_metadata"]["type"] = 3.into();
		assert!(read(wire.clone()).interaction.is_none());
		wire.as_object_mut().unwrap().remove("interaction_metadata");
		assert!(read(wire).interaction.is_none());
	}
	#[test]
	fn system_types_keep_original_content_and_describe_known_events() {
		let wire = |kind| {
			serde_json::json!({
				"id":"1", "channel_id":"2", "author":{"id":"3", "username":"Robin"},
				"type":kind, "content":"original text", "mentions":[{"id":"4", "username":"Casey"}]
			})
		};
		for kind in [
			1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 14, 15, 16, 17, 18, 21, 22, 24, 25, 26, 27, 28,
			29, 30, 31, 32, 36, 37, 38, 39, 44, 46, 55, 58, 59, 60, 61, 62, 65, 67,
		] {
			let message = decode::<MessageDto>(&serde_json::to_vec(&wire(kind)).unwrap())
				.unwrap()
				.into_model();
			assert_eq!(message.kind, kind);
			assert_eq!(message.content, "original text");
			assert!(message.system_summary().is_some(), "type {kind}");
			if matches!(kind, 4 | 18) {
				// New channel/thread names are shown inline instead of as a second line.
				assert!(message.display_text().ends_with(": original text"));
			} else {
				assert!(message.display_text().ends_with("\noriginal text"));
			}
		}
		for kind in [0, 19, 20, 23, 222, 255] {
			let message = decode::<MessageDto>(&serde_json::to_vec(&wire(kind)).unwrap())
				.unwrap()
				.into_model();
			assert_eq!(message.kind, kind);
			assert!(message.system_summary().is_none());
			assert_eq!(message.display_text(), "original text");
			assert_eq!(message.unsupported, matches!(kind, 222 | 255));
		}
		let mut message = decode::<MessageDto>(&serde_json::to_vec(&wire(7)).unwrap())
			.unwrap()
			.into_model();
		message.content.clear();
		assert_eq!(message.display_text(), "Welcome, Robin! Joined the server.");
		message.kind = 1;
		assert_eq!(
			message.system_summary().unwrap(),
			"Robin added Casey to the conversation."
		);
		message.kind = 2;
		message.mentions[0] = message.author.clone();
		assert_eq!(
			message.system_summary().unwrap(),
			"Robin left the conversation."
		);
		message.mentions.clear();
		assert_eq!(
			message.system_summary().unwrap(),
			"Robin removed a member from the conversation."
		);
		message.author.name = "界".repeat(1000);
		assert!(message.system_summary().unwrap().chars().count() < 150);
		let mut invalid = wire(0);
		invalid["type"] = serde_json::json!(256);
		assert!(decode::<MessageDto>(&serde_json::to_vec(&invalid).unwrap()).is_err());
		invalid["type"] = serde_json::json!(-1);
		assert!(decode::<MessageDto>(&serde_json::to_vec(&invalid).unwrap()).is_err());
	}
	#[test]
	fn precision_patches_and_hostile_payloads() {
		let id: Id = decode(br#""18446744073709551615""#).unwrap();
		assert_eq!(id.0, u64::MAX);
		assert!(decode::<Id>(b"123").is_err());
		let patch: PatchDto = decode(br#"{"id":"1","channel_id":"2","content":null}"#).unwrap();
		assert_eq!(patch.content, Patch::Null);
		assert_eq!(patch.edited_timestamp, Patch::Absent);
		assert!(decode::<GatewayPacket>(b"{").is_err());
		assert!(decode::<GatewayPacket>(&vec![b' '; MAX_WIRE + 1]).is_err());
		assert!(decode::<serde_json::Value>(&[vec![b'['; 200], vec![b']'; 200]].concat()).is_err());
	}
}

#[derive(Deserialize)]
pub struct RoleDto {
	pub id: Id,
	#[serde(deserialize_with = "lossy::text_or_number")]
	pub permissions: String,
}
#[derive(Deserialize)]
pub struct Overwrite {
	pub id: Id,
	#[serde(deserialize_with = "lossy::text_or_number")]
	pub allow: String,
	#[serde(deserialize_with = "lossy::text_or_number")]
	pub deny: String,
}
fn member_list_id(everyone: u128, overwrites: &[Overwrite]) -> Option<String> {
	if overwrites.len() > model::permissions::MAX_OVERWRITES {
		return None;
	}
	let overwrites = overwrites
		.iter()
		.map(|o| {
			Some(model::permissions::Overwrite {
				id: o.id,
				kind: 0, // List identity uses IDs and view bits, regardless of overwrite kind.
				allow: o.allow.parse::<u128>().ok()?,
				deny: o.deny.parse::<u128>().ok()?,
			})
		})
		.collect::<Option<Vec<_>>>()?;
	model::permissions::member_list_id(everyone, &overwrites)
}
#[derive(Deserialize)]
pub struct MemberDto {
	#[serde(default, deserialize_with = "member_identity::avatar_patch")]
	pub avatar: Patch<String>,
	#[serde(default, deserialize_with = "permissions::member_role_patch")]
	pub roles: Patch<Vec<Id>>,
	pub user: UserDto,
	#[serde(default)]
	pub nick: Patch<String>,
	#[serde(default)]
	pub presence: Patch<PresenceDto>,
	#[serde(default)]
	pub avatar_decoration_data: collectibles::DecorationField,
	#[serde(default)]
	pub collectibles: collectibles::CollectiblesField,
	#[serde(default)]
	pub display_name_styles: collectibles::NameStyleField,
}
/// Re-parse shape for a member row whose strict decode failed: its presence can no longer
/// fail the row, only be dropped.
#[derive(Deserialize)]
struct LenientMemberDto {
	#[serde(default, deserialize_with = "member_identity::avatar_patch")]
	avatar: Patch<String>,
	#[serde(default, deserialize_with = "permissions::member_role_patch")]
	roles: Patch<Vec<Id>>,
	user: UserDto,
	#[serde(default)]
	nick: Patch<String>,
	#[serde(default, deserialize_with = "lenient_presence")]
	presence: Patch<PresenceDto>,
	#[serde(default)]
	avatar_decoration_data: collectibles::DecorationField,
	#[serde(default)]
	collectibles: collectibles::CollectiblesField,
	#[serde(default)]
	display_name_styles: collectibles::NameStyleField,
}
/// Unrepresentable activities cost the presence its details; an unreadable status drops it.
pub(crate) fn lenient_presence<'de, D: serde::Deserializer<'de>>(
	d: D,
) -> Result<Patch<PresenceDto>, D::Error> {
	#[derive(Deserialize)]
	struct Status {
		status: String,
		#[serde(default, deserialize_with = "lenient_activities")]
		activities: presence::Activities,
		#[serde(default)]
		client_status: presence::ClientStatus,
	}
	let raw = Box::<RawValue>::deserialize(d)?;
	if raw.get() == "null" {
		return Ok(Patch::Null);
	}
	Ok(serde_json::from_str(raw.get()).map_or(
		Patch::Absent,
		|Status {
		     status,
		     activities,
		     client_status,
		 }| {
			Patch::Value(PresenceDto {
				status,
				activities,
				client_status,
			})
		},
	))
}
fn lenient_activities<'de, D: serde::Deserializer<'de>>(
	d: D,
) -> Result<presence::Activities, D::Error> {
	let raw = Box::<RawValue>::deserialize(d)?;
	Ok(serde_json::from_str(raw.get()).unwrap_or_default())
}
#[derive(Deserialize)]
pub struct PresenceDto {
	pub status: String,
	#[serde(default, deserialize_with = "lossy::null_default")]
	pub activities: presence::Activities,
	#[serde(default, deserialize_with = "lossy::null_default")]
	client_status: presence::ClientStatus,
}
impl PresenceDto {
	/// The same bounded custom-status normalization is used for snapshots and updates.
	pub fn custom_status(&self) -> Option<String> {
		self.activities.0.clone()
	}
	pub fn custom_status_emoji(&self) -> Option<model::CustomStatusEmoji> {
		self.activities.1.clone()
	}
	pub fn clients(&self) -> model::ClientPlatforms {
		self.client_status.platforms()
	}
}
pub enum MemberItem {
	Member {
		member: Box<MemberDto>,
		presence: Patch<PresenceDto>,
	},
	Group {
		group: MemberGroup,
	},
	/// A row this client cannot decode. It still occupies its list position so later
	/// indexed operations stay aligned; one unusual member must not reject the whole list.
	Unreadable,
}
impl<'de> Deserialize<'de> for MemberItem {
	fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		#[derive(Deserialize)]
		struct Row {
			member: Box<MemberDto>,
			#[serde(default)]
			presence: Patch<PresenceDto>,
		}
		#[derive(Deserialize)]
		struct Header {
			group: MemberGroup,
		}
		#[derive(Deserialize)]
		struct LenientRow {
			member: LenientMemberDto,
			#[serde(default, deserialize_with = "lenient_presence")]
			presence: Patch<PresenceDto>,
		}
		let raw = Box::<RawValue>::deserialize(d)?;
		// Rows are almost always well formed; only a failed row pays for the lenient re-parse.
		if let Ok(Row { member, presence }) = serde_json::from_str(raw.get()) {
			return Ok(Self::Member { member, presence });
		}
		if let Ok(Header { group }) = serde_json::from_str(raw.get()) {
			return Ok(Self::Group { group });
		}
		let Ok(LenientRow { member, presence }) = serde_json::from_str(raw.get()) else {
			return Ok(Self::Unreadable);
		};
		let member = Box::new(MemberDto {
			avatar: member.avatar,
			roles: member.roles,
			user: member.user,
			nick: member.nick,
			presence: member.presence,
			avatar_decoration_data: member.avatar_decoration_data,
			collectibles: member.collectibles,
			display_name_styles: member.display_name_styles,
		});
		Ok(Self::Member { member, presence })
	}
}

impl From<LenientMemberDto> for MemberDto {
	fn from(member: LenientMemberDto) -> Self {
		Self {
			avatar: member.avatar,
			roles: member.roles,
			user: member.user,
			nick: member.nick,
			presence: member.presence,
			avatar_decoration_data: member.avatar_decoration_data,
			collectibles: member.collectibles,
			display_name_styles: member.display_name_styles,
		}
	}
}

/// Decode one guild member object, falling back to lenient presence parsing so an unusual
/// presence/activity payload cannot drop an otherwise valid member search result.
pub fn decode_member(bytes: &[u8]) -> Option<MemberDto> {
	decode::<MemberDto>(bytes)
		.ok()
		.or_else(|| decode::<LenientMemberDto>(bytes).ok().map(MemberDto::from))
}

impl MemberDto {
	/// Bind a server avatar to its approved containing guild, never to the global user record.
	pub fn into_guild_member(self, guild: Id) -> Option<model::Member> {
		if guild.0 == 0 {
			return None;
		}
		let avatar = self.avatar.clone();
		let mut member = MemberItem::Member {
			member: Box::new(self),
			presence: Patch::Absent,
		}
		.into_model()?;
		member.user.member_avatar = match avatar {
			Patch::Absent => None,
			Patch::Null => Some(Box::new(model::GuildAvatar { guild, hash: None })),
			Patch::Value(hash) if model::valid_avatar_hash(&hash) => {
				Some(Box::new(model::GuildAvatar {
					guild,
					hash: Some(hash),
				}))
			}
			Patch::Value(_) => return None,
		};
		member.valid().then_some(member)
	}
}
#[derive(Deserialize)]
pub struct MemberGroup {
	pub id: String,
}
impl MemberItem {
	pub fn into_guild_slot(self, guild: Id) -> Option<model::MemberSlot> {
		match self {
			Self::Member {
				mut member,
				presence,
			} => {
				if !matches!(presence, Patch::Absent) {
					member.presence = presence;
				}
				member
					.into_guild_member(guild)
					.map(model::MemberSlot::Person)
			}
			other => other.into_slot(),
		}
	}
	pub fn preserve_missing(&mut self, previous: &model::Member, global_name_is_set: bool) {
		if let Self::Member { member, .. } = self
			&& member.user.id == previous.user.id
		{
			if global_name_is_set && matches!(member.user.global_name, Patch::Absent) {
				member.user.global_name = Patch::Value(previous.user.name.clone());
			}
			if matches!(member.nick, Patch::Absent) {
				member.nick = previous.nick.clone().map_or(Patch::Null, Patch::Value);
			}
			if matches!(member.roles, Patch::Absent) {
				member.roles = Patch::Value(previous.roles.clone());
			}
			if matches!(member.avatar, Patch::Absent)
				&& let Some(avatar) = &previous.user.member_avatar
			{
				member.avatar = avatar.hash.clone().map_or(Patch::Null, Patch::Value);
			}
		}
		if let Self::Member { member, presence } = self
			&& member.user.id == previous.user.id
			&& matches!(member.presence, Patch::Absent)
			&& matches!(presence, Patch::Absent)
			&& let Some(status) = &previous.status
		{
			member.presence = Patch::Value(PresenceDto {
				status: status.clone(),
				activities: presence::Activities(
					previous.custom_status.clone(),
					previous.custom_status_emoji.clone(),
					previous.activities.clone(),
				),
				client_status: presence::ClientStatus::from(previous.clients),
			});
		}
	}
	pub fn into_model(self) -> Option<model::Member> {
		match self.into_slot()? {
			model::MemberSlot::Person(member) => Some(member),
			model::MemberSlot::Group(_) => None,
		}
	}
	pub fn into_slot(self) -> Option<model::MemberSlot> {
		match self {
			Self::Unreadable => None,
			Self::Group { group } => {
				if group.id.is_empty() || group.id.len() > 32 {
					return None;
				}
				Some(model::MemberSlot::Group(group.id))
			}
			Self::Member {
				member: m,
				presence,
			} => {
				let presence = match presence {
					Patch::Absent => m.presence,
					other => other,
				};
				let mut presence = match presence {
					Patch::Value(value) => Some(value),
					_ => None,
				};
				let mut user = m.user.into_model();
				collectibles::apply_member(&mut user, m.avatar_decoration_data, m.collectibles);
				collectibles::apply_member_style(&mut user, m.display_name_styles);
				let mut member = model::Member {
					roles: match m.roles {
						Patch::Value(roles) => roles,
						_ => vec![],
					},
					user,
					nick: match m.nick {
						Patch::Value(nick) => Some(nick.chars().take(128).collect()),
						_ => None,
					},
					custom_status: presence
						.as_ref()
						.filter(|p| p.status != "offline")
						.and_then(PresenceDto::custom_status),
					custom_status_emoji: presence
						.as_ref()
						.filter(|p| p.status != "offline")
						.and_then(PresenceDto::custom_status_emoji),
					activities: presence
						.as_mut()
						.filter(|p| p.status != "offline")
						.map_or_else(Vec::new, |p| std::mem::take(&mut p.activities.2)),
					clients: presence
						.as_ref()
						.filter(|p| p.status != "offline")
						.map_or_default(PresenceDto::clients),
					status: presence.and_then(|p| match p.status.as_str() {
						"online" | "idle" | "dnd" | "offline" => Some(p.status),
						_ => None,
					}),
				};
				member.sanitize_presence();
				Some(model::MemberSlot::Person(member))
			}
		}
	}
}
pub enum MemberOp {
	Sync {
		range: [usize; 2],
		items: Vec<MemberItem>,
	},
	Invalidate {
		range: [usize; 2],
	},
	Update {
		index: usize,
		item: MemberItem,
	},
	Insert {
		index: usize,
		item: MemberItem,
	},
	Delete {
		index: usize,
	},
	/// An operation name this client does not know; it carries no position change.
	Unknown,
}
impl<'de> Deserialize<'de> for MemberOp {
	fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		// Flat rather than internally tagged: serde's buffered tag dispatch cannot carry
		// the raw rows that keep member decoding isolated per item.
		#[derive(Deserialize)]
		struct Wire {
			op: String,
			#[serde(default)]
			range: Option<[usize; 2]>,
			#[serde(default)]
			index: Option<usize>,
			#[serde(default, deserialize_with = "lossy::opt_bounded_vec::<_, _, 1024>")]
			items: Option<Vec<MemberItem>>,
			#[serde(default)]
			item: Option<MemberItem>,
		}
		let wire = Wire::deserialize(d)?;
		let missing = || serde::de::Error::custom("Incomplete member-list operation");
		Ok(match wire.op.as_str() {
			"SYNC" => Self::Sync {
				range: wire.range.ok_or_else(missing)?,
				items: wire.items.unwrap_or_default(),
			},
			"INVALIDATE" => Self::Invalidate {
				range: wire.range.ok_or_else(missing)?,
			},
			"UPDATE" => Self::Update {
				index: wire.index.ok_or_else(missing)?,
				item: wire.item.unwrap_or(MemberItem::Unreadable),
			},
			"INSERT" => Self::Insert {
				index: wire.index.ok_or_else(missing)?,
				item: wire.item.unwrap_or(MemberItem::Unreadable),
			},
			"DELETE" => Self::Delete {
				index: wire.index.ok_or_else(missing)?,
			},
			_ => Self::Unknown,
		})
	}
}
#[derive(Deserialize)]
pub struct MemberGroupCount {
	pub id: String,
	#[serde(default)]
	pub count: u64,
}

#[derive(Deserialize)]
pub struct MemberUpdate {
	pub guild_id: Id,
	pub id: String,
	pub member_count: Option<u64>,
	#[serde(deserialize_with = "lossy::bounded_vec::<_, _, 1024>")]
	pub ops: Vec<MemberOp>,
	#[serde(default, deserialize_with = "lossy::opt_bounded_vec::<_, _, 1024>")]
	pub groups: Option<Vec<MemberGroupCount>>,
}

#[cfg(test)]
mod member_tests {
	use super::*;
	#[test]
	fn member_roles_are_retained_sorted_and_bounded_before_list_admission() {
		{
			let member: MemberItem = decode(
				br#"{"member":{"user":{"id":"5","username":"Synthetic"},"roles":["12","11"]}}"#,
			)
			.unwrap();
			let mut member = member.into_model().unwrap();
			assert_eq!(member.roles, vec![Id(11), Id(12)]);
			let bytes = member.bytes();
			member.roles.reserve(100);
			assert!(member.bytes() >= bytes + 100 * size_of::<Id>());
			for roles in [
				serde_json::json!(["0"]),
				serde_json::json!(["11", "11"]),
				serde_json::json!((1..=513).map(|id| id.to_string()).collect::<Vec<_>>()),
			] {
				let value = serde_json::json!({"member":{"user":{"id":"5","username":"Synthetic"},"roles":roles}});
				// The row is rejected alone; its list position survives as a placeholder.
				let item = decode::<MemberItem>(&serde_json::to_vec(&value).unwrap()).unwrap();
				assert!(matches!(item, MemberItem::Unreadable));
			}
		}
		{
			let update: MemberUpdate = decode(
				serde_json::json!({"guild_id":"1","id":"everyone","ops":[
					{"op":"SYNC","range":[0,99],"items":[
						{"group":{"id":"online","count":3}},
						{"member":{"user":{"id":"2","username":"Readable"}},"presence":{"status":"online","activities":[{"type":0,"name":"Game","timestamps":{"start":"not a number"}}]}},
						{"member":{"user":{"id":"0","username":"Bad identity"}}},
						{"member":{"user":{"id":"4","username":"Kept"},"presence":{"status":"idle","activities":[]}}}
					]},
					{"op":"FUTURE_OPERATION","index":1},
					{"op":"UPDATE","index":3}
				]})
				.to_string()
				.as_bytes(),
			)
			.unwrap();
			let [
				MemberOp::Sync { items, .. },
				MemberOp::Unknown,
				MemberOp::Update {
					item: MemberItem::Unreadable,
					..
				},
			] = <[MemberOp; 3]>::try_from(update.ops).ok().unwrap()
			else {
				panic!("operations keep their order and shape");
			};
			let slots: Vec<_> = items.into_iter().map(MemberItem::into_slot).collect();
			assert!(matches!(&slots[0], Some(model::MemberSlot::Group(id)) if id == "online"));
			// An unrepresentable activity is dropped, never the member or its status.
			let Some(model::MemberSlot::Person(readable)) = &slots[1] else {
				panic!("readable member stays");
			};
			assert_eq!(readable.user.id, Id(2));
			assert_eq!(readable.status.as_deref(), Some("online"));
			assert!(readable.activities.is_empty());
			assert!(slots[2].is_none(), "an unreadable row keeps its position");
			let Some(model::MemberSlot::Person(kept)) = &slots[3] else {
				panic!("later rows keep their index");
			};
			assert_eq!(kept.status.as_deref(), Some("idle"));
			assert!(
				decode::<MemberUpdate>(
					br#"{"guild_id":"1","id":"everyone","ops":[{"op":"DELETE"}]}"#
				)
				.is_err(),
				"a position change without a position cannot be applied"
			);
		}
	}

	#[test]
	fn guild_display_fields_distinguish_missing_and_null_in_flat_and_nested_payloads() {
		let cases: &[(&[u8], Patch<String>, Patch<String>)] = &[
			(br#"{"id":"2"}"#, Patch::Absent, Patch::Absent),
			(
				br#"{"id":"2","name":null,"icon":null}"#,
				Patch::Null,
				Patch::Null,
			),
			(
				br#"{"id":"2","name":"Flat","icon":"0123456789abcdef0123456789abcdef"}"#,
				Patch::Value("Flat".into()),
				Patch::Value("0123456789abcdef0123456789abcdef".into()),
			),
			(
				br#"{"id":"2","name":"Flat","icon":"flat","properties":{"icon":null}}"#,
				Patch::Value("Flat".into()),
				Patch::Null,
			),
			(
				br#"{"id":"2","name":"Flat","properties":{"name":"Nested"}}"#,
				Patch::Value("Nested".into()),
				Patch::Absent,
			),
			(
				br#"{"id":"2","name":"Flat","properties":{"name":null},"icon":"invalid"}"#,
				Patch::Null,
				Patch::Null,
			),
		];
		for (wire, name, icon) in cases {
			let guild: GuildDto = decode(wire).unwrap();
			let patch = guild.display_patch();
			assert_eq!(&patch.name, name);
			assert_eq!(&patch.icon, icon);
			let envelope = format!(
				r#"{{"user":{{"id":"1","username":"Synthetic"}},"session_id":"synthetic","resume_gateway_url":"wss://gateway.discord.gg","guilds":[{}],"private_channels":[]}}"#,
				std::str::from_utf8(wire).unwrap()
			);
			let (ready, _) = ready::decode(envelope.as_bytes())
				.unwrap()
				.navigation()
				.unwrap();
			let patch = ready.guilds[0].display_patch();
			assert_eq!(&patch.name, name);
			assert_eq!(&patch.icon, icon);
		}
	}

	#[test]
	fn boost_goal_sources_distinguish_absent_and_explicit_false() {
		let wire = br#"{"user":{"id":"1","username":"Synthetic"},"session_id":"synthetic","resume_gateway_url":"wss://gateway.discord.gg","guild_experiments":[],"guilds":[{"id":"2","properties":{"features":["PREMIUM_TIER_3_OVERRIDE"]}},{"id":"3","features":[]},{"id":"4"}],"private_channels":[]}"#;
		let (ready, _) = ready::decode(wire).unwrap().navigation().unwrap();
		for (guild, expected) in
			ready
				.guilds
				.iter()
				.zip([Patch::Value(true), Patch::Value(false), Patch::Absent])
		{
			let patch = guild.display_patch();
			assert_eq!(patch.boost_tier_override, expected);
			assert_eq!(patch.boost_game_servers, Patch::Value(false));
		}
		let partial = decode::<GuildPatchDto>(br#"{"id":"2","premium_subscription_count":8}"#)
			.unwrap()
			.into_model();
		assert_eq!(partial.boost_count, Patch::Value(8));
		assert_eq!(partial.boost_tier_override, Patch::Absent);
		assert_eq!(partial.boost_game_servers, Patch::Absent);
		let complete = decode::<GuildPatchDto>(br#"{"id":"2","premium_subscription_count":8,"premium_tier":1,"premium_progress_bar_enabled":false,"features":["PREMIUM_TIER_3_OVERRIDE"],"banner":null,"name":"Synthetic"}"#).unwrap().into_model();
		assert_eq!(complete.name, Patch::Value("Synthetic".into()));
		assert_eq!(complete.banner, Patch::Null);
		assert_eq!(complete.boost_count, Patch::Value(8));
		assert_eq!(complete.boost_tier, Patch::Value(1));
		assert_eq!(complete.boost_progress_visible, Patch::Value(false));
		assert_eq!(complete.boost_tier_override, Patch::Value(true));
		assert_eq!(complete.boost_game_servers, Patch::Absent);
		let malformed = decode::<GuildPatchDto>(br#"{"id":"2","features":[1]}"#)
			.unwrap()
			.into_model();
		assert_eq!(malformed.boost_tier_override, Patch::Null);
		let missing = br#"{"user":{"id":"1","username":"Synthetic"},"session_id":"synthetic","resume_gateway_url":"wss://gateway.discord.gg","guilds":[{"id":"2","features":[]}]}"#;
		let (ready, _) = ready::decode(missing).unwrap().navigation().unwrap();
		assert_eq!(
			ready.guilds[0].display_patch().boost_game_servers,
			Patch::Null
		);
	}

	#[test]
	fn boost_visibility_survives_ready_and_guild_patch_decoding() {
		let wire = br#"{"user":{"id":"1","username":"Synthetic"},"session_id":"synthetic","resume_gateway_url":"wss://gateway.discord.gg","guilds":[{"id":"2","premium_progress_bar_enabled":true,"properties":{"premium_progress_bar_enabled":false}},{"id":"3","premium_progress_bar_enabled":true}],"private_channels":[]}"#;
		let (ready, _) = ready::decode(wire).unwrap().navigation().unwrap();
		assert_eq!(
			ready.guilds[0].display_patch().boost_progress_visible,
			Patch::Value(false)
		);
		assert_eq!(
			ready.guilds[1].display_patch().boost_progress_visible,
			Patch::Value(true)
		);
		for (wire, expected) in [
			(br#"{"id":"2"}"#.as_slice(), Patch::Absent),
			(
				br#"{"id":"2","premium_progress_bar_enabled":null}"#.as_slice(),
				Patch::Null,
			),
			(
				br#"{"id":"2","premium_progress_bar_enabled":false}"#.as_slice(),
				Patch::Value(false),
			),
			(
				br#"{"id":"2","premium_progress_bar_enabled":"unknown"}"#.as_slice(),
				Patch::Absent,
			),
		] {
			assert_eq!(
				decode::<GuildPatchDto>(wire)
					.unwrap()
					.into_model()
					.boost_progress_visible,
				expected
			);
		}
	}

	#[test]
	fn avatars_recipients_and_permission_scoped_list_ids() {
		let mut nested: Ready = decode(br#"{"user":{"id":"1","username":"Synthetic"},"session_id":"synthetic","resume_gateway_url":"wss://gateway.discord.gg","guilds":[{"id":"2","properties":{"name":"Nested","icon":"0123456789abcdef0123456789abcdef"}},{"id":"3","name":"Flat fallback","icon":"0123456789abcdef0123456789abcdef","properties":{"icon":null}}]}"#).unwrap();
		let (nested_guilds, _) = nested.navigation().unwrap();
		assert_eq!(nested_guilds[0].name, "Nested");
		assert!(nested_guilds[0].icon_key().is_some());
		assert_eq!(nested_guilds[1].name, "Flat fallback");
		assert!(nested_guilds[1].icon.is_none());
		let patch = decode::<GuildPatchDto>(br#"{"id":"2","icon":null}"#)
			.unwrap()
			.into_model();
		assert_eq!(patch.name, Patch::Absent);
		assert_eq!(patch.icon, Patch::Null);
		let patch = decode::<GuildPatchDto>(br#"{"id":"2","name":"Renamed"}"#)
			.unwrap()
			.into_model();
		assert_eq!(patch.name, Patch::Value("Renamed".into()));
		assert_eq!(patch.icon, Patch::Absent);
		let mut ready: Ready = decode(br#"{"user":{"id":"1","username":"Synthetic"},"session_id":"synthetic","resume_gateway_url":"wss://gateway.discord.gg","guilds":[{"id":"2","name":"Server","icon":"a_0123456789abcdef0123456789abcdef"},{"id":"3","name":"Missing icon","icon":"../../invalid"}]}"#).unwrap();
		let (guilds, _) = ready.navigation().unwrap();
		assert_eq!(
			guilds[0].icon_key().as_deref(),
			Some("guild-2-a_0123456789abcdef0123456789abcdef")
		);
		assert!(guilds[1].icon_key().is_none());
		let user: UserDto = decode(
			br#"{"id":"4194304","username":"Name","avatar":"../../invalid","discriminator":"0"}"#,
		)
		.unwrap();
		let user = user.into_model();
		assert!(user.avatar.is_none());
		assert!(user.primary_guild.is_none());
		assert_eq!(user.avatar_key(), "default-1");
		assert_eq!(
			user.avatar_url(),
			"https://cdn.discordapp.com/embed/avatars/1.png"
		);
		let tagged: UserDto = decode(br#"{"id":"7","username":"Tagged","primary_guild":{"identity_guild_id":"9","identity_enabled":true,"tag":"SPDY","badge":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}"#).unwrap();
		let tag = tagged.into_model().primary_guild.unwrap();
		assert_eq!((tag.guild, tag.tag.as_str()), (Id(9), "SPDY"));
		assert_eq!(
			tag.badge.as_deref(),
			Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
		);
		let legacy: UserDto = decode(br#"{"id":"7","username":"Legacy","primary_guild":{"identity_enabled":false,"tag":"OFF"},"clan":{"identity_guild_id":"10","identity_enabled":true,"tag":"OLD","badge":"../invalid"}}"#).unwrap();
		let tag = legacy.into_model().primary_guild.unwrap();
		assert_eq!(
			(tag.guild, tag.tag.as_str(), tag.badge),
			(Id(10), "OLD", None)
		);
		let oversized: UserDto = decode(br#"{"id":"7","username":"Oversized","primary_guild":{"identity_guild_id":"9","identity_enabled":true,"tag":"ABCDE"}}"#).unwrap();
		assert!(oversized.into_model().primary_guild.is_none());
		let member: MemberItem = decode(br#"{"member":{"user":{"id":"5","username":"Presence"},"presence":{"status":"idle","activities":[{"type":0,"name":"Game","state":"ignored"},{"type":4,"name":"Custom Status","state":" semifluent in computerspeak ","emoji":{"name":"\ud83c\udf19","id":null}}]}}}"#).unwrap();
		let member = member.into_model().unwrap();
		assert_eq!(member.status.as_deref(), Some("idle"));
		assert_eq!(
			member.custom_status.as_deref(),
			Some("🌙 semifluent in computerspeak")
		);
		let custom_emoji: MemberItem = decode(br#"{"member":{"user":{"id":"5","username":"Presence"},"presence":{"status":"online","activities":[{"type":4,"emoji":{"name":"serein_wave","id":"9001"}}]}}}"#).unwrap();
		assert!(custom_emoji.into_model().unwrap().custom_status.is_none());
		let long: MemberItem = decode(format!(r#"{{"member":{{"user":{{"id":"5","username":"P"}},"presence":{{"status":"dnd","activities":[{{"type":4,"state":"{}"}}]}}}}}}"#, "x".repeat(400)).as_bytes()).unwrap();
		assert_eq!(
			long.into_model()
				.unwrap()
				.custom_status
				.unwrap()
				.chars()
				.count(),
			128
		);
		assert_eq!(member_list_id(1024, &[]), Some("everyone".into()));
		assert_eq!(member_list_id(0, &[]), Some("0".into()));
		assert_eq!(
			member_list_id(
				1024 | (1 << 100),
				&[Overwrite {
					id: Id(5),
					allow: (1u128 << 100).to_string(),
					deny: "0".into(),
				}]
			),
			Some("everyone".into())
		);
		let deny = Overwrite {
			id: Id(5),
			allow: "0".into(),
			deny: "1024".into(),
		};
		assert_ne!(member_list_id(1024, &[deny]), Some("everyone".into()));
		assert!(
			member_list_id(
				1024,
				&[Overwrite {
					id: Id(5),
					allow: "0".into(),
					deny: "invalid".into()
				}]
			)
			.is_none()
		);
		let channel:ChannelDto=decode(br#"{"id":"1","type":1,"recipients":[{"id":"2","username":"Person","avatar":"a_0123456789abcdef0123456789abcdef","discriminator":"1337"}]}"#).unwrap();
		let channel = channel.into_model();
		assert_eq!(channel.recipients.len(), 1);
		assert_eq!(
			channel.recipients[0].avatar_key(),
			"2-a_0123456789abcdef0123456789abcdef"
		);
	}
}

#[derive(Deserialize)]
pub struct MemberIdentity {
	pub user: UserIdentity,
}
#[derive(Deserialize)]
pub struct UserIdentity {
	pub id: Id,
}

#[derive(Deserialize)]
pub struct RecipientAdded {
	pub channel_id: Id,
	pub user: UserDto,
}
#[derive(Deserialize)]
pub struct RecipientRemoved {
	pub channel_id: Id,
	pub user: UserIdentity,
}

/// Normal-user DM call dispatches; public developer guild voice docs do not cover CALL_*.
#[derive(Deserialize)]
pub struct CallDto {
	pub channel_id: Id,
	#[serde(default, deserialize_with = "lossy::opt_bounded_vec::<_, _, 256>")]
	pub ringing: Option<Vec<Id>>,
	#[serde(default, deserialize_with = "lossy::opt_bounded_vec::<_, _, 256>")]
	pub voice_states: Option<Vec<VoiceStateDto>>,
	#[serde(default)]
	pub region: Option<String>,
	#[serde(default)]
	pub unavailable: bool,
}
#[derive(Deserialize)]
pub struct VoiceStateDto {
	#[serde(default)]
	pub guild_id: Option<Id>,
	pub channel_id: Option<Id>,
	pub user_id: Id,
	#[serde(default)]
	pub session_id: Option<String>,
	#[serde(default, deserialize_with = "lossy::null_default")]
	pub self_mute: bool,
	#[serde(default, deserialize_with = "lossy::null_default")]
	pub self_deaf: bool,
	#[serde(default, deserialize_with = "lossy::null_default")]
	pub mute: bool,
	#[serde(default, deserialize_with = "lossy::null_default")]
	pub deaf: bool,
	#[serde(default)]
	pub suppress: Option<bool>,
	#[serde(default)]
	pub request_to_speak_timestamp: Option<String>,
	#[serde(default, deserialize_with = "lossy::null_default")]
	pub self_video: bool,
	#[serde(default, deserialize_with = "lossy::null_default")]
	pub self_stream: bool,
	#[serde(default)]
	pub member: Option<VoiceMemberDto>,
}
#[derive(Deserialize)]
pub struct VoiceServerDto {
	#[serde(default)]
	pub guild_id: Option<Id>,
	#[serde(default)]
	pub channel_id: Option<Id>,
	pub token: String,
	pub endpoint: Option<String>,
}

#[derive(Deserialize)]
pub struct ChannelInfoDto {
	pub guild_id: Id,
	#[serde(
		default,
		deserialize_with = "lossy::bounded_vec::<_, _, { model::account::MAX_ENTRIES + 1 }>"
	)]
	pub channels: Vec<ChannelInfoChannelDto>,
}
#[derive(Deserialize)]
pub struct ChannelInfoChannelDto {
	pub id: Id,
	#[serde(default)]
	pub voice_start_time: Option<u64>,
	#[serde(default)]
	pub status: model::Patch<String>,
}
#[derive(Deserialize)]
pub struct VoiceChannelStatusDto {
	pub id: Id,
	pub guild_id: Id,
	#[serde(default)]
	pub status: model::Patch<String>,
}
#[derive(Deserialize)]
pub struct VoiceChannelStartTimeDto {
	pub id: Id,
	pub guild_id: Id,
	#[serde(default)]
	pub voice_start_time: Option<u64>,
}

/// READY_SUPPLEMENTAL member identities can reference the READY users array.
#[derive(Deserialize)]
pub struct VoiceMemberDto {
	#[serde(default)]
	pub user: Option<Box<UserDto>>,
	#[serde(default)]
	pub user_id: Option<Id>,
	#[serde(default)]
	pub nick: Option<String>,
}
impl VoiceMemberDto {
	pub(crate) fn has_identity(&self) -> bool {
		self.user.is_some() || self.user_id.is_some()
	}
	pub(crate) fn estimated_bytes(&self) -> usize {
		size_of::<Self>()
			+ self.nick.as_ref().map_or(0, String::capacity)
			+ self
				.user
				.as_ref()
				.map_or(0, |u| size_of::<UserDto>() + u.username.capacity() + 128)
	}
}
#[derive(Deserialize)]
pub struct ReadySupplemental {
	#[serde(default)]
	pub presences: Option<Box<RawValue>>,
	#[serde(default)]
	pub merged_presences: Option<presence::MergedPresences>,
	#[serde(
		default,
		deserialize_with = "lossy::bounded_vec::<_, _, { model::account::MAX_ENTRIES + 1 }>"
	)]
	pub guilds: Vec<GuildDto>,
	#[serde(default, deserialize_with = "lossy::bounded_merged_members")]
	pub merged_members: Vec<Vec<VoiceMemberDto>>,
}
#[derive(Deserialize)]
pub struct PassiveVoiceUpdate {
	#[serde(default, deserialize_with = "read_state::account_entries")]
	pub updated_channels: Vec<read_state::LatestChannel>,
	#[serde(default)]
	pub guild_id: Option<Id>,
	#[serde(
		default,
		deserialize_with = "lossy::bounded_vec::<_, _, { model::account::MAX_ENTRIES + 1 }>"
	)]
	pub updated_voice_states: Vec<VoiceStateDto>,
	#[serde(
		default,
		deserialize_with = "lossy::bounded_vec::<_, _, { model::account::MAX_ENTRIES + 1 }>"
	)]
	pub removed_voice_states: Vec<Id>,
	#[serde(
		default,
		deserialize_with = "lossy::strict_voice_members::<_, { model::account::MAX_ENTRIES + 1 }>"
	)]
	pub updated_members: Vec<VoiceMemberDto>,
}

#[cfg(test)]
mod wave_c_tests {
	use super::*;

	#[test]
	fn decodes_call_history_message_channel_user_limit_and_call_region() {
		let active_json = r#"{
			"id": "1300000000000000000",
			"channel_id": "22",
			"type": 3,
			"author": {"id": "1", "username": "alice"},
			"content": "",
			"call": {"participants": ["1", "2"], "ended_timestamp": null}
		}"#;
		let active_msg: Message = serde_json::from_str::<MessageDto>(active_json)
			.unwrap()
			.into_model();
		let call = active_msg.call.as_ref().expect("call info decoded");
		assert_eq!(call.participants, vec![Id(1), Id(2)]);
		assert!(call.ended_at.is_none());
		assert!(!call.is_missed(active_msg.author.id, Some(Id(2))));
		assert!(call.duration_seconds(active_msg.id).is_none());

		let missed_json = r#"{
			"id": "1300000000000000000",
			"channel_id": "22",
			"type": 3,
			"author": {"id": "1", "username": "alice"},
			"content": "",
			"call": {"participants": ["1"], "ended_timestamp": "2024-10-27T05:00:00.000000+00:00"}
		}"#;
		let missed_msg: Message = serde_json::from_str::<MessageDto>(missed_json)
			.unwrap()
			.into_model();
		let missed = missed_msg.call.as_ref().expect("missed call decoded");
		assert!(missed.ended_at.is_some());
		assert!(missed.is_missed(missed_msg.author.id, Some(Id(2))));

		let ch_json = r#"{"id": "25", "type": 2, "name": "Lounge", "user_limit": 10}"#;
		let ch: Channel = serde_json::from_str::<ChannelDto>(ch_json)
			.unwrap()
			.into_model();
		assert_eq!(ch.user_limit, 10);

		let call_dto: CallDto =
			serde_json::from_str(r#"{"channel_id":"22","region":"rotterdam","ringing":["1"]}"#)
				.unwrap();
		assert_eq!(call_dto.region.as_deref(), Some("rotterdam"));
	}

	#[test]
	fn gateway_omitted_d_null_snapshots_forwarded_voice_flag_and_sanitization() {
		let owned: GatewayPacket = serde_json::from_str(r#"{"op":11}"#).unwrap();
		assert_eq!(owned.op, 11);
		assert_eq!(owned.d.get(), "null");
		let borrowed: BorrowedGatewayPacket<'_> = serde_json::from_str(r#"{"op":11}"#).unwrap();
		assert_eq!(borrowed.op, 11);
		assert_eq!(borrowed.d.get(), "null");

		let null_snaps: Message = serde_json::from_str::<MessageDto>(
			r#"{"id":"10","channel_id":"2","author":{"id":"3","username":"alice","global_name":"  \u0007 "},"message_snapshots":null}"#,
		)
		.unwrap()
		.into_model();
		assert!(!null_snaps.forwarded);
		assert_eq!(null_snaps.author.name, "alice");

		let forwarded_voice: Message = serde_json::from_str::<MessageDto>(
			r#"{
				"id":"11","channel_id":"2","author":{"id":"3","username":"alice"},
				"type":0,"flags":16384,
				"message_reference":{"type":1,"channel_id":"9","message_id":"1"},
				"message_snapshots":[{"message":{"type":0,"content":"","flags":8192}}]
			}"#,
		)
		.unwrap()
		.into_model();
		assert!(forwarded_voice.forwarded);
		assert_ne!(forwarded_voice.flags & (1 << 13), 0);

		let null_roles_member: MemberDto = serde_json::from_str(
			r#"{"user":{"id":"3","username":"alice"},"roles":null,"presence":{"status":"online","activities":null,"client_status":null}}"#,
		)
		.unwrap();
		assert!(matches!(null_roles_member.roles, Patch::Null));

		let stage_ch = serde_json::from_str::<ChannelDto>(&format!(
			r#"{{"id":"26","type":13,"name":"Stage\n\u0007{}"}}"#,
			"x".repeat(200)
		))
		.unwrap()
		.into_model();
		assert!(stage_ch.supports_text());
		assert_eq!(stage_ch.name.chars().count(), 128);
		assert!(!stage_ch.name.chars().any(char::is_control));
	}
}
