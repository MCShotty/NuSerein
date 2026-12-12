//! Bounded on-demand server administration data; absent metadata stays unknown.
use crate::{CustomEmoji, Id, User, permissions};

pub const PAGE_SIZE: usize = 100;
pub const MAX_BYTES: usize = 1024 * 1024;
pub const MAX_IMAGE_BYTES: usize = 256 * 1024;
pub const MAX_IMAGE_URI: usize = 24 + 4 * MAX_IMAGE_BYTES.div_ceil(3);
pub const MAX_STICKER_FILE_BYTES: usize = 512 * 1024;
/// Discord accepts MP3 or Ogg sounds up to 512 KiB and 5.2 seconds.
pub const MAX_SOUND_FILE_BYTES: usize = 512 * 1024;
pub const MEMBER_CHANNEL_FEATURE: &str = "ENABLED_MODERATION_EXPERIENCE_FOR_NON_COMMUNITY";
#[derive(Clone)]
pub struct Emoji {
	pub emoji: CustomEmoji,
	pub uploader: Option<User>,
}
#[derive(Clone, Default)]
pub struct Emojis {
	pub items: Vec<Emoji>,
	pub static_limit: Option<usize>,
	pub animated_limit: Option<usize>,
}
#[derive(Clone)]
pub struct Sticker {
	pub sticker: crate::Sticker,
	pub uploader: Option<User>,
}
#[derive(Clone, Default)]
pub struct Stickers {
	pub items: Vec<Sticker>,
	pub limit: Option<usize>,
}
#[derive(Clone)]
pub struct Sound {
	pub sound: crate::soundboard::Sound,
	pub uploader: Option<User>,
}
#[derive(Clone, Default)]
pub struct Sounds {
	pub items: Vec<Sound>,
	/// Slots for the server's boost level; `None` when that metadata is unavailable.
	pub limit: Option<usize>,
}
#[derive(Clone)]
pub struct Member {
	pub user: User,
	pub nick: Option<String>,
	pub roles: Vec<Id>,
	pub joined_at: Option<i128>,
	pub join_source: Option<u8>,
	pub invite_code: Option<String>,
	pub flags: Option<u64>,
	pub unusual_dm_until: Option<i128>,
	pub timeout_until: Option<i128>,
}
#[derive(Clone)]
pub struct Role {
	pub role: permissions::Role,
	pub managed: bool,
}
#[derive(Clone, Default)]
pub struct Members {
	pub items: Vec<Member>,
	pub roles: Vec<Role>,
	pub total: u64,
	pub next: Option<Cursor>,
	pub features: Vec<String>,
	pub show_in_channel_list: Option<bool>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
	pub user: Id,
	pub joined_at: i64,
}
/// Server-side member filters. Empty fields never constrain the search.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemberFilters {
	pub role: Option<Id>,
	pub joined_within_days: Option<u16>,
	pub account_younger_than_days: Option<u16>,
	pub join_source: Option<u8>,
	pub signal: Option<MemberSignal>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberSignal {
	TimedOut,
	UnusualDm,
	Quarantined,
	Rejoined,
	Pending,
}
impl MemberFilters {
	pub fn valid(&self) -> bool {
		self.role.is_none_or(|id| id.0 != 0)
			&& self
				.joined_within_days
				.is_none_or(|days| (1..=3650).contains(&days))
			&& self
				.account_younger_than_days
				.is_none_or(|days| (1..=3650).contains(&days))
			&& self.join_source.is_none_or(|source| source <= 8)
	}
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
	pub filters: MemberFilters,
	pub search: String,
	pub sort: u8,
	pub recent: bool,
	pub after: Option<Cursor>,
}
impl Default for Query {
	fn default() -> Self {
		Self {
			filters: MemberFilters::default(),
			search: String::new(),
			sort: 1,
			recent: false,
			after: None,
		}
	}
}
impl Query {
	pub fn valid(&self) -> bool {
		self.filters.valid()
			&& self.search.capacity() <= 400
			&& self.search.chars().count() <= 100
			&& !self.search.chars().any(char::is_control)
			&& (1..=4).contains(&self.sort)
			&& self
				.after
				.is_none_or(|cursor| cursor.user.0 != 0 && cursor.joined_at >= 0)
	}
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceChange {
	Move(Option<Id>),
	Mute(bool),
	Deafen(bool),
}
#[derive(Clone)]
pub enum Action {
	CommandPermissions(crate::command_permissions::Action),
	Access(crate::server_access::Action),
	Community(crate::community_admin::Action),
	AutoMod(crate::automod::Action),
	Moderation(crate::moderation::Action),
	Voice {
		user: Id,
		channel: Id,
		change: VoiceChange,
	},
	AuditLog(crate::server_audit_log::Query),
	Integrations(crate::server_integrations::Action),
	Invites(crate::server_invites::Action),
	Extras(crate::server_extras::Action),
	Roles(crate::server_roles::Action),
	LoadEmojis,
	CreateEmoji {
		name: String,
		image: String,
	},
	RenameEmoji {
		id: Id,
		name: String,
		/// When `Some`, updates role restrictions (`roles` array on `PATCH /guilds/{id}/emojis/{emoji}`).
		roles: Option<Vec<Id>>,
	},
	DeleteEmoji {
		id: Id,
	},
	LoadStickers,
	CreateSticker {
		name: String,
		description: String,
		tags: String,
		filename: String,
		content_type: String,
		file: Vec<u8>,
	},
	EditSticker {
		id: Id,
		name: String,
		description: String,
		tags: String,
	},
	DeleteSticker {
		id: Id,
	},
	LoadSounds,
	CreateSound {
		name: String,
		/// One Unicode emoji shown beside the sound; empty for none.
		emoji: String,
		/// Optional custom guild emoji shown beside the sound; mutually exclusive with `emoji`.
		emoji_id: Option<Id>,
		/// Playback level, 0 to 100 percent.
		volume: u8,
		content_type: String,
		file: Vec<u8>,
	},
	EditSound {
		id: Id,
		name: String,
		/// Absent keeps the current emoji, including a custom one; null removes it.
		emoji: crate::Patch<String>,
		/// Optional custom guild emoji patch; mutually exclusive with `emoji: Patch::Value`.
		emoji_id: crate::Patch<Id>,
		volume: u8,
	},
	DeleteSound {
		id: Id,
	},
	LoadMembers(Query),
	SetRole {
		user: Id,
		role: Id,
		assigned: bool,
	},
	SetNickname {
		user: Id,
		nick: String,
	},
	Kick {
		user: Id,
	},
	Prune {
		days: u8,
		include_roles: Vec<Id>,
		execute: bool,
	},
	ShowMembers {
		enabled: bool,
	},
}
/// Maximum roles passed in `include_roles` for guild prune estimates and execution.
pub const MAX_PRUNE_ROLES: usize = 25;
/// Maximum role restrictions assigned to a custom guild emoji.
pub const MAX_EMOJI_ROLES: usize = 100;
impl Action {
	/// Owned allocations below the inline enum. Includes boxed before/after drafts.
	pub fn heap_bytes(&self) -> usize {
		use crate::{
			automod, command_permissions, moderation, server_access, server_integrations,
			server_invites, server_roles,
		};
		match self {
			Self::Community(action) => action.bytes(),
			Self::AutoMod(action) => match action {
				automod::Action::Load => 0,
				automod::Action::Create { settings, reason } => {
					settings.bytes() + reason.capacity()
				}
				automod::Action::Edit {
					before,
					after,
					reason,
					..
				} => before.bytes() + after.bytes() + reason.capacity(),
				automod::Action::Delete { reason, .. } => reason.capacity(),
			},
			Self::CommandPermissions(action) => match action {
				command_permissions::Action::Load { .. } => 0,
				command_permissions::Action::Save { before, after, .. } => {
					before.bytes() + after.bytes()
						- 2 * size_of::<command_permissions::Permissions>()
				}
			},
			Self::Roles(action) => match action {
				server_roles::Action::Create(edit) => role_edit_bytes(edit),
				server_roles::Action::Edit { before, edit, .. } => {
					before.bytes() + role_edit_bytes(edit)
				}
				server_roles::Action::Members { query, .. } => query.search.capacity(),
				server_roles::Action::AddMembers { users, .. } => {
					users.capacity() * size_of::<Id>()
				}
				server_roles::Action::Load
				| server_roles::Action::Delete(_)
				| server_roles::Action::Move { .. } => 0,
			},
			Self::Access(server_access::Action::Decide { reason, .. }) => reason.capacity(),
			Self::Access(_) => 0,
			Self::Moderation(action) => match action {
				moderation::Action::BulkBan { users, reason, .. } => {
					users.capacity() * size_of::<Id>() + reason.capacity()
				}
				moderation::Action::BulkRefresh { users } => users.capacity() * size_of::<Id>(),
				moderation::Action::Change { reason, .. }
				| moderation::Action::Unban { reason, .. } => reason.capacity(),
				moderation::Action::BanSearch { query } => query.capacity(),
				moderation::Action::Bans { .. }
				| moderation::Action::Member(_)
				| moderation::Action::Review { .. } => 0,
			},
			Self::Invites(server_invites::Action::Revoke { code, .. }) => code.capacity(),
			Self::Invites(_) => 0,
			Self::Extras(action) => action.heap_bytes(),
			Self::Integrations(action) => match action {
				server_integrations::Action::CreateWebhook { name, avatar, .. } => {
					name.capacity() + avatar.as_ref().map_or(0, String::capacity)
				}
				server_integrations::Action::EditWebhook { name, .. } => name.capacity(),
				server_integrations::Action::SetWebhookAvatar { avatar, .. } => {
					text_patch_bytes(avatar)
				}
				server_integrations::Action::Load { .. }
				| server_integrations::Action::CopyWebhookUrl { .. }
				| server_integrations::Action::DeleteWebhook { .. }
				| server_integrations::Action::DeleteIntegration { .. } => 0,
			},
			Self::CreateEmoji { name, image } => name.capacity() + image.capacity(),
			Self::RenameEmoji { name, roles, .. } => {
				name.capacity() + roles.as_ref().map_or(0, |r| r.capacity() * size_of::<Id>())
			}
			Self::CreateSticker {
				name,
				description,
				tags,
				filename,
				content_type,
				file,
			} => {
				name.capacity()
					+ description.capacity()
					+ tags.capacity()
					+ filename.capacity()
					+ content_type.capacity()
					+ file.capacity()
			}
			Self::EditSticker {
				name,
				description,
				tags,
				..
			} => name.capacity() + description.capacity() + tags.capacity(),
			Self::CreateSound {
				name,
				emoji,
				content_type,
				file,
				..
			} => name.capacity() + emoji.capacity() + content_type.capacity() + file.capacity(),
			Self::EditSound { name, emoji, .. } => name.capacity() + text_patch_bytes(emoji),
			Self::LoadMembers(query) => query.search.capacity(),
			Self::SetNickname { nick, .. } => nick.capacity(),
			Self::Prune { include_roles, .. } => include_roles.capacity() * size_of::<Id>(),
			Self::Voice { .. }
			| Self::AuditLog(_)
			| Self::LoadEmojis
			| Self::DeleteEmoji { .. }
			| Self::LoadStickers
			| Self::DeleteSticker { .. }
			| Self::LoadSounds
			| Self::DeleteSound { .. }
			| Self::SetRole { .. }
			| Self::Kick { .. }
			| Self::ShowMembers { .. } => 0,
		}
	}
	pub fn write(&self) -> bool {
		if let Self::CommandPermissions(action) = self {
			return action.write();
		}
		if let Self::Access(action) = self {
			return action.write();
		}
		if let Self::Community(action) = self {
			return action.write();
		}
		if let Self::AutoMod(action) = self {
			return action.write();
		}
		if let Self::Moderation(action) = self {
			return action.write();
		}
		if let Self::Integrations(action) = self {
			return action.write();
		}
		if let Self::Invites(action) = self {
			return action.write();
		}
		if let Self::Extras(action) = self {
			return action.write();
		}
		if let Self::Roles(action) = self {
			return action.write();
		}
		!matches!(
			self,
			Self::AuditLog(_)
				| Self::LoadEmojis
				| Self::LoadStickers
				| Self::LoadSounds
				| Self::LoadMembers(_)
				| Self::Prune { execute: false, .. }
		)
	}
	pub fn sticker(&self) -> bool {
		matches!(
			self,
			Self::LoadStickers
				| Self::CreateSticker { .. }
				| Self::EditSticker { .. }
				| Self::DeleteSticker { .. }
		)
	}
	pub fn sound(&self) -> bool {
		matches!(
			self,
			Self::LoadSounds
				| Self::CreateSound { .. }
				| Self::EditSound { .. }
				| Self::DeleteSound { .. }
		)
	}
	pub fn emoji(&self) -> bool {
		matches!(
			self,
			Self::LoadEmojis
				| Self::CreateEmoji { .. }
				| Self::RenameEmoji { .. }
				| Self::DeleteEmoji { .. }
		)
	}
	pub fn valid(&self) -> bool {
		match self {
			Self::Access(action) => action.valid(),
			Self::Community(action) => action.valid(),
			Self::AutoMod(action) => action.valid(),
			Self::Moderation(action) => action.valid(),
			Self::Voice {
				user,
				channel,
				change,
			} => {
				user.0 != 0
					&& channel.0 != 0
					&& !matches!(change, VoiceChange::Move(Some(to)) if to.0 == 0 || to == channel)
			}
			Self::Roles(action) => action.valid(),
			Self::Invites(action) => action.valid(),
			Self::Extras(action) => action.valid(),
			Self::Integrations(action) => action.valid(),
			Self::CommandPermissions(action) => action.valid(),
			Self::AuditLog(query) => query.valid(),
			Self::CreateEmoji { name, image } => {
				name.capacity() <= 128
					&& valid_emoji_name(name)
					&& image.capacity() <= MAX_IMAGE_URI
					&& (image.starts_with("data:image/png;base64,")
						|| image.starts_with("data:image/gif;base64,"))
			}
			Self::RenameEmoji { id, name, roles } => {
				id.0 != 0
					&& name.capacity() <= 128
					&& valid_emoji_name(name)
					&& roles.as_ref().is_none_or(|roles| {
						roles.len() <= MAX_EMOJI_ROLES
							&& roles.capacity() <= MAX_EMOJI_ROLES
							&& roles.iter().all(|role| role.0 != 0)
					})
			}
			Self::DeleteEmoji { id } => id.0 != 0,
			Self::CreateSticker {
				name,
				description,
				tags,
				filename,
				content_type,
				file,
			} => {
				name.capacity() <= 120
					&& description.capacity() <= 400
					&& tags.capacity() <= 800
					&& valid_sticker_fields(name, description, tags)
					&& filename.capacity() <= 128
					&& (1..=128).contains(&filename.len())
					&& filename.bytes().all(|byte| {
						byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
					}) && content_type.capacity() <= 32
					&& matches!(
						(content_type.as_str(), filename.rsplit('.').next()),
						("image/png", Some("png"))
							| ("image/gif", Some("gif"))
							| ("application/json", Some("json"))
					) && !file.is_empty()
					&& file.len() <= MAX_STICKER_FILE_BYTES
					&& file.capacity() <= MAX_STICKER_FILE_BYTES
			}
			Self::EditSticker {
				id,
				name,
				description,
				tags,
			} => {
				id.0 != 0
					&& name.capacity() <= 120
					&& description.capacity() <= 400
					&& tags.capacity() <= 800
					&& valid_sticker_fields(name, description, tags)
			}
			Self::DeleteSticker { id } => id.0 != 0,
			Self::CreateSound {
				name,
				emoji,
				emoji_id,
				volume,
				content_type,
				file,
			} => {
				name.capacity() <= 128
					&& valid_sound_fields(name, emoji)
					&& emoji.capacity() <= 64
					&& emoji_id.is_none_or(|id| id.0 != 0 && emoji.is_empty())
					&& *volume <= 100
					&& content_type.capacity() <= 32
					&& matches!(content_type.as_str(), "audio/mpeg" | "audio/ogg")
					&& !file.is_empty()
					&& file.len() <= MAX_SOUND_FILE_BYTES
					&& file.capacity() <= MAX_SOUND_FILE_BYTES
			}
			Self::EditSound {
				id,
				name,
				emoji,
				emoji_id,
				volume,
			} => {
				id.0 != 0
					&& name.capacity() <= 128
					&& *volume <= 100
					&& match emoji_id {
						crate::Patch::Value(custom) => {
							custom.0 != 0 && !matches!(emoji, crate::Patch::Value(_))
						}
						_ => true,
					} && match emoji {
					crate::Patch::Value(emoji) => {
						!emoji.is_empty()
							&& emoji.capacity() <= 64
							&& valid_sound_fields(name, emoji)
					}
					_ => valid_sound_fields(name, ""),
				}
			}
			Self::DeleteSound { id } => id.0 != 0,
			Self::LoadMembers(query) => query.valid(),
			Self::SetRole { user, role, .. } => user.0 != 0 && role.0 != 0,
			Self::SetNickname { user, nick } => {
				user.0 != 0
					&& nick.capacity() <= 128
					&& nick.chars().count() <= 32
					&& !nick.chars().any(char::is_control)
			}
			Self::Kick { user } => user.0 != 0,
			Self::Prune {
				days,
				include_roles,
				..
			} => {
				(1..=30).contains(days)
					&& include_roles.len() <= MAX_PRUNE_ROLES
					&& include_roles.capacity() <= MAX_PRUNE_ROLES
					&& include_roles.iter().all(|id| id.0 != 0)
			}
			_ => true,
		}
	}
}

fn text_patch_bytes(value: &crate::Patch<String>) -> usize {
	match value {
		crate::Patch::Value(value) => value.capacity(),
		_ => 0,
	}
}
fn role_edit_bytes(edit: &crate::server_roles::Edit) -> usize {
	edit.name.as_ref().map_or(0, String::capacity)
		+ text_patch_bytes(&edit.icon)
		+ text_patch_bytes(&edit.unicode_emoji)
}
pub enum Result {
	CommandPermissions(crate::command_permissions::Snapshot),
	Access(crate::server_access::Outcome),
	Community(crate::community_admin::Snapshot),
	AutoMod(crate::automod::Snapshot),
	Moderation(crate::moderation::Outcome),
	VoiceUpdated(Id),
	WebhookUrl(crate::server_integrations::WebhookUrl),
	AuditLog(crate::server_audit_log::Page),
	Integrations(crate::server_integrations::Snapshot),
	Invites(crate::server_invites::Snapshot),
	Extras(crate::server_extras::Result),
	Roles(crate::server_roles::Result),
	Emojis(Emojis),
	Stickers(Stickers),
	Sounds(Sounds),
	Members(Members),
	Member(Member),
	Kicked(Id),
	Pruned(Option<u64>),
	ChannelList(bool),
}
pub fn valid_emoji_name(name: &str) -> bool {
	(2..=32).contains(&name.len())
		&& name
			.bytes()
			.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}
pub fn valid_sticker_fields(name: &str, description: &str, tags: &str) -> bool {
	(2..=30).contains(&name.chars().count())
		&& !name.chars().any(char::is_control)
		&& (description.is_empty() || (2..=100).contains(&description.chars().count()))
		&& !description.chars().any(char::is_control)
		&& (1..=200).contains(&tags.chars().count())
		&& !tags.chars().any(char::is_control)
}
/// A 2 to 32 character name and at most one supported standard emoji.
pub fn valid_sound_fields(name: &str, emoji: &str) -> bool {
	(2..=32).contains(&name.chars().count())
		&& name.trim() == name
		&& !name.chars().any(char::is_control)
		&& emoji.len() <= 64
		&& !emoji.chars().any(|c| c.is_control() || c.is_whitespace())
		&& (emoji.is_empty() || standard_sound_emoji(emoji))
}
// Reuse the bundled Unicode palette, with no new dependency or retained cache.
// Matching the complete normalized sequence rejects text and multiple emoji while
// accepting variation selectors, modifiers, flags, keycaps and ZWJ sequences.
fn standard_sound_emoji(emoji: &str) -> bool {
	let mut normalized = [0u8; 64];
	let mut length = 0;
	for character in emoji.chars().filter(|character| *character != '\u{fe0f}') {
		length += character.encode_utf8(&mut normalized[length..]).len();
	}
	let key = std::str::from_utf8(&normalized[..length]).expect("normalized UTF-8");
	include_str!("../../../assets/twemoji/index.tsv")
		.lines()
		.any(|entry| {
			entry
				.split_once('\t')
				.is_some_and(|(value, _)| value == key)
		})
}
impl Member {
	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ self.user.heap_bytes()
			+ self.nick.as_ref().map_or(0, String::capacity)
			+ self.roles.capacity() * size_of::<Id>()
			+ self.invite_code.as_ref().map_or(0, String::capacity)
	}
	pub fn valid(&self) -> bool {
		self.user.id.0 != 0
			&& self.user.heap_bytes() <= 1024
			&& self.roles.len() <= permissions::MAX_MEMBER_ROLES
			&& self.roles.iter().all(|id| id.0 != 0)
			&& self.nick.as_ref().is_none_or(|nick| nick.len() <= 128)
			&& self
				.invite_code
				.as_ref()
				.is_none_or(|value| value.len() <= 128)
			&& [self.joined_at, self.unusual_dm_until, self.timeout_until]
				.into_iter()
				.all(|value| value.is_none_or(|value| (0..=i128::from(i64::MAX)).contains(&value)))
			&& self.bytes() <= 8192
	}
}
impl Result {
	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ match self {
				Self::Access(result) => result.bytes(),
				Self::Community(page) => page.bytes(),
				Self::AutoMod(page) => page.bytes(),
				Self::Moderation(outcome) => outcome.bytes(),
				Self::AuditLog(page) => page.bytes(),
				Self::WebhookUrl(url) => url.bytes(),
				Self::Integrations(snapshot) => snapshot.bytes(),
				Self::CommandPermissions(snapshot) => snapshot.bytes(),
				Self::Extras(result) => result.bytes(),
				Self::Roles(result) => result.bytes(),
				Self::Invites(snapshot) => snapshot.bytes(),
				Self::Emojis(page) => {
					page.items.capacity() * size_of::<Emoji>()
						+ page
							.items
							.iter()
							.map(|row| {
								row.emoji.heap_bytes()
									+ row.uploader.as_ref().map_or(0, User::heap_bytes)
							})
							.sum::<usize>()
				}
				Self::Stickers(page) => {
					page.items.capacity() * size_of::<Sticker>()
						+ page
							.items
							.iter()
							.map(|row| {
								row.sticker.heap_bytes()
									+ row.uploader.as_ref().map_or(0, User::heap_bytes)
							})
							.sum::<usize>()
				}
				Self::Sounds(page) => {
					page.items.capacity() * size_of::<Sound>()
						+ page
							.items
							.iter()
							.map(|row| {
								row.sound.heap_bytes()
									+ row.uploader.as_ref().map_or(0, User::heap_bytes)
							})
							.sum::<usize>()
				}
				Self::Members(page) => page.bytes(),
				Self::Member(member) => member.bytes(),
				_ => 0,
			}
	}
	pub fn valid(&self) -> bool {
		self.bytes() <= MAX_BYTES
			&& match self {
				Self::Access(result) => result.valid(),
				Self::Community(page) => page.valid(),
				Self::AutoMod(page) => page.valid(),
				Self::Moderation(outcome) => outcome.valid(),
				Self::AuditLog(page) => page.valid_response(),
				Self::Integrations(snapshot) => snapshot.valid(),
				Self::CommandPermissions(snapshot) => snapshot.valid(),
				Self::Roles(result) => result.valid(),
				Self::Invites(snapshot) => snapshot.valid(),
				Self::Emojis(page) => {
					page.items.len() <= crate::MAX_GUILD_EMOJIS
						&& page.items.capacity() * size_of::<CustomEmoji>()
							+ page
								.items
								.iter()
								.map(|row| row.emoji.heap_bytes())
								.sum::<usize>() <= crate::MAX_GUILD_EMOJI_BYTES
						&& page.items.iter().all(|row| {
							row.emoji.valid()
								&& row
									.uploader
									.as_ref()
									.is_none_or(|user| user.id.0 != 0 && user.heap_bytes() <= 1024)
						})
				}
				Self::Stickers(page) => {
					page.items.len() <= crate::MAX_GUILD_STICKERS
						&& page
							.limit
							.is_none_or(|limit| limit <= crate::MAX_GUILD_STICKERS)
						&& page
							.items
							.iter()
							.map(|row| row.sticker.heap_bytes() + size_of::<crate::Sticker>())
							.sum::<usize>() <= crate::MAX_STICKER_BYTES
						&& page.items.iter().enumerate().all(|(index, row)| {
							row.sticker.valid()
								&& row.sticker.guild_id.is_some()
								&& row.sticker.pack_id.is_none()
								&& matches!(row.sticker.format_type, 1..=4)
								&& !page.items[..index]
									.iter()
									.any(|other| other.sticker.id == row.sticker.id)
								&& row
									.uploader
									.as_ref()
									.is_none_or(|user| user.id.0 != 0 && user.heap_bytes() <= 1024)
						})
				}
				Self::Sounds(page) => {
					page.items.len() <= crate::soundboard::MAX_SOUNDS
						&& page
							.limit
							.is_none_or(|limit| limit <= crate::soundboard::MAX_SOUNDS)
						&& page.items.iter().enumerate().all(|(index, row)| {
							row.sound.valid()
								&& row.sound.guild.is_some()
								&& !page.items[..index]
									.iter()
									.any(|other| other.sound.id == row.sound.id)
								&& row
									.uploader
									.as_ref()
									.is_none_or(|user| user.id.0 != 0 && user.heap_bytes() <= 1024)
						})
				}
				Self::Members(page) => page.valid(),
				Self::Member(member) => member.valid(),
				Self::Kicked(id) | Self::VoiceUpdated(id) => id.0 != 0,
				_ => true,
			}
	}
}

