//! Single-pass READY and READY_SUPPLEMENTAL projections.
//!
//! Splits each guild, channel, role, member and feature list once into navigation,
//! permission and onboarding views, falling back to the independent per-projection
//! deserializers on any malformed element so fault isolation stays identical.
use crate::{
	ChannelDto, DecodeError, GuildDto, GuildProperties, MAX_GATEWAY_WIRE, Overwrite, Ready,
	ReadySupplemental, RoleDto, Timestamp, UserDto, VoiceMemberDto, VoiceStateDto, boost_goal,
	channels::lossy_timestamp,
	forum,
	lossy::{self, Lossy, MAX_AUX_BYTES, null_default},
	onboarding, permissions,
	ready::{
		Envelope, Guild, Guilds, checked_emojis, checked_merged_presences, checked_presences,
		optional,
	},
	server_access, sidebar_field, stickers,
};
use model::{
	Id, Patch,
	account::{MAX_ENTRIES, Warnings},
	onboarding as om, permissions as pm,
};
use serde::{
	Deserialize, Deserializer,
	de::{DeserializeSeed, SeqAccess, Visitor},
};
use serde_json::value::RawValue;

pub struct ReadyProjection {
	pub ready: Ready,
	pub permissions: pm::Snapshot,
	pub onboarding: Vec<om::GuildGate>,
	pub warnings: Warnings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadyProjectError {
	Permissions,
	Navigation,
}

pub struct SupplementalProjection {
	pub supplemental: ReadySupplemental,
	pub permission_updates: Vec<permissions::MemberUpdate>,
	pub warnings: Warnings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SupplementalProjectError {
	Supplemental,
	Permissions,
}

struct CombinedFeatures {
	mask: Patch<u32>,
	onboarding: Option<om::Features>,
}
impl Default for CombinedFeatures {
	fn default() -> Self {
		Self {
			mask: Patch::Absent,
			onboarding: None,
		}
	}
}
impl<'de> Deserialize<'de> for CombinedFeatures {
	fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		let raw = <&'de RawValue>::deserialize(d)?;
		if raw.get().len() <= 16 * 1024
			&& let Ok(features) = serde_json::from_str::<Vec<&str>>(raw.get())
			&& features.len() <= 256
			&& features.iter().all(|s| !s.is_empty() && s.len() <= 128)
		{
			let mut onb = om::Features::default();
			for name in &features {
				match *name {
					"MEMBER_VERIFICATION_GATE_ENABLED" => onb.verification = true,
					"GUILD_ONBOARDING" => onb.onboarding = true,
					_ => {}
				}
			}
			let mask = Patch::Value(model::guild_features_mask(features));
			return Ok(Self {
				mask,
				onboarding: Some(onb),
			});
		}
		Ok(Self {
			mask: Patch::Null,
			onboarding: onboarding::features_from_raw(raw),
		})
	}
}

struct BitsText {
	bits: u128,
	text: String,
}
impl<'de> Deserialize<'de> for BitsText {
	fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		struct BitsTextVisitor;
		impl Visitor<'_> for BitsTextVisitor {
			type Value = BitsText;
			fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
				f.write_str("a permission bit string")
			}
			fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<BitsText, E> {
				if value.is_empty()
					|| value.len() > 39
					|| !value.bytes().all(|b| b.is_ascii_digit())
				{
					return Err(E::custom("Invalid permission bits"));
				}
				let bits = value
					.parse()
					.map_err(|_| E::custom("Permission bits overflow"))?;
				Ok(BitsText {
					bits,
					text: value.to_owned(),
				})
			}
			fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<BitsText, E> {
				Ok(BitsText {
					bits: value.into(),
					text: value.to_string(),
				})
			}
		}
		d.deserialize_any(BitsTextVisitor)
	}
}

#[derive(Deserialize)]
struct CombinedOverwrite {
	id: Id,
	#[serde(rename = "type")]
	kind: u8,
	allow: BitsText,
	deny: BitsText,
}

struct CombinedOverwrites {
	nav: Option<Vec<Overwrite>>,
	perm: Patch<permissions::Overwrites>,
}
impl Default for CombinedOverwrites {
	fn default() -> Self {
		Self {
			nav: None,
			perm: Patch::Absent,
		}
	}
}
impl<'de> Deserialize<'de> for CombinedOverwrites {
	fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		struct OverwriteVisitor;
		impl<'de> Visitor<'de> for OverwriteVisitor {
			type Value = CombinedOverwrites;
			fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
				f.write_str("bounded channel permission overwrites")
			}
			fn visit_unit<E>(self) -> Result<Self::Value, E> {
				Ok(CombinedOverwrites {
					nav: None,
					perm: Patch::Null,
				})
			}
			fn visit_none<E>(self) -> Result<Self::Value, E> {
				Ok(CombinedOverwrites {
					nav: None,
					perm: Patch::Null,
				})
			}
			fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
				d.deserialize_seq(self)
			}
			fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
				// Direct single-pass stream for valid lists <= 1000 entries. Any malformed
				// entry or >1000 list errors here so `CombinedChannels` falls back to its
				// independent per-projection decoders on this channel's `&RawValue`.
				const PERM_LIMIT: usize = 1000;
				let mut nav_items = Vec::new();
				let mut perm_items = Vec::new();
				while let Some(ow) = seq.next_element::<CombinedOverwrite>()? {
					if perm_items.len() == PERM_LIMIT {
						return Err(serde::de::Error::custom(
							"Overwrite fast-path capacity exceeded",
						));
					}
					nav_items.push(Overwrite {
						id: ow.id,
						allow: ow.allow.text,
						deny: ow.deny.text,
					});
					perm_items.push(permissions::Overwrite {
						id: ow.id,
						kind: ow.kind,
						allow: permissions::Bits(ow.allow.bits),
						deny: permissions::Bits(ow.deny.bits),
					});
				}
				perm_items.shrink_to_fit();
				Ok(CombinedOverwrites {
					nav: Some(nav_items),
					perm: Patch::Value(Lossy {
						items: perm_items,
						skipped: false,
					}),
				})
			}
		}
		d.deserialize_option(OverwriteVisitor)
	}
}

