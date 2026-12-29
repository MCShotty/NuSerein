//! Explicit, scoped emoji and member administration. One request is retained at a time.
use crate::{
	Command, State,
	auth::{AuthState, Failure},
};
use model::{
	Id, permissions as p,
	server_admin::{
		Action, Emojis, Members, Query, Result as Outcome, Sounds, Stickers, VoiceChange,
	},
};

pub struct Event {
	pub guild: Id,
	pub request: u64,
	pub result: Result<Outcome, Failure>,
}
pub const REVIEW_ROLES: u8 = 1;
pub const REVIEW_MESSAGES: u8 = 2;
pub const REVIEW_AUDIT: u8 = 4;
pub struct ReviewProgress {
	pub guild: Id,
	pub request: u64,
	pub review: Box<model::moderation::Review>,
	pub pending: u8,
}

/// Independently replaceable read families. Mutations never enter this scheduler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadKind {
	Panel,
	Settings,
	Community,
	Channel(Id),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadKey {
	pub generation: u64,
	pub kind: ReadKind,
	pub guild: Id,
	pub request: u64,
}
impl ReadKey {
	pub fn of(command: &Command, generation: u64) -> Option<Self> {
		let (kind, guild, request) = match command {
			Command::ServerAdmin {
				guild,
				request,
				action,
			} if !action.write() => (ReadKind::Panel, *guild, *request),
			Command::ServerSettings {
				guild,
				request,
				edit: None,
			} => (ReadKind::Settings, *guild, *request),
			Command::Community {
				guild,
				request,
				action,
				..
			} if !action.write() => (ReadKind::Community, *guild, *request),
			Command::ChannelAction {
				guild,
				channel,
				request,
				action: crate::channel_actions::Action::Load,
			} => (ReadKind::Channel(*channel), *guild, *request),
			_ => return None,
		};
		Some(Self {
			generation,
			kind,
			guild,
			request,
		})
	}
	pub fn rejected(self, failure: Failure) -> crate::Event {
		match self.kind {
			ReadKind::Panel => crate::Event::ServerAdmin(Event {
				guild: self.guild,
				request: self.request,
				result: Err(failure),
			}),
			ReadKind::Settings => crate::Event::ServerSettings(crate::server_settings::Event {
				guild: self.guild,
				request: self.request,
				result: Err(failure),
				refreshed: None,
			}),
			ReadKind::Community => crate::Event::Community(crate::community::Event {
				guild: self.guild,
				request: self.request,
				result: Err(failure),
			}),
			ReadKind::Channel(channel) => {
				crate::Event::ChannelAction(crate::channel_actions::Event::Finished {
					guild: self.guild,
					channel,
					request: self.request,
					result: Err(failure),
				})
			}
		}
	}
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadScopes(pub [Option<ReadKey>; 4]);
impl ReadScopes {
	pub fn contains(self, key: ReadKey) -> bool {
		self.0.contains(&Some(key))
	}
}

#[derive(Default)]
pub struct View {
	pub command_permissions: Option<model::command_permissions::Snapshot>,
	pub access: crate::server_access::View,
	pub community: Option<model::community_admin::Snapshot>,
	pub automod: Option<model::automod::Snapshot>,
	pub bans: Option<model::moderation::Bans>,
	/// The admitted filter of the retained page, not the current search input.
	pub bans_query: Option<String>,
	pub moderation_target: Option<model::server_admin::Member>,
	pub member_review: Option<model::moderation::Review>,
	pub member_review_loading: u8,
	pub bulk_report: Option<model::moderation::BulkReport>,
	pub bulk_started: Option<std::time::Instant>,
	/// Only an active operation may consume a Gateway completion.
	pub bulk_awaiting_completion: bool,
	webhook_url: Option<model::server_integrations::WebhookUrl>,
	pub audit_log: Option<model::server_audit_log::Page>,
	pub audit_query: Option<model::server_audit_log::Query>,
	pub audit_limit_reached: bool,
	pub integrations: Option<model::server_integrations::Snapshot>,
	pub invites: Option<model::server_invites::Snapshot>,
	pub vanity: Option<model::server_extras::VanityUrl>,
	pub widget: Option<model::server_extras::WidgetSettings>,
	pub templates: Option<model::server_extras::TemplatesSnapshot>,
	pub roles: Option<model::server_roles::Catalog>,
	pub selected_role: Option<Id>,
	pub member_role_filter: Option<Id>,
	pub guild: Option<Id>,
	pub emojis: Option<Emojis>,
	pub stickers: Option<Stickers>,
	pub sounds: Option<Sounds>,
	/// Another client changed this server's sounds since `sounds` was read.
	pub sounds_stale: bool,
	pub members: Option<Members>,
	// The shared member cache can also contain role-editor results. Only show it
	// as the Members roster once a general member search completed for `query`.
	member_page_current: bool,
	pub query: Query,
	pub pending: bool,
	pub saving: bool,
	pub error: Option<&'static str>,
	pub revision: u64,
	pub pruned: Option<u64>,
	pub needs_refresh: bool,
	permission_revision: u64,
	requested_permission_revision: u64,
	sequence: u64,
	action: Option<Action>,
	/// One boxed transport command, including payloads omitted from the reconciliation copy.
	transport_action_bytes: usize,
	prune_days: Option<u8>,
	prune_roles: Vec<Id>,
}
impl View {
	pub fn ban_read_pending(&self, guild: Id) -> bool {
		self.guild == Some(guild)
			&& self.pending
			&& matches!(
				self.action.as_ref(),
				Some(Action::Moderation(
					model::moderation::Action::Bans { .. }
						| model::moderation::Action::BanSearch { .. }
				))
			)
	}
	pub fn confirmed_member_query(&self, guild: Id) -> Option<&Query> {
		(self.guild == Some(guild) && self.member_page_current && self.members.is_some())
			.then_some(&self.query)
	}
	pub fn member_page(&self, guild: Id, query: &Query) -> Option<&Members> {
		self.confirmed_member_query(guild)
			.filter(|current| *current == query)?;
		self.members.as_ref()
	}
	/// Charge retained allocations and the independently executing transport copy.
	pub(crate) fn retained_action_bytes(&self) -> usize {
		self.action.as_ref().map_or(0, |action| {
			action
				.heap_bytes()
				.saturating_add(self.transport_action_bytes)
		})
	}
	pub(crate) fn transfer_pending(&self, guild: Id) -> bool {
		self.guild == Some(guild)
			&& self.pending
			&& matches!(
				self.action,
				Some(Action::Access(
					model::server_access::Action::Transfer { .. }
				))
			)
	}
	pub(crate) fn invalidate_community(&mut self) {
		self.permission_revision = self.permission_revision.wrapping_add(1);
		if matches!(self.action, Some(Action::Community(_))) {
			self.needs_refresh = true;
			self.error = Some(
				"Channels, roles or permissions changed; reload community settings before saving",
			);
		}
	}
	pub(crate) fn revoke_audit_access(&mut self) {
		self.audit_log = None;
		self.audit_query = None;
		self.audit_limit_reached = false;
		if matches!(self.action, Some(Action::AuditLog(_))) {
			self.reset();
		}
	}
	pub(crate) fn revoke_invite_access(&mut self) {
		self.invites = None;
		if matches!(self.action, Some(Action::Invites(_))) {
			self.reset();
		}
	}
	pub(crate) fn permissions_changed(&mut self, event: &crate::permissions::Event) {
		use crate::permissions::Event;
		let Some(active) = self.guild else {
			return;
		};
		let relevant = match event {
			Event::Snapshot(_) => true,
			Event::Guild(guild) => guild.id == active,
			Event::Role { guild, .. }
			| Event::RoleRemoved { guild, .. }
			| Event::Member { guild, .. }
			| Event::Owner { guild, .. }
			| Event::UnavailableGuild(guild) => *guild == active,
			Event::Members(members) => members.iter().any(|(guild, ..)| *guild == active),
			Event::Channel { guild, .. } => {
				guild.is_none_or(|guild| guild == active)
					&& (self.integrations.is_some()
						|| self.automod.is_some()
						|| self.member_review.is_some()
						|| self.community.is_some()
						|| matches!(
							self.action,
							Some(
								Action::Integrations(_) | Action::AutoMod(_) | Action::Community(_)
							)
						))
			}
		};
		if relevant {
			self.command_permissions = None;
			self.access.invalidate();
			self.automod = None;
			self.community = None;
			self.roles = None;
			self.invites = None;
			self.audit_log = None;
			self.audit_query = None;
			self.audit_limit_reached = false;
			self.integrations = None;
			self.vanity = None;
			self.widget = None;
			self.templates = None;
			self.bans = None;
			self.bans_query = None;
			self.moderation_target = None;
			self.member_review = None;
			self.member_review_loading = 0;
			self.bulk_report = None;
			self.bulk_started = None;
			self.bulk_awaiting_completion = false;
			self.webhook_url = None;
			self.permission_revision = self.permission_revision.wrapping_add(1);
		}
	}
	pub(crate) fn reset(&mut self) {
		*self = Self {
			sequence: self.sequence.wrapping_add(1),
			revision: self.revision.wrapping_add(1),
			..Self::default()
		};
	}
}
impl State {
	/// Host publishes this after state/UI changes; closing a page retires only reads.
	pub fn admin_read_scopes(&self) -> ReadScopes {
		if !self.demo && (self.auth != AuthState::Authenticated || !self.gateway_connected) {
			return ReadScopes::default();
		}
		let panel = (self.server_admin.pending && !self.server_admin.saving)
			.then_some(self.server_admin.guild)
			.flatten()
			.map(|guild| ReadKey {
				generation: self.generation,
				kind: ReadKind::Panel,
				guild,
				request: self.server_admin.sequence,
			});
		let settings = self
			.server_settings
			.read_request()
			.map(|(guild, request)| ReadKey {
				generation: self.generation,
				kind: ReadKind::Settings,
				guild,
				request,
			});
		let community = self
			.community
			.read_request()
			.map(|(guild, request)| ReadKey {
				generation: self.generation,
				kind: ReadKind::Community,
				guild,
				request,
			});
		let channel =
			self.channel_actions
				.settings_read_request()
				.map(|(guild, channel, request)| ReadKey {
					generation: self.generation,
					kind: ReadKind::Channel(channel),
					guild,
					request,
				});
		ReadScopes([panel, settings, community, channel])
	}
	/// Leaving a settings destination cancels its read without disturbing saved data or writes.
	pub fn retire_server_admin_read(&mut self) {
		if !self.server_admin.saving {
			if self.server_admin.pending {
				self.server_admin.pending = false;
				self.server_admin.action = None;
				self.server_admin.sequence = self.server_admin.sequence.wrapping_add(1);
			}
			self.server_admin.error = None;
		}
	}
	pub fn can_moderate_voice(
		&self,
		guild: Id,
		channel: Id,
		user: Id,
		change: VoiceChange,
	) -> bool {
		if !self.user.as_ref().is_some_and(|own| own.id != user)
			|| !self.voice.roster.iter().any(|entry| {
				entry.guild == guild && entry.channel == channel && entry.participant.user == user
			}) || !self
			.channel(channel)
			.is_some_and(|source| source.guild == Some(guild) && matches!(source.kind, 2 | 13))
			|| !self.can_view(channel)
		{
			return false;
		}
		let permission = match change {
			VoiceChange::Mute(_) => p::MUTE_MEMBERS,
			VoiceChange::Deafen(_) => p::DEAFEN_MEMBERS,
			VoiceChange::Move(_) => p::MOVE_MEMBERS,
		};
		self.permission(channel, permission) == Some(true)
			&& match change {
				VoiceChange::Move(Some(to)) => {
					to != channel
						&& self.channel(to).is_some_and(|target| {
							target.guild == Some(guild) && matches!(target.kind, 2 | 13)
						}) && self.can_view(to)
						&& self.permission(to, p::CONNECT) == Some(true)
				}
				_ => true,
			}
	}

