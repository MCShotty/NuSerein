//! Split READY once, borrowing the large arrays for their independent bounded projections.
use crate::{
	ChannelDto, DecodeError, MAX_GATEWAY_WIRE, MAX_WIRE, Ready, UserDto,
	lossy::{Lossy, Slots},
	permissions, presence, read_state,
};
use model::account::MAX_ENTRIES;
use model::account::Warnings;
use serde::{
	Deserialize, Deserializer,
	de::{SeqAccess, Visitor},
};
use serde_json::value::RawValue;

pub use crate::ready_project::{
	ReadyProjectError, ReadyProjection, SupplementalProjectError, SupplementalProjection,
};

#[derive(Deserialize)]
pub struct Envelope<'a> {
	#[serde(default)]
	pub(crate) relationships: Option<crate::relationships::Snapshot>,
	pub user: UserDto,
	pub session_id: String,
	#[serde(default)]
	pub auth_session_id_hash: Option<String>,
	pub resume_gateway_url: String,
	#[serde(default)]
	pub(crate) users: Lossy<UserDto, MAX_ENTRIES, true>,
	#[serde(default, borrow)]
	pub(crate) read_state: Option<&'a RawValue>,
	#[serde(default, borrow)]
	pub(crate) user_guild_settings: Option<&'a RawValue>,
	#[serde(default, borrow)]
	pub(crate) sessions: Option<&'a RawValue>,
	#[serde(default)]
	pub(crate) private_channels: Lossy<ChannelDto, MAX_ENTRIES>,
	#[serde(default = "empty_array", borrow)]
	pub(crate) guilds: &'a RawValue,
	#[serde(default, borrow)]
	pub(crate) guild_experiments: Option<&'a RawValue>,
	#[serde(default, borrow)]
	pub(crate) merged_members: Option<&'a RawValue>,
	#[serde(default, borrow)]
	pub(crate) presences: Option<&'a RawValue>,
	#[serde(default, borrow)]
	pub(crate) merged_presences: Option<&'a RawValue>,
}
pub(crate) fn empty_array() -> &'static RawValue {
	serde_json::from_str("[]").expect("constant JSON array")
}
pub fn decode(bytes: &[u8]) -> Result<Envelope<'_>, DecodeError> {
	if bytes.len() > MAX_GATEWAY_WIRE {
		return Err(DecodeError);
	}
	serde_json::from_slice(bytes).map_err(|_| DecodeError)
}
impl Envelope<'_> {
	/// Project permissions, onboarding and navigation in a single pass over `guilds` and
	/// `merged_members`, falling back to independent per-element decoders on malformed entries.
	pub fn project(self) -> Result<ReadyProjection, ReadyProjectError> {
		crate::ready_project::project_ready(self)
	}
	pub fn permissions(&self) -> Result<model::permissions::Snapshot, DecodeError> {
		permissions::ready_fields(
			self.guilds.get().as_bytes(),
			self.merged_members.map(|m| m.get().as_bytes()),
			self.user.id,
		)
	}
	/// Rules screening and onboarding gates; unreadable rows only leave a server ungated.
	pub fn onboarding(&self) -> Vec<model::onboarding::GuildGate> {
		crate::onboarding::ready(
			self.guilds.get().as_bytes(),
			self.merged_members.map(|m| m.get().as_bytes()),
			self.user.id,
		)
	}
	pub fn navigation(self) -> Result<(Ready, Warnings), DecodeError> {
		let mut warnings = Warnings::default();
		let mut guilds: Guilds = crate::decode_gateway(self.guilds.get().as_bytes())?;
		let portkey = self
			.guild_experiments
			.and_then(crate::boost_goal::Portkey::parse);
		for guild in guilds.items.iter_mut().take(4096) {
			guild.boost_game_servers = portkey
				.as_ref()
				.and_then(|config| config.enabled(guild.id))
				.map_or(model::Patch::Null, model::Patch::Value);
		}
		warnings.emojis = guilds.emojis;
		warnings.stickers = guilds.stickers;
		let skipped = guilds.skipped
			|| self.users.skipped
			|| self.private_channels.skipped
			|| self.relationships.as_ref().is_some_and(|r| r.1);
		let read_state = optional(self.read_state, &mut warnings.read_state);
		let user_guild_settings = optional(self.user_guild_settings, &mut warnings.notifications)
			.filter(|settings: &crate::notifications::Snapshot| {
				let entries = match settings {
					crate::notifications::Snapshot::Versioned { entries, .. }
					| crate::notifications::Snapshot::Legacy(entries) => entries,
				};
				let count = entries.len()
					+ entries
						.iter()
						.map(|entry| {
							entry
								.channel_overrides
								.as_ref()
								.map_or(0, |overrides| overrides.0.len())
						})
						.sum::<usize>();
				let valid = count <= model::account::MAX_ENTRIES;
				warnings.notifications |= !valid;
				valid
			});
		let sessions = optional(self.sessions, &mut warnings.sessions);
		let presences = checked_presences(self.presences, &mut warnings.presence);
		let merged_presences =
			checked_merged_presences(self.merged_presences, &mut warnings.presence);
		let auth_session_id_hash = self
			.auth_session_id_hash
			.filter(|hash| model::account_settings::valid_session_hash(hash));
		Ok((
			Ready {
				relationships: self.relationships,
				user: self.user,
				session_id: self.session_id,
				auth_session_id_hash,
				resume_gateway_url: self.resume_gateway_url,
				users: self.users.items,
				read_state,
				user_guild_settings,
				sessions,
				private_channels: self.private_channels.items,
				guilds: guilds.items,
				presences,
				merged_presences,
				skipped,
			},
			warnings,
		))
	}
}