#[derive(Deserialize)]
struct CombinedChannel {
	#[serde(default)]
	icon: Option<String>,
	#[serde(default, deserialize_with = "null_default")]
	flags: u64,
	#[serde(default)]
	last_message_id: Option<Id>,
	id: Id,
	#[serde(default)]
	guild_id: Option<Id>,
	#[serde(default)]
	parent_id: Option<Id>,
	#[serde(default, deserialize_with = "null_default")]
	position: i32,
	#[serde(default)]
	name: Option<String>,
	#[serde(default)]
	topic: Option<String>,
	#[serde(default, deserialize_with = "null_default")]
	rate_limit_per_user: u32,
	#[serde(default, deserialize_with = "null_default")]
	user_limit: u32,
	#[serde(default, deserialize_with = "null_default")]
	nsfw: bool,
	#[serde(default, deserialize_with = "lossy_timestamp")]
	last_pin_timestamp: Option<i128>,
	#[serde(rename = "type")]
	kind: u8,
	#[serde(default, deserialize_with = "lossy::recipients")]
	recipients: Vec<UserDto>,
	#[serde(default)]
	permission_overwrites: CombinedOverwrites,
	#[serde(default)]
	message_count: Option<u32>,
	#[serde(default, deserialize_with = "null_default")]
	is_message_request: bool,
	#[serde(default, deserialize_with = "null_default")]
	is_spam: bool,
	#[serde(default)]
	available_tags: Option<forum::TagList>,
	#[serde(default)]
	applied_tags: Option<forum::AppliedTags>,
	#[serde(default)]
	default_reaction_emoji: Option<forum::DefaultReaction>,
	#[serde(default)]
	default_forum_layout: Option<u8>,
	#[serde(default)]
	default_sort_order: Option<u8>,
	#[serde(default)]
	default_tag_setting: Option<String>,
}

#[derive(Default)]
struct CombinedChannels {
	nav: Lossy<ChannelDto, MAX_ENTRIES>,
	perm: Lossy<permissions::Channel, { permissions::MAX_ITEMS }>,
}
impl<'de> Deserialize<'de> for CombinedChannels {
	fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		struct ChannelsVisitor;
		impl<'de> Visitor<'de> for ChannelsVisitor {
			type Value = CombinedChannels;
			fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
				f.write_str("bounded combined guild channels")
			}
			fn visit_unit<E>(self) -> Result<Self::Value, E> {
				Ok(CombinedChannels::default())
			}
			fn visit_none<E>(self) -> Result<Self::Value, E> {
				Ok(CombinedChannels::default())
			}
			fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
				d.deserialize_seq(self)
			}
			fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
				let mut out = CombinedChannels::default();
				let mut seen = 0usize;
				while let Some(raw) = seq.next_element::<&'de RawValue>()? {
					if seen == MAX_ENTRIES {
						return Err(serde::de::Error::custom("List capacity exceeded"));
					}
					seen += 1;
					if let Ok(ch) = serde_json::from_str::<CombinedChannel>(raw.get()) {
						out.perm.items.push(permissions::Channel {
							id: ch.id,
							guild_id: ch.guild_id,
							flags: ch.flags,
							kind: Some(ch.kind),
							permission_overwrites: ch.permission_overwrites.perm,
						});
						out.nav.items.push(ChannelDto {
							icon: ch.icon,
							flags: ch.flags,
							last_message_id: ch.last_message_id,
							id: ch.id,
							guild_id: ch.guild_id,
							parent_id: ch.parent_id,
							position: ch.position,
							name: ch.name,
							topic: ch.topic,
							rate_limit_per_user: ch.rate_limit_per_user,
							user_limit: ch.user_limit,
							nsfw: ch.nsfw,
							last_pin_timestamp: ch.last_pin_timestamp,
							kind: ch.kind,
							recipients: ch.recipients,
							permission_overwrites: ch.permission_overwrites.nav,
							message_count: ch.message_count,
							is_message_request: ch.is_message_request,
							is_spam: ch.is_spam,
							available_tags: ch.available_tags,
							applied_tags: ch.applied_tags,
							default_reaction_emoji: ch.default_reaction_emoji,
							default_forum_layout: ch.default_forum_layout,
							default_sort_order: ch.default_sort_order,
							default_tag_setting: ch.default_tag_setting,
						});
						continue;
					}
					match serde_json::from_str::<ChannelDto>(raw.get()) {
						Ok(ch) => out.nav.items.push(ch),
						Err(_) => out.nav.skipped = true,
					}
					match serde_json::from_str::<permissions::Channel>(raw.get()) {
						Ok(ch) => out.perm.items.push(ch),
						Err(_) => out.perm.skipped = true,
					}
				}
				out.nav.items.shrink_to_fit();
				out.perm.items.shrink_to_fit();
				Ok(out)
			}
		}
		d.deserialize_option(ChannelsVisitor)
	}
}

#[derive(Default)]
struct CombinedRoles {
	nav: Lossy<RoleDto, MAX_ENTRIES>,
	perm: Option<Lossy<permissions::Role, 512, true>>,
}
impl<'de> Deserialize<'de> for CombinedRoles {
	fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		struct RolesVisitor;
		impl<'de> Visitor<'de> for RolesVisitor {
			type Value = CombinedRoles;
			fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
				f.write_str("bounded combined guild roles")
			}
			fn visit_unit<E>(self) -> Result<Self::Value, E> {
				Ok(CombinedRoles::default())
			}
			fn visit_none<E>(self) -> Result<Self::Value, E> {
				Ok(CombinedRoles::default())
			}
			fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
				d.deserialize_seq(self)
			}
			fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
				let mut nav = Lossy::default();
				let mut perm = Lossy::default();
				let mut seen = 0usize;
				while let Some(raw) = seq.next_element::<&'de RawValue>()? {
					if seen == MAX_ENTRIES {
						return Err(serde::de::Error::custom("List capacity exceeded"));
					}
					let perm_room = seen < 512;
					seen += 1;
					if perm_room {
						if let Ok(role) = serde_json::from_str::<permissions::Role>(raw.get()) {
							nav.items.push(RoleDto {
								id: role.id,
								permissions: role.permissions.0.to_string(),
							});
							perm.items.push(role);
							continue;
						}
						perm.skipped = true;
					} else {
						perm.skipped = true;
					}
					match serde_json::from_str::<RoleDto>(raw.get()) {
						Ok(role) => nav.items.push(role),
						Err(_) => nav.skipped = true,
					}
				}
				nav.items.shrink_to_fit();
				perm.items.shrink_to_fit();
				Ok(CombinedRoles {
					nav,
					perm: Some(perm),
				})
			}
		}
		d.deserialize_option(RolesVisitor)
	}
}

#[derive(Deserialize)]
struct CombinedGuildMember {
	#[serde(default)]
	user: Option<Box<UserDto>>,
	#[serde(default)]
	user_id: Option<Id>,
	#[serde(default)]
	nick: Option<String>,
	#[serde(default)]
	roles: Patch<permissions::List<Id, 512>>,
	#[serde(default)]
	communication_disabled_until: Patch<Timestamp>,
	#[serde(default, deserialize_with = "null_default")]
	pending: bool,
	#[serde(default, deserialize_with = "null_default")]
	flags: u64,
}