	pub(crate) fn can_retain_channel_integrations(&self, guild: Id) -> bool {
		let scope = match &self.server_admin.action {
			Some(Action::Integrations(action)) => action.scope(),
			_ => self
				.server_admin
				.integrations
				.as_ref()
				.and_then(|page| page.channel),
		};
		scope.is_some_and(|channel| self.can_manage_webhook_channel(guild, channel))
	}
	pub fn can_open_invite_settings(&self, guild: Id) -> bool {
		self.can_manage_guild(guild)
	}
	pub fn can_open_channel_invites(&self, guild: Id, channel: Id) -> bool {
		self.channel(channel).is_some_and(|row| {
			row.guild == Some(guild) && matches!(row.kind, 0 | 2 | 5 | 13 | 15 | 16)
		}) && self.can_manage_channel(channel)
	}
	pub(crate) fn can_retain_channel_invites(&self, guild: Id) -> bool {
		let scope = match &self.server_admin.action {
			Some(Action::Invites(action)) => action.scope(),
			_ => self
				.server_admin
				.invites
				.as_ref()
				.and_then(|page| page.channel),
		};
		scope.is_some_and(|channel| self.can_open_channel_invites(guild, channel))
	}
	pub fn can_revoke_invite(&self, guild: Id, channel: Option<Id>, code: &str) -> bool {
		let allowed = match channel {
			Some(channel) => self.can_open_channel_invites(guild, channel),
			None => self.can_open_invite_settings(guild),
		};
		allowed
			&& self.server_admin.guild == Some(guild)
			&& model::server_invites::valid_code(code)
			&& self.server_admin.invites.as_ref().is_some_and(|page| {
				page.guild == guild
					&& page.channel == channel
					&& page.items.iter().any(|invite| invite.code == code)
			})
	}
	pub fn can_revoke_guild_invite(&self, guild: Id, code: &str) -> bool {
		self.can_revoke_invite(guild, None, code)
	}
	pub fn can_pause_guild_invites(&self, guild: Id) -> bool {
		self.can_open_invite_settings(guild)
			&& self.server_admin.guild == Some(guild)
			&& self
				.server_admin
				.invites
				.as_ref()
				.is_some_and(|page| page.guild == guild && page.channel.is_none())
	}
	pub fn can_edit_vanity_url(&self, guild: Id) -> bool {
		self.can_manage_guild(guild)
			&& self.guild_has_feature(guild, model::GUILD_FEATURE_VANITY_URL)
	}
	fn extras_action_allowed(&self, guild: Id, action: &model::server_extras::Action) -> bool {
		use model::server_extras::Action as ExtrasAction;
		match action {
			ExtrasAction::LoadVanity => self.can_manage_guild(guild),
			ExtrasAction::SaveVanity { .. } => self.can_edit_vanity_url(guild),
			ExtrasAction::LoadWidget => self.can_manage_guild(guild),
			ExtrasAction::SaveWidget { channel_id, .. } => {
				self.can_manage_guild(guild)
					&& channel_id.is_none_or(|id| {
						self.channel(id)
							.is_some_and(|ch| ch.guild == Some(guild) && ch.kind != 4)
					})
			}
			ExtrasAction::LoadTemplates
			| ExtrasAction::CreateTemplate { .. }
			| ExtrasAction::SyncTemplate { .. }
			| ExtrasAction::DeleteTemplate { .. } => self.can_manage_guild(guild),
		}
	}
	fn invite_action_allowed(&self, guild: Id, action: &model::server_invites::Action) -> bool {
		match action {
			model::server_invites::Action::Load { channel: None } => {
				self.can_open_invite_settings(guild)
			}
			model::server_invites::Action::Load {
				channel: Some(channel),
			} => self.can_open_channel_invites(guild, *channel),
			model::server_invites::Action::Revoke { channel, code } => {
				self.can_revoke_invite(guild, *channel, code)
			}
			model::server_invites::Action::SetPaused { .. } => self.can_pause_guild_invites(guild),
		}
	}
	pub fn guild_permission(&self, guild: Id, bits: u128) -> bool {
		let Some(user) = &self.user else {
			return false;
		};
		let Some(metadata) = self.permissions.guilds.get(&guild) else {
			return false;
		};
		self.guild(guild).is_some()
			&& self
				.permissions
				.effective(Id(0), metadata, user.id, Some(&[]), Self::permission_time())
				.is_some_and(|value| value & bits == bits)
	}
	pub fn can_open_emoji_settings(&self, guild: Id) -> bool {
		self.guild_permission(guild, p::MANAGE_GUILD_EXPRESSIONS)
			|| self.guild_permission(guild, p::CREATE_GUILD_EXPRESSIONS)
	}
	pub fn can_create_guild_emoji(&self, guild: Id) -> bool {
		self.guild_permission(guild, p::CREATE_GUILD_EXPRESSIONS)
	}
	pub fn can_edit_guild_emoji(&self, guild: Id, id: Id) -> bool {
		if self.server_admin.guild != Some(guild) {
			return false;
		}
		let Some(row) = self
			.server_admin
			.emojis
			.as_ref()
			.and_then(|page| page.items.iter().find(|row| row.emoji.id == id))
		else {
			return false;
		};
		!row.emoji.managed
			&& (self.guild_permission(guild, p::MANAGE_GUILD_EXPRESSIONS)
				|| (self.can_create_guild_emoji(guild)
					&& row
						.uploader
						.as_ref()
						.zip(self.user.as_ref())
						.is_some_and(|(uploader, user)| uploader.id == user.id)))
	}
	pub fn can_open_sticker_settings(&self, guild: Id) -> bool {
		self.guild_permission(guild, p::MANAGE_GUILD_EXPRESSIONS)
			|| self.guild_permission(guild, p::CREATE_GUILD_EXPRESSIONS)
	}
	pub fn can_create_guild_sticker(&self, guild: Id) -> bool {
		self.guild_permission(guild, p::CREATE_GUILD_EXPRESSIONS)
	}
	pub fn can_edit_guild_sticker(&self, guild: Id, id: Id) -> bool {
		if self.server_admin.guild != Some(guild) {
			return false;
		}
		let Some(row) = self
			.server_admin
			.stickers
			.as_ref()
			.and_then(|page| page.items.iter().find(|row| row.sticker.id == id))
		else {
			return false;
		};
		self.guild_permission(guild, p::MANAGE_GUILD_EXPRESSIONS)
			|| (self.can_create_guild_sticker(guild)
				&& row
					.uploader
					.as_ref()
					.zip(self.user.as_ref())
					.is_some_and(|(uploader, user)| uploader.id == user.id))
	}
	pub fn can_open_sound_settings(&self, guild: Id) -> bool {
		self.guild_permission(guild, p::MANAGE_GUILD_EXPRESSIONS)
			|| self.guild_permission(guild, p::CREATE_GUILD_EXPRESSIONS)
	}
	pub fn can_create_guild_sound(&self, guild: Id) -> bool {
		self.guild_permission(guild, p::CREATE_GUILD_EXPRESSIONS)
	}
	/// Managers edit any sound; creators only the sounds they uploaded.
	pub fn can_edit_guild_sound(&self, guild: Id, id: Id) -> bool {
		if self.server_admin.guild != Some(guild) {
			return false;
		}
		let Some(row) = self
			.server_admin
			.sounds
			.as_ref()
			.and_then(|page| page.items.iter().find(|row| row.sound.id == id))
		else {
			return false;
		};
		self.guild_permission(guild, p::MANAGE_GUILD_EXPRESSIONS)
			|| (self.can_create_guild_sound(guild)
				&& row
					.uploader
					.as_ref()
					.zip(self.user.as_ref())
					.is_some_and(|(uploader, user)| uploader.id == user.id))
	}
	fn sound_action_allowed(&self, guild: Id, action: &Action) -> bool {
		match action {
			Action::LoadSounds => self.can_open_sound_settings(guild),
			Action::CreateSound { .. } => self.can_create_guild_sound(guild),
			Action::EditSound { id, .. } | Action::DeleteSound { id } => {
				self.can_edit_guild_sound(guild, *id)
			}
			_ => false,
		}
	}
	pub fn can_open_member_settings(&self, guild: Id) -> bool {
		self.can_manage_guild(guild)
	}
	pub(super) fn admin_member(&self, guild: Id, user: Id) -> Option<&model::server_admin::Member> {
		(self.server_admin.guild == Some(guild)).then_some(())?;
		self.server_admin
			.moderation_target
			.as_ref()
			.filter(|member| member.user.id == user)
			.or_else(|| {
				self.server_admin
					.members
					.as_ref()
					.and_then(|page| page.items.iter().find(|member| member.user.id == user))
			})
	}