/// Redacted first failing READY decode stage, for a user-copyable login report.
pub fn diagnose(bytes: &[u8]) -> String {
	if bytes.len() > MAX_GATEWAY_WIRE {
		return format!(
			"READY is {} bytes; limit is {MAX_GATEWAY_WIRE}",
			bytes.len()
		);
	}
	if let Some(cause) = crate::diagnostics::trace::<Envelope<'_>>("", bytes) {
		return cause;
	}
	let Ok(envelope) = decode(bytes) else {
		return "READY envelope could not be decoded".into();
	};
	if let Some(cause) =
		crate::diagnostics::trace::<Guilds>("guilds", envelope.guilds.get().as_bytes())
	{
		return cause;
	}
	if envelope.permissions().is_err() {
		return crate::permissions::diagnose_ready_fields(
			envelope.guilds.get().as_bytes(),
			envelope.merged_members.map(|m| m.get().as_bytes()),
			envelope.user.id,
		);
	}
	"READY decoded; a later size or consistency check failed".into()
}
/// Redacted first failing READY_SUPPLEMENTAL decode stage.
pub fn diagnose_supplemental(bytes: &[u8]) -> String {
	if bytes.len() > MAX_GATEWAY_WIRE {
		return format!(
			"READY_SUPPLEMENTAL is {} bytes; limit is {MAX_GATEWAY_WIRE}",
			bytes.len()
		);
	}
	if let Some(cause) = crate::diagnostics::trace::<Supplemental<'_>>("", bytes) {
		return cause;
	}
	let Ok(raw) = serde_json::from_slice::<Supplemental<'_>>(bytes) else {
		return "READY_SUPPLEMENTAL could not be decoded".into();
	};
	crate::diagnostics::trace::<Guilds>("guilds", raw.guilds.get().as_bytes())
		.unwrap_or_else(|| "READY_SUPPLEMENTAL decoded; a later consistency check failed".into())
}
#[derive(Deserialize)]
struct Supplemental<'a> {
	#[serde(default = "empty_array", borrow)]
	guilds: &'a RawValue,
	#[serde(default)]
	merged_members: Slots<crate::lossy::VoiceMembers<MAX_ENTRIES, true>, MAX_ENTRIES>,
	#[serde(default, borrow)]
	presences: Option<&'a RawValue>,
	#[serde(default, borrow)]
	merged_presences: Option<&'a RawValue>,
}
/// Supplemental optional metadata cannot invalidate an already accepted account snapshot.
pub fn supplemental_with_permissions(
	bytes: &[u8],
	owner: Option<model::Id>,
) -> Result<SupplementalProjection, SupplementalProjectError> {
	crate::ready_project::project_supplemental(bytes, owner)
}

/// Supplemental optional metadata cannot invalidate an already accepted account snapshot.
pub fn supplemental(bytes: &[u8]) -> Result<(crate::ReadySupplemental, Warnings), DecodeError> {
	if bytes.len() > MAX_GATEWAY_WIRE {
		return Err(DecodeError);
	}
	let raw: Supplemental<'_> = serde_json::from_slice(bytes).map_err(|_| DecodeError)?;
	let guilds: Guilds = crate::decode_gateway(raw.guilds.get().as_bytes())?;
	// `merged_members` is index-aligned with `guilds`: drop the rows of skipped guilds too.
	let mut entries = raw
		.merged_members
		.items
		.iter()
		.any(|row| row.as_ref().is_none_or(|r| r.skipped));
	let mut total_items = 0usize;
	let mut total_bytes = 0usize;
	let mut merged_members: Vec<_> = raw
		.merged_members
		.items
		.into_iter()
		.map(|row| {
			let mut items = row.map(|row| row.items).unwrap_or_default();
			let mut keep = 0usize;
			for member in &items {
				let next_items = total_items + 1;
				let next_bytes = total_bytes.saturating_add(member.estimated_bytes());
				if next_items > MAX_ENTRIES || next_bytes > crate::lossy::MAX_AUX_BYTES {
					entries = true;
					break;
				}
				total_items = next_items;
				total_bytes = next_bytes;
				keep += 1;
			}
			if keep < items.len() {
				items.truncate(keep);
				items.shrink_to_fit();
			}
			items
		})
		.collect();
	for &index in guilds.dropped.iter().rev() {
		if index < merged_members.len() {
			merged_members.remove(index);
		}
	}
	entries |= guilds.skipped;
	let mut warnings = Warnings {
		emojis: guilds.emojis,
		stickers: guilds.stickers,
		entries,
		..Warnings::default()
	};
	let presences = checked_presences(raw.presences, &mut warnings.presence);
	let merged_presences = checked_merged_presences(raw.merged_presences, &mut warnings.presence);
	Ok((
		crate::ReadySupplemental {
			guilds: guilds.items,
			merged_members,
			presences,
			merged_presences,
		},
		warnings,
	))
}