#[derive(Default)]
struct CombinedGuildMembers {
	voice: lossy::VoiceMembers<MAX_ENTRIES, true>,
	perm: Lossy<permissions::Member, { permissions::MAX_MEMBERS }, true>,
	onb: Lossy<onboarding::Member, { permissions::MAX_MEMBERS }, true>,
}

struct CombinedGuildMembersSeed {
	owner: Option<Id>,
	collect_onb: bool,
}
impl<'de> DeserializeSeed<'de> for CombinedGuildMembersSeed {
	type Value = CombinedGuildMembers;
	fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
		struct MembersVisitor {
			owner: Option<Id>,
			collect_onb: bool,
		}
		impl<'de> Visitor<'de> for MembersVisitor {
			type Value = CombinedGuildMembers;
			fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
				f.write_str("bounded combined guild members")
			}
			fn visit_unit<E>(self) -> Result<Self::Value, E> {
				Ok(CombinedGuildMembers::default())
			}
			fn visit_none<E>(self) -> Result<Self::Value, E> {
				Ok(CombinedGuildMembers::default())
			}
			fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
				d.deserialize_seq(self)
			}
			fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
				let mut out = CombinedGuildMembers::default();
				let mut seen = 0usize;
				let mut bytes = 0usize;
				while let Some(raw) = seq.next_element::<&'de RawValue>()? {
					if seen == MAX_ENTRIES {
						out.voice.skipped = true;
						out.perm.skipped = true;
						out.onb.skipped = true;
						continue;
					}
					let perm_room = seen < permissions::MAX_MEMBERS;
					seen += 1;
					if !perm_room {
						out.perm.skipped = true;
						out.onb.skipped = true;
					}
					if perm_room
						&& (self.owner.is_some() || self.collect_onb)
						&& let Ok(member) = serde_json::from_str::<CombinedGuildMember>(raw.get())
					{
						let user_id_embedded = member.user.as_ref().map(|u| u.id);
						let voice = VoiceMemberDto {
							user: member.user,
							user_id: member.user_id,
							nick: member.nick,
						};
						if voice.has_identity() {
							bytes = bytes.saturating_add(voice.estimated_bytes());
							if bytes > MAX_AUX_BYTES {
								return Err(serde::de::Error::custom(
									"Voice member byte budget exceeded",
								));
							}
							out.voice.items.push(voice);
						}
						if let Some(owner) = self.owner {
							let perm_member = permissions::Member {
								user: user_id_embedded.map(|id| permissions::Identity { id }),
								user_id: member.user_id,
								roles: member.roles,
								communication_disabled_until: member.communication_disabled_until,
							};
							if matches!(perm_member.is_self(owner), Ok(true)) {
								out.perm.items.push(perm_member);
							}
							if self.collect_onb
								&& user_id_embedded.or(member.user_id) == Some(owner)
							{
								out.onb.items.push(onboarding::Member {
									user: user_id_embedded.map(|id| onboarding::Identity { id }),
									user_id: member.user_id,
									pending: member.pending,
									flags: member.flags,
								});
							}
						}
						continue;
					}
					match serde_json::from_str::<VoiceMemberDto>(raw.get()) {
						Ok(member) if member.has_identity() => {
							bytes = bytes.saturating_add(member.estimated_bytes());
							if bytes > MAX_AUX_BYTES {
								return Err(serde::de::Error::custom(
									"Voice member byte budget exceeded",
								));
							}
							out.voice.items.push(member);
						}
						Ok(_) => {}
						Err(_) => out.voice.skipped = true,
					}
					if perm_room && let Some(owner) = self.owner {
						match serde_json::from_str::<permissions::Member>(raw.get()) {
							Ok(member) => {
								if matches!(member.is_self(owner), Ok(true)) {
									out.perm.items.push(member);
								}
							}
							Err(_) => out.perm.skipped = true,
						}
						if self.collect_onb {
							match serde_json::from_str::<onboarding::Member>(raw.get()) {
								Ok(member) => {
									if member.gate(owner).is_some() {
										out.onb.items.push(member);
									}
								}
								Err(_) => out.onb.skipped = true,
							}
						}
					}
				}
				out.voice.items.shrink_to_fit();
				out.perm.items.shrink_to_fit();
				out.onb.items.shrink_to_fit();
				Ok(out)
			}
		}
		d.deserialize_option(MembersVisitor {
			owner: self.owner,
			collect_onb: self.collect_onb,
		})
	}
}

#[derive(Deserialize)]
struct CombinedGuildProperties {
	#[serde(default, deserialize_with = "server_access::incident_patch")]
	incidents_data: Patch<model::server_access::Incident>,
	#[serde(default, deserialize_with = "sidebar_field")]
	banner: Patch<String>,
	#[serde(default, deserialize_with = "sidebar_field")]
	premium_subscription_count: Patch<u32>,
	#[serde(default, deserialize_with = "sidebar_field")]
	premium_tier: Patch<u8>,
	#[serde(default, deserialize_with = "sidebar_field")]
	premium_progress_bar_enabled: Patch<bool>,
	#[serde(default, rename = "features")]
	features: CombinedFeatures,
	#[serde(default)]
	default_message_notifications: Patch<u8>,
	#[serde(default)]
	name: Patch<String>,
	#[serde(default)]
	icon: Patch<String>,
	#[serde(default)]
	owner_id: Patch<Id>,
}

struct CombinedGuild<'de> {
	incidents_data: Patch<model::server_access::Incident>,
	banner: Patch<String>,
	premium_subscription_count: Patch<u32>,
	premium_tier: Patch<u8>,
	premium_progress_bar_enabled: Patch<bool>,
	features: CombinedFeatures,
	default_message_notifications: Patch<u8>,
	stickers: Option<&'de RawValue>,
	id: Id,
	owner_id: Patch<Id>,
	emojis: Option<&'de RawValue>,
	properties: Option<CombinedGuildProperties>,
	icon: Patch<String>,
	name: Patch<String>,
	channels: CombinedChannels,
	threads: Lossy<ChannelDto, MAX_ENTRIES>,
	roles: CombinedRoles,
	voice_states: Lossy<VoiceStateDto, MAX_ENTRIES, true>,
	members: CombinedGuildMembers,
	guild_scheduled_events:
		Lossy<crate::GuildScheduledEventSummaryDto, { model::community::MAX_EVENTS }>,
}