	pub(super) fn above_admin_member(&self, guild: Id, user: Id) -> bool {
		let Some(actor) = self.user.as_ref().map(|user| user.id) else {
			return false;
		};
		let Some(metadata) = self.permissions.guilds.get(&guild) else {
			return false;
		};
		let Some(owner) = metadata.owner else {
			return false;
		};
		if user == actor || user == owner {
			return false;
		}
		let Some(member) = self.admin_member(guild, user) else {
			return false;
		};
		if actor == owner {
			return true;
		}
		let Some(roles) = metadata.roles.as_ref() else {
			return false;
		};
		let Some(own) = metadata.member.as_ref() else {
			return false;
		};
		let highest = |ids: &[Id]| -> Option<&p::Role> {
			let everyone = roles.iter().find(|role| role.id == guild)?;
			let mut highest = everyone;
			for id in ids {
				let role = roles.iter().find(|role| role.id == *id)?;
				if role.cmp_hierarchy(highest).is_gt() {
					highest = role;
				}
			}
			Some(highest)
		};
		highest(&own.roles)
			.zip(highest(&member.roles))
			.is_some_and(|(own, target)| own.cmp_hierarchy(target).is_gt())
	}
	pub fn can_kick_guild_member(&self, guild: Id, user: Id) -> bool {
		self.guild_permission(guild, p::KICK_MEMBERS) && self.above_admin_member(guild, user)
	}
	pub fn can_edit_guild_nickname(&self, guild: Id, user: Id) -> bool {
		if self.user.as_ref().is_some_and(|own| own.id == user) {
			self.guild_permission(guild, p::CHANGE_NICKNAME)
		} else {
			self.guild_permission(guild, p::MANAGE_NICKNAMES)
				&& self.above_admin_member(guild, user)
		}
	}
	pub fn can_edit_member_role(&self, guild: Id, user: Id, role: Id) -> bool {
		let own = self.user.as_ref().is_some_and(|actor| actor.id == user);
		if !self.guild_permission(guild, p::MANAGE_ROLES)
			|| (!own && !self.above_admin_member(guild, user))
			|| self.admin_member(guild, user).is_none()
			|| role == guild
		{
			return false;
		}
		let managed = self
			.server_admin
			.members
			.as_ref()
			.and_then(|page| page.roles.iter().find(|row| row.role.id == role))
			.map(|row| row.managed)
			.or_else(|| {
				self.server_admin
					.member_review
					.as_ref()
					.filter(|review| review.guild == guild)
					.and_then(|review| review.roles.iter().find(|row| row.role.id == role))
					.map(|row| row.managed)
			})
			.or_else(|| {
				self.server_admin
					.roles
					.as_ref()
					.filter(|catalog| catalog.guild == guild)
					.and_then(|catalog| catalog.items.iter().find(|row| row.id == role))
					.map(|row| row.managed)
			});
		if managed != Some(false) {
			return false;
		}
		let Some(metadata) = self.permissions.guilds.get(&guild) else {
			return false;
		};
		let Some(current_role) = metadata
			.roles
			.as_ref()
			.and_then(|roles| roles.iter().find(|current| current.id == role))
		else {
			return false;
		};
		if self
			.user
			.as_ref()
			.is_some_and(|user| metadata.owner == Some(user.id))
		{
			return true;
		}
		let Some(own) = metadata.member.as_ref() else {
			return false;
		};
		metadata.roles.as_ref().is_some_and(|roles| {
			roles
				.iter()
				.filter(|role| own.roles.contains(&role.id))
				.any(|role| role.cmp_hierarchy(current_role).is_gt())
		})
	}
	pub fn can_prune_guild(&self, guild: Id) -> bool {
		if self.server_admin.guild != Some(guild) {
			return false;
		}
		let Some(page) = &self.server_admin.members else {
			return false;
		};
		if page
			.features
			.iter()
			.any(|feature| feature == "PRUNE_REQUIRES_ADMIN")
		{
			self.guild_permission(guild, p::ADMINISTRATOR)
		} else {
			self.guild_permission(guild, p::MANAGE_GUILD | p::KICK_MEMBERS)
		}
	}
	pub fn can_show_members_in_channel_list(&self, guild: Id) -> bool {
		self.can_manage_guild(guild)
			&& self.server_admin.guild == Some(guild)
			&& self
				.server_admin
				.members
				.as_ref()
				.is_some_and(|page| page.show_in_channel_list.is_some())
	}
	pub fn server_members_shortcut(&self, guild: Id) -> bool {
		self.can_open_member_settings(guild)
			&& self.server_members_shortcuts.get(&guild) == Some(&true)
	}
	pub fn server_admin_action_allowed(&self, guild: Id, action: &Action) -> bool {
		if !action.valid() {
			return false;
		}
		match action {
			Action::Voice {
				user,
				channel,
				change,
			} => self.can_moderate_voice(guild, *channel, *user, *change),
			Action::Access(action) => self.access_action_allowed(guild, action),
			Action::Community(action) => self.community_admin_action_allowed(guild, action),
			Action::AutoMod(action) => self.automod_action_allowed(guild, action),
			Action::Moderation(action) => self.moderation_action_allowed(guild, action),
			Action::AuditLog(query) => self.audit_log_action_allowed(guild, query),
			Action::Roles(action) => self.role_action_allowed(guild, action),
			Action::Invites(action) => self.invite_action_allowed(guild, action),
			Action::Extras(action) => self.extras_action_allowed(guild, action),
			Action::Integrations(action) => self.integration_action_allowed(guild, action),
			Action::CommandPermissions(action) => {
				self.command_permissions_action_allowed(guild, action)
			}
			Action::LoadEmojis => self.can_open_emoji_settings(guild),
			Action::CreateEmoji { .. } => self.can_create_guild_emoji(guild),
			Action::RenameEmoji { id, roles, .. } => {
				self.can_edit_guild_emoji(guild, *id)
					&& roles
						.as_ref()
						.is_none_or(|roles| roles.iter().all(|role| *role != guild))
			}
			Action::DeleteEmoji { id } => self.can_edit_guild_emoji(guild, *id),
			Action::LoadStickers => self.can_open_sticker_settings(guild),
			Action::CreateSticker { .. } => self.can_create_guild_sticker(guild),
			Action::EditSticker { id, .. } | Action::DeleteSticker { id } => {
				self.can_edit_guild_sticker(guild, *id)
			}
			Action::LoadSounds
			| Action::CreateSound { .. }
			| Action::EditSound { .. }
			| Action::DeleteSound { .. } => self.sound_action_allowed(guild, action),
			Action::LoadMembers(_) => self.can_open_member_settings(guild),
			Action::SetRole { user, role, .. } => self.can_edit_member_role(guild, *user, *role),
			Action::SetNickname { user, .. } => self.can_edit_guild_nickname(guild, *user),
			Action::Kick { user } => self.can_kick_guild_member(guild, *user),
			Action::Prune {
				days,
				include_roles,
				execute,
			} => {
				self.can_prune_guild(guild)
					&& (!execute
						|| (self.server_admin.prune_days == Some(*days)
							&& self.server_admin.prune_roles == *include_roles
							&& self.server_admin.pruned.is_some()))
			}
			Action::ShowMembers { .. } => self.can_show_members_in_channel_list(guild),
		}
	}
	pub fn request_server_admin(&mut self, guild: Id, mut action: Action) -> Option<Command> {
		match &mut action {
			Action::Roles(action) => action.normalize(),
			Action::Invites(action) => action.normalize(),
			Action::Extras(action) => action.normalize(),
			Action::Integrations(action) => action.normalize(),
			Action::Prune { include_roles, .. } => {
				include_roles.retain(|id| id.0 != 0);
				include_roles.sort_unstable();
				include_roles.dedup();
				include_roles.truncate(model::server_admin::MAX_PRUNE_ROLES);
				include_roles.shrink_to_fit();
			}
			Action::LoadMembers(query) => query.search.shrink_to_fit(),
			Action::SetNickname { nick, .. } => nick.shrink_to_fit(),
			Action::CreateEmoji { name, image } => {
				name.shrink_to_fit();
				image.shrink_to_fit();
			}
			Action::RenameEmoji { name, roles, .. } => {
				name.shrink_to_fit();
				if let Some(roles) = roles {
					roles.retain(|id| id.0 != 0 && *id != guild);
					roles.sort_unstable();
					roles.dedup();
					roles.truncate(model::server_admin::MAX_EMOJI_ROLES);
					roles.shrink_to_fit();
				}
			}
			Action::CreateSticker {
				name,
				description,
				tags,
				filename,
				content_type,
				file,
			} => {
				name.shrink_to_fit();
				description.shrink_to_fit();
				tags.shrink_to_fit();
				filename.shrink_to_fit();
				content_type.shrink_to_fit();
				file.shrink_to_fit();
			}
			Action::EditSticker {
				name,
				description,
				tags,
				..
			} => {
				name.shrink_to_fit();
				description.shrink_to_fit();
				tags.shrink_to_fit();
			}
			Action::CreateSound {
				name,
				emoji,
				content_type,
				file,
				..
			} => {
				name.shrink_to_fit();
				emoji.shrink_to_fit();
				content_type.shrink_to_fit();
				file.shrink_to_fit();
			}
			Action::EditSound { name, emoji, .. } => {
				name.shrink_to_fit();
				if let model::Patch::Value(emoji) = emoji {
					emoji.shrink_to_fit();
				}
			}
			_ => {}
		}
		if self.server_admin.saving
			|| (self.server_admin.pending && action.write())
			|| self.server_settings.saving
			|| (self.server_admin.needs_refresh
				&& action.write()
				&& !matches!(action, Action::Voice { .. }))
			|| !self.server_admin_action_allowed(guild, &action)
			|| (!self.demo && (self.auth != AuthState::Authenticated || !self.gateway_connected))
		{
			return None;
		}
		if self.server_admin.guild != Some(guild) {
			self.server_admin.reset();
		}
		if matches!(action, Action::LoadSounds) {
			self.server_admin.sounds_stale = false;
		}
		if matches!(
			action,
			Action::Moderation(model::moderation::Action::Member(_))
		) {
			self.server_admin.moderation_target = None;
		}
		if let Action::AuditLog(query) = &action {
			if query.before.is_none() {
				self.server_admin.audit_log = None;
				self.server_admin.audit_limit_reached = false;
			}
			self.server_admin.audit_query = Some(query.clone());
		}
		if let Action::LoadMembers(query) = &action {
			self.server_admin.member_page_current &= &self.server_admin.query == query;
			self.server_admin.query = query.clone();
			self.server_admin.member_role_filter = None;
		} else if let Action::Roles(model::server_roles::Action::Members { role, query }) = &action
		{
			self.server_admin.member_page_current = false;
			self.server_admin.query = query.clone();
			self.server_admin.member_role_filter = *role;
		}
		if let Action::Moderation(model::moderation::Action::BulkBan { users, .. }) = &action {
			let mut report = model::moderation::BulkReport::pending(users);
			report.accepted = false;
			self.server_admin.bulk_report = Some(report);
			self.server_admin.bulk_started = Some(std::time::Instant::now());
			self.server_admin.bulk_awaiting_completion = true;
		}
		if let Action::Moderation(model::moderation::Action::Review { audit, .. }) = &action {
			self.server_admin.member_review = None;
			self.server_admin.member_review_loading =
				REVIEW_ROLES | REVIEW_MESSAGES | if *audit { REVIEW_AUDIT } else { 0 };
		}
		self.server_admin.webhook_url = None;
		if matches!(
			action,
			Action::Access(model::server_access::Action::Interview { .. })
		) {
			self.server_admin.access.interview = None;
		}
		self.server_admin.guild = Some(guild);
		self.server_admin.sequence = self.server_admin.sequence.wrapping_add(1);
		self.server_admin.pending = true;
		self.server_admin.requested_permission_revision = self.server_admin.permission_revision;
		if matches!(
			action,
			Action::Access(
				model::server_access::Action::Applications { .. }
					| model::server_access::Action::Application(_)
			)
		) {
			self.server_admin.access.requested_applications_revision =
				self.server_admin.access.applications_revision;
		}
		self.server_admin.saving = action.write();
		self.server_admin.error = None;
		let mut retained = action.clone();
		if let Action::CreateEmoji { image, .. } = &mut retained {
			*image = String::new();
		} else if let Action::CreateSticker { file, .. } | Action::CreateSound { file, .. } =
			&mut retained
		{
			file.clear();
			file.shrink_to_fit();
		} else if let Action::Roles(
			model::server_roles::Action::Create(edit)
			| model::server_roles::Action::Edit { edit, .. },
		) = &mut retained
		{
			edit.icon = model::Patch::Absent;
		}
		self.server_admin.transport_action_bytes =
			size_of::<Action>().saturating_add(action.heap_bytes());
		self.server_admin.action = Some(retained);
		self.enforce_admin_budget();
		if !self.server_admin.pending {
			return None;
		}
		Some(Command::ServerAdmin {
			guild,
			request: self.server_admin.sequence,
			action: Box::new(action),
		})
	}
	pub fn server_admin_command_allowed(&self, guild: Id, request: u64, action: &Action) -> bool {
		self.server_admin.guild == Some(guild)
			&& self.server_admin.sequence == request
			&& self.server_admin.pending
			&& self.server_admin.requested_permission_revision
				== self.server_admin.permission_revision
			&& self.server_admin_action_allowed(guild, action)
	}
	/// Consume a ready URL only while the same permission-scoped settings remain open.
	pub fn take_webhook_url(
		&mut self,
		guild: Id,
		scope: Option<Id>,
	) -> Option<model::server_integrations::WebhookUrl> {
		let url = self.server_admin.webhook_url.take()?;
		let action = model::server_integrations::Action::CopyWebhookUrl {
			scope,
			webhook: url.webhook,
			channel: url.channel,
		};
		(url.guild == guild
			&& (self.demo || (self.auth == AuthState::Authenticated && self.gateway_connected))
			&& self.integration_action_allowed(guild, &action))
		.then_some(url)
	}
	/// Fence an in-flight copy without discarding the integration metadata.
	pub fn clear_webhook_url(&mut self) {
		self.server_admin.webhook_url = None;
		if matches!(
			self.server_admin.action,
			Some(Action::Integrations(
				model::server_integrations::Action::CopyWebhookUrl { .. }
			))
		) {
			self.server_admin.action = None;
			self.server_admin.pending = false;
			self.server_admin.sequence = self.server_admin.sequence.wrapping_add(1);
		}
	}
	/// Retire only the drawer's read, keeping unrelated server settings and selections intact.
	pub(crate) fn invalidate_member_review(&mut self, event: &crate::Event) {
		let Some(review) = &mut self.server_admin.member_review else {
			return;
		};
		match event {
			crate::Event::Patch(patch)
				if review
					.messages
					.iter()
					.any(|row| row.channel == patch.channel && row.id == patch.id) =>
			{
				review.messages.clear();
				review.messages_error = Some("Messages changed. Refresh to view current content.");
			}
			crate::Event::Disconnected | crate::Event::Resync | crate::Event::Failure(_) => {
				self.server_admin.member_review = None;
			}
			crate::Event::DeleteBulk { channel, ids } => review
				.messages
				.retain(|row| row.channel != *channel || !ids.contains(&row.id)),
			crate::Event::Delete { channel, id } => review
				.messages
				.retain(|row| row.channel != *channel || row.id != *id),
			crate::Event::Unavailable(channel) => {
				review.messages.retain(|row| row.channel != *channel)
			}
			_ => {}
		}
	}
	pub fn close_member_review(&mut self) {
		self.server_admin.member_review = None;
		self.server_admin.member_review_loading = 0;
		if matches!(
			self.server_admin.action,
			Some(Action::Moderation(model::moderation::Action::Review { .. }))
		) {
			self.server_admin.action = None;
			self.server_admin.pending = false;
			self.server_admin.sequence = self.server_admin.sequence.wrapping_add(1);
		}
	}
	pub(crate) fn apply_member_review_progress(&mut self, progress: ReviewProgress) {
		if self.server_admin.guild != Some(progress.guild)
			|| self.server_admin.sequence != progress.request
			|| !self.server_admin.pending
			|| self.server_admin.saving
			|| self.server_admin.requested_permission_revision
				!= self.server_admin.permission_revision
			|| progress.pending & !self.server_admin.member_review_loading != 0
			|| !progress.review.valid()
		{
			return;
		}
		let Some(Action::Moderation(model::moderation::Action::Review {
			user,
			channel,
			audit,
		})) = &self.server_admin.action
		else {
			return;
		};
		if progress.review.guild != progress.guild
			|| progress.review.member.user.id != *user
			|| progress.review.channel != *channel
			|| (!audit
				&& (!progress.review.audit.is_empty() || progress.pending & REVIEW_AUDIT != 0))
			|| !self.moderation_action_allowed(
				progress.guild,
				&model::moderation::Action::Review {
					user: *user,
					channel: *channel,
					audit: *audit,
				},
			) {
			return;
		}
		let completed = !self.server_admin.member_review_loading;
		self.server_admin.member_review_loading = progress.pending;
		self.install_member_review(progress.guild, *progress.review, completed);
		self.server_admin.revision = self.server_admin.revision.wrapping_add(1);
	}
	fn install_member_review(
		&mut self,
		guild: Id,
		mut review: model::moderation::Review,
		completed: u8,
	) {
		// Later section snapshots cannot revive an excerpt retired by an intervening edit/delete.
		if let Some(current) = &mut self.server_admin.member_review
			&& current.guild == review.guild
			&& current.channel == review.channel
			&& current.member.user.id == review.member.user.id
		{
			if completed & REVIEW_MESSAGES != 0 {
				review.messages = std::mem::take(&mut current.messages);
				review.messages_error = current.messages_error;
			}
			if completed & REVIEW_AUDIT != 0 {
				review.audit = std::mem::take(&mut current.audit);
				review.audit_window = current.audit_window;
				review.audit_error = current.audit_error;
			}
		}

		review.messages.retain(|row| {
			self.channel(row.channel)
				.is_some_and(|channel| channel.guild == Some(guild))
				&& self.can_view(row.channel)
		});
		if !self.guild_permission(guild, p::VIEW_AUDIT_LOG) {
			review.audit.clear();
			review.audit_window = None;
		}
		self.server_admin.moderation_target = Some(review.member.clone());
		self.server_admin.member_review = Some(review);
	}
	pub fn expire_bulk_moderation(&mut self) {
		if self
			.server_admin
			.bulk_started
			.is_some_and(|started| started.elapsed() >= std::time::Duration::from_secs(30))
		{
			if let Some(report) = &mut self.server_admin.bulk_report {
				for (_, status) in &mut report.users {
					if *status == model::moderation::BanStatus::Pending {
						*status = model::moderation::BanStatus::Unknown;
					}
				}
			}
			self.server_admin.bulk_started = None;
		}
	}
	pub fn dismiss_bulk_moderation(&mut self) {
		if !self.server_admin.pending {
			self.server_admin.bulk_report = None;
			self.server_admin.bulk_started = None;
			self.server_admin.bulk_awaiting_completion = false;
		}
	}
	pub fn apply_bulk_moderation(&mut self, guild: Id, report: model::moderation::BulkReport) {
		if !self.server_admin.bulk_awaiting_completion
			|| self.server_admin.guild != Some(guild)
			|| !self.can_view_guild_bans(guild)
			|| !report.valid()
		{
			return;
		}
		if report.users.iter().any(|(_, status)| {
			!matches!(
				status,
				model::moderation::BanStatus::Banned | model::moderation::BanStatus::Failed
			)
		}) {
			return;
		}
		let Some(current) = &self.server_admin.bulk_report else {
			return;
		};
		let targets: Vec<_> = current.users.iter().map(|(id, _)| *id).collect();
		if !report.matches(&targets) {
			return;
		}
		if let Some(page) = &mut self.server_admin.members {
			let before = page.items.len();
			page.items.retain(|member| {
				!report.users.iter().any(|(id, status)| {
					*id == member.user.id && *status == model::moderation::BanStatus::Banned
				})
			});
			page.total = page
				.total
				.saturating_sub((before - page.items.len()) as u64);
		}
		self.server_admin.bulk_report = Some(report);
		self.server_admin.bulk_started = None;
		self.server_admin.bulk_awaiting_completion = false;
		self.server_admin.revision = self.server_admin.revision.wrapping_add(1);
	}
	pub fn close_server_admin(&mut self) {
		if !self.server_admin.saving {
			self.server_admin.reset();
		}
	}
	pub(crate) fn cancel_server_admin(&mut self) {
		self.server_admin.webhook_url = None;
		self.server_admin.member_review = None;
		self.server_admin.member_review_loading = 0;
		if !self.server_admin.saving {
			self.server_admin.roles = None;
			self.server_admin.invites = None;
			self.server_admin.audit_log = None;
			self.server_admin.audit_query = None;
			self.server_admin.audit_limit_reached = false;
			self.server_admin.integrations = None;
			self.server_admin.bans = None;
			self.server_admin.bans_query = None;
			self.server_admin.emojis = None;
			self.server_admin.stickers = None;
			self.server_admin.sounds = None;
			self.server_admin.members = None;
			self.server_admin.member_page_current = false;
			self.server_admin.automod = None;
			self.server_admin.community = None;
			self.server_admin.vanity = None;
			self.server_admin.widget = None;
			self.server_admin.templates = None;
			self.server_admin.command_permissions = None;
			self.server_admin.needs_refresh |= self.server_admin.guild.is_some();
		}
		if self.server_admin.pending {
			if self.server_admin.saving
				&& matches!(self.server_admin.action, Some(Action::Community(_)))
			{
				self.server_admin.community = None;
			}
			self.server_admin.needs_refresh |= self.server_admin.saving;
			self.server_admin.error = Some(if self.server_admin.saving {
				"Outcome unknown; reload before retrying"
			} else {
				"Server administration disconnected; reload to continue"
			});
			self.server_admin.pending = false;
			self.server_admin.saving = false;
			self.server_admin.action = None;
			self.server_admin.sequence = self.server_admin.sequence.wrapping_add(1);
		}
	}
	pub(crate) fn apply_server_admin(&mut self, event: Event) -> Result<(), &'static str> {
		if self.server_admin.guild != Some(event.guild)
			|| self.server_admin.sequence != event.request
			|| !self.server_admin.pending
		{
			return Ok(());
		}
		let action = self.server_admin.action.take();
		let completed_review_sections = !self.server_admin.member_review_loading;
		if matches!(
			action,
			Some(Action::Moderation(model::moderation::Action::Review { .. }))
		) {
			self.server_admin.member_review_loading = 0;
		}
		// A confirmed ownership transfer can legitimately revoke this account's access
		// before its HTTP readback arrives. Match the originally authorized recipient.
		let transfer_confirmed = matches!((&action,&event.result),(Some(Action::Access(model::server_access::Action::Transfer{recipient,..})),Ok(Outcome::Access(model::server_access::Outcome::Settings(settings)))) if settings.guild==event.guild && settings.owner==*recipient && settings.valid());
		self.server_admin.pending = false;
		self.server_admin.saving = false;
		if action.as_ref().is_none_or(|action| {
			if matches!(action, Action::Voice { .. }) {
				self.guild(event.guild).is_none()
			} else if let Action::Access(access) = action {
				if matches!(
					access,
					model::server_access::Action::Applications { .. }
						| model::server_access::Action::Application(_)
						| model::server_access::Action::Decide { .. }
						| model::server_access::Action::Interview { .. }
				) {
					!self.can_review_guild_applications(event.guild)
				} else {
					!transfer_confirmed && !self.can_manage_guild(event.guild)
				}
			} else if matches!(action, Action::Community(_)) {
				!self.can_open_community_settings(event.guild)
			} else if matches!(action, Action::AutoMod(_)) {
				!self.can_manage_guild(event.guild)
			} else if matches!(action, Action::Moderation(_)) {
				!self.can_open_mod_view(event.guild)
			} else if matches!(action, Action::AuditLog(_)) {
				!self.can_open_audit_log_settings(event.guild)
			} else if let Action::CommandPermissions(action) = action {
				!self.command_permissions_action_allowed(event.guild, action)
			} else if let Action::Integrations(action) = action {
				!self.integration_action_allowed(event.guild, action)
			} else if let Action::Invites(action) = action {
				!match action.scope() {
					Some(channel) => self.can_open_channel_invites(event.guild, channel),
					None => self.can_open_invite_settings(event.guild),
				}
			} else if matches!(action, Action::Extras(_)) {
				!self.can_manage_guild(event.guild)
			} else if matches!(action, Action::Roles(_)) {
				!self.can_open_role_settings(event.guild)
					|| matches!(
						action,
						Action::Roles(model::server_roles::Action::Members { .. })
					) && !self.can_open_member_settings(event.guild)
			} else if matches!(
				action,
				Action::SetRole { .. } | Action::SetNickname { .. } | Action::Kick { .. }
			) {
				!self.server_admin_action_allowed(event.guild, action)
			} else if action.emoji() {
				!self.can_open_emoji_settings(event.guild)
			} else if action.sticker() {
				!match action {
					Action::LoadStickers => self.can_open_sticker_settings(event.guild),
					Action::CreateSticker { .. } => self.can_create_guild_sticker(event.guild),
					Action::EditSticker { id, .. } | Action::DeleteSticker { id } => {
						self.can_edit_guild_sticker(event.guild, *id)
					}
					_ => false,
				}
			} else if action.sound() {
				!self.sound_action_allowed(event.guild, action)
			} else {
				!self.can_open_member_settings(event.guild)
			}
		}) {
			self.server_admin.reset();
			return Ok(());
		}
		if matches!(
			action,
			Some(
				Action::Access(_)
					| Action::AutoMod(_)
					| Action::Moderation(_)
					| Action::Community(_)
					| Action::CommandPermissions(_)
			)
		) && !transfer_confirmed
			&& self.server_admin.requested_permission_revision
				!= self.server_admin.permission_revision
		{
			self.server_admin.error = Some("Server permissions changed; reload before continuing");
			self.server_admin.needs_refresh = true;
			return Ok(());
		}
		let result = match event.result {
			Ok(result) if result.valid() => result,
			Ok(_) => {
				if matches!(action, Some(Action::Community(_))) {
					self.server_admin.community = None;
				}
				self.server_admin.error =
					Some("Server administration response exceeded safe bounds");
				self.server_admin.needs_refresh = true;
				return Ok(());
			}
			Err(failure) => {
				if matches!(
					action,
					Some(Action::Moderation(
						model::moderation::Action::BulkBan { .. }
					))
				) && failure != Failure::Ambiguous
				{
					self.server_admin.bulk_report = None;
					self.server_admin.bulk_started = None;
					self.server_admin.bulk_awaiting_completion = false;
				}
				if matches!(action, Some(Action::Community(_)))
					&& matches!(failure, Failure::Forbidden | Failure::Ambiguous)
				{
					self.server_admin.community = None;
				}
				if matches!(action, Some(Action::Voice { .. })) {
					self.status = failure.label();
				}
				if matches!(action, Some(Action::AuditLog(_))) && failure == Failure::Forbidden {
					self.server_admin.revoke_audit_access();
				}
				self.server_admin.error = Some(failure.label());
				self.server_admin.needs_refresh |=
					action.as_ref().is_some_and(Action::write) && failure == Failure::Ambiguous;
				if failure.ends_session() {
					self.fail(failure);
				}
				return Ok(());
			}
		};
		if matches!(action, Some(Action::AuditLog(_)))
			&& self.server_admin.requested_permission_revision
				!= self.server_admin.permission_revision
		{
			self.server_admin.audit_log = None;
			self.server_admin.error = Some("Server permissions changed; reload the audit log");
			return Ok(());
		}
		if matches!(action, Some(Action::Integrations(_)))
			&& self.server_admin.requested_permission_revision
				!= self.server_admin.permission_revision
		{
			self.server_admin.integrations = None;
			self.server_admin.error =
				Some("Server permissions changed; reload integrations to continue");
			self.server_admin.needs_refresh = true;
			return Ok(());
		}
		if matches!(action, Some(Action::Roles(_)))
			&& self.server_admin.requested_permission_revision
				!= self.server_admin.permission_revision
			&& !matches!(&result, Outcome::Roles(model::server_roles::Result::Catalog { catalog, .. }) if self.roles_catalog_matches_permissions(catalog))
		{
			self.server_admin.error =
				Some("Server roles or permissions changed; reload before continuing");
			self.server_admin.needs_refresh = true;
			return Ok(());
		}
		let expected = matches!(
			(&action, &result),
			(
				Some(
					Action::LoadEmojis
						| Action::CreateEmoji { .. }
						| Action::RenameEmoji { .. }
						| Action::DeleteEmoji { .. }
				),
				Outcome::Emojis(_)
			) | (Some(Action::LoadMembers(_)), Outcome::Members(_))
				| (Some(Action::Prune { .. }), Outcome::Pruned(_))
				| (Some(Action::ShowMembers { .. }), Outcome::ChannelList(_))
		) || match (&action, &result) {
			(Some(Action::Voice { user, .. }), Outcome::VoiceUpdated(id)) => user == id,
			(
				Some(Action::Integrations(model::server_integrations::Action::CopyWebhookUrl {
					webhook,
					channel,
					..
				})),
				Outcome::WebhookUrl(url),
			) => url.guild == event.guild && url.webhook == *webhook && url.channel == *channel,
			(Some(Action::Access(action)), Outcome::Access(result)) => {
				self.access_response_expected(event.guild, action, result)
			}
			(Some(Action::Community(action)), Outcome::Community(page)) => {
				page.guild == event.guild
					&& action.confirms(page)
					&& self.community_snapshot_current(page)
			}
			(Some(Action::AutoMod(action)), Outcome::AutoMod(page)) => {
				page.guild == event.guild
					&& match action {
						model::automod::Action::Load => true,
						model::automod::Action::Create { settings, .. } => {
							page.rules.iter().any(|rule| rule.settings == **settings)
						}
						model::automod::Action::Edit {
							id, before, after, ..
						} => page
							.rules
							.iter()
							.any(|rule| rule.id == *id && rule.settings.confirms(before, after)),
						model::automod::Action::Delete { id, .. } => {
							page.rules.iter().all(|rule| rule.id != *id)
						}
					}
			}
			(Some(Action::Moderation(action)), Outcome::Moderation(result)) => {
				match (action, result) {
					(
						model::moderation::Action::Review {
							user,
							channel,
							audit,
						},
						model::moderation::Outcome::Review(review),
					) => {
						review.guild == event.guild
							&& review.channel == *channel
							&& review.member.user.id == *user
							&& (*audit || review.audit.is_empty())
					}
					(
						model::moderation::Action::BulkBan { users, .. }
						| model::moderation::Action::BulkRefresh { users },
						model::moderation::Outcome::Bulk(report),
					) => report.matches(users),
					(
						model::moderation::Action::Bans { .. }
						| model::moderation::Action::BanSearch { .. },
						model::moderation::Outcome::Bans(page),
					) => page.guild == event.guild,
					(
						model::moderation::Action::Member(user),
						model::moderation::Outcome::Member(member),
					) => member.user.id == *user,
					(
						model::moderation::Action::Change { user, change, .. },
						model::moderation::Outcome::Changed {
							user: actual,
							member,
						},
					) => {
						user == actual
							&& match change {
								model::moderation::Change::Timeout { until } => {
									member.as_ref().is_some_and(|member| {
										member.timeout_until == until.map(|at| at / 1_000_000)
									})
								}
								_ => member.is_none(),
							}
					}
					(
						model::moderation::Action::Unban { user, .. },
						model::moderation::Outcome::Changed {
							user: actual,
							member: None,
						},
					) => user == actual,
					_ => false,
				}
			}
			(Some(Action::AuditLog(query)), Outcome::AuditLog(page)) => {
				page.guild == event.guild && page.matches_query(query)
			}
			(Some(Action::CommandPermissions(action)), Outcome::CommandPermissions(snapshot)) => {
				snapshot.guild == event.guild
					&& snapshot.application == action.application()
					&& match action {
						model::command_permissions::Action::Load { .. } => true,
						model::command_permissions::Action::Save { before, after, .. } => {
							snapshot.get(after.id).is_some_and(|actual| {
								model::command_permissions::Permissions::confirms(
									before, after, &actual,
								)
							})
						}
					}
			}
			(Some(Action::Integrations(action)), Outcome::Integrations(snapshot)) => {
				snapshot.guild == event.guild
					&& crate::server_integrations::expected(action, snapshot)
			}
			(Some(Action::Invites(action)), Outcome::Invites(snapshot)) => {
				snapshot.guild == event.guild
					&& snapshot.channel == action.scope()
					&& match action {
						model::server_invites::Action::Load { .. } => true,
						model::server_invites::Action::Revoke { code, .. } => {
							snapshot.items.iter().all(|invite| invite.code != *code)
						}
						model::server_invites::Action::SetPaused { paused } => {
							snapshot.paused() == *paused
						}
					}
			}
			(Some(Action::Extras(action)), Outcome::Extras(result)) => {
				use model::server_extras::{Action as E, Result as R};
				match (action, result) {
					(E::LoadVanity, R::Vanity(v)) => v.guild == event.guild && v.valid(),
					(E::SaveVanity { code }, R::Vanity(v)) => {
						v.guild == event.guild
							&& v.valid() && match (code.as_deref(), v.code.as_deref()) {
							(Some(expected), Some(actual)) => expected.eq_ignore_ascii_case(actual),
							(None, None) => true,
							_ => false,
						}
					}
					(E::LoadWidget, R::Widget(w)) => w.guild == event.guild && w.valid(),
					(
						E::SaveWidget {
							enabled,
							channel_id,
						},
						R::Widget(w),
					) => {
						w.guild == event.guild
							&& w.valid() && w.enabled == *enabled
							&& w.channel_id == *channel_id
					}
					(
						E::LoadTemplates
						| E::CreateTemplate { .. }
						| E::SyncTemplate { .. }
						| E::DeleteTemplate { .. },
						R::Templates(t),
					) => t.guild == event.guild && t.valid(),
					_ => false,
				}
			}
			(Some(Action::Roles(action)), Outcome::Roles(result)) => match (action, result) {
				(
					model::server_roles::Action::Members { role, .. },
					model::server_roles::Result::Members {
						role: returned,
						page,
					},
				) => {
					role == returned
						&& role.is_none_or(|role| {
							role == event.guild
								|| page.items.iter().all(|member| member.roles.contains(&role))
						})
				}
				(
					model::server_roles::Action::AddMembers { role, users },
					model::server_roles::Result::MembersAdded {
						role: returned,
						users: added,
					},
				) => {
					role == returned
						&& added.len() <= users.len()
						&& added.iter().all(|user| users.contains(user))
				}
				(
					model::server_roles::Action::Load
					| model::server_roles::Action::Create(_)
					| model::server_roles::Action::Edit { .. }
					| model::server_roles::Action::Delete(_)
					| model::server_roles::Action::Move { .. },
					model::server_roles::Result::Catalog { catalog, .. },
				) => catalog.guild == event.guild,
				_ => false,
			},
			(
				Some(Action::SetRole { user, .. } | Action::SetNickname { user, .. }),
				Outcome::Member(member),
			) => *user == member.user.id,
			(Some(Action::Kick { user }), Outcome::Kicked(id)) => user == id,
			(Some(action), Outcome::Stickers(page)) if action.sticker() => {
				page.items
					.iter()
					.all(|row| row.sticker.guild_id == Some(event.guild))
					&& match action {
						Action::LoadStickers => true,
						Action::CreateSticker {
							name,
							description,
							tags,
							..
						} => page.items.iter().any(|row| {
							row.sticker.name == *name
								&& row.sticker.description == *description
								&& row.sticker.tags == *tags
						}),
						Action::EditSticker {
							id,
							name,
							description,
							tags,
						} => page.items.iter().any(|row| {
							row.sticker.id == *id
								&& row.sticker.name == *name
								&& row.sticker.description == *description
								&& row.sticker.tags == *tags
						}),
						Action::DeleteSticker { id } => {
							page.items.iter().all(|row| row.sticker.id != *id)
						}
						_ => false,
					}
			}
			(Some(action), Outcome::Sounds(page)) if action.sound() => {
				page.items
					.iter()
					.all(|row| row.sound.guild == Some(event.guild))
					&& match action {
						Action::LoadSounds => true,
						Action::CreateSound { name, .. } => {
							page.items.iter().any(|row| row.sound.name == *name)
						}
						Action::EditSound { id, name, .. } => page
							.items
							.iter()
							.any(|row| row.sound.id == *id && row.sound.name == *name),
						Action::DeleteSound { id } => {
							page.items.iter().all(|row| row.sound.id != *id)
						}
						_ => false,
					}
			}
			_ => false,
		};
		if !expected {
			if matches!(action, Some(Action::Community(_))) {
				self.server_admin.community = None;
			}
			self.server_admin.error =
				Some("Unexpected server administration response; reload to continue");
			self.server_admin.needs_refresh = true;
			return Ok(());
		}
		match result {
			Outcome::Access(result) => {
				if let Some(Action::Access(action)) = &action {
					self.apply_server_access(event.guild, action, result)?;
				}
			}
			Outcome::AutoMod(page) => self.server_admin.automod = Some(page),
			Outcome::Moderation(result) => match result {
				model::moderation::Outcome::Review(review) => {
					self.install_member_review(event.guild, *review, completed_review_sections)
				}
				model::moderation::Outcome::Bulk(report) => {
					if matches!(
						action,
						Some(Action::Moderation(
							model::moderation::Action::BulkRefresh { .. }
						))
					) {
						self.server_admin.bulk_awaiting_completion = false;
					}
					// Gateway completion can precede the HTTP acknowledgement. Never replace it with Pending.
					let completed = self
						.server_admin
						.bulk_report
						.as_ref()
						.is_some_and(|current| {
							current.users.iter().any(|(_, status)| {
								matches!(
									status,
									model::moderation::BanStatus::Banned
										| model::moderation::BanStatus::Failed
								)
							})
						});
					if !completed
						|| matches!(
							action,
							Some(Action::Moderation(
								model::moderation::Action::BulkRefresh { .. }
							))
						) {
						self.server_admin.bulk_started = report
							.users
							.iter()
							.any(|(_, status)| *status == model::moderation::BanStatus::Pending)
							.then(std::time::Instant::now);
						self.server_admin.bulk_report = Some(report);
					} else if let Some(current) = &mut self.server_admin.bulk_report {
						current.accepted = true;
					}
				}
				model::moderation::Outcome::Bans(page) => {
					self.server_admin.bans_query = match action.as_ref() {
						Some(Action::Moderation(model::moderation::Action::BanSearch {
							query,
						})) => Some(query.trim().to_owned()),
						_ => None,
					};
					self.server_admin.bans = Some(page);
				}
				model::moderation::Outcome::Member(member) => {
					self.server_admin.moderation_target = Some(*member)
				}
				model::moderation::Outcome::Changed { user, member } => {
					if let Some(updated) = member.as_deref()
						&& let Some(review) = &mut self.server_admin.member_review
						&& review.member.user.id == user
					{
						review.member = updated.clone();
					}

					let removed = matches!(
						action,
						Some(Action::Moderation(model::moderation::Action::Change {
							change: model::moderation::Change::Kick
								| model::moderation::Change::Ban { .. },
							..
						}))
					);
					if removed
						&& self
							.server_admin
							.member_review
							.as_ref()
							.is_some_and(|review| review.member.user.id == user)
					{
						self.server_admin.member_review = None;
					}
					if let Some(page) = &mut self.server_admin.members {
						if let Some(updated) = member.as_deref() {
							if let Some(existing) =
								page.items.iter_mut().find(|row| row.user.id == user)
							{
								*existing = updated.clone();
							}
						} else if removed {
							let old = page.items.len();
							page.items.retain(|row| row.user.id != user);
							page.total = page.total.saturating_sub((old - page.items.len()) as u64);
						}
					}
					if member.is_some() {
						self.server_admin.moderation_target = member.map(|member| *member);
					} else if removed
						&& self
							.server_admin
							.moderation_target
							.as_ref()
							.is_some_and(|member| member.user.id == user)
					{
						self.server_admin.moderation_target = None;
					}
					if matches!(
						action,
						Some(Action::Moderation(model::moderation::Action::Unban { .. }))
					) {
						if let Some(page) = &mut self.server_admin.bans {
							page.items.retain(|row| row.user.id != user);
						}
					} else if matches!(
						action,
						Some(Action::Moderation(model::moderation::Action::Change {
							change: model::moderation::Change::Ban { .. },
							..
						}))
					) {
						self.server_admin.bans = None;
						self.server_admin.bans_query = None;
					}
				}
			},
			Outcome::Community(page) => self.server_admin.community = Some(page),
			Outcome::WebhookUrl(url) => self.server_admin.webhook_url = Some(url),
			Outcome::AuditLog(page) => self.apply_audit_log(page),
			Outcome::CommandPermissions(snapshot) => {
				if action.as_ref().is_some_and(Action::write) {
					self.application_commands.clear();
				}
				self.server_admin.command_permissions = Some(snapshot);
			}
			Outcome::Integrations(snapshot) => {
				if let Some(Action::Integrations(action)) = &action {
					self.apply_integrations(snapshot, action);
				}
			}
			Outcome::Invites(snapshot) => self.server_admin.invites = Some(snapshot),
			Outcome::Extras(result) => match result {
				model::server_extras::Result::Vanity(v) => self.server_admin.vanity = Some(v),
				model::server_extras::Result::Widget(w) => self.server_admin.widget = Some(w),
				model::server_extras::Result::Templates(t) => self.server_admin.templates = Some(t),
			},
			Outcome::Roles(result) => match result {
				model::server_roles::Result::Catalog { catalog, selected } => {
					self.apply_roles_catalog(catalog, selected)
				}
				model::server_roles::Result::Members { role, page } => {
					self.server_admin.member_role_filter = role;
					self.server_admin.member_page_current = false;
					self.server_admin.members = Some(page);
				}
				model::server_roles::Result::MembersAdded { role, users } => {
					let mut newly_added = 0u64;
					if let Some(page) = &mut self.server_admin.members {
						for member in &mut page.items {
							if users.contains(&member.user.id) && !member.roles.contains(&role) {
								member.roles.push(role);
								newly_added = newly_added.saturating_add(1);
							}
						}
					}
					if let Some(catalog) = &mut self.server_admin.roles
						&& let Some(entry) = catalog.items.iter_mut().find(|item| item.id == role)
						&& let Some(count) = &mut entry.member_count
					{
						*count = count.saturating_add(newly_added);
					}
				}
			},
			Outcome::Emojis(page) => {
				self.apply(crate::Envelope {
					generation: self.generation,
					event: crate::Event::GuildEmojis {
						guild: event.guild,
						emojis: page.items.iter().map(|row| row.emoji.clone()).collect(),
					},
				});
				self.server_admin.emojis = Some(page);
			}
			Outcome::Stickers(page) => {
				self.apply(crate::Envelope {
					generation: self.generation,
					event: crate::Event::GuildStickers {
						guild: event.guild,
						stickers: page.items.iter().map(|row| row.sticker.clone()).collect(),
					},
				});
				self.server_admin.stickers = Some(page);
			}
			Outcome::Sounds(page) => {
				// The call panel's copy of this server's sounds reloads when next shown.
				// Only the load request clears the management marker: a change that arrived
				// while this list was being read still needs another read.
				self.call_sounds_changed(event.guild);
				self.server_admin.sounds = Some(page);
			}
			Outcome::Members(page) => {
				if let Some(enabled) = page.show_in_channel_list {
					if self.server_members_shortcuts.len() < 4000
						|| self.server_members_shortcuts.contains_key(&event.guild)
					{
						self.server_members_shortcuts.insert(event.guild, enabled);
					}
				} else {
					self.server_members_shortcuts.remove(&event.guild);
				}
				self.server_admin.members = Some(page);
				self.server_admin.member_page_current = true;
			}
			Outcome::Member(mut member) => {
				if let Some(review) = &mut self.server_admin.member_review
					&& review.member.user.id == member.user.id
				{
					review.member = member.clone();
				}
				if self
					.server_admin
					.moderation_target
					.as_ref()
					.is_some_and(|target| target.user.id == member.user.id)
				{
					self.server_admin.moderation_target = Some(member.clone());
				}

				if matches!(action, Some(Action::SetRole { .. }))
					&& self
						.user
						.as_ref()
						.is_some_and(|own| own.id == member.user.id)
					&& self.server_admin.requested_permission_revision
						== self.server_admin.permission_revision
				{
					if self
						.update_permissions(crate::permissions::Event::Member {
							guild: event.guild,
							roles: model::Patch::Value(member.roles.clone()),
							timeout_until: model::Patch::Absent,
						})
						.is_err()
					{
						self.fail(crate::auth::Failure::Capacity);
						return Err("Permission metadata exceeds safe capacity");
					}
					self.permissions.clear_cache();
					self.invalidate_navigation();
				}
				if let Some(Action::SetRole { role, assigned, .. }) = &action {
					if let Some(row) =
						self.server_admin.roles.as_mut().and_then(|catalog| {
							catalog.items.iter_mut().find(|row| row.id == *role)
						}) {
						row.member_count = None;
					}
					if self.server_admin.member_role_filter == Some(*role)
						&& !assigned && let Some(page) = &mut self.server_admin.members
					{
						let before = page.items.len();
						page.items.retain(|row| row.user.id != member.user.id);
						page.total = page
							.total
							.saturating_sub((before - page.items.len()) as u64);
					}
				}
				if let Some(row) = self.server_admin.members.as_mut().and_then(|page| {
					page.items
						.iter_mut()
						.find(|row| row.user.id == member.user.id)
				}) {
					member.join_source = row.join_source;
					member.invite_code.clone_from(&row.invite_code);
					*row = member;
				}
			}
			Outcome::VoiceUpdated(user) => {
				self.status = "Voice moderation request accepted";
				if self.demo
					&& let Some(Action::Voice {
						channel, change, ..
					}) = action.as_ref()
					&& let Some(entry) = self
						.voice
						.roster
						.iter()
						.find(|entry| {
							entry.guild == event.guild
								&& entry.channel == *channel
								&& entry.participant.user == user
						})
						.cloned()
				{
					let participant = entry.participant;
					self.apply_voice(crate::voice::Event::State {
						guild: Some(event.guild),
						user,
						channel: match change {
							VoiceChange::Move(to) => *to,
							_ => Some(*channel),
						},
						server_muted: match change {
							VoiceChange::Mute(muted) => *muted,
							_ => participant.server_muted,
						},
						server_deafened: match change {
							VoiceChange::Deafen(deafened) => *deafened,
							_ => participant.server_deafened,
						},
						stage: participant.stage,
						muted: participant.muted,
						deafened: participant.deafened,
						video: participant.video,
						streaming: participant.streaming,
						member: entry.member.map(Box::new),
						request: None,
						session: None,
						negotiation_revision: None,
					});
				}
			}
			Outcome::Kicked(user) => {
				if let Some(page) = &mut self.server_admin.members {
					page.items.retain(|row| row.user.id != user);
					page.total = page.total.saturating_sub(1);
				}
			}
			Outcome::Pruned(count) => {
				self.server_admin.pruned = count;
				match &action {
					Some(Action::Prune {
						days,
						include_roles,
						execute: false,
					}) => {
						self.server_admin.prune_days = Some(*days);
						self.server_admin.prune_roles.clone_from(include_roles);
					}
					_ => {
						self.server_admin.prune_days = None;
						self.server_admin.prune_roles.clear();
					}
				}
			}
			Outcome::ChannelList(enabled) => {
				if let Some(page) = &mut self.server_admin.members {
					page.show_in_channel_list = Some(enabled);
				}
				if self.server_members_shortcuts.len() < 4000
					|| self.server_members_shortcuts.contains_key(&event.guild)
				{
					self.server_members_shortcuts.insert(event.guild, enabled);
				}
			}
		}
		if self.server_admin.error.is_none()
			&& matches!(
				action,
				Some(
					Action::LoadEmojis
						| Action::AutoMod(model::automod::Action::Load)
						| Action::Moderation(
							model::moderation::Action::Bans { .. }
								| model::moderation::Action::BanSearch { .. }
								| model::moderation::Action::Member(_)
								| model::moderation::Action::Review { .. }
								| model::moderation::Action::BulkRefresh { .. }
						) | Action::Access(
						model::server_access::Action::Settings
							| model::server_access::Action::Applications { .. }
							| model::server_access::Action::Application(_)
							| model::server_access::Action::Recipient(_)
					) | Action::Community(model::community_admin::Action::Load(_))
						| Action::LoadStickers
						| Action::LoadSounds
						| Action::Invites(model::server_invites::Action::Load { .. })
						| Action::Extras(
							model::server_extras::Action::LoadVanity
								| model::server_extras::Action::LoadWidget
								| model::server_extras::Action::LoadTemplates
						) | Action::Integrations(model::server_integrations::Action::Load { .. })
						| Action::CommandPermissions(
							model::command_permissions::Action::Load { .. }
						) | Action::LoadMembers(_)
						| Action::Roles(model::server_roles::Action::Load)
				)
			) {
			self.server_admin.needs_refresh = false;
		}
		self.server_admin.revision = self.server_admin.revision.wrapping_add(1);
		Ok(())
	}
}