pub(crate) fn checked_merged_presences(
	raw: Option<&RawValue>,
	warning: &mut bool,
) -> Option<presence::MergedPresences> {
	#[derive(Deserialize)]
	struct Merged<'a> {
		#[serde(default, borrow)]
		friends: Option<&'a RawValue>,
	}
	optional::<Merged<'_>>(raw, warning).map(|merged| presence::MergedPresences {
		friends: checked_presences(merged.friends, warning),
	})
}

pub(crate) fn optional<'a, T: Deserialize<'a>>(
	raw: Option<&'a RawValue>,
	warning: &mut bool,
) -> Option<T> {
	raw.and_then(|raw| match serde_json::from_str(raw.get()) {
		Ok(value) => Some(value),
		Err(_) => {
			*warning = true;
			None
		}
	})
}

pub(crate) fn checked_presences(
	raw: Option<&RawValue>,
	warning: &mut bool,
) -> Option<Box<RawValue>> {
	raw.and_then(|raw| {
		let Ok(friends) = serde_json::from_str::<presence::Friends<'_>>(raw.get()) else {
			*warning = true;
			return None;
		};
		let mut valid_raws = Vec::with_capacity(friends.0.len());
		let mut dropped = false;
		for friend in friends.0 {
			if presence::decode(friend.get().as_bytes()).is_ok() {
				valid_raws.push(friend);
			} else {
				dropped = true;
			}
		}
		if !dropped {
			return Some(raw.to_owned());
		}
		*warning = true;
		if valid_raws.is_empty() {
			return None;
		}
		let mut buf = String::from("[");
		for (index, item) in valid_raws.into_iter().enumerate() {
			if index > 0 {
				buf.push(',');
			}
			buf.push_str(item.get());
		}
		buf.push(']');
		RawValue::from_string(buf).ok()
	})
}

pub(crate) fn checked_emojis(
	raw: Option<&RawValue>,
	warning: &mut bool,
) -> Option<crate::reactions::CustomEmojiList> {
	let raw = raw?;
	if let Ok(list) = serde_json::from_str::<crate::reactions::CustomEmojiList>(raw.get()) {
		return Some(list);
	}
	*warning = true;
	let rows = serde_json::from_str::<
		crate::permissions::List<&RawValue, { model::MAX_GUILD_EMOJIS * 2 }>,
	>(raw.get())
	.ok()?;
	let mut items = Vec::new();
	let mut bytes = 0usize;
	let mut ids = std::collections::BTreeSet::new();
	for item_raw in rows.0 {
		if items.len() >= model::MAX_GUILD_EMOJIS {
			break;
		}
		let Ok(emoji) = serde_json::from_str::<model::CustomEmoji>(item_raw.get()) else {
			continue;
		};
		if !emoji.valid() || !ids.insert(emoji.id) {
			continue;
		}
		let next_bytes = bytes + emoji.heap_bytes();
		if next_bytes + (items.len() + 1) * size_of::<model::CustomEmoji>()
			> model::MAX_GUILD_EMOJI_BYTES
		{
			break;
		}
		bytes = next_bytes;
		items.push(emoji);
	}
	items.shrink_to_fit();
	(!items.is_empty()).then_some(crate::reactions::CustomEmojiList(items))
}