struct CombinedGuildSeed {
	owner: Option<Id>,
	collect_onb: bool,
}
impl<'de> DeserializeSeed<'de> for CombinedGuildSeed {
	type Value = CombinedGuild<'de>;
	fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
		use serde::de::MapAccess;
		struct GuildVisitor {
			owner: Option<Id>,
			collect_onb: bool,
		}
		impl<'de> Visitor<'de> for GuildVisitor {
			type Value = CombinedGuild<'de>;
			fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
				f.write_str("combined READY guild")
			}
			fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
				let mut incidents_data = Patch::Absent;
				let mut banner = Patch::Absent;
				let mut premium_subscription_count = Patch::Absent;
				let mut premium_tier = Patch::Absent;
				let mut premium_progress_bar_enabled = Patch::Absent;
				let mut features = CombinedFeatures::default();
				let mut default_message_notifications = Patch::Absent;
				let mut stickers = None;
				let mut id = None;
				let mut owner_id = Patch::Absent;
				let mut emojis = None;
				let mut properties = None;
				let mut icon = Patch::Absent;
				let mut name = Patch::Absent;
				let mut channels = CombinedChannels::default();
				let mut threads = Lossy::default();
				let mut roles = CombinedRoles::default();
				let mut voice_states = Lossy::default();
				let mut members = CombinedGuildMembers::default();
				let mut guild_scheduled_events = Lossy::default();

				while let Some(key) = map.next_key::<&'de str>()? {
					match key {
						"incidents_data" => {
							#[derive(Deserialize)]
							struct Wrap(
								#[serde(deserialize_with = "server_access::incident_patch")]
								Patch<model::server_access::Incident>,
							);
							incidents_data = map.next_value::<Wrap>()?.0;
						}
						"banner" => {
							#[derive(Deserialize)]
							struct Wrap(#[serde(deserialize_with = "sidebar_field")] Patch<String>);
							banner = map.next_value::<Wrap>()?.0;
						}
						"premium_subscription_count" => {
							#[derive(Deserialize)]
							struct Wrap(#[serde(deserialize_with = "sidebar_field")] Patch<u32>);
							premium_subscription_count = map.next_value::<Wrap>()?.0;
						}
						"premium_tier" => {
							#[derive(Deserialize)]
							struct Wrap(#[serde(deserialize_with = "sidebar_field")] Patch<u8>);
							premium_tier = map.next_value::<Wrap>()?.0;
						}
						"premium_progress_bar_enabled" => {
							#[derive(Deserialize)]
							struct Wrap(#[serde(deserialize_with = "sidebar_field")] Patch<bool>);
							premium_progress_bar_enabled = map.next_value::<Wrap>()?.0;
						}
						"features" => features = map.next_value()?,
						"default_message_notifications" => {
							default_message_notifications = map.next_value()?
						}
						"stickers" => stickers = map.next_value()?,
						"id" => id = Some(map.next_value()?),
						"owner_id" => owner_id = map.next_value()?,
						"emojis" => emojis = map.next_value()?,
						"properties" => properties = map.next_value()?,
						"icon" => icon = map.next_value()?,
						"name" => name = map.next_value()?,
						"channels" => channels = map.next_value()?,
						"threads" => threads = map.next_value()?,
						"roles" => roles = map.next_value()?,
						"voice_states" => voice_states = map.next_value()?,
						"members" => {
							members = map.next_value_seed(CombinedGuildMembersSeed {
								owner: self.owner,
								collect_onb: self.collect_onb,
							})?;
						}
						"guild_scheduled_events" => guild_scheduled_events = map.next_value()?,
						_ => {
							let _ = map.next_value::<serde::de::IgnoredAny>()?;
						}
					}
				}
				let id = id.ok_or_else(|| serde::de::Error::missing_field("id"))?;
				Ok(CombinedGuild {
					incidents_data,
					banner,
					premium_subscription_count,
					premium_tier,
					premium_progress_bar_enabled,
					features,
					default_message_notifications,
					stickers,
					id,
					owner_id,
					emojis,
					properties,
					icon,
					name,
					channels,
					threads,
					roles,
					voice_states,
					members,
					guild_scheduled_events,
				})
			}
		}
		d.deserialize_map(GuildVisitor {
			owner: self.owner,
			collect_onb: self.collect_onb,
		})
	}
}

struct ProjectedGuilds {
	nav: Result<Guilds, DecodeError>,
	perm: Vec<Option<permissions::Guild>>,
	onb: Vec<Option<onboarding::Guild>>,
}

struct ProjectedGuildsSeed {
	owner: Option<Id>,
	collect_onb: bool,
	collect_perm: bool,
}

#[derive(Default)]
struct NavAccumulator {
	out: Guilds,
	unavailable: bool,
	stickers_unavailable: bool,
	entries: usize,
	role_entries: usize,
	aux_items: usize,
	aux_bytes: usize,
	failed: bool,
}

impl NavAccumulator {
	fn push_guild(&mut self, mut guild: Guild<'_>) {
		if self.failed {
			return;
		}
		self.out.skipped |= guild.channels.skipped
			|| guild.threads.skipped
			|| guild.roles.skipped
			|| guild.voice_states.skipped
			|| guild.members.skipped;
		self.entries += 1 + guild.channels.items.len() + guild.threads.items.len();
		self.role_entries = self.role_entries.saturating_add(guild.roles.items.len());
		if self.entries > MAX_ENTRIES || self.role_entries > MAX_ENTRIES {
			self.failed = true;
			return;
		}
		let mut keep_vs = 0usize;
		for vs in &guild.voice_states.items {
			let cost = size_of::<VoiceStateDto>()
				+ vs.session_id.as_ref().map_or(0, String::capacity)
				+ vs.member
					.as_ref()
					.map_or(0, VoiceMemberDto::estimated_bytes);
			if self.aux_items + 1 > MAX_ENTRIES
				|| self.aux_bytes.saturating_add(cost) > MAX_AUX_BYTES
			{
				self.out.skipped = true;
				break;
			}
			self.aux_items += 1;
			self.aux_bytes = self.aux_bytes.saturating_add(cost);
			keep_vs += 1;
		}
		if keep_vs < guild.voice_states.items.len() {
			guild.voice_states.items.truncate(keep_vs);
			guild.voice_states.items.shrink_to_fit();
		}
		let mut keep_members = 0usize;
		for member in &guild.members.items {
			let cost = member.estimated_bytes();
			if self.aux_items + 1 > MAX_ENTRIES
				|| self.aux_bytes.saturating_add(cost) > MAX_AUX_BYTES
			{
				self.out.skipped = true;
				break;
			}
			self.aux_items += 1;
			self.aux_bytes = self.aux_bytes.saturating_add(cost);
			keep_members += 1;
		}
		if keep_members < guild.members.items.len() {
			guild.members.items.truncate(keep_members);
			guild.members.items.shrink_to_fit();
		}
		self.out.items.push(GuildDto {
			incidents_data: guild.incidents_data,
			banner: guild.banner,
			premium_subscription_count: guild.premium_subscription_count,
			premium_tier: guild.premium_tier,
			premium_progress_bar_enabled: guild.premium_progress_bar_enabled,
			features_mask: guild.features_mask,
			boost_game_servers: Patch::Absent,
			default_message_notifications: guild.default_message_notifications,
			id: guild.id,
			emojis: checked_emojis(guild.emojis, &mut self.unavailable),
			properties: guild.properties,
			icon: guild.icon,
			name: guild.name,
			channels: guild.channels.items,
			stickers: optional::<stickers::Catalog>(guild.stickers, &mut self.stickers_unavailable)
				.and_then(
					|catalog| match stickers::guild_catalog(catalog.0, guild.id) {
						Ok(stickers) => Some(model::StickerList(stickers)),
						Err(_) => {
							self.stickers_unavailable = true;
							None
						}
					},
				),
			threads: guild.threads.items,
			roles: guild.roles.items,
			voice_states: guild.voice_states.items,
			members: guild.members.items,
			guild_scheduled_events: guild.guild_scheduled_events.items,
		});
	}