#[cfg(test)]
mod invite_tests {
	use super::*;
	use crate::{Envelope, Event as CoreEvent};
	use model::server_invites::{Action as InviteAction, Invite, Snapshot};
	fn page() -> Snapshot {
		Snapshot {
			guild: Id(2),
			channel: None,
			items: vec![Invite {
				code: "synthetic_code".into(),
				inviter: None,
				channel: Some(Id(3)),
				channel_name: Some("chat".into()),
				uses: Some(0),
				max_uses: Some(0),
				max_age: Some(0),
				created_at: None,
				expires_at: None,
				temporary: Some(false),
				roles: None,
			}],
			features: vec!["FUTURE_FEATURE".into()],
		}
	}
	fn state() -> State {
		let mut state = State {
			auth: AuthState::Authenticated,
			gateway_connected: true,
			user: Some(model::User {
				member_avatar: None,
				username: None,
				primary_guild: None,
				cosmetics: None,
				id: Id(1),
				name: "Synthetic".into(),
				avatar: None,
				discriminator: 0,
				kind: Default::default(),
				webhook: false,
			}),
			guilds: vec![model::Guild {
				default_message_notifications: None,
				stickers: None,
				id: Id(2),
				name: "Synthetic".into(),
				icon: None,
				emojis: None,
			}],
			..Default::default()
		};
		state.permissions.guilds.insert(
			Id(2),
			p::Guild {
				id: Id(2),
				owner: Some(Id(99)),
				member: Some(p::Member {
					roles: vec![],
					timeout_until: None,
				}),
				roles: Some(vec![p::Role {
					icon: None,
					unicode_emoji: None,
					id: Id(2),
					name: "@everyone".into(),
					bits: p::MANAGE_GUILD | p::MANAGE_ROLES,
					color: 0,
					secondary_color: None,
					tertiary_color: None,
					position: 0,
					hoist: false,
				}]),
			},
		);
		state.server_admin.guild = Some(Id(2));
		state.server_admin.invites = Some(page());
		state
	}
	fn deliver(state: &mut State, guild: Id, request: u64, result: Result<Outcome, Failure>) {
		state.apply(Envelope {
			generation: state.generation,
			event: CoreEvent::ServerAdmin(Event {
				guild,
				request,
				result,
			}),
		});
	}
	#[test]
	fn newer_admin_reads_replace_only_reads_and_old_results_cannot_finish_them() {
		let mut state = state();
		let settings = state.load_server_settings(Id(2)).unwrap();
		let settings_key = ReadKey::of(&settings, state.generation).unwrap();
		let old = state
			.request_server_admin(Id(2), Action::Invites(InviteAction::Load { channel: None }))
			.unwrap();
		let old_key = ReadKey::of(&old, state.generation).unwrap();
		assert!(state.admin_read_scopes().contains(old_key));
		let latest = state
			.request_server_admin(
				Id(2),
				Action::LoadMembers(Query {
					search: "latest".into(),
					..Query::default()
				}),
			)
			.unwrap();
		let latest_key = ReadKey::of(&latest, state.generation).unwrap();
		assert!(!state.admin_read_scopes().contains(old_key));
		assert!(state.admin_read_scopes().contains(latest_key));
		deliver(
			&mut state,
			old_key.guild,
			old_key.request,
			Ok(Outcome::Invites(page())),
		);
		assert!(state.server_admin.pending);
		assert_eq!(state.server_admin.query.search, "latest");
		state.retire_server_admin_read();
		assert!(!state.admin_read_scopes().contains(latest_key));
		assert!(state.admin_read_scopes().contains(settings_key));
		assert!(!state.server_admin.pending);
		state.close_server_settings();

		state
			.request_server_admin(
				Id(2),
				Action::Invites(InviteAction::Revoke {
					channel: None,
					code: "synthetic_code".into(),
				}),
			)
			.unwrap();
		let sequence = state.server_admin.sequence;
		assert!(state.server_admin.saving);
		assert!(
			state
				.request_server_admin(Id(2), Action::LoadMembers(Query::default()))
				.is_none()
		);
		state.retire_server_admin_read();
		state.close_server_admin();
		assert!(state.server_admin.pending && state.server_admin.saving);
		assert_eq!(state.server_admin.sequence, sequence);
		assert!(state.admin_read_scopes().0.iter().all(Option::is_none));
		state.logout();
		assert!(state.admin_read_scopes().0.iter().all(Option::is_none));
	}
	#[test]
	fn retire_clears_read_error_but_preserves_save_error_and_vanity_matches_case_insensitively() {
		let mut state = state();
		state.server_admin.pending = false;
		state.server_admin.saving = false;
		state.server_admin.error = Some("Could not load custom invite link.");
		state.retire_server_admin_read();
		assert_eq!(state.server_admin.error, None);

		state.server_admin.pending = true;
		state.server_admin.saving = true;
		state.server_admin.error = Some("Save still in flight.");
		state.retire_server_admin_read();
		assert!(state.server_admin.pending && state.server_admin.saving);
		assert_eq!(state.server_admin.error, Some("Save still in flight."));

		state.server_admin.pending = false;
		state.server_admin.saving = false;
		state.server_admin.error = None;
		state.apply(Envelope {
			generation: state.generation,
			event: CoreEvent::GuildChanged(model::GuildPatch {
				id: Id(2),
				name: model::Patch::Absent,
				icon: model::Patch::Absent,
				banner: model::Patch::Absent,
				boost_count: model::Patch::Absent,
				boost_tier: model::Patch::Absent,
				boost_progress_visible: model::Patch::Absent,
				boost_tier_override: model::Patch::Absent,
				boost_game_servers: model::Patch::Absent,
				features_mask: model::Patch::Value(model::GUILD_FEATURE_VANITY_URL),
				default_message_notifications: model::Patch::Absent,
			}),
		});
		let Command::ServerAdmin { request, .. } = state
			.request_server_admin(
				Id(2),
				Action::Extras(model::server_extras::Action::SaveVanity {
					code: Some("myserver".into()),
				}),
			)
			.unwrap()
		else {
			panic!("vanity save command");
		};
		deliver(
			&mut state,
			Id(2),
			request,
			Ok(Outcome::Extras(model::server_extras::Result::Vanity(
				model::server_extras::VanityUrl {
					guild: Id(2),
					code: Some("MyServer".into()),
					uses: 3,
				},
			))),
		);
		assert_eq!(state.server_admin.error, None);
		assert_eq!(
			state
				.server_admin
				.vanity
				.as_ref()
				.and_then(|v| v.code.as_deref()),
			Some("MyServer")
		);
	}
	#[test]
	fn roster_is_visible_only_for_the_confirmed_query_and_not_for_role_editor_reads() {
		let mut state = state();
		let guild = Id(2);
		let unfiltered = Query::default();
		let filtered = Query {
			search: "synthetic member".into(),
			..Default::default()
		};
		let read = |state: &mut State, action| {
			let Command::ServerAdmin { request, .. } =
				state.request_server_admin(guild, action).unwrap()
			else {
				panic!("member read")
			};
			request
		};
		let old = read(&mut state, Action::LoadMembers(unfiltered.clone()));
		deliver(
			&mut state,
			guild,
			old,
			Ok(Outcome::Members(Members::default())),
		);
		assert!(state.server_admin.member_page(guild, &unfiltered).is_some());
		assert!(state.server_admin.member_page(guild, &filtered).is_none());
		assert!(
			state
				.server_admin
				.member_page(Id(99), &unfiltered)
				.is_none()
		);

		let request = read(&mut state, Action::LoadMembers(filtered.clone()));
		assert!(state.server_admin.member_page(guild, &filtered).is_none());
		deliver(
			&mut state,
			guild,
			old,
			Ok(Outcome::Members(Members::default())),
		);
		assert!(state.server_admin.pending);
		deliver(&mut state, guild, request, Err(Failure::Network));
		assert!(state.server_admin.member_page(guild, &filtered).is_none());
		let retry = read(&mut state, Action::LoadMembers(filtered.clone()));
		deliver(
			&mut state,
			guild,
			retry,
			Ok(Outcome::Members(Members::default())),
		);
		assert!(state.server_admin.member_page(guild, &filtered).is_some());

		let request = read(
			&mut state,
			Action::Roles(model::server_roles::Action::Members {
				role: None,
				query: filtered.clone(),
			}),
		);
		deliver(
			&mut state,
			guild,
			request,
			Ok(Outcome::Roles(model::server_roles::Result::Members {
				role: None,
				page: Members::default(),
			})),
		);
		assert!(state.server_admin.members.is_some());
		assert!(state.server_admin.member_page(guild, &filtered).is_none());
	}
	#[test]
	fn invites_stale_requests_and_permission_loss_do_not_restore_codes() {
		{
			let mut state = state();
			assert!(!state.can_revoke_guild_invite(Id(2), "unknown"));
			let Command::ServerAdmin { guild, request, .. } = state
				.request_server_admin(Id(2), Action::Invites(InviteAction::Load { channel: None }))
				.unwrap()
			else {
				panic!()
			};
			deliver(&mut state, guild, request + 1, Ok(Outcome::Invites(page())));
			assert!(state.server_admin.pending);
			state.close_server_admin();
			deliver(&mut state, guild, request, Ok(Outcome::Invites(page())));
			assert!(state.server_admin.invites.is_none());
			let Command::ServerAdmin { guild, request, .. } = state
				.request_server_admin(Id(2), Action::Invites(InviteAction::Load { channel: None }))
				.unwrap()
			else {
				panic!()
			};
			let mut role = state
				.permissions
				.guilds
				.get(&guild)
				.unwrap()
				.roles
				.as_ref()
				.unwrap()[0]
				.clone();
			role.bits = p::MANAGE_ROLES;
			state.apply(Envelope {
				generation: state.generation,
				event: CoreEvent::Permissions(crate::permissions::Event::Role { guild, role }),
			});
			assert!(!state.can_open_invite_settings(guild));
			deliver(&mut state, guild, request, Ok(Outcome::Invites(page())));
			assert!(state.server_admin.invites.is_none());
		}
		{
			let mut state = state();
			let revoke = Action::Invites(InviteAction::Revoke {
				channel: None,
				code: "synthetic_code".into(),
			});
			let Command::ServerAdmin { guild, request, .. } =
				state.request_server_admin(Id(2), revoke.clone()).unwrap()
			else {
				panic!()
			};
			deliver(&mut state, guild, request, Err(Failure::Ambiguous));
			assert!(state.server_admin.needs_refresh);
			assert!(state.request_server_admin(guild, revoke.clone()).is_none());
			let Command::ServerAdmin { request, .. } = state
				.request_server_admin(guild, Action::Invites(InviteAction::Load { channel: None }))
				.unwrap()
			else {
				panic!()
			};
			deliver(&mut state, guild, request, Ok(Outcome::Invites(page())));
			assert!(!state.server_admin.needs_refresh);
			let Command::ServerAdmin { request, .. } =
				state.request_server_admin(guild, revoke).unwrap()
			else {
				panic!()
			};
			let mut empty = page();
			empty.items.clear();
			deliver(&mut state, guild, request, Ok(Outcome::Invites(empty)));
			assert!(
				state
					.server_admin
					.invites
					.as_ref()
					.unwrap()
					.items
					.is_empty()
			);
			let Command::ServerAdmin { request, .. } = state
				.request_server_admin(
					guild,
					Action::Invites(InviteAction::SetPaused { paused: true }),
				)
				.unwrap()
			else {
				panic!()
			};
			deliver(&mut state, guild, request, Ok(Outcome::Invites(page())));
			assert!(state.server_admin.needs_refresh);
			assert!(!state.server_admin.invites.as_ref().unwrap().paused());
		}
	}
}