// Only READY tolerates unavailable optional catalogs. Ordinary guild responses remain strict.
#[derive(Deserialize)]
pub(crate) struct Guild<'a> {
	#[serde(default, deserialize_with = "crate::server_access::incident_patch")]
	pub(crate) incidents_data: model::Patch<model::server_access::Incident>,
	#[serde(default, deserialize_with = "crate::sidebar_field")]
	pub(crate) banner: model::Patch<String>,
	#[serde(default, deserialize_with = "crate::sidebar_field")]
	pub(crate) premium_subscription_count: model::Patch<u32>,
	#[serde(default, deserialize_with = "crate::sidebar_field")]
	pub(crate) premium_tier: model::Patch<u8>,
	#[serde(default, deserialize_with = "crate::sidebar_field")]
	pub(crate) premium_progress_bar_enabled: model::Patch<bool>,
	#[serde(
		default,
		rename = "features",
		deserialize_with = "crate::boost_goal::features_mask"
	)]
	pub(crate) features_mask: model::Patch<u32>,
	#[serde(default)]
	pub(crate) default_message_notifications: model::Patch<u8>,
	#[serde(default, borrow)]
	pub(crate) stickers: Option<&'a RawValue>,
	pub(crate) id: model::Id,
	#[serde(default, borrow)]
	pub(crate) emojis: Option<&'a RawValue>,
	#[serde(default)]
	pub(crate) properties: Option<crate::GuildProperties>,
	#[serde(default)]
	pub(crate) icon: model::Patch<String>,
	#[serde(default)]
	pub(crate) name: model::Patch<String>,
	#[serde(default)]
	pub(crate) channels: Lossy<ChannelDto, MAX_ENTRIES>,
	#[serde(default)]
	pub(crate) threads: Lossy<ChannelDto, MAX_ENTRIES>,
	#[serde(default)]
	pub(crate) roles: Lossy<crate::RoleDto, MAX_ENTRIES>,
	#[serde(default)]
	pub(crate) voice_states: Lossy<crate::VoiceStateDto, MAX_ENTRIES, true>,
	#[serde(default)]
	pub(crate) members: crate::lossy::VoiceMembers<MAX_ENTRIES, true>,
	#[serde(default)]
	pub(crate) guild_scheduled_events:
		Lossy<crate::GuildScheduledEventSummaryDto, { model::community::MAX_EVENTS }>,
}
#[derive(Default)]
pub(crate) struct Guilds {
	pub(crate) items: Vec<crate::GuildDto>,
	pub(crate) emojis: bool,
	pub(crate) stickers: bool,
	/// Anything inside a guild, or a whole guild, was dropped.
	pub(crate) skipped: bool,
	/// Array positions of guilds that could not be decoded at all.
	pub(crate) dropped: Vec<usize>,
}
impl<'de> Deserialize<'de> for Guilds {
	fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		struct GuildVisitor;
		impl<'de> Visitor<'de> for GuildVisitor {
			type Value = Guilds;
			fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
				f.write_str("bounded READY guilds")
			}
			fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Guilds, A::Error> {
				let mut out = Guilds::default();
				let mut unavailable = false;
				let mut stickers_unavailable = false;
				let mut entries = 0usize;
				let mut role_entries = 0usize;
				let mut aux_items = 0usize;
				let mut aux_bytes = 0usize;
				let mut index = 0;
				while let Some(raw) = seq.next_element::<&'de RawValue>()? {
					index += 1;
					let Ok(mut guild) = serde_json::from_str::<Guild<'de>>(raw.get()) else {
						out.skipped = true;
						out.dropped.push(index - 1);
						continue;
					};
					out.skipped |= guild.channels.skipped
						|| guild.threads.skipped
						|| guild.roles.skipped
						|| guild.voice_states.skipped
						|| guild.members.skipped;
					entries += 1 + guild.channels.items.len() + guild.threads.items.len();
					role_entries = role_entries.saturating_add(guild.roles.items.len());
					if entries > model::account::MAX_ENTRIES
						|| role_entries > model::account::MAX_ENTRIES
					{
						return Err(serde::de::Error::custom(
							"Account navigation capacity exceeded",
						));
					}
					let mut keep_vs = 0usize;
					for vs in &guild.voice_states.items {
						let cost = size_of::<crate::VoiceStateDto>()
							+ vs.session_id.as_ref().map_or(0, String::capacity)
							+ vs.member
								.as_ref()
								.map_or(0, crate::VoiceMemberDto::estimated_bytes);
						if aux_items + 1 > MAX_ENTRIES
							|| aux_bytes.saturating_add(cost) > crate::lossy::MAX_AUX_BYTES
						{
							out.skipped = true;
							break;
						}
						aux_items += 1;
						aux_bytes = aux_bytes.saturating_add(cost);
						keep_vs += 1;
					}
					if keep_vs < guild.voice_states.items.len() {
						guild.voice_states.items.truncate(keep_vs);
						guild.voice_states.items.shrink_to_fit();
					}
					let mut keep_members = 0usize;
					for member in &guild.members.items {
						let cost = member.estimated_bytes();
						if aux_items + 1 > MAX_ENTRIES
							|| aux_bytes.saturating_add(cost) > crate::lossy::MAX_AUX_BYTES
						{
							out.skipped = true;
							break;
						}
						aux_items += 1;
						aux_bytes = aux_bytes.saturating_add(cost);
						keep_members += 1;
					}
					if keep_members < guild.members.items.len() {
						guild.members.items.truncate(keep_members);
						guild.members.items.shrink_to_fit();
					}
					out.items.push(crate::GuildDto {
						incidents_data: guild.incidents_data,
						banner: guild.banner,
						premium_subscription_count: guild.premium_subscription_count,
						premium_tier: guild.premium_tier,
						premium_progress_bar_enabled: guild.premium_progress_bar_enabled,
						features_mask: guild.features_mask,
						boost_game_servers: model::Patch::Absent,
						default_message_notifications: guild.default_message_notifications,
						id: guild.id,
						emojis: checked_emojis(guild.emojis, &mut unavailable),
						properties: guild.properties,
						icon: guild.icon,
						name: guild.name,
						channels: guild.channels.items,
						stickers: optional::<crate::stickers::Catalog>(
							guild.stickers,
							&mut stickers_unavailable,
						)
						.and_then(|catalog| {
							match crate::stickers::guild_catalog(catalog.0, guild.id) {
								Ok(stickers) => Some(model::StickerList(stickers)),
								Err(_) => {
									stickers_unavailable = true;
									None
								}
							}
						}),
						threads: guild.threads.items,
						roles: guild.roles.items,
						voice_states: guild.voice_states.items,
						members: guild.members.items,
						guild_scheduled_events: guild.guild_scheduled_events.items,
					});
				}
				out.emojis = unavailable;
				out.stickers = stickers_unavailable;
				Ok(out)
			}
		}
		d.deserialize_seq(GuildVisitor)
	}
}

