//! Deliberate server writes: one pending request and one bounded, session-only result.
use crate::{
	Command, State,
	auth::{AuthState, Failure},
};
use model::{
	Id,
	permissions::{CREATE_INSTANT_INVITE, VIEW_CHANNEL},
};
use std::time::{Duration, Instant};
pub const MAX_INVITE_ROLES: usize = 25;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InviteOptions {
	pub max_age: u32,
	pub max_uses: u16,
	pub temporary: bool,
	pub unique: bool,
	pub role_ids: Vec<Id>,
}
impl Default for InviteOptions {
	fn default() -> Self {
		Self {
			max_age: 30 * 86400,
			max_uses: 0,
			temporary: false,
			unique: true,
			role_ids: Vec::new(),
		}
	}
}
impl InviteOptions {
	pub fn valid(&self) -> bool {
		// Normal-user 30-day invites exceed the public developer API's documented 7 days.
		self.max_age <= 30 * 86400
			&& self.max_uses <= 100
			&& self.role_ids.len() <= MAX_INVITE_ROLES
			&& self.role_ids.capacity() <= MAX_INVITE_ROLES
			&& self.role_ids.iter().all(|id| id.0 != 0)
	}
	pub fn normalize(&mut self) {
		self.role_ids.retain(|id| id.0 != 0);
		self.role_ids.sort_unstable();
		self.role_ids.dedup();
		self.role_ids.truncate(MAX_INVITE_ROLES);
		self.role_ids.shrink_to_fit();
	}
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InviteStatus {
	Sending,
	Sent,
	Failed(Failure),
}
/// Sparse account-scoped preferences; no server-management permission is required.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NotificationOptions {
	pub level: Option<u8>,
	pub muted: Option<bool>,
	pub mute_until: Option<i64>,
	pub suppress_everyone: Option<bool>,
	pub suppress_roles: Option<bool>,
	pub notify_highlights: Option<u8>,
	pub mute_scheduled_events: Option<bool>,
	pub mobile_push: Option<bool>,
}
impl NotificationOptions {
	pub fn valid(self) -> bool {
		self.level.is_none_or(|level| level <= 3)
			&& self.notify_highlights.is_none_or(|h| h <= 2)
			&& self
				.mute_until
				.is_none_or(|until| self.muted == Some(true) && until > 0)
			&& (self.level.is_some()
				|| self.muted.is_some()
				|| self.suppress_everyone.is_some()
				|| self.suppress_roles.is_some()
				|| self.notify_highlights.is_some()
				|| self.mute_scheduled_events.is_some()
				|| self.mobile_push.is_some())
	}
	pub fn with_mute(mut self, mute: crate::channel_actions::Mute) -> Option<Self> {
		if !mute.valid() {
			return None;
		}
		self.muted = Some(mute != crate::channel_actions::Mute::Unmute);
		self.mute_until = mute.expires_at(State::permission_time());
		Some(self)
	}
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
	Notifications {
		guild: Id,
		options: NotificationOptions,
	},
	CreateInvite {
		guild: Id,
		channel: Id,
		options: InviteOptions,
	},
	Leave(Id),
	Delete(Id),
}
impl Action {
	pub fn guild(&self) -> Id {
		match *self {
			Self::CreateInvite { guild, .. }
			| Self::Notifications { guild, .. }
			| Self::Leave(guild)
			| Self::Delete(guild) => guild,
		}
	}
}
pub enum Event {
	InviteSent {
		guild: Id,
		user: Id,
		request: u64,
		result: Result<Box<(model::Channel, model::Message)>, Failure>,
	},
	Written {
		action: Action,
		request: u64,
		result: Result<Option<String>, Failure>,
	},
}
#[derive(Default)]
pub struct Actions {
	sequence: u64,
	pending: Option<(Action, u64, bool)>,
	status: Option<(Id, &'static str)>,
	invite: Option<(Id, Id, String, Instant, InviteOptions)>,
	sending: Option<(Id, Id, u64, String)>,
	sent: std::collections::BTreeMap<Id, InviteStatus>,
}
impl Actions {
	pub(crate) fn reset(&mut self) {
		*self = Self {
			sequence: self.sequence,
			..Self::default()
		};
	}
}
impl State {
	pub fn can_update_server_notifications(&self, guild: Id) -> bool {
		guild.0 != 0
			&& self.guild(guild).is_some()
			&& (self.demo || (self.auth == AuthState::Authenticated && self.gateway_connected))
	}
	pub fn update_server_notifications(
		&mut self,
		guild: Id,
		options: NotificationOptions,
	) -> Option<Command> {
		if !options.valid() || !self.can_update_server_notifications(guild) {
			return None;
		}
		self.queue_server_preference_action(guild, options);
		None
	}
	pub fn set_server_mute(
		&mut self,
		guild: Id,
		mute: crate::channel_actions::Mute,
	) -> Option<Command> {
		self.update_server_notifications(guild, NotificationOptions::default().with_mute(mute)?)
	}
	pub(crate) fn observe_server_notification_settings(
		&mut self,
		entries: &[crate::notifications::Setting],
	) {
		if let Some((Action::Notifications { guild, options }, _, observed)) =
			&mut self.server_actions.pending
		{
			*observed |= entries
				.iter()
				.filter(|setting| setting.guild == Some(*guild))
				.any(|setting| {
					options
						.level
						.is_none_or(|value| setting.level == Some(value))
						&& options.muted.is_none_or(|value| {
							setting.muted == Some(value) && setting.mute_until == options.mute_until
						}) && options
						.suppress_everyone
						.is_none_or(|value| setting.suppress_everyone == Some(value))
						&& options
							.suppress_roles
							.is_none_or(|value| setting.suppress_roles == Some(value))
						&& options
							.notify_highlights
							.is_none_or(|value| setting.notify_highlights == Some(value))
						&& options
							.mute_scheduled_events
							.is_none_or(|value| setting.mute_scheduled_events == Some(value))
						&& options
							.mobile_push
							.is_none_or(|value| setting.mobile_push == Some(value))
				});
		}
	}
	pub fn server_invite_pending(&self) -> bool {
		self.server_actions.sending.is_some()
	}
	pub fn server_invite_status(&self, guild: Id, user: Id) -> Option<InviteStatus> {
		if self
			.server_actions
			.sending
			.as_ref()
			.is_some_and(|(g, u, _, _)| *g == guild && *u == user)
		{
			return Some(InviteStatus::Sending);
		}
		self.server_actions
			.invite
			.as_ref()
			.filter(|i| i.0 == guild)?;
		self.server_actions.sent.get(&user).copied()
	}
	pub fn send_server_invite(&mut self, guild: Id, user: Id) -> Option<Command> {
		if self.server_invite_pending()
			|| self.server_action_pending()
			|| (!self.demo && (self.auth != AuthState::Authenticated || !self.gateway_connected))
			|| !self.friends().any(|friend| friend.id == user)
			|| self.user_blocked(user) != Some(false)
			|| matches!(
				self.server_invite_status(guild, user),
				Some(InviteStatus::Sent | InviteStatus::Failed(Failure::Ambiguous))
			) || self.server_actions.sent.len() >= crate::user_actions::MAX_RELATIONSHIPS
		{
			return None;
		}
		let url = self.created_invite(guild)?.to_owned();
		let code = url.strip_prefix("https://discord.gg/")?.to_owned();
		self.server_actions.sequence = self.server_actions.sequence.wrapping_add(1);
		let request = self.server_actions.sequence;
		self.send_sequence = self.send_sequence.wrapping_add(1);
		let epoch = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.unwrap_or_default()
			.as_millis();
		let nonce = crate::fingerprint::nonce(epoch, self.send_sequence);
		self.server_actions.sending = Some((guild, user, request, nonce.clone()));
		self.server_actions.status = None;
		Some(Command::SendServerInvite {
			guild,
			user,
			code,
			nonce,
			request,
		})
	}
	fn apply_server_invite_sent(
		&mut self,
		guild: Id,
		user: Id,
		request: u64,
		result: Result<(model::Channel, model::Message), Failure>,
	) -> Result<(), &'static str> {
		let Some((g, u, r, nonce)) = self.server_actions.sending.as_ref() else {
			return Ok(());
		};
		if (*g, *u, *r) != (guild, user, request) {
			return Ok(());
		}
		let result = result.and_then(|(channel, message)| {
			if channel.guild.is_some()
				|| channel.kind != 1
				|| channel.recipients.len() != 1
				|| channel.recipients[0].id != user
				|| channel.id.0 == 0
				|| message.id.0 == 0
				|| message.channel != channel.id
				|| message.nonce.as_deref() != Some(nonce.as_str())
				|| self
					.user
					.as_ref()
					.is_none_or(|owner| owner.id != message.author.id)
				|| self
					.server_actions
					.invite
					.as_ref()
					.is_none_or(|i| i.0 != guild || i.2 != message.content)
			{
				Err(Failure::Ambiguous)
			} else {
				Ok((channel, message))
			}
		});
		self.server_actions.sending = None;
		match result {
			Ok((channel, message)) => {
				self.server_actions.sent.insert(user, InviteStatus::Sent);
				self.server_actions.status = Some((guild, "Invite sent"));
				// Feed acknowledgements through normal bounded channel/message reconciliation.
				if self.channel(channel.id).is_none() {
					self.apply(crate::Envelope {
						generation: self.generation,
						event: crate::Event::ChannelCreated(channel),
					});
				}
				self.apply(crate::Envelope {
					generation: self.generation,
					event: crate::Event::Message(message),
				});
			}
			Err(failure) => {
				self.server_actions
					.sent
					.insert(user, InviteStatus::Failed(failure));
				self.server_actions.status = Some((guild, failure.label()));
				if failure.ends_session() {
					self.fail(failure);
				}
			}
		}
		Ok(())
	}
	pub(crate) fn delete_server_mfa_allowed(&self, guild: Id, request: u64) -> bool {
		self.can_delete_server(guild)
			&& self
				.server_actions
				.pending
				.as_ref()
				.is_some_and(|(action, sequence, _)| {
					*action == Action::Delete(guild) && *sequence == request
				})
	}
	pub fn server_action_pending(&self) -> bool {
		self.server_actions.pending.is_some()
	}
	pub fn server_action_status(&self, guild: Id) -> Option<&'static str> {
		self.server_actions
			.status
			.filter(|(id, _)| *id == guild)
			.map(|(_, text)| text)
	}
	pub fn created_invite(&self, guild: Id) -> Option<&str> {
		self.server_actions
			.invite
			.as_ref()
			.filter(|(id, channel, _, at, options)| {
				*id == guild
					&& self.can_create_server_invite(guild, *channel)
					&& (options.max_age == 0
						|| at.elapsed() < Duration::from_secs(u64::from(options.max_age)))
			})
			.map(|(_, _, url, _, _)| url.as_str())
	}
	pub fn created_invite_options(&self, guild: Id) -> Option<InviteOptions> {
		self.created_invite(guild)?;
		self.server_actions.invite.as_ref().map(|i| i.4.clone())
	}
	pub fn clear_server_action_result(&mut self, guild: Id) {
		if self
			.server_actions
			.sending
			.as_ref()
			.is_some_and(|s| s.0 == guild)
		{
			return;
		}
		if self
			.server_actions
			.status
			.is_some_and(|(id, _)| id == guild)
		{
			self.server_actions.status = None;
		}
		if self
			.server_actions
			.invite
			.as_ref()
			.is_some_and(|(id, _, _, _, _)| *id == guild)
		{
			self.server_actions.invite = None;
			self.server_actions.sent.clear();
		}
	}
	pub fn can_create_server_invite(&self, guild: Id, channel: Id) -> bool {
		self.channel(channel)
			.is_some_and(|c| c.guild == Some(guild) && matches!(c.kind, 0 | 2 | 5 | 13 | 15 | 16))
			&& self.permission(channel, VIEW_CHANNEL | CREATE_INSTANT_INVITE) == Some(true)
	}
	pub fn invite_channel(&self, guild: Id) -> Option<Id> {
		self.selected
			.filter(|id| self.can_create_server_invite(guild, *id))
			.or_else(|| {
				self.channels
					.iter()
					.find(|c| self.can_create_server_invite(guild, c.id))
					.map(|c| c.id)
			})
	}
	pub fn leave_server_reason(&self, guild: Id) -> Option<&'static str> {
		if self.guild(guild).is_none() {
			return Some("Server is no longer available");
		}
		let Some(owner) = self.permissions.guilds.get(&guild).and_then(|g| g.owner) else {
			return Some("Server ownership is not available yet");
		};
		let Some(user) = self.user.as_ref() else {
			return Some("Sign in before leaving a server");
		};
		if owner == user.id {
			return Some("Transfer ownership in Discord before leaving this server");
		}
		if self.pending.iter().any(|p| {
			self.channel(p.channel)
				.is_some_and(|c| c.guild == Some(guild))
		}) || self
			.voice
			.active
			.as_ref()
			.is_some_and(|call| call.guild == Some(guild))
		{
			return Some("Finish pending messages and leave the call before leaving this server");
		}
		None
	}
	pub fn create_server_invite(&mut self, guild: Id, channel: Id) -> Option<Command> {
		self.create_server_invite_with_options(guild, channel, InviteOptions::default())
	}
	pub fn create_server_invite_with_options(
		&mut self,
		guild: Id,
		channel: Id,
		mut options: InviteOptions,
	) -> Option<Command> {
		options.normalize();
		if !options.valid() || self.server_invite_pending() {
			return None;
		}
		if !self.can_create_server_invite(guild, channel) {
			self.server_actions.status = Some((
				guild,
				"You need Create Invite permission in a visible channel",
			));
			return None;
		}
		self.request_server_action(Action::CreateInvite {
			guild,
			channel,
			options,
		})
	}
	pub fn leave_server(&mut self, guild: Id) -> Option<Command> {
		if let Some(reason) = self.leave_server_reason(guild) {
			self.server_actions.status = Some((guild, reason));
			return None;
		}
		self.request_server_action(Action::Leave(guild))
	}
	pub fn can_delete_server(&self, guild: Id) -> bool {
		self.guild(guild).is_some()
			&& self.user.as_ref().is_some_and(|user| {
				self.permissions
					.guilds
					.get(&guild)
					.and_then(|permissions| permissions.owner)
					== Some(user.id)
			})
	}
	pub fn delete_server_reason(&self, guild: Id) -> Option<&'static str> {
		if !self.can_delete_server(guild) {
			return Some("Only the server owner can delete this server");
		}
		if self.server_settings.pending
			|| self.server_admin.pending
			|| self.pending.iter().any(|pending| {
				self.channel(pending.channel)
					.is_some_and(|channel| channel.guild == Some(guild))
			}) || self
			.voice
			.active
			.as_ref()
			.is_some_and(|call| call.guild == Some(guild))
		{
			return Some("Finish pending changes, messages and calls before deleting this server");
		}
		None
	}
	pub fn delete_server(&mut self, guild: Id) -> Option<Command> {
		if let Some(reason) = self.delete_server_reason(guild) {
			self.server_actions.status = Some((guild, reason));
			return None;
		}
		self.request_server_action(Action::Delete(guild))
	}
	fn request_server_action(&mut self, action: Action) -> Option<Command> {
		if self.server_action_pending() || self.server_invite_pending() {
			return None;
		}
		let guild = action.guild();
		if !self.demo && (self.auth != AuthState::Authenticated || !self.gateway_connected) {
			self.server_actions.status =
				Some((guild, "Server actions unavailable while disconnected"));
			return None;
		}
		self.server_actions.sequence = self.server_actions.sequence.wrapping_add(1);
		let request = self.server_actions.sequence;
		self.server_actions.pending = Some((action.clone(), request, false));
		self.clear_server_action_result(guild);
		Some(Command::ServerAction { action, request })
	}
	pub(crate) fn cancel_server_action(&mut self) {
		if let Some((guild, user, _, _)) = self.server_actions.sending.take() {
			self.server_actions
				.sent
				.insert(user, InviteStatus::Failed(Failure::Ambiguous));
			self.server_actions.status = Some((guild, Failure::Ambiguous.label()));
		}
		if let Some((action, _, _)) = self.server_actions.pending.take() {
			self.server_actions.status = Some((
				action.guild(),
				"Outcome unknown; check Discord before retrying",
			));
		}
	}
	pub(crate) fn observe_server_joined(&mut self, guild: Id) {
		if let Some((Action::Leave(id), _, observed)) = &mut self.server_actions.pending
			&& *id == guild
		{
			*observed = true;
		}
	}
	pub(crate) fn apply_server_action(&mut self, event: Event) -> Result<(), &'static str> {
		if let Event::InviteSent {
			guild,
			user,
			request,
			result,
		} = event
		{
			return self.apply_server_invite_sent(guild, user, request, result.map(|sent| *sent));
		}
		let Event::Written {
			action,
			request,
			result,
		} = event
		else {
			unreachable!()
		};
		let Some((pending, sequence, observed)) = self.server_actions.pending.as_ref() else {
			return Ok(());
		};
		if *pending != action || *sequence != request {
			return Ok(());
		}
		let observed = *observed;
		self.server_actions.pending = None;
		let result = result.and_then(|code| match action {
			Action::CreateInvite { .. }
				if code.as_ref().is_some_and(|code| {
					crate::invites::valid_code(code) && code.capacity() <= 1024
				}) =>
			{
				Ok(code)
			}
			Action::Leave(_) | Action::Delete(_) | Action::Notifications { .. }
				if code.is_none() =>
			{
				Ok(None)
			}
			_ => Err(Failure::Ambiguous),
		});
		let action_guild = action.guild();
		let status = match result {
			Err(failure) => {
				if failure.ends_session() {
					self.fail(failure);
				}
				failure.label()
			}
			Ok(code) => match action {
				Action::Notifications { guild, options } => {
					if observed || self.guild(guild).is_none() {
						"Request completed; latest notification settings shown"
					} else {
						self.confirm_server_notifications(guild, options)?;
						"Notification settings saved"
					}
				}
				Action::CreateInvite {
					guild,
					channel,
					options,
				} => {
					if self.can_create_server_invite(guild, channel) {
						self.server_actions.sent.clear();
						self.server_actions.invite = Some((
							guild,
							channel,
							format!("https://discord.gg/{}", code.unwrap()),
							Instant::now(),
							options,
						));
						"Invite created"
					} else {
						"Invite created, but channel access changed; check Discord"
					}
				}
				Action::Leave(guild) | Action::Delete(guild) => {
					if observed {
						"Request completed; latest server membership shown"
					} else {
						self.remove_server(guild);
						if matches!(action, Action::Delete(_)) {
							"Deleted server"
						} else {
							"Left server"
						}
					}
				}
			},
		};
		self.server_actions.status = Some((action_guild, status));
		self.status = status;
		Ok(())
	}
	pub(crate) fn remove_server(&mut self, guild: Id) {
		self.interrupt_forum_for_guild(guild);
		self.forget_guild_preferences(guild);
		if self.application_commands.scope == Some(guild) {
			self.application_commands.clear();
		}
		let removed = self
			.channels
			.iter()
			.filter(|c| c.guild == Some(guild))
			.map(|c| c.id)
			.collect();
		self.remove_channels(&removed);
		if self.selected.is_some_and(|id| removed.contains(&id)) {
			self.arrived_home();
		}
		self.guilds.retain(|g| g.id != guild);
		self.remove_server_display(guild);
		self.force_sync_banners.remove(&guild);
		self.soundboard.remove_synced_guild_sounds(guild);
		self.guild_clans.remove(&guild);
		self.community.remove_guild_active_events(guild);
		self.server_incidents.remove(&guild);
		self.remove_onboarding_guild(guild);
		if self.voice.status_requested == Some(guild) {
			self.voice.status_requested = None;
			self.voice.status_retry = None;
		}
		self.permissions.remove_guild(&guild);
		self.permissions.clear_cache();
		self.invalidate_navigation();
		self.clear_server_action_result(guild);
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{Envelope, Event as CoreEvent};
	fn state() -> State {
		let mut state = State {
			user: Some(model::User {
				member_avatar: None,
				username: None,
				primary_guild: None,
				cosmetics: None,
				id: Id(1),
				name: "Synthetic".into(),
				avatar: None,
				webhook: false,
				kind: Default::default(),
				discriminator: 0,
			}),
			guilds: vec![model::Guild {
				default_message_notifications: None,
				stickers: None,
				id: Id(2),
				name: "Synthetic server".into(),
				icon: None,
				emojis: None,
			}],
			channels: vec![model::Channel {
				nsfw: false,
				last_pin_timestamp: None,
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				id: Id(3),
				guild: Some(Id(2)),
				name: "general".into(),
				kind: 0,
				parent_id: None,
				position: 0,
				recipients: vec![],
				last_message: None,
				icon: None,
				member_list_id: None,
				tags: None,
				message_count: None,
			}],
			selected: Some(Id(3)),
			auth: AuthState::Authenticated,
			gateway_connected: true,
			..State::default()
		};
		state
			.permissions
			.replace(model::permissions::Snapshot {
				guilds: vec![model::permissions::Guild {
					id: Id(2),
					owner: Some(Id(9)),
					roles: Some(vec![model::permissions::Role {
						icon: None,
						unicode_emoji: None,
						id: Id(2),
						bits: VIEW_CHANNEL | CREATE_INSTANT_INVITE,
						name: String::new(),
						color: 0,
						secondary_color: None,
						tertiary_color: None,
						position: 0,
						hoist: false,
					}]),
					member: Some(model::permissions::Member {
						roles: vec![],
						timeout_until: None,
					}),
				}],
				channels: vec![model::permissions::Channel {
					id: Id(3),
					guild: Id(2),
					overwrites: Some(vec![]),
				}],
			})
			.unwrap();
		state
	}
	fn finish(state: &mut State, command: Command, result: Result<Option<String>, Failure>) {
		let Command::ServerAction { action, request } = command else {
			panic!("wrong command");
		};
		let event = CoreEvent::ServerAction(Event::Written {
			action,
			request,
			result,
		});
		if matches!(
			&event,
			CoreEvent::ServerAction(Event::Written {
				action: Action::Leave(_),
				result: Ok(None),
				..
			})
		) {
			assert!(
				event.changes_access(),
				"confirmed leave must invalidate cached access"
			);
		}
		state.apply(Envelope {
			generation: state.generation,
			event,
		});
	}
	fn known_preferences(state: &mut State) {
		state
			.apply_notification_preferences(crate::notifications::Event::Settings {
				entries: vec![crate::notifications::Setting {
					guild: Some(Id(2)),
					flags: Some(0),
					muted: Some(false),
					level: Some(3),
					suppress_roles: Some(false),
					suppress_everyone: Some(false),
					hide_muted_channels: Some(false),
					..Default::default()
				}],
				replace: true,
			})
			.unwrap();
	}
	fn take_preference(state: &mut State) -> Box<crate::preferences_sync::Request> {
		state.flush_channel_preferences();
		let Command::ChannelPreferences(request) = state
			.poll_channel_preferences(std::time::Instant::now())
			.expect("preference queued")
		else {
			panic!()
		};
		request
	}
	fn finish_preference(
		state: &mut State,
		request: &crate::preferences_sync::Request,
		result: Result<(), Failure>,
	) {
		let mut event = state.demo_channel_preferences(request);
		if let Err(error) = result {
			event.result = Err(error);
		}
		state.finish_channel_preferences(event).unwrap();
	}
	#[test]
	fn timed_server_mutes_preserve_other_settings_and_do_not_replay_after_logout() {
		use crate::channel_actions::Mute;
		let mut state = state();
		known_preferences(&mut state);
		state.permissions.guilds.clear();
		assert!(state.set_server_mute(Id(2), Mute::For(1)).is_none());
		assert!(
			state
				.poll_channel_preferences(std::time::Instant::now())
				.is_none()
		);
		state.set_server_mute(Id(2), Mute::For(900));
		let until = state.server_notification_settings(Id(2)).mute_until;
		assert!(until.is_some_and(|until| until > State::permission_time()));
		let request = take_preference(&mut state);
		assert_eq!(request.patch.fields.level, model::Patch::Absent);
		finish_preference(&mut state, &request, Ok(()));
		state.update_server_notifications(
			Id(2),
			NotificationOptions {
				suppress_roles: Some(true),
				..Default::default()
			},
		);
		let request = take_preference(&mut state);
		finish_preference(&mut state, &request, Ok(()));
		assert_eq!(state.server_notification_settings(Id(2)).mute_until, until);
		state.set_server_mute(Id(2), Mute::Unmute);
		let request = take_preference(&mut state);
		finish_preference(&mut state, &request, Ok(()));
		assert_eq!(
			state.server_notification_settings(Id(2)),
			NotificationOptions {
				muted: Some(false),
				mute_until: None,
				level: Some(3),
				suppress_roles: Some(true),
				suppress_everyone: Some(false),
				..Default::default()
			}
		);
		state.set_server_mute(Id(2), Mute::For(900));
		let request = take_preference(&mut state);
		state.logout();
		finish_preference(&mut state, &request, Ok(()));
		assert_eq!(
			state.server_notification_settings(Id(2)),
			NotificationOptions::default()
		);
	}
	#[test]
	fn notification_writes_need_membership_not_admin_and_confirm_after_unrelated_events() {
		use crate::preferences_sync::Status;
		use model::{
			Patch,
			guild_preferences::{Fields, Update},
		};
		let mut state = state();
		known_preferences(&mut state);
		state.permissions.guilds.clear();
		let edit = NotificationOptions {
			level: Some(1),
			..Default::default()
		};
		for (guild, options) in [
			(Id(99), edit),
			(Id(2), NotificationOptions::default()),
			(
				Id(2),
				NotificationOptions {
					level: Some(4),
					..edit
				},
			),
		] {
			state.update_server_notifications(guild, options);
		}
		assert!(
			state
				.poll_channel_preferences(std::time::Instant::now())
				.is_none()
		);
		state.update_server_notifications(Id(2), edit);
		let request = take_preference(&mut state);
		finish_preference(&mut state, &request, Err(Failure::Forbidden));
		assert_eq!(state.server_notification_settings(Id(2)).level, Some(3));
		assert!(matches!(
			state.channel_preference_status(Id(2), None),
			Some(Status::Failed(_))
		));
		assert!(state.retry_channel_preference(Id(2), None));
		let request = take_preference(&mut state);
		state
			.apply_guild_preference_update(Update {
				guild: Some(Id(2)),
				fields: Fields {
					suppress_roles: Patch::Value(true),
					..Default::default()
				},
				..Default::default()
			})
			.unwrap();
		finish_preference(&mut state, &request, Ok(()));
		assert_eq!(state.server_notification_settings(Id(2)).level, Some(1));
		assert_eq!(
			state.server_notification_settings(Id(2)).suppress_roles,
			Some(true)
		);
		state.update_server_notifications(
			Id(2),
			NotificationOptions {
				level: Some(0),
				..Default::default()
			},
		);
		let request = take_preference(&mut state);
		state
			.apply_guild_preference_update(Update {
				guild: Some(Id(2)),
				fields: Fields {
					level: Patch::Value(2),
					..Default::default()
				},
				..Default::default()
			})
			.unwrap();
		finish_preference(&mut state, &request, Ok(()));
		assert_eq!(state.server_notification_settings(Id(2)).level, Some(2));
		assert_eq!(
			state.channel_preference_status(Id(2), None),
			Some(Status::Conflict)
		);
		assert!(
			state
				.poll_channel_preferences(
					std::time::Instant::now() + std::time::Duration::from_secs(1)
				)
				.is_none()
		);
		state.gateway_connected = false;
		assert!(!state.can_update_server_notifications(Id(2)));
		assert!(state.update_server_notifications(Id(2), edit).is_none());
		state.gateway_connected = true;
		state.update_server_notifications(Id(2), edit);
		let request = take_preference(&mut state);
		state.logout();
		finish_preference(&mut state, &request, Ok(()));
		assert_eq!(state.server_notification_settings(Id(2)).level, None);
	}

	#[test]
	fn server_invites_options_friends_acknowledgement_and_cancellation() {
		let mut state = state();
		let friend = model::User {
			member_avatar: None,
			username: None,
			primary_guild: None,
			cosmetics: None,
			id: Id(8),
			name: "Friend".into(),
			avatar: None,
			webhook: false,
			kind: Default::default(),
			discriminator: 0,
		};
		state
			.apply_user_action(crate::user_actions::Event::Relationships(Some(vec![(
				friend.id, false,
			)])))
			.unwrap();
		state
			.apply_user_action(crate::user_actions::Event::Friends(Some(vec![(
				friend.clone(),
				"friend_user".into(),
			)])))
			.unwrap();
		assert!(state.send_server_invite(Id(2), friend.id).is_none());
		assert!(
			!InviteOptions {
				max_age: 2592001,
				..Default::default()
			}
			.valid()
		);
		assert!(
			!InviteOptions {
				max_uses: 101,
				..Default::default()
			}
			.valid()
		);
		let options = InviteOptions {
			max_age: 0,
			max_uses: 10,
			temporary: true,
			unique: false,
			role_ids: vec![Id(5)],
		};
		let command = state
			.create_server_invite_with_options(Id(2), Id(3), options.clone())
			.unwrap();
		finish(&mut state, command, Ok(Some("invite_test".into())));
		assert_eq!(state.created_invite_options(Id(2)), Some(options));
		assert!(state.send_server_invite(Id(2), Id(99)).is_none());
		state.drafts.insert(Id(3), "Keep the draft".into());
		let Command::SendServerInvite {
			guild,
			user,
			nonce,
			request,
			..
		} = state.send_server_invite(Id(2), friend.id).unwrap()
		else {
			panic!()
		};
		assert_eq!(
			state.server_invite_status(guild, user),
			Some(InviteStatus::Sending)
		);
		assert!(state.send_server_invite(guild, user).is_none());
		assert!(state.create_server_invite(guild, Id(3)).is_none());
		state.clear_server_action_result(guild);
		assert!(state.created_invite(guild).is_some());
		let mut channel = state.channel(Id(3)).unwrap().clone();
		channel.id = Id(10);
		channel.guild = None;
		channel.kind = 1;
		channel.recipients = vec![friend];
		let mut message = crate::tests::message(100);
		message.channel = channel.id;
		message.author = state.user.clone().unwrap();
		message.nonce = Some(nonce);
		message.content = "https://discord.gg/invite_test".into();
		state
			.apply_server_action(Event::InviteSent {
				guild,
				user,
				request: request + 1,
				result: Ok(Box::new((channel.clone(), message.clone()))),
			})
			.unwrap();
		assert!(state.server_invite_pending());
		let expected_bytes = size_of::<CoreEvent>() + channel.bytes() + message.bytes();
		let event = CoreEvent::ServerAction(Event::InviteSent {
			guild,
			user,
			request,
			result: Ok(Box::new((channel, message))),
		});
		assert_eq!(event.bytes(), expected_bytes);
		state.apply(Envelope {
			generation: state.generation,
			event,
		});
		assert_eq!(
			state.server_invite_status(guild, user),
			Some(InviteStatus::Sent)
		);
		assert!(state.send_server_invite(guild, user).is_none());
		assert_eq!(state.selected, Some(Id(3)));
		assert_eq!(state.drafts[&Id(3)], "Keep the draft");
		assert!(state.channel(Id(10)).is_some());
		let command = state.create_server_invite(guild, Id(3)).unwrap();
		finish(&mut state, command, Ok(Some("new_link".into())));
		let command = state.send_server_invite(guild, user).unwrap();
		state.command_rejected(command);
		assert!(!state.server_invite_pending());
		let command = state.send_server_invite(guild, user).unwrap();
		state.cancel_server_action();
		assert_eq!(
			state.server_invite_status(guild, user),
			Some(InviteStatus::Failed(Failure::Ambiguous))
		);
		assert!(state.send_server_invite(guild, user).is_none());
		state.command_rejected(command);
		assert_eq!(
			state.server_invite_status(guild, user),
			Some(InviteStatus::Failed(Failure::Ambiguous))
		);
	}
	#[test]
	fn server_actions_scope_permissions_and_confirmed_removal() {
		let mut owner = state();
		assert!(!owner.can_delete_server(Id(2)));
		assert!(owner.delete_server(Id(2)).is_none());
		owner.permissions.guilds.get_mut(&Id(2)).unwrap().owner = Some(Id(1));
		assert!(owner.can_delete_server(Id(2)));
		let delete = owner.delete_server(Id(2)).unwrap();
		finish(&mut owner, delete, Ok(None));
		assert!(owner.guild(Id(2)).is_none());
		let mut state = state();
		assert_eq!(state.invite_channel(Id(2)), Some(Id(3)));
		assert_eq!(state.invite_channel(Id(8)), None);
		assert!(state.create_server_invite(Id(8), Id(3)).is_none());
		let invite = state.create_server_invite(Id(2), Id(3)).unwrap();
		assert!(state.leave_server(Id(2)).is_none());
		finish(&mut state, invite, Ok(Some("safe-code_1".into())));
		assert_eq!(
			state.created_invite(Id(2)),
			Some("https://discord.gg/safe-code_1")
		);
		assert_eq!(state.created_invite(Id(8)), None);
		let invite = state.create_server_invite(Id(2), Id(3)).unwrap();
		finish(&mut state, invite, Ok(Some("../malicious".into())));
		assert_eq!(state.created_invite(Id(2)), None);
		assert_eq!(
			state.server_action_status(Id(2)),
			Some(Failure::Ambiguous.label())
		);
		state.permissions.guilds.get_mut(&Id(2)).unwrap().owner = Some(Id(1));
		assert!(state.leave_server(Id(2)).is_none());
		state.permissions.guilds.get_mut(&Id(2)).unwrap().owner = None;
		assert!(state.leave_server(Id(2)).is_none());
		state.permissions.guilds.get_mut(&Id(2)).unwrap().owner = Some(Id(9));
		state.drafts.insert(Id(3), "Keep draft".into());
		let leave = state.leave_server(Id(2)).unwrap();
		finish(&mut state, leave, Err(Failure::Ambiguous));
		assert!(state.guild(Id(2)).is_some());
		let old = state.leave_server(Id(2)).unwrap();
		state.cancel_server_action();
		let new = state.leave_server(Id(2)).unwrap();
		finish(&mut state, old, Ok(None));
		assert!(state.server_action_pending());
		assert!(state.guild(Id(2)).is_some());
		finish(&mut state, new, Ok(None));
		assert!(state.guild(Id(2)).is_none());
		assert!(state.channel(Id(3)).is_none());
		assert_eq!(state.selected, None);
		assert_eq!(state.drafts[&Id(3)], "Keep draft");
	}
	#[test]
	fn permanent_guild_departure_removes_navigation_and_preserves_pending_rejoin_guards() {
		let mut state = state();
		let guild = state.guild(Id(2)).unwrap().clone();
		let channel = state.channel(Id(3)).unwrap().clone();
		state.apply(Envelope {
			generation: state.generation.wrapping_add(1),
			event: CoreEvent::GuildRemoved(Id(2)),
		});
		assert!(state.guild(Id(2)).is_some());
		let leave = state.leave_server(Id(2)).unwrap();
		state.drafts.insert(Id(3), "Preserved draft".into());
		let mut message = crate::tests::message(20);
		message.channel = Id(3);
		state.timeline.insert(message, false, false).unwrap();
		state.apply(Envelope {
			generation: state.generation,
			event: CoreEvent::GuildRemoved(Id(999)),
		});
		assert!(state.guild(Id(2)).is_some());
		assert_eq!(state.selected, Some(Id(3)));
		state.apply(Envelope {
			generation: state.generation,
			event: CoreEvent::GuildRemoved(Id(2)),
		});
		assert!(state.guild(Id(2)).is_none());
		assert!(state.channel(Id(3)).is_none());
		assert!(!state.permissions.guilds.contains_key(&Id(2)));
		assert!(!state.permissions.channels.contains_key(&Id(3)));
		assert_eq!(state.selected, None);
		assert!(state.timeline.is_empty());
		assert_eq!(state.drafts[&Id(3)], "Preserved draft");
		assert!(state.server_action_pending());
		state.apply(Envelope {
			generation: state.generation,
			event: CoreEvent::GuildJoined(guild),
		});
		state.apply(Envelope {
			generation: state.generation,
			event: CoreEvent::ChannelCreated(channel),
		});
		finish(&mut state, leave, Ok(None));
		assert!(state.guild(Id(2)).is_some());
		assert!(state.channel(Id(3)).is_some());
	}
	#[test]
	fn server_actions_reject_stale_sessions_and_keep_rejoined_guilds() {
		let mut state = state();
		let leave = state.leave_server(Id(2)).unwrap();
		state.observe_server_joined(Id(2));
		finish(&mut state, leave, Ok(None));
		assert!(state.guild(Id(2)).is_some());
		let invite = state.create_server_invite(Id(2), Id(3)).unwrap();
		state.command_rejected(invite);
		assert!(!state.server_action_pending());
		state.gateway_connected = false;
		assert!(state.create_server_invite(Id(2), Id(3)).is_none());
		state.gateway_connected = true;
		let old = state.create_server_invite(Id(2), Id(3)).unwrap();
		let Command::ServerAction { action, request } = old else {
			unreachable!()
		};
		let generation = state.generation;
		state.logout();
		state.apply(Envelope {
			generation,
			event: CoreEvent::ServerAction(Event::Written {
				action,
				request,
				result: Ok(Some("old".into())),
			}),
		});
		assert_eq!(state.created_invite(Id(2)), None);
	}
}