#[cfg(test)]
mod sticker_tests {
	use super::*;

	fn user(id: u64, name: &str) -> model::User {
		model::User {
			member_avatar: None,
			username: None,
			primary_guild: None,
			cosmetics: None,
			id: Id(id),
			name: name.into(),
			avatar: None,
			discriminator: 0,
			kind: Default::default(),
			webhook: false,
		}
	}
	fn row(id: u64, name: &str, uploader: u64) -> model::server_admin::Sticker {
		model::server_admin::Sticker {
			sticker: model::Sticker {
				id: Id(id),
				name: name.into(),
				description: "A friendly wave".into(),
				tags: "wave".into(),
				format_type: 1,
				guild_id: Some(Id(2)),
				pack_id: None,
				available: true,
			},
			uploader: Some(user(uploader, "Uploader")),
		}
	}
	fn state(bits: u128) -> State {
		let mut state = State {
			auth: AuthState::Authenticated,
			gateway_connected: true,
			user: Some(user(1, "Synthetic")),
			guilds: vec![model::Guild {
				default_message_notifications: None,
				id: Id(2),
				name: "Synthetic".into(),
				icon: None,
				emojis: None,
				stickers: None,
			}],
			..Default::default()
		};
		state.permissions.guilds.insert(
			Id(2),
			p::Guild {
				id: Id(2),
				owner: Some(Id(99)),
				member: Some(p::Member {
					roles: vec![],
					timeout_until: None,
				}),
				roles: Some(vec![p::Role {
					icon: None,
					unicode_emoji: None,
					id: Id(2),
					name: "@everyone".into(),
					bits,
					color: 0,
					secondary_color: None,
					tertiary_color: None,
					position: 0,
					hoist: false,
				}]),
			},
		);
		state.server_admin.guild = Some(Id(2));
		state.server_admin.stickers = Some(model::server_admin::Stickers {
			items: vec![row(4, "Wave", 1), row(5, "Other", 7)],
			limit: Some(5),
		});
		state
	}