	fn finish(mut self) -> Result<Guilds, DecodeError> {
		if self.failed {
			return Err(DecodeError);
		}
		self.out.emojis = self.unavailable;
		self.out.stickers = self.stickers_unavailable;
		Ok(self.out)
	}
}

impl<'de> DeserializeSeed<'de> for ProjectedGuildsSeed {
	type Value = ProjectedGuilds;
	fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
		struct GuildsVisitor {
			owner: Option<Id>,
			collect_onb: bool,
			collect_perm: bool,
		}
		impl<'de> Visitor<'de> for GuildsVisitor {
			type Value = ProjectedGuilds;
			fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
				f.write_str("bounded combined READY guilds")
			}
			fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
				let mut nav = NavAccumulator::default();
				let mut perm = Vec::new();
				let mut onb = Vec::new();
				let mut index = 0usize;
				while let Some(raw) = seq.next_element::<&'de RawValue>()? {
					if self.collect_perm && index == permissions::MAX_ITEMS {
						return Err(serde::de::Error::custom("List capacity exceeded"));
					}
					let slot_index = index;
					index += 1;
					let mut de = serde_json::Deserializer::from_str(raw.get());
					let combined = CombinedGuildSeed {
						owner: self.owner,
						collect_onb: self.collect_onb,
					}
					.deserialize(&mut de);
					if let Ok(g) = combined
						&& de.end().is_ok()
					{
						let (nav_props, perm_props, onb_props) = match g.properties {
							Some(p) => (
								Some(GuildProperties {
									incidents_data: p.incidents_data,
									banner: p.banner,
									premium_subscription_count: p.premium_subscription_count,
									premium_tier: p.premium_tier,
									premium_progress_bar_enabled: p.premium_progress_bar_enabled,
									features_mask: p.features.mask,
									default_message_notifications: p.default_message_notifications,
									name: p.name,
									icon: p.icon,
								}),
								Some(permissions::Properties {
									owner_id: p.owner_id,
								}),
								Some(onboarding::Properties {
									features: p.features.onboarding,
								}),
							),
							None => (None, None, None),
						};
						if self.collect_perm {
							perm.push(Some(permissions::Guild {
								id: g.id,
								owner_id: g.owner_id,
								properties: perm_props,
								roles: g.roles.perm,
								members: g.members.perm,
								channels: g.channels.perm,
							}));
						}
						if self.collect_onb {
							onb.push(Some(onboarding::Guild {
								id: g.id,
								features: g.features.onboarding,
								properties: onb_props,
								members: g.members.onb,
							}));
						}
						nav.push_guild(Guild {
							incidents_data: g.incidents_data,
							banner: g.banner,
							premium_subscription_count: g.premium_subscription_count,
							premium_tier: g.premium_tier,
							premium_progress_bar_enabled: g.premium_progress_bar_enabled,
							features_mask: g.features.mask,
							default_message_notifications: g.default_message_notifications,
							stickers: g.stickers,
							id: g.id,
							emojis: g.emojis,
							properties: nav_props,
							icon: g.icon,
							name: g.name,
							channels: g.channels.nav,
							threads: g.threads,
							roles: g.roles.nav,
							voice_states: g.voice_states,
							members: g.members.voice,
							guild_scheduled_events: g.guild_scheduled_events,
						});
						continue;
					}
					match serde_json::from_str::<Guild<'de>>(raw.get()) {
						Ok(g) => nav.push_guild(g),
						Err(_) => {
							nav.out.skipped = true;
							nav.out.dropped.push(slot_index);
						}
					}
					if self.collect_perm {
						perm.push(serde_json::from_str::<permissions::Guild>(raw.get()).ok());
					}
					if self.collect_onb {
						onb.push(serde_json::from_str::<onboarding::Guild>(raw.get()).ok());
					}
				}
				Ok(ProjectedGuilds {
					nav: nav.finish(),
					perm,
					onb,
				})
			}
		}
		d.deserialize_seq(GuildsVisitor {
			owner: self.owner,
			collect_onb: self.collect_onb,
			collect_perm: self.collect_perm,
		})
	}
}

#[derive(Deserialize)]
struct CombinedMergedMember {
	#[serde(default)]
	user: Option<permissions::Identity>,
	#[serde(default)]
	user_id: Option<Id>,
	#[serde(default)]
	roles: Patch<permissions::List<Id, 512>>,
	#[serde(default)]
	communication_disabled_until: Patch<Timestamp>,
	#[serde(default, deserialize_with = "null_default")]
	pending: bool,
	#[serde(default, deserialize_with = "null_default")]
	flags: u64,
}

type ReadyMergedRows = (
	Vec<Vec<permissions::Member>>,
	Vec<Option<Vec<onboarding::Member>>>,
);