/// PASSIVE_UPDATE_V2 has independent voice, permission and read-state projections.
#[derive(Deserialize)]
pub struct PassiveEnvelope<'a> {
	#[serde(default)]
	guild_id: Option<model::Id>,
	#[serde(
		default,
		deserialize_with = "crate::lossy::bounded_vec::<_, _, { MAX_ENTRIES + 1 }>"
	)]
	updated_voice_states: Vec<crate::VoiceStateDto>,
	#[serde(
		default,
		deserialize_with = "crate::lossy::bounded_vec::<_, _, { MAX_ENTRIES + 1 }>"
	)]
	removed_voice_states: Vec<model::Id>,
	#[serde(default, deserialize_with = "read_state::account_entries")]
	updated_channels: Vec<read_state::LatestChannel>,
	#[serde(default = "empty_array", borrow)]
	updated_members: &'a RawValue,
}
pub fn passive(bytes: &[u8]) -> Result<PassiveEnvelope<'_>, DecodeError> {
	if bytes.len() > MAX_WIRE {
		return Err(DecodeError);
	}
	serde_json::from_slice(bytes).map_err(|_| DecodeError)
}
impl PassiveEnvelope<'_> {
	/// Only supplied, bounded identities; no member directory lookup.
	pub fn member_identities(&self) -> Vec<model::MemberIdentity> {
		let Some(guild) = self.guild_id else {
			return vec![];
		};
		let Ok(rows) = serde_json::from_str::<presence::Friends<'_>>(self.updated_members.get())
		else {
			return vec![];
		};
		rows.0
			.into_iter()
			.take(128)
			.filter_map(|raw| {
				#[derive(Deserialize)]
				struct Identity {
					user: crate::UserIdentity,
				}
				let user: Identity = crate::decode(raw.get().as_bytes()).ok()?;
				crate::member_identity::embedded(raw.get().as_bytes(), guild, user.user.id).ok()
			})
			.collect()
	}
	pub fn permissions(
		&self,
		user: model::Id,
	) -> Result<Option<permissions::MemberUpdate>, DecodeError> {
		permissions::passive_fields(self.guild_id, self.updated_members.get().as_bytes(), user)
	}
	pub fn take_updated_channels(&mut self) -> Vec<read_state::LatestChannel> {
		std::mem::take(&mut self.updated_channels)
	}
	pub fn voice(self) -> Result<crate::PassiveVoiceUpdate, DecodeError> {
		#[derive(Deserialize)]
		struct Members(
			#[serde(
				deserialize_with = "crate::lossy::strict_voice_members::<_, { MAX_ENTRIES + 1 }>"
			)]
			Vec<crate::VoiceMemberDto>,
		);
		let updated_members = crate::decode::<Members>(self.updated_members.get().as_bytes())?.0;
		Ok(crate::PassiveVoiceUpdate {
			guild_id: self.guild_id,
			updated_voice_states: self.updated_voice_states,
			removed_voice_states: self.removed_voice_states,
			updated_members,
			updated_channels: self.updated_channels,
		})
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use model::Id;
	use serde_json::json;

	fn fixture() -> serde_json::Value {
		json!({"user":{"id":"9","username":"Synthetic"},"session_id":"synthetic","resume_gateway_url":"wss://gateway.discord.gg/","guilds":[{"id":"1","owner_id":"9","name":"Synthetic","roles":[],"channels":[{"id":"2","type":0,"name":"general","permission_overwrites":[]}]}]})
	}

	#[test]
	fn optional_incident_state_survives_ready_projection_without_breaking_login() {
		let mut payload = fixture();
		payload["guilds"][0]["incidents_data"] =
			json!({"invites_disabled_until":"2027-01-01T00:00:00Z","dms_disabled_until":null});
		let bytes = serde_json::to_vec(&payload).unwrap();
		let (ready, warnings) = decode(&bytes).unwrap().navigation().unwrap();
		assert!(!warnings.entries);
		assert!(
			matches!(ready.guilds[0].incident_patch(),model::Patch::Value(v) if v.invites_until.is_some())
		);
		payload["guilds"][0]["incidents_data"] = json!({"invites_disabled_until":"future-format"});
		let bytes = serde_json::to_vec(&payload).unwrap();
		let (ready, _) = decode(&bytes).unwrap().navigation().unwrap();
		assert_eq!(ready.guilds.len(), 1);
		assert!(matches!(
			ready.guilds[0].incident_patch(),
			model::Patch::Absent
		));
		payload["guilds"][0]["properties"] = json!({"incidents_data":null});
		let bytes = serde_json::to_vec(&payload).unwrap();
		let (ready, _) = decode(&bytes).unwrap().navigation().unwrap();
		assert!(matches!(
			ready.guilds[0].incident_patch(),
			model::Patch::Null
		));
	}
	#[test]
	fn guild_notification_defaults_survive_flat_nested_and_patch_payloads() {
		for (flat, nested, expected) in [
			(json!(0), None, Some(0)),
			(json!(1), None, Some(1)),
			(json!(null), None, None),
			(json!(8), None, None),
			(json!(0), Some(json!(1)), Some(1)),
			(json!(0), Some(json!(null)), None),
			(json!(0), Some(json!(8)), None),
		] {
			let mut payload = fixture();
			payload["guilds"][0]["default_message_notifications"] = flat;
			if let Some(value) = nested {
				payload["guilds"][0]["properties"] = json!({"default_message_notifications":value});
			}
			let bytes = serde_json::to_vec(&payload).unwrap();
			let (mut ready, _) = decode(&bytes).unwrap().navigation().unwrap();
			assert_eq!(ready.guilds[0].default_notification_level(), expected);
			assert_eq!(
				ready.navigation().unwrap().0[0].default_message_notifications,
				expected
			);
		}
		let guild: crate::GuildDto = crate::decode(br#"{"id":"1"}"#).unwrap();
		assert_eq!(guild.default_notification_patch(), model::Patch::Absent);
		let guild: crate::GuildDto =
			crate::decode(br#"{"id":"1","default_message_notifications":null}"#).unwrap();
		assert_eq!(guild.default_notification_patch(), model::Patch::Null);
		let guild: crate::GuildDto =
			crate::decode(br#"{"id":"1","default_message_notifications":8}"#).unwrap();
		assert_eq!(guild.default_notification_patch(), model::Patch::Null);
		let absent: crate::GuildPatchDto = crate::decode(br#"{"id":"1"}"#).unwrap();
		assert_eq!(
			absent.into_model().default_message_notifications,
			model::Patch::Absent
		);
		let changed: crate::GuildPatchDto =
			crate::decode(br#"{"id":"1","default_message_notifications":1}"#).unwrap();
		assert_eq!(
			changed.into_model().default_message_notifications,
			model::Patch::Value(1)
		);
		let cleared: crate::GuildPatchDto =
			crate::decode(br#"{"id":"1","default_message_notifications":null}"#).unwrap();
		assert_eq!(
			cleared.into_model().default_message_notifications,
			model::Patch::Null
		);
	}

	#[test]
	fn diagnosis_names_the_failing_field_without_account_values() {
		{
			let mut payload = fixture();
			payload["user"]["username"] = json!(42);
			let bytes = serde_json::to_vec(&payload).unwrap();
			assert!(decode(&bytes).is_err());
			assert_eq!(
				diagnose(&bytes),
				"user.username: invalid type: integer `…`, expected a string"
			);
			assert_eq!(
				diagnose(&serde_json::to_vec(&fixture()).unwrap()),
				"READY decoded; a later size or consistency check failed"
			);
		}
		{
			let mut payload = fixture();
			payload["guilds"][0]["roles"] = json!([{"id":"1","permissions":"invalid"}]);
			let bytes = serde_json::to_vec(&payload).unwrap();
			let permissions = decode(&bytes).unwrap().permissions().unwrap();
			assert!(
				permissions.guilds[0].roles.is_none(),
				"Unreadable roles stay unknown"
			);
			for fault in [
				json!({"id":"1","channels":[{"id":"2","type":0},{"id":"2","type":0}]}),
				json!({"id":"1","channels":[{"id":"2","guild_id":"3","type":0}]}),
				json!({"id":"1","voice_states":[{"user_id":false}]}),
			] {
				let mut payload = fixture();
				payload["guilds"] = json!([fault]);
				let bytes = serde_json::to_vec(&payload).unwrap();
				let (mut ready, _) = decode(&bytes).unwrap().navigation().unwrap();
				let (guilds, channels) = ready.navigation().unwrap();
				assert!(ready.skipped && guilds.len() == 1 && channels.len() <= 1);
			}
			let mut payload = fixture();
			payload["user"]["username"] = json!(null);
			let bytes = serde_json::to_vec(&payload).unwrap();
			assert!(decode(&bytes).is_err(), "Our own identity stays required");
			assert!(diagnose(&bytes).starts_with("user.username: invalid type: null"));
			for count in [model::account::MAX_ENTRIES - 1, model::account::MAX_ENTRIES] {
				let mut ready: Ready =
					crate::decode(&serde_json::to_vec(&fixture()).unwrap()).unwrap();
				ready.guilds[0].channels = (0..count)
					.map(|index| ChannelDto {
						id: Id(index as u64 + 100),
						guild_id: Some(Id(1)),
						name: None,
						kind: 0,
						icon: None,
						flags: 1 << 17,
						last_message_id: None,
						parent_id: None,
						position: 0,
						recipients: Vec::new(),
						permission_overwrites: None,
						message_count: None,
						is_message_request: false,
						is_spam: false,
						available_tags: None,
						applied_tags: None,
						default_reaction_emoji: None,
						default_forum_layout: None,
						default_sort_order: None,
						default_tag_setting: None,
						topic: None,
						rate_limit_per_user: 0,
						user_limit: 0,
						nsfw: false,
						last_pin_timestamp: None,
					})
					.collect();
				assert_eq!(
					ready.navigation().is_ok(),
					count < model::account::MAX_ENTRIES
				);
			}
		}
	}

	#[test]
	fn malformed_entries_are_dropped_instead_of_rejecting_login() {
		{
			let mut payload = fixture();
			let channel = payload["guilds"][0]["channels"][0].clone();
			let mut nulls = channel.clone();
			for key in [
				"position",
				"flags",
				"recipients",
				"is_spam",
				"is_message_request",
			] {
				nulls[key] = json!(null);
			}
			let mut bad = channel.clone();
			bad["id"] = json!("20");
			bad["type"] = json!("text");
			payload["guilds"][0]["channels"] = json!([nulls, bad]);
			payload["guilds"][0]["name"] = json!(null);
			payload["guilds"]
				.as_array_mut()
				.unwrap()
				.push(json!({"id": false}));
			payload["private_channels"] =
				json!([{"id":"30","type":1,"recipients":[{"id":"31","username":null}]},{"id":"x"}]);
			payload["relationships"] = json!([{"id":"31","type":1,"user_ignored":null},{"type":1}]);
			let bytes = serde_json::to_vec(&payload).unwrap();
			let envelope = decode(&bytes).unwrap();
			assert!(envelope.permissions().is_ok());
			let (mut ready, _) = envelope.navigation().unwrap();
			assert!(ready.skipped);
			assert_eq!(ready.relationships.as_ref().unwrap().0.len(), 1);
			let (guilds, channels) = ready.navigation().unwrap();
			assert_eq!(guilds.len(), 1);
			assert!(channels.iter().any(|c| c.id == model::Id(30)));
			assert!(!channels.iter().any(|c| c.id == model::Id(20)));
		}
		{
			let mut payload = fixture();
			payload["read_state"] = json!({"entries":[{"id":"2","last_message_id":true}]});
			payload["user_guild_settings"] =
				json!({"entries":[{"guild_id":"1","muted":"invalid"}]});
			payload["sessions"] = json!([{"status":false}]);
			payload["presences"] = json!([{"user_id":"3","activities":false}]);
			payload["merged_presences"] = json!({"friends":false});
			payload["guilds"][0]["emojis"] = json!([{"id":"4","name":"invalid emoji name"}]);
			payload["guilds"]
				.as_array_mut()
				.unwrap()
				.push(json!({"id":"5","emojis":[]}));
			let bytes = serde_json::to_vec(&payload).unwrap();
			let envelope = decode(&bytes).unwrap();
			assert_eq!(envelope.permissions().unwrap().channels.len(), 1);
			let (mut ready, warnings) = envelope.navigation().unwrap();
			assert_eq!(
				warnings,
				Warnings {
					read_state: true,
					notifications: true,
					sessions: true,
					presence: true,
					emojis: true,
					stickers: false,
					entries: false,
				}
			);
			assert!(
				ready.read_state.is_none()
					&& ready.user_guild_settings.is_none()
					&& ready.sessions.is_none()
			);
			assert!(ready.presences.is_none());
			assert!(ready.merged_presences.unwrap().friends.is_none());
			ready.merged_presences = None;
			let (guilds, channels) = ready.navigation().unwrap();
			assert_eq!(channels.len(), 1);
			assert!(guilds[0].emojis.is_none());
			assert_eq!(guilds[1].emojis, Some(vec![]));
			assert!(
				crate::decode::<crate::GuildDto>(
					&serde_json::to_vec(&payload["guilds"][0]).unwrap()
				)
				.is_err()
			);
			let supplemental_payload =
				json!({"guilds":[payload["guilds"][0].clone()],"merged_presences":false});
			let (extra, warnings) =
				supplemental(&serde_json::to_vec(&supplemental_payload).unwrap()).unwrap();
			assert!(warnings.emojis && warnings.presence);
			assert_eq!(extra.guilds.len(), 1);
			assert!(extra.guilds[0].emojis.is_none() && extra.merged_presences.is_none());
			let (extra, warnings) =
				supplemental(br#"{"guilds":[{"id":"1","voice_states":[{"user_id":false}]}]}"#)
					.unwrap();
			assert!(warnings.entries && extra.guilds[0].voice_states.is_empty());

			// One malformed presence or guild emoji drops only that item, keeping valid siblings.
			let mut mixed = fixture();
			mixed["presences"] = json!([
				{"user_id": "3", "activities": false},
				{"user_id": "4", "status": "online", "activities": []}
			]);
			mixed["guilds"][0]["emojis"] = json!([
				{"id": "4", "name": "invalid emoji name"},
				{"id": "5", "name": "valid_emoji", "animated": null, "available": true, "roles": []}
			]);
			let bytes = serde_json::to_vec(&mixed).unwrap();
			let (mut ready, warnings) = decode(&bytes).unwrap().navigation().unwrap();
			assert!(warnings.presence && warnings.emojis);
			let presences_raw = ready
				.presences
				.as_ref()
				.expect("valid friend presence kept");
			let friends: presence::Friends<'_> = serde_json::from_str(presences_raw.get()).unwrap();
			assert_eq!(friends.0.len(), 1);
			let (guilds, _) = ready.navigation().unwrap();
			let emojis = guilds[0].emojis.as_ref().expect("valid guild emoji kept");
			assert_eq!(emojis.len(), 1);
			assert_eq!(emojis[0].id, Id(5));
		}
		{
			for stickers in [
				json!(true),
				json!([{"id":"4","name":null,"format_type":1}]),
				json!([{"id":"4","name":"Wave","format_type":1,"guild_id":"8"}]),
				json!([{"id":"4","name":"Wave","format_type":1,"pack_id":"8"}]),
			] {
				let mut payload = fixture();
				payload["guilds"][0]["stickers"] = stickers;
				let bytes = serde_json::to_vec(&payload).unwrap();
				let (mut ready, warnings) = decode(&bytes).unwrap().navigation().unwrap();
				assert!(warnings.stickers);
				assert!(!warnings.emojis);
				let (guilds, channels) = ready.navigation().unwrap();
				assert_eq!(channels.len(), 1);
				assert!(guilds[0].stickers.is_none());
			}
			let mut payload = fixture();
			payload["guilds"][0]["stickers"] = json!([{"id":"4","name":"Wave","format_type":1}]);
			let bytes = serde_json::to_vec(&payload).unwrap();
			let (mut ready, warnings) = decode(&bytes).unwrap().navigation().unwrap();
			assert!(!warnings.stickers);
			assert_eq!(
				ready.navigation().unwrap().0[0].stickers.as_ref().unwrap()[0].guild_id,
				Some(Id(1))
			);
		}
	}

	#[test]
	fn large_accounts_cross_old_navigation_permission_and_read_limits() {
		{
			for guild_count in [70, 96, 200] {
				let mut payload = fixture();
				payload["guilds"] = json!((1..=guild_count).map(|guild| json!({
					"id":guild.to_string(),"name":"Synthetic", "owner_id":"9",
					"roles":[{"id":guild.to_string(),"permissions":"1024"}],
					"channels":(1..=100).map(|channel| json!({"id":(guild*1000+channel).to_string(),"type":0,"name":"general","permission_overwrites":[]})).collect::<Vec<_>>()
				})).collect::<Vec<_>>());
				payload["read_state"] = json!({"entries":(1..=4001).map(|id| json!({"id":id.to_string(),"last_message_id":"7"})).collect::<Vec<_>>()});
				payload["user_guild_settings"] = json!({"entries":[{"guild_id":"1","muted":false,"channel_overrides":(1..=4001).map(|id| json!({"channel_id":id.to_string(),"muted":false})).collect::<Vec<_>>()}]});
				payload["sessions"] = json!([{"status":"online"}]);
				payload["presences"] = json!([{"user_id":"3","status":"online"}]);
				let bytes = serde_json::to_vec(&payload).unwrap();
				let envelope = decode(&bytes).unwrap();
				let permissions = envelope.permissions().unwrap();
				assert_eq!(permissions.channels.len(), guild_count * 100);
				let (mut ready, warnings) = envelope.navigation().unwrap();
				assert_eq!(warnings, Warnings::default());
				assert_eq!(ready.read_state.as_ref().unwrap().entries.len(), 4001);
				assert_eq!(ready.sessions.as_ref().unwrap().dnd(), Some(false));
				let (guilds, channels) = ready.navigation().unwrap();
				assert_eq!(guilds.len(), guild_count);
				assert_eq!(channels.len(), guild_count * 100);
			}
		}
		{
			let bytes = br#"{"user":{"id":"9","username":"Synthetic"},"session_id":"synthetic","resume_gateway_url":"wss://gateway.discord.gg/","guilds":[{"id":"1","owner_id":"9","name":"Synthetic","roles":[],"channels":[{"id":"2","type":0,"name":"general","permission_overwrites":[]}]}]}"#;
			let envelope = decode(bytes).unwrap();
			assert_eq!(
				envelope.permissions().unwrap(),
				permissions::ready(bytes, Id(9)).unwrap()
			);
			let mut expected: Ready = crate::decode(bytes).unwrap();
			assert!(
				envelope.navigation().unwrap().0.navigation().unwrap()
					== expected.navigation().unwrap()
			);
			let bytes = br#"{"guild_id":"1","updated_members":[{"user":{"id":"9","username":"Synthetic"},"roles":[]}],"updated_channels":[{"id":"2","last_message_id":"3"}]}"#;
			let envelope = passive(bytes).unwrap();
			assert_eq!(
				envelope.permissions(Id(9)).unwrap(),
				permissions::passive(bytes, Id(9)).unwrap()
			);
			let voice = envelope.voice().unwrap();
			assert_eq!(voice.updated_members.len(), 1);
			assert_eq!(voice.updated_channels[0].id, Id(2));
		}
	}

	#[test]
	fn empty_voice_member_objects_do_not_amplify_supplemental_or_passive_memory() {
		assert!(size_of::<crate::VoiceMemberDto>() <= 96);
		let empty_list = format!("[{}]", vec!["{}"; 4096].join(","));
		let supplemental_bytes = format!(
			r#"{{"guilds":[{{"id":"1"}},{{"id":"2"}}],"merged_members":[{empty_list},{empty_list}]}}"#
		);
		let (extra, warnings) = supplemental(supplemental_bytes.as_bytes()).unwrap();
		assert!(!warnings.entries);
		assert_eq!(extra.merged_members.len(), 2);
		assert!(
			extra
				.merged_members
				.iter()
				.all(|members| members.is_empty() && members.capacity() == 0)
		);

		let passive_bytes = format!(
			r#"{{"guild_id":"1","updated_members":[{},{{"user":{{"id":"9","username":"Synthetic"}}}}]}}"#,
			vec!["{}"; 2048].join(",")
		);
		let envelope = passive(passive_bytes.as_bytes()).unwrap();
		let voice = envelope.voice().unwrap();
		assert_eq!(voice.updated_members.len(), 1);
		assert!(voice.updated_members.capacity() <= 1);
		assert_eq!(
			voice.updated_members[0].user.as_ref().map(|u| u.id),
			Some(Id(9))
		);
	}
}