	#[test]
	fn sticker_permissions_follow_creator_and_manager_rules() {
		{
			let mut state = state(p::CREATE_GUILD_EXPRESSIONS);
			assert!(state.can_open_sticker_settings(Id(2)));
			assert!(state.can_create_guild_sticker(Id(2)));
			assert!(state.can_edit_guild_sticker(Id(2), Id(4)));
			assert!(!state.can_edit_guild_sticker(Id(2), Id(5)));

			state
				.permissions
				.guilds
				.get_mut(&Id(2))
				.unwrap()
				.roles
				.as_mut()
				.unwrap()[0]
				.bits = p::MANAGE_GUILD_EXPRESSIONS;
			state.permissions.clear_cache();
			assert!(!state.can_create_guild_sticker(Id(2)));
			assert!(state.can_edit_guild_sticker(Id(2), Id(5)));
		}
		{
			let mut state = state(p::CREATE_GUILD_EXPRESSIONS);
			let action = Action::CreateSticker {
				name: "New Sticker".into(),
				description: "A friendly wave".into(),
				tags: "wave".into(),
				filename: "wave.png".into(),
				content_type: "image/png".into(),
				file: vec![1, 2, 3],
			};
			let Command::ServerAdmin {
				request, action, ..
			} = state.request_server_admin(Id(2), action).unwrap()
			else {
				panic!()
			};
			assert!(
				matches!(*action, Action::CreateSticker { ref file, .. } if file == &[1, 2, 3])
			);
			assert!(
				matches!(state.server_admin.action, Some(Action::CreateSticker { ref file, .. }) if file.is_empty())
			);

			let page = model::server_admin::Stickers {
				items: vec![row(6, "New Sticker", 1)],
				limit: Some(5),
			};
			state
				.apply_server_admin(Event {
					guild: Id(2),
					request,
					result: Ok(Outcome::Stickers(page)),
				})
				.unwrap();
			assert!(
				state.guild(Id(2)).unwrap().stickers.is_some(),
				"status={} admin={:?}",
				state.status,
				state.server_admin.error
			);
			assert_eq!(
				state.guild(Id(2)).unwrap().stickers.as_ref().unwrap()[0].id,
				Id(6)
			);
			assert_eq!(
				state.server_admin.stickers.as_ref().unwrap().items[0]
					.sticker
					.id,
				Id(6)
			);
		}
	}
}