fn decode_ready_merged_members(
	merged: Option<&RawValue>,
	guild_count: usize,
	owner: Id,
) -> ReadyMergedRows {
	let Some(merged) = merged else {
		return (Vec::new(), Vec::new());
	};
	let bytes = merged.get().as_bytes();
	if bytes.len() > MAX_GATEWAY_WIRE {
		return (Vec::new(), Vec::new());
	}
	struct RowSeed(Id);
	impl<'de> DeserializeSeed<'de> for RowSeed {
		type Value = (Vec<permissions::Member>, Vec<onboarding::Member>);
		fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
			struct RowVisitor(Id);
			impl<'de> Visitor<'de> for RowVisitor {
				type Value = (Vec<permissions::Member>, Vec<onboarding::Member>);
				fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
					f.write_str("bounded merged member row")
				}
				fn visit_unit<E>(self) -> Result<Self::Value, E> {
					Ok((Vec::new(), Vec::new()))
				}
				fn visit_none<E>(self) -> Result<Self::Value, E> {
					Ok((Vec::new(), Vec::new()))
				}
				fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
					d.deserialize_seq(self)
				}
				fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
					let mut perm = Vec::new();
					let mut onb = Vec::new();
					let mut seen = 0usize;
					while let Some(raw) = seq.next_element::<&'de RawValue>()? {
						if seen == permissions::MAX_MEMBERS {
							continue;
						}
						seen += 1;
						if let Ok(m) = serde_json::from_str::<CombinedMergedMember>(raw.get()) {
							let embedded = m.user.as_ref().map(|u| u.id);
							let perm_member = permissions::Member {
								user: m.user,
								user_id: m.user_id,
								roles: m.roles,
								communication_disabled_until: m.communication_disabled_until,
							};
							if matches!(perm_member.is_self(self.0), Ok(true)) {
								perm.push(perm_member);
							}
							if embedded.or(m.user_id) == Some(self.0) {
								onb.push(onboarding::Member {
									user: embedded.map(|id| onboarding::Identity { id }),
									user_id: m.user_id,
									pending: m.pending,
									flags: m.flags,
								});
							}
							continue;
						}
						if let Ok(m) = serde_json::from_str::<permissions::Member>(raw.get())
							&& matches!(m.is_self(self.0), Ok(true))
						{
							perm.push(m);
						}
						if let Ok(m) = serde_json::from_str::<onboarding::Member>(raw.get())
							&& m.gate(self.0).is_some()
						{
							onb.push(m);
						}
					}
					Ok((perm, onb))
				}
			}
			d.deserialize_option(RowVisitor(self.0))
		}
	}

	struct OuterSeed {
		owner: Id,
		expected: usize,
	}
	impl<'de> DeserializeSeed<'de> for OuterSeed {
		type Value = ReadyMergedRows;
		fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
			struct OuterVisitor {
				owner: Id,
				expected: usize,
			}
			impl<'de> Visitor<'de> for OuterVisitor {
				type Value = ReadyMergedRows;
				fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
					f.write_str("bounded merged_members")
				}
				fn visit_unit<E>(self) -> Result<Self::Value, E> {
					Ok((Vec::new(), Vec::new()))
				}
				fn visit_none<E>(self) -> Result<Self::Value, E> {
					Ok((Vec::new(), Vec::new()))
				}
				fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
					d.deserialize_seq(self)
				}
				fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
					let mut perm_rows = Vec::with_capacity(self.expected.min(1024));
					let mut onb_rows = Vec::with_capacity(self.expected.min(1024));
					while let Some(raw) = seq.next_element::<&'de RawValue>()? {
						if perm_rows.len() == permissions::MAX_ITEMS {
							return Err(serde::de::Error::custom("List capacity exceeded"));
						}
						let mut de = serde_json::Deserializer::from_str(raw.get());
						match RowSeed(self.owner).deserialize(&mut de) {
							Ok((p, o)) if de.end().is_ok() => {
								perm_rows.push(p);
								onb_rows.push(Some(o));
							}
							_ => {
								perm_rows.push(Vec::new());
								onb_rows.push(None);
							}
						}
					}
					if perm_rows.len() != self.expected {
						return Ok((Vec::new(), Vec::new()));
					}
					Ok((perm_rows, onb_rows))
				}
			}
			d.deserialize_option(OuterVisitor {
				owner: self.owner,
				expected: self.expected,
			})
		}
	}

	let mut de = serde_json::Deserializer::from_slice(bytes);
	match (OuterSeed {
		owner,
		expected: guild_count,
	})
	.deserialize(&mut de)
	{
		Ok(rows) if de.end().is_ok() => rows,
		_ => (Vec::new(), Vec::new()),
	}
}

pub(crate) fn project_ready(envelope: Envelope<'_>) -> Result<ReadyProjection, ReadyProjectError> {
	let guilds_bytes = envelope.guilds.get().as_bytes();
	if guilds_bytes.len() > MAX_GATEWAY_WIRE
		|| envelope
			.merged_members
			.is_some_and(|m| m.get().len() > MAX_GATEWAY_WIRE)
	{
		return Err(ReadyProjectError::Permissions);
	}
	let owner = envelope.user.id;
	let mut de = serde_json::Deserializer::from_slice(guilds_bytes);
	let projected = ProjectedGuildsSeed {
		owner: Some(owner),
		collect_onb: true,
		collect_perm: true,
	}
	.deserialize(&mut de)
	.ok()
	.filter(|_| de.end().is_ok())
	.ok_or(ReadyProjectError::Permissions)?;

	let guild_count = projected.perm.len();
	let (perm_merged, onb_merged) =
		decode_ready_merged_members(envelope.merged_members, guild_count, owner);
	let mut perm_merged = perm_merged.into_iter();
	let permissions = permissions::checked_snapshot(
		projected.perm.into_iter().filter_map(|guild| {
			let members = perm_merged.next().unwrap_or_default();
			guild.map(|guild| Ok((guild, members)))
		}),
		owner,
	)
	.map_err(|_| ReadyProjectError::Permissions)?;

	let onboarding = onboarding::finish_ready(projected.onb, onb_merged, owner);

	let mut guilds = projected.nav.map_err(|_| ReadyProjectError::Navigation)?;
	let mut warnings = Warnings::default();
	let portkey = envelope
		.guild_experiments
		.and_then(boost_goal::Portkey::parse);
	for guild in guilds.items.iter_mut().take(4096) {
		guild.boost_game_servers = portkey
			.as_ref()
			.and_then(|config| config.enabled(guild.id))
			.map_or(Patch::Null, Patch::Value);
	}
	warnings.emojis = guilds.emojis;
	warnings.stickers = guilds.stickers;
	let skipped = guilds.skipped
		|| envelope.users.skipped
		|| envelope.private_channels.skipped
		|| envelope.relationships.as_ref().is_some_and(|r| r.1);
	let read_state = optional(envelope.read_state, &mut warnings.read_state);
	let user_guild_settings = optional(envelope.user_guild_settings, &mut warnings.notifications)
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
			let valid = count <= MAX_ENTRIES;
			warnings.notifications |= !valid;
			valid
		});
	let sessions = optional(envelope.sessions, &mut warnings.sessions);
	let presences = checked_presences(envelope.presences, &mut warnings.presence);
	let merged_presences =
		checked_merged_presences(envelope.merged_presences, &mut warnings.presence);
	let auth_session_id_hash = envelope
		.auth_session_id_hash
		.filter(|hash| model::account_settings::valid_session_hash(hash));
	let ready = Ready {
		relationships: envelope.relationships,
		user: envelope.user,
		session_id: envelope.session_id,
		auth_session_id_hash,
		resume_gateway_url: envelope.resume_gateway_url,
		users: envelope.users.items,
		read_state,
		user_guild_settings,
		sessions,
		private_channels: envelope.private_channels.items,
		guilds: guilds.items,
		presences,
		merged_presences,
		skipped,
	};
	Ok(ReadyProjection {
		ready,
		permissions,
		onboarding,
		warnings,
	})
}