impl Members {
	pub fn bytes(&self) -> usize {
		self.items.iter().map(Member::bytes).sum::<usize>()
			+ self.items.capacity().saturating_sub(self.items.len()) * size_of::<Member>()
			+ self.roles.capacity() * size_of::<Role>()
			+ self
				.roles
				.iter()
				.map(|role| role.role.heap_bytes())
				.sum::<usize>()
			+ self.features.capacity() * size_of::<String>()
			+ self.features.iter().map(String::capacity).sum::<usize>()
	}
	pub fn valid(&self) -> bool {
		self.bytes() <= MAX_BYTES
			&& self.items.len() <= PAGE_SIZE
			&& self.items.iter().all(Member::valid)
			&& self.roles.len() <= permissions::MAX_ROLES
			&& self
				.roles
				.iter()
				.all(|role| role.role.id.0 != 0 && role.role.name.len() <= 400)
			&& self.features.len() <= 256
			&& self.features.iter().all(|value| value.len() <= 128)
	}
}

#[cfg(test)]
mod sound_tests {
	use super::*;
	#[test]
	fn action_allocations_cover_nested_rules_permissions_roles_and_images() {
		assert_eq!(Action::LoadEmojis.heap_bytes(), 0);
		assert_eq!(Action::AuditLog(Default::default()).heap_bytes(), 0);
		let mut image = String::with_capacity(300_000);
		image.push_str("data:image/png;base64,AAAA");
		let capacity = image.capacity();
		assert_eq!(
			Action::Integrations(crate::server_integrations::Action::SetWebhookAvatar {
				scope: None,
				webhook: Id(7),
				avatar: crate::Patch::Value(image),
			})
			.heap_bytes(),
			capacity
		);

		let before = crate::automod::Settings {
			name: "Original".into(),
			..Default::default()
		};
		let mut after = before.clone();
		after.metadata.keywords = vec!["blocked word".into()];
		let reason = String::from("Reviewed rule");
		let expected = before.bytes() + after.bytes() + reason.capacity();
		assert_eq!(
			Action::AutoMod(crate::automod::Action::Edit {
				id: Id(4),
				before: Box::new(before),
				after: Box::new(after),
				reason,
			})
			.heap_bytes(),
			expected
		);

		let before = crate::command_permissions::Permissions {
			id: Id(4),
			overrides: Vec::with_capacity(20),
		};
		let after = crate::command_permissions::Permissions {
			id: Id(4),
			overrides: Vec::with_capacity(30),
		};
		let expected = (before.overrides.capacity() + after.overrides.capacity())
			* size_of::<crate::command_permissions::Override>();
		assert_eq!(
			Action::CommandPermissions(crate::command_permissions::Action::Save {
				application: Id(3),
				before,
				after
			})
			.heap_bytes(),
			expected
		);

		let before = crate::server_roles::Role {
			id: Id(4),
			name: "Role before editing".into(),
			unicode_emoji: Some("🦆".into()),
			..Default::default()
		};
		let mut name = String::with_capacity(128);
		name.push_str("Updated role");
		let expected = before.bytes() + name.capacity();
		assert_eq!(
			Action::Roles(crate::server_roles::Action::Edit {
				id: Id(4),
				before: Box::new(before),
				edit: crate::server_roles::Edit {
					name: Some(name),
					..Default::default()
				},
			})
			.heap_bytes(),
			expected
		);
	}
	#[test]
	fn sound_changes_require_one_supported_standard_emoji_before_dispatch() {
		for emoji in ["", "🦆", "❤️", "👍🏽", "🇨🇿", "1️⃣", "👨‍👩‍👧‍👦"]
		{
			assert!(valid_sound_fields("Air horn", emoji), "{emoji}");
		}
		for emoji in ["x", "ordinary text", "🦆🔥", "🦆\n", "\u{200d}", "❤︎"] {
			assert!(!valid_sound_fields("Air horn", emoji), "{emoji}");
			assert!(
				!Action::CreateSound {
					name: "Air horn".into(),
					emoji: emoji.into(),
					emoji_id: None,
					volume: 80,
					content_type: "audio/ogg".into(),
					file: b"OggS".to_vec()
				}
				.valid()
			);
			assert!(
				!Action::EditSound {
					id: Id(30),
					name: "Air horn".into(),
					emoji: crate::Patch::Value(emoji.into()),
					emoji_id: crate::Patch::Absent,
					volume: 80
				}
				.valid()
			);
		}
		// Custom guild emoji is accepted when Unicode emoji is empty/not set, and rejected if both are set.
		assert!(
			Action::CreateSound {
				name: "Air horn".into(),
				emoji: String::new(),
				emoji_id: Some(Id(42)),
				volume: 80,
				content_type: "audio/ogg".into(),
				file: b"OggS".to_vec(),
			}
			.valid()
		);
		assert!(
			!Action::CreateSound {
				name: "Air horn".into(),
				emoji: "🦆".into(),
				emoji_id: Some(Id(42)),
				volume: 80,
				content_type: "audio/ogg".into(),
				file: b"OggS".to_vec(),
			}
			.valid()
		);
		assert!(
			Action::RenameEmoji {
				id: Id(10),
				name: "wave".into(),
				roles: Some(vec![Id(20), Id(21)]),
			}
			.valid()
		);
		assert!(
			!Action::RenameEmoji {
				id: Id(10),
				name: "wave".into(),
				roles: Some(vec![Id(0)]),
			}
			.valid()
		);
	}
}