#[cfg(test)]
mod sound_tests {
	use super::*;

	fn user(id: u64) -> model::User {
		model::User {
			member_avatar: None,
			username: None,
			primary_guild: None,
			cosmetics: None,
			id: Id(id),
			name: "Synthetic".into(),
			avatar: None,
			discriminator: 0,
			kind: Default::default(),
			webhook: false,
		}
	}
	fn row(id: u64, name: &str, uploader: u64) -> model::server_admin::Sound {
		model::server_admin::Sound {
			sound: model::soundboard::Sound {
				id: Id(id),
				name: name.into(),
				volume: 1.0,
				emoji_id: None,
				emoji_name: None,
				guild: Some(Id(2)),
				available: true,
			},
			uploader: Some(user(uploader)),
		}
	}
	fn state(bits: u128) -> State {
		let mut state = State {
			auth: AuthState::Authenticated,
			gateway_connected: true,
			user: Some(user(1)),
			guilds: vec![model::Guild {
				default_message_notifications: None,
				id: Id(2),
				name: "Synthetic".into(),
				icon: None,
				emojis: None,
				stickers: None,
			}],
			..Default::default()
		};
		state.permissions.guilds.insert(
			Id(2),
			p::Guild {
				id: Id(2),
				owner: Some(Id(99)),
				member: Some(p::Member {
					roles: vec![],
					timeout_until: None,
				}),
				roles: Some(vec![p::Role {
					icon: None,
					unicode_emoji: None,
					id: Id(2),
					name: "@everyone".into(),
					bits,
					color: 0,
					secondary_color: None,
					tertiary_color: None,
					position: 0,
					hoist: false,
				}]),
			},
		);
		state.server_admin.guild = Some(Id(2));
		state.server_admin.sounds = Some(Sounds {
			items: vec![row(4, "Mine", 1), row(5, "Other", 7)],
			limit: Some(8),
		});
		state
	}
	fn create() -> Action {
		Action::CreateSound {
			name: "Air horn".into(),
			emoji: String::new(),
			emoji_id: None,
			volume: 80,
			content_type: "audio/ogg".into(),
			file: b"OggS".to_vec(),
		}
	}