pub(crate) fn project_supplemental(
	bytes: &[u8],
	owner: Option<Id>,
) -> Result<SupplementalProjection, SupplementalProjectError> {
	if bytes.len() > MAX_GATEWAY_WIRE {
		return Err(SupplementalProjectError::Supplemental);
	}
	#[derive(Deserialize)]
	struct RawSupplemental<'a> {
		#[serde(default = "crate::ready::empty_array", borrow)]
		guilds: &'a RawValue,
		#[serde(default, borrow)]
		merged_members: Option<&'a RawValue>,
		#[serde(default, borrow)]
		presences: Option<&'a RawValue>,
		#[serde(default, borrow)]
		merged_presences: Option<&'a RawValue>,
	}
	let raw: RawSupplemental<'_> =
		serde_json::from_slice(bytes).map_err(|_| SupplementalProjectError::Supplemental)?;
	let guilds_bytes = raw.guilds.get().as_bytes();
	let mut de = serde_json::Deserializer::from_slice(guilds_bytes);
	let projected = ProjectedGuildsSeed {
		owner,
		collect_onb: false,
		collect_perm: owner.is_some(),
	}
	.deserialize(&mut de)
	.ok()
	.filter(|_| de.end().is_ok())
	.ok_or(SupplementalProjectError::Supplemental)?;

	let guilds = projected
		.nav
		.map_err(|_| SupplementalProjectError::Supplemental)?;
	let guild_count = projected.perm.len();

	// Decode merged_members once into both voice members and owner permission members.
	let (mut merged_members, perm_merged, mut entries) =
		decode_supplemental_merged_members(raw.merged_members, owner, guild_count)?;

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

	let permission_updates = if let Some(owner) = owner {
		let perm_guilds = projected
			.perm
			.into_iter()
			.map(|guild| guild.map(|g| (g.id, g.members.items)))
			.collect();
		permissions::supplemental_from_parts(perm_guilds, perm_merged, owner)
			.map_err(|_| SupplementalProjectError::Permissions)?
	} else {
		Vec::new()
	};

	Ok(SupplementalProjection {
		supplemental: ReadySupplemental {
			guilds: guilds.items,
			merged_members,
			presences,
			merged_presences,
		},
		permission_updates,
		warnings,
	})
}

type SupplementalMergedRows = (
	Vec<Vec<VoiceMemberDto>>,
	Vec<Vec<permissions::Member>>,
	bool,
);

fn decode_supplemental_merged_members(
	merged: Option<&RawValue>,
	owner: Option<Id>,
	guild_count: usize,
) -> Result<SupplementalMergedRows, SupplementalProjectError> {
	let Some(merged) = merged else {
		return Ok((Vec::new(), Vec::new(), false));
	};
	struct OuterSeed {
		owner: Option<Id>,
	}
	impl<'de> DeserializeSeed<'de> for OuterSeed {
		type Value = SupplementalMergedRows;
		fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
			struct OuterVisitor(Option<Id>);
			impl<'de> Visitor<'de> for OuterVisitor {
				type Value = SupplementalMergedRows;
				fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
					f.write_str("bounded supplemental merged_members")
				}
				fn visit_unit<E>(self) -> Result<Self::Value, E> {
					Ok((Vec::new(), Vec::new(), false))
				}
				fn visit_none<E>(self) -> Result<Self::Value, E> {
					Ok((Vec::new(), Vec::new(), false))
				}
				fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
					d.deserialize_seq(self)
				}
				fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
					let mut voice_rows = Vec::new();
					let mut perm_rows = Vec::new();
					let mut entries = false;
					let mut total_items = 0usize;
					let mut total_bytes = 0usize;
					while let Some(raw) = seq.next_element::<&'de RawValue>()? {
						if voice_rows.len() == MAX_ENTRIES {
							return Err(serde::de::Error::custom("List capacity exceeded"));
						}
						let mut de = serde_json::Deserializer::from_str(raw.get());
						let parsed = CombinedGuildMembersSeed {
							owner: self.0,
							collect_onb: false,
						}
						.deserialize(&mut de);
						match parsed {
							Ok(row) if de.end().is_ok() => {
								entries |= row.voice.skipped;
								let mut items = row.voice.items;
								let mut keep = 0usize;
								for member in &items {
									let next_items = total_items + 1;
									let next_bytes =
										total_bytes.saturating_add(member.estimated_bytes());
									if next_items > MAX_ENTRIES || next_bytes > MAX_AUX_BYTES {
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
								voice_rows.push(items);
								if self.0.is_some() {
									perm_rows.push(row.perm.items);
								}
							}
							_ => {
								entries = true;
								voice_rows.push(Vec::new());
								if self.0.is_some() {
									perm_rows.push(Vec::new());
								}
							}
						}
					}
					Ok((voice_rows, perm_rows, entries))
				}
			}
			d.deserialize_option(OuterVisitor(self.owner))
		}
	}

	let mut de = serde_json::Deserializer::from_slice(merged.get().as_bytes());
	let (voice_rows, perm_rows, entries) = (OuterSeed { owner })
		.deserialize(&mut de)
		.ok()
		.filter(|_| de.end().is_ok())
		.ok_or(SupplementalProjectError::Supplemental)?;
	let perm_rows = if perm_rows.len() == guild_count {
		perm_rows
	} else {
		Vec::new()
	};
	Ok((voice_rows, perm_rows, entries))
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::ready;
	use serde_json::json;

	fn assert_ready_parity(bytes: &[u8]) {
		let env_old = ready::decode(bytes).unwrap();
		let old_perms = env_old.permissions();
		let old_onb = env_old.onboarding();
		let old_nav = env_old.navigation();

		let env_new = ready::decode(bytes).unwrap();
		let projected = env_new.project();

		match (old_perms, old_nav) {
			(Err(_), _) => assert_eq!(projected.err(), Some(ReadyProjectError::Permissions)),
			(Ok(_), Err(_)) => assert_eq!(projected.err(), Some(ReadyProjectError::Navigation)),
			(Ok(old_perms), Ok((mut old_ready, old_warnings))) => {
				let mut proj = projected.expect("single-pass projection should match");
				assert_eq!(proj.permissions, old_perms);
				assert_eq!(proj.onboarding, old_onb);
				assert_eq!(proj.warnings, old_warnings);
				assert_eq!(proj.ready.skipped, old_ready.skipped);
				assert!(proj.ready.navigation().unwrap() == old_ready.navigation().unwrap());
				assert_eq!(proj.ready.guilds.len(), old_ready.guilds.len());
				for (new_g, old_g) in proj.ready.guilds.iter().zip(&old_ready.guilds) {
					assert_eq!(new_g.id, old_g.id);
					let (np, op) = (new_g.display_patch(), old_g.display_patch());
					assert_eq!(np.id, op.id);
					assert_eq!(np.name, op.name);
					assert_eq!(np.icon, op.icon);
					assert_eq!(np.banner, op.banner);
					assert_eq!(np.features_mask, op.features_mask);
					assert_eq!(new_g.incident_patch(), old_g.incident_patch());
					assert_eq!(
						new_g.default_notification_level(),
						old_g.default_notification_level()
					);
					assert_eq!(new_g.boost_game_servers, old_g.boost_game_servers);
					assert_eq!(new_g.members.len(), old_g.members.len());
					assert_eq!(new_g.voice_states.len(), old_g.voice_states.len());
				}
			}
		}
	}

	#[test]
	fn single_pass_ready_matches_legacy_on_large_and_malformed_payloads() {
		// 1. Large multi-guild payload with roles, overwrites, onboarding features, merged_members.
		let guilds: Vec<_> = (1..=40u64)
			.map(|g| {
				json!({
					"id": g.to_string(),
					"owner_id": if g % 5 == 0 { "9" } else { "999" },
					"name": format!("Guild {g}"),
					"features": if g % 2 == 0 {
						json!(["GUILD_ONBOARDING", "COMMUNITY"])
					} else {
						json!(["MEMBER_VERIFICATION_GATE_ENABLED"])
					},
					"roles": (0..12u64).map(|r| json!({
						"id": (g * 100 + r).to_string(),
						"name": format!("Role {r}"),
						"permissions": if r == 0 { "1024" } else { "2048" },
						"color": (r as u32) * 100,
						"position": r as i32,
						"hoist": r % 2 == 0,
					})).collect::<Vec<_>>(),
					"channels": (1..=20u64).map(|c| json!({
						"id": (g * 1000 + c).to_string(),
						"type": 0,
						"name": format!("ch-{c}"),
						"permission_overwrites": [
							{"id": (g * 100).to_string(), "type": 0, "allow": "1024", "deny": "0"},
							{"id": "9", "type": 1, "allow": "2048", "deny": "64"},
						]
					})).collect::<Vec<_>>(),
					"members": [
						{"user": {"id": "77", "username": "Other"}, "roles": [], "pending": false},
						{"user": {"id": "9", "username": "Owner"}, "roles": [(g * 100 + 1).to_string()], "pending": g % 3 == 0, "flags": 2}
					],
					"emojis": [{"id": (g * 10 + 1).to_string(), "name": "wave"}],
					"stickers": [{"id": (g * 10 + 2).to_string(), "name": "Wave", "format_type": 1}],
				})
			})
			.collect();
		let merged_members: Vec<_> = (1..=40u64)
			.map(|g| {
				json!([
					{"user_id": "9", "roles": [(g * 100 + 1).to_string()], "pending": g % 3 == 0, "flags": 2},
					{"user_id": "88", "roles": []}
				])
			})
			.collect();
		let payload = json!({
			"user": {"id": "9", "username": "Owner"},
			"session_id": "synthetic",
			"resume_gateway_url": "wss://gateway.discord.gg/",
			"guilds": guilds,
			"merged_members": merged_members,
		});
		assert_ready_parity(&serde_json::to_vec(&payload).unwrap());

		// 2. Malformed guild/channel/role/overwrite/null combinations (fault isolation check).
		let tricky = json!({
			"user": {"id": "9", "username": "Owner"},
			"session_id": "synthetic",
			"resume_gateway_url": "wss://gateway.discord.gg/",
			"guilds": [
				{
					"id": "1",
					"properties": {"owner_id": "9", "name": "Nested", "features": ["GUILD_ONBOARDING"]},
					"roles": [{"id": "1", "permissions": "invalid"}, {"id": "2", "permissions": "1024"}],
					"channels": [
						{"id": "10", "type": 0, "name": "ok", "permission_overwrites": null},
						{"id": "11", "type": 0, "name": "absent"},
						{"id": "12", "name": "missing-type", "permission_overwrites": [{"id": "2", "type": 0, "allow": "1", "deny": "0"}]},
						{"id": "13", "type": 0, "name": "bad-ow", "permission_overwrites": [{"id": "2", "allow": "1", "deny": "0"}]},
					],
					"members": [
						{},
						{"user": {"id": "9", "username": null}, "roles": ["2"], "pending": true},
					],
					"voice_states": [{"user_id": false}],
					"emojis": [{"id": "4", "name": "invalid emoji name"}],
					"stickers": true
				},
				{"id": false},
				{
					"id": "3",
					"roles": null,
					"channels": null,
					"features": null
				}
			],
			"merged_members": [
				[{"user_id": "9", "roles": ["2"], "communication_disabled_until": null}],
				[],
				[{"user_id": "9", "roles": ["999"], "pending": true}]
			]
		});
		assert_ready_parity(&serde_json::to_vec(&tricky).unwrap());
	}

	#[test]
	fn single_pass_supplemental_matches_legacy() {
		let payload = json!({
			"guilds": [
				{
					"id": "1",
					"members": [
						{},
						{"user": {"id": "9", "username": "Owner"}, "roles": ["10", "20"], "nick": "Me"},
						{"user": {"id": "42", "username": "Friend"}, "roles": ["10"]}
					],
					"voice_states": [{"user_id": false}]
				},
				{"id": false},
				{"id": "2", "members": []}
			],
			"merged_members": [
				[{"user_id": "9", "roles": ["10", "20"]}],
				[{"user_id": "9", "roles": ["30"]}],
				[{"user_id": "9", "roles": ["40"], "communication_disabled_until": "2027-01-01T00:00:00Z"}]
			]
		});
		let bytes = serde_json::to_vec(&payload).unwrap();
		let (old_extra, old_warnings) = ready::supplemental(&bytes).unwrap();
		let old_updates = permissions::supplemental(&bytes, Id(9)).unwrap();

		let proj = ready::supplemental_with_permissions(&bytes, Some(Id(9))).unwrap();
		assert_eq!(proj.warnings, old_warnings);
		assert_eq!(proj.permission_updates, old_updates);
		assert_eq!(proj.supplemental.guilds.len(), old_extra.guilds.len());
		assert_eq!(
			proj.supplemental.merged_members.len(),
			old_extra.merged_members.len()
		);
		for (new_row, old_row) in proj
			.supplemental
			.merged_members
			.iter()
			.zip(&old_extra.merged_members)
		{
			assert_eq!(new_row.len(), old_row.len());
		}
	}
}