	#[test]
	fn sound_permissions_follow_creator_and_manager_rules() {
		let mut state = state(p::CREATE_GUILD_EXPRESSIONS);
		assert!(state.can_open_sound_settings(Id(2)));
		assert!(state.can_create_guild_sound(Id(2)));
		assert!(state.can_edit_guild_sound(Id(2), Id(4)));
		assert!(!state.can_edit_guild_sound(Id(2), Id(5)));
		assert!(!state.can_edit_guild_sound(Id(3), Id(4)));
		assert!(
			state
				.request_server_admin(Id(2), Action::DeleteSound { id: Id(5) })
				.is_none()
		);
		state
			.permissions
			.guilds
			.get_mut(&Id(2))
			.unwrap()
			.roles
			.as_mut()
			.unwrap()[0]
			.bits = p::MANAGE_GUILD_EXPRESSIONS;
		state.permissions.clear_cache();
		assert!(!state.can_create_guild_sound(Id(2)));
		assert!(state.can_edit_guild_sound(Id(2), Id(5)));
		assert!(state.request_server_admin(Id(2), create()).is_none());

		let mut outsider = self::state(0);
		assert!(!outsider.can_open_sound_settings(Id(2)));
		assert!(
			outsider
				.request_server_admin(Id(2), Action::LoadSounds)
				.is_none()
		);
		// Malformed uploads and edits never become a request.
		let mut state = self::state(p::CREATE_GUILD_EXPRESSIONS);
		for action in [
			Action::CreateSound {
				name: "x".into(),
				emoji: String::new(),
				emoji_id: None,
				volume: 80,
				content_type: "audio/ogg".into(),
				file: b"OggS".to_vec(),
			},
			Action::CreateSound {
				name: "Air horn".into(),
				emoji: String::new(),
				emoji_id: None,
				volume: 101,
				content_type: "audio/ogg".into(),
				file: b"OggS".to_vec(),
			},
			Action::CreateSound {
				name: "Air horn".into(),
				emoji: String::new(),
				emoji_id: None,
				volume: 80,
				content_type: "audio/wav".into(),
				file: b"RIFF".to_vec(),
			},
			Action::CreateSound {
				name: "Air horn".into(),
				emoji: String::new(),
				emoji_id: None,
				volume: 80,
				content_type: "audio/ogg".into(),
				file: Vec::new(),
			},
			Action::EditSound {
				id: Id(4),
				name: "Mine".into(),
				emoji: model::Patch::Value("two words".into()),
				emoji_id: model::Patch::Absent,
				volume: 80,
			},
		] {
			assert!(state.request_server_admin(Id(2), action).is_none());
		}
	}

	#[test]
	fn sound_writes_drop_the_retained_file_and_require_the_expected_catalog() {
		let mut state = state(p::CREATE_GUILD_EXPRESSIONS);
		let Command::ServerAdmin {
			request, action, ..
		} = state.request_server_admin(Id(2), create()).unwrap()
		else {
			panic!()
		};
		assert!(matches!(*action, Action::CreateSound { ref file, .. } if file == b"OggS"));
		assert!(
			matches!(state.server_admin.action, Some(Action::CreateSound { ref file, .. }) if file.is_empty())
		);
		assert!(state.server_admin.saving);
		// One request at a time.
		assert!(
			state
				.request_server_admin(Id(2), Action::LoadSounds)
				.is_none()
		);
		// A catalog without the created sound is not accepted as its outcome.
		state
			.apply_server_admin(Event {
				guild: Id(2),
				request,
				result: Ok(Outcome::Sounds(Sounds {
					items: vec![row(4, "Mine", 1)],
					limit: Some(8),
				})),
			})
			.unwrap();
		assert!(state.server_admin.error.is_some() && state.server_admin.needs_refresh);
		assert_eq!(state.server_admin.sounds.as_ref().unwrap().items.len(), 2);
		assert!(state.request_server_admin(Id(2), create()).is_none());

		let Command::ServerAdmin { request, .. } = state
			.request_server_admin(Id(2), Action::LoadSounds)
			.unwrap()
		else {
			panic!()
		};
		// Another server's sounds never enter this catalog.
		let mut foreign = row(6, "Air horn", 1);
		foreign.sound.guild = Some(Id(3));
		state
			.apply_server_admin(Event {
				guild: Id(2),
				request,
				result: Ok(Outcome::Sounds(Sounds {
					items: vec![foreign],
					limit: None,
				})),
			})
			.unwrap();
		assert!(state.server_admin.error.is_some());
		let Command::ServerAdmin { request, .. } = state
			.request_server_admin(Id(2), Action::LoadSounds)
			.unwrap()
		else {
			panic!()
		};
		state
			.apply_server_admin(Event {
				guild: Id(2),
				request,
				result: Ok(Outcome::Sounds(Sounds {
					items: vec![row(4, "Mine", 1), row(6, "Air horn", 1)],
					limit: Some(8),
				})),
			})
			.unwrap();
		assert!(state.server_admin.error.is_none() && !state.server_admin.needs_refresh);

		// A change made by another client marks the open catalog stale until it is read again.
		state.apply_soundboard(crate::soundboard::Event::Changed(Id(2)));
		assert!(state.server_admin.sounds_stale);
		let Command::ServerAdmin { request, .. } = state
			.request_server_admin(Id(2), Action::LoadSounds)
			.unwrap()
		else {
			panic!()
		};
		assert!(!state.server_admin.sounds_stale);
		state
			.apply_server_admin(Event {
				guild: Id(2),
				request,
				result: Ok(Outcome::Sounds(Sounds {
					items: vec![row(4, "Mine", 1), row(6, "Air horn", 1)],
					limit: Some(8),
				})),
			})
			.unwrap();
		assert!(!state.server_admin.sounds_stale);

		// A change that arrives while the list is being read survives that response, so the
		// possibly older list is read again.
		let Command::ServerAdmin { request, .. } = state
			.request_server_admin(Id(2), Action::LoadSounds)
			.unwrap()
		else {
			panic!()
		};
		state.apply_soundboard(crate::soundboard::Event::Changed(Id(2)));
		state
			.apply_server_admin(Event {
				guild: Id(2),
				request,
				result: Ok(Outcome::Sounds(Sounds {
					items: vec![row(4, "Mine", 1), row(6, "Air horn", 1)],
					limit: Some(8),
				})),
			})
			.unwrap();
		assert!(state.server_admin.sounds_stale);
		let Command::ServerAdmin { request, .. } = state
			.request_server_admin(Id(2), Action::LoadSounds)
			.unwrap()
		else {
			panic!()
		};
		state
			.apply_server_admin(Event {
				guild: Id(2),
				request,
				result: Ok(Outcome::Sounds(Sounds {
					items: vec![row(4, "Mine", 1), row(6, "Air horn", 1)],
					limit: Some(8),
				})),
			})
			.unwrap();
		assert!(!state.server_admin.sounds_stale);

		// The call panel's copy of this server's sounds is marked stale by a management reload.
		state.soundboard.guild = Some((
			Id(2),
			crate::soundboard::Catalog {
				loaded: true,
				..Default::default()
			},
		));
		let edit = Action::EditSound {
			id: Id(6),
			name: "Louder horn".into(),
			emoji: model::Patch::Null,
			emoji_id: model::Patch::Absent,
			volume: 100,
		};
		let Command::ServerAdmin { request, .. } = state.request_server_admin(Id(2), edit).unwrap()
		else {
			panic!()
		};
		state
			.apply_server_admin(Event {
				guild: Id(2),
				request,
				result: Ok(Outcome::Sounds(Sounds {
					items: vec![row(4, "Mine", 1), row(6, "Louder horn", 1)],
					limit: Some(8),
				})),
			})
			.unwrap();
		assert!(state.server_admin.error.is_none());
		assert!(!state.soundboard.guild.as_ref().unwrap().1.loaded);

		let Command::ServerAdmin { request, .. } = state
			.request_server_admin(Id(2), Action::DeleteSound { id: Id(6) })
			.unwrap()
		else {
			panic!()
		};
		state
			.apply_server_admin(Event {
				guild: Id(2),
				request,
				result: Ok(Outcome::Sounds(Sounds {
					items: vec![row(4, "Mine", 1)],
					limit: Some(8),
				})),
			})
			.unwrap();
		assert!(state.server_admin.error.is_none());
		assert_eq!(state.server_admin.sounds.as_ref().unwrap().items.len(), 1);
	}

	#[test]
	fn wave_e_hackban_prune_roles_and_active_events_respect_bounds() {
		let mut state = state(p::BAN_MEMBERS | p::KICK_MEMBERS | p::MANAGE_GUILD);
		state.server_admin.members = Some(Members::default());
		// Hackban permits non-member snowflake IDs while rejecting zero, self, and owner.
		assert!(state.can_hackban_user(Id(2), Id(999_999)));
		assert!(!state.can_hackban_user(Id(2), Id(0)));
		assert!(!state.can_hackban_user(Id(2), Id(1))); // own user id
		assert!(!state.can_hackban_user(Id(2), Id(99))); // guild owner id

		// Prune estimate normalizes and deduplicates include_roles within MAX_PRUNE_ROLES.
		let cmd = state
			.request_server_admin(
				Id(2),
				Action::Prune {
					days: 7,
					include_roles: vec![Id(30), Id(10), Id(30), Id(0)],
					execute: false,
				},
			)
			.expect("prune estimate allowed");
		match cmd {
			Command::ServerAdmin { action, .. } => match *action {
				Action::Prune {
					days: 7,
					include_roles,
					execute: false,
				} => assert_eq!(include_roles, vec![Id(10), Id(30)]),
				_ => panic!("unexpected action"),
			},
			_ => panic!("unexpected command"),
		}

		// Active scheduled events badge count updates from gateway events and stays bounded.
		let generation = state.generation;
		assert_eq!(state.active_event_count(Id(2)), 0);
		state.apply(crate::Envelope {
			generation,
			event: crate::Event::ActiveEvents {
				guild: Id(2),
				events: vec![Id(500), Id(501)],
			},
		});
		assert_eq!(state.active_event_count(Id(2)), 2);
		state.apply(crate::Envelope {
			generation,
			event: crate::Event::ActiveEventChanged {
				guild: Id(2),
				event: Id(500),
				active: false,
			},
		});
		assert_eq!(state.active_event_count(Id(2)), 1);
		state.apply(crate::Envelope {
			generation,
			event: crate::Event::ActiveEventChanged {
				guild: Id(2),
				event: Id(502),
				active: true,
			},
		});
		assert_eq!(state.active_event_count(Id(2)), 2);
	}

	#[test]
	fn automod_and_moderation_reads_clear_needs_refresh_while_stale_applications_preserves_it() {
		let mut state = state(p::ADMINISTRATOR);

		state.server_admin.needs_refresh = true;
		let Command::ServerAdmin { request, .. } = state
			.request_server_admin(Id(2), Action::AutoMod(model::automod::Action::Load))
			.unwrap()
		else {
			panic!("automod load");
		};
		state
			.apply_server_admin(Event {
				guild: Id(2),
				request,
				result: Ok(Outcome::AutoMod(model::automod::Snapshot {
					guild: Id(2),
					rules: vec![],
				})),
			})
			.unwrap();
		assert!(state.server_admin.error.is_none());
		assert!(!state.server_admin.needs_refresh);

		state.server_admin.needs_refresh = true;
		let Command::ServerAdmin { request, .. } = state
			.request_server_admin(
				Id(2),
				Action::Moderation(model::moderation::Action::Bans { after: None }),
			)
			.unwrap()
		else {
			panic!("bans load");
		};
		state
			.apply_server_admin(Event {
				guild: Id(2),
				request,
				result: Ok(Outcome::Moderation(model::moderation::Outcome::Bans(
					model::moderation::Bans {
						guild: Id(2),
						items: vec![],
						next: None,
					},
				))),
			})
			.unwrap();
		assert!(state.server_admin.error.is_none());
		assert!(!state.server_admin.needs_refresh);

		state.server_admin.needs_refresh = true;
		let Command::ServerAdmin { request, .. } = state
			.request_server_admin(
				Id(2),
				Action::Access(model::server_access::Action::Applications {
					status: model::server_access::Status::Pending,
					before: None,
				}),
			)
			.unwrap()
		else {
			panic!("applications load");
		};
		state.apply(crate::Envelope {
			generation: state.generation,
			event: crate::Event::GuildApplicationChanged {
				guild: Id(2),
				request: Id(99),
				deleted: false,
			},
		});
		state
			.apply_server_admin(Event {
				guild: Id(2),
				request,
				result: Ok(Outcome::Access(
					model::server_access::Outcome::Applications(
						model::server_access::Applications {
							guild: Id(2),
							status: model::server_access::Status::Pending,
							items: vec![],
							total: Some(0),
							next: None,
						},
					),
				)),
			})
			.unwrap();
		assert!(state.server_admin.error.is_some());
		assert!(state.server_admin.needs_refresh);
	}
}
