use crate::{
	State,
	auth::{AuthState, Failure},
};
use model::{Freshness, Id, Reaction, ReactionEmoji, User};
use std::collections::BTreeSet;

pub const MAX_PREFERRED_REACTIONS: usize = 128;
pub const MAX_REACTION_PREFERENCE_BYTES: usize = 32 * 1024;

/// Read-only projection of the account's synced reaction ranking. Local usage stays separate.
#[derive(Default)]
pub struct Preferences {
	pub ranked: Vec<String>,
	pub revision: u64,
	owner: Option<Id>,
	sequence: u64,
	pending: Option<u64>,
	pub(super) dirty: bool,
	pub(super) failures: u8,
	last_read: Option<std::time::Instant>,
}

impl Preferences {
	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ self.ranked.capacity() * size_of::<String>()
			+ self.ranked.iter().map(String::capacity).sum::<usize>()
	}
}

impl State {
	pub(crate) fn retain_reaction_preferences(&mut self, owner: Id) {
		if self.reaction_preferences.owner != Some(owner) {
			let sequence = self.reaction_preferences.sequence;
			let revision = self.reaction_preferences.revision.wrapping_add(1);
			self.reaction_preferences = Preferences {
				owner: Some(owner),
				dirty: true,
				sequence,
				revision,
				..Default::default()
			};
		}
	}
	pub fn reaction_preferences_delay(
		&self,
		now: std::time::Instant,
	) -> Option<std::time::Duration> {
		let preferences = &self.reaction_preferences;
		(preferences.dirty && preferences.pending.is_none() && preferences.failures < 3).then(
			|| {
				preferences
					.last_read
					.map_or(std::time::Duration::ZERO, |at| {
						std::time::Duration::from_secs(5)
							.saturating_sub(now.saturating_duration_since(at))
					})
			},
		)
	}
	pub(crate) fn interrupt_reaction_preferences(&mut self) {
		self.reaction_preferences.pending = None;
		self.reaction_preferences.dirty = true;
		self.reaction_preferences.failures = 0;
		self.reaction_preferences.last_read = None;
	}
	/// One account read after READY, then coalesced reads when another session updates frecency.
	pub fn next_reaction_preferences_read(
		&mut self,
		now: std::time::Instant,
	) -> Option<crate::Command> {
		if self.demo || self.auth != AuthState::Authenticated || !self.gateway_connected {
			return None;
		}
		let owner = self.user.as_ref()?.id;
		let preferences = &mut self.reaction_preferences;
		if preferences.owner != Some(owner) {
			let sequence = preferences.sequence;
			let revision = preferences.revision.wrapping_add(1);
			*preferences = Preferences {
				owner: Some(owner),
				dirty: true,
				sequence,
				revision,
				..Default::default()
			};
		}
		if !preferences.dirty
			|| preferences.pending.is_some()
			|| preferences.failures >= 3
			|| preferences.last_read.is_some_and(|at| {
				now.saturating_duration_since(at) < std::time::Duration::from_secs(5)
			}) {
			return None;
		}
		preferences.sequence = preferences.sequence.wrapping_add(1);
		preferences.pending = Some(preferences.sequence);
		preferences.dirty = false;
		preferences.last_read = Some(now);
		Some(crate::Command::ReactionPreferences {
			request: preferences.sequence,
		})
	}
	pub(crate) fn apply_reaction_preferences(
		&mut self,
		request: u64,
		result: Result<Vec<String>, Failure>,
	) {
		let preferences = &mut self.reaction_preferences;
		if preferences.pending != Some(request)
			|| preferences.owner != self.user.as_ref().map(|user| user.id)
		{
			return;
		}
		preferences.pending = None;
		let fatal = result
			.as_ref()
			.err()
			.copied()
			.filter(|failure| failure.ends_session() && *failure != Failure::Capacity);
		match result {
			Ok(mut ranked)
				if ranked.len() <= MAX_PREFERRED_REACTIONS
					&& ranked.capacity() * size_of::<String>()
						+ ranked.iter().map(String::capacity).sum::<usize>()
						<= MAX_REACTION_PREFERENCE_BYTES
					&& ranked.iter().all(|key| {
						!key.is_empty() && key.len() <= 128 && !key.chars().any(char::is_control)
					}) =>
			{
				ranked.shrink_to_fit();
				for key in &mut ranked {
					key.shrink_to_fit();
				}
				preferences.ranked = ranked;
				preferences.revision = preferences.revision.wrapping_add(1);
				preferences.failures = 0;
			}
			_ => {
				preferences.failures = preferences.failures.saturating_add(1);
				preferences.dirty = true;
			}
		}
		if let Some(failure) = fatal {
			self.fail(failure);
		}
	}
}

pub enum Command {
	Read {
		channel: Id,
		message: Id,
		request: u64,
	},
	Set {
		channel: Id,
		message: Id,
		emoji: ReactionEmoji,
		add: bool,
		burst: bool,
		request: u64,
	},
	Users {
		channel: Id,
		message: Id,
		emoji: ReactionEmoji,
		burst: bool,
		after: Option<Id>,
		request: u64,
	},
	/// Documented: `DELETE /channels/{c}/messages/{m}/reactions` (requires `MANAGE_MESSAGES`).
	RemoveAll {
		channel: Id,
		message: Id,
		request: u64,
	},
	/// Documented: `DELETE /channels/{c}/messages/{m}/reactions/{emoji}` (requires `MANAGE_MESSAGES`).
	RemoveEmoji {
		channel: Id,
		message: Id,
		emoji: ReactionEmoji,
		request: u64,
	},
	/// Documented: `DELETE /channels/{c}/messages/{m}/reactions/{emoji}/{user}` (requires `MANAGE_MESSAGES`).
	RemoveUser {
		channel: Id,
		message: Id,
		emoji: ReactionEmoji,
		user: Id,
		request: u64,
	},
}
pub enum Event {
	Delta {
		channel: Id,
		message: Id,
		user: Id,
		emoji: ReactionEmoji,
		add: bool,
		burst: bool,
		burst_colors: Vec<String>,
	},
	Cleared {
		channel: Id,
		message: Id,
		emoji: Option<ReactionEmoji>,
	},
	Changed {
		channel: Id,
		message: Id,
	},
	Read {
		channel: Id,
		message: Id,
		request: u64,
		result: Result<Vec<Reaction>, Failure>,
	},
	Written {
		channel: Id,
		message: Id,
		request: u64,
		result: Result<(), Failure>,
	},
	Users {
		channel: Id,
		message: Id,
		emoji: ReactionEmoji,
		burst: bool,
		request: u64,
		result: Result<Vec<User>, Failure>,
	},
}
pub const REACTION_USER_PAGE: usize = 100;
pub const MAX_REACTION_USERS: usize = 1_000;
pub const MAX_REACTION_USER_BYTES: usize = 256 * 1024;
pub const MAX_PENDING_REACTION_OPS: usize = 16;

#[derive(Clone, PartialEq, Eq)]
pub struct ReactionReactor {
	pub user: User,
	pub burst: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReactorStream {
	pub loading: bool,
	pub exhausted: bool,
	pub after: Option<Id>,
	request: Option<u64>,
	pub error: Option<&'static str>,
}

pub struct ReactionUsers {
	pub channel: Id,
	pub message: Id,
	pub emoji: ReactionEmoji,
	pub normal: ReactorStream,
	pub burst: ReactorStream,
	pub users: Vec<ReactionReactor>,
	pub open: bool,
	bytes: usize,
}
impl ReactionUsers {
	pub fn loading(&self) -> bool {
		self.normal.loading || self.burst.loading
	}
	pub fn exhausted(&self) -> bool {
		self.normal.exhausted && self.burst.exhausted
	}
	pub fn error(&self) -> Option<&'static str> {
		self.normal.error.or(self.burst.error)
	}
}

enum ReactionWriteOp {
	Set {
		emoji: ReactionEmoji,
		add: bool,
		burst: bool,
	},
	RemoveAll {
		before: Vec<Reaction>,
	},
	RemoveEmoji {
		before: Vec<Reaction>,
	},
	RemoveUser {
		emoji: ReactionEmoji,
		removed: Option<ReactionReactor>,
	},
}

struct InFlightWrite {
	message: Id,
	request: u64,
	forum_post: bool,
	echoed: bool,
	prior_failed: bool,
	op: ReactionWriteOp,
}

#[derive(Default)]
pub struct Reactions {
	dirty: BTreeSet<Id>,
	touched_during_history: BTreeSet<Id>,
	read: Option<(Id, u64)>,
	in_flight: std::collections::VecDeque<InFlightWrite>,
	pub writing: Option<(Id, u64)>,
	sequence: u64,
	pub users: Option<ReactionUsers>,
}
impl Reactions {
	pub fn cancel_read(&mut self) {
		if let Some((message, _)) = self.read.take() {
			self.dirty.insert(message);
		}
	}
	pub fn reset(&mut self) {
		self.dirty.clear();
		self.touched_during_history.clear();
		self.read = None;
		self.in_flight.clear();
		self.writing = None;
		self.users = None;
		self.sequence = self.sequence.wrapping_add(1);
	}
	pub fn clear_history_touches(&mut self) {
		self.touched_during_history.clear();
	}
	pub fn busy(&self) -> bool {
		self.in_flight.len() >= MAX_PENDING_REACTION_OPS
			|| (self.in_flight.is_empty() && self.writing.is_some())
	}
	pub fn has_pending_write(&self, message: Id) -> bool {
		self.in_flight
			.iter()
			.any(|entry| !entry.forum_post && entry.message == message)
	}
	pub fn pending_count(&self) -> usize {
		self.in_flight.len()
	}
	pub fn display<'a>(&'a self, message: &'a model::Message) -> Option<&'a [Reaction]> {
		message.reactions.as_deref()
	}
	pub fn invalidated(&self, id: Id) -> bool {
		self.dirty.contains(&id) || self.read.is_some_and(|(message, _)| message == id)
	}
	pub fn preserve_on_history(&self, id: Id) -> bool {
		self.invalidated(id)
			|| self.touched_during_history.contains(&id)
			|| self.has_pending_write(id)
	}
	fn sync_writing_head(&mut self) {
		self.writing = self
			.in_flight
			.front()
			.map(|entry| (entry.message, entry.request));
	}
}
impl State {
	/// Documented reaction moderation requires `MANAGE_MESSAGES` in a guild channel.
	pub fn can_manage_reactions(&self, channel: Id, message: Id) -> bool {
		self.auth == AuthState::Authenticated
			&& self.gateway_connected
			&& self.freshness == Freshness::Fresh
			&& self.selected == Some(channel)
			&& self.channel(channel).is_some_and(|c| c.guild.is_some())
			&& !self.timeline.is_deleted(message)
			&& self.timeline.get(message).is_some_and(|m| {
				m.channel == channel
					&& !m.ephemeral && self.reactions.display(m).is_some_and(|r| !r.is_empty())
			}) && self.permission(channel, model::permissions::MANAGE_MESSAGES) == Some(true)
	}
	pub fn request_reaction_users(
		&mut self,
		message: Id,
		emoji: ReactionEmoji,
		open: bool,
	) -> Vec<crate::Command> {
		if self.auth != AuthState::Authenticated
			|| !self.gateway_connected
			|| self.freshness != Freshness::Fresh
			|| !emoji.valid()
			|| emoji.name.is_none()
		{
			return Vec::new();
		}
		let Some(channel) = self.selected else {
			return Vec::new();
		};
		let Some(source) = self.timeline.get(message) else {
			return Vec::new();
		};
		if !self.can_read_history(channel) || source.channel != channel {
			return Vec::new();
		}
		let Some(reaction) = self
			.reactions
			.display(source)
			.and_then(|list| list.iter().find(|r| r.emoji.same(&emoji)))
			.cloned()
		else {
			return Vec::new();
		};
		if let Some(details) = &mut self.reactions.users
			&& details.message == message
			&& details.emoji.same(&emoji)
		{
			details.open |= open;
			return Vec::new();
		}
		let has_normal = reaction.normal_count() > 0 || !reaction.has_burst();
		let has_burst = reaction.burst_count() > 0;
		let mut commands = Vec::with_capacity(2);
		let mut normal = ReactorStream {
			exhausted: !has_normal,
			..ReactorStream::default()
		};
		let mut burst = ReactorStream {
			exhausted: !has_burst,
			..ReactorStream::default()
		};
		if has_normal {
			self.reactions.sequence = self.reactions.sequence.wrapping_add(1);
			let request = self.reactions.sequence;
			normal.loading = true;
			normal.request = Some(request);
			commands.push(crate::Command::Reactions(Command::Users {
				channel,
				message,
				emoji: emoji.clone(),
				burst: false,
				after: None,
				request,
			}));
		}
		if has_burst {
			self.reactions.sequence = self.reactions.sequence.wrapping_add(1);
			let request = self.reactions.sequence;
			burst.loading = true;
			burst.request = Some(request);
			commands.push(crate::Command::Reactions(Command::Users {
				channel,
				message,
				emoji: emoji.clone(),
				burst: true,
				after: None,
				request,
			}));
		}
		self.reactions.users = Some(ReactionUsers {
			channel,
			message,
			emoji,
			normal,
			burst,
			users: Vec::new(),
			open,
			bytes: 0,
		});
		commands
	}
	pub fn next_reaction_users_page(&mut self) -> Vec<crate::Command> {
		let Some(details) = self.reactions.users.as_mut() else {
			return Vec::new();
		};
		if details.users.len() >= MAX_REACTION_USERS {
			return Vec::new();
		}
		let mut commands = Vec::with_capacity(2);
		if !details.normal.loading && !details.normal.exhausted {
			self.reactions.sequence = self.reactions.sequence.wrapping_add(1);
			let request = self.reactions.sequence;
			details.normal.loading = true;
			details.normal.error = None;
			details.normal.request = Some(request);
			commands.push(crate::Command::Reactions(Command::Users {
				channel: details.channel,
				message: details.message,
				emoji: details.emoji.clone(),
				burst: false,
				after: details.normal.after,
				request,
			}));
		}
		if !details.burst.loading && !details.burst.exhausted {
			self.reactions.sequence = self.reactions.sequence.wrapping_add(1);
			let request = self.reactions.sequence;
			details.burst.loading = true;
			details.burst.error = None;
			details.burst.request = Some(request);
			commands.push(crate::Command::Reactions(Command::Users {
				channel: details.channel,
				message: details.message,
				emoji: details.emoji.clone(),
				burst: true,
				after: details.burst.after,
				request,
			}));
		}
		commands
	}
	pub fn close_reaction_users(&mut self) {
		self.reactions.users = None;
	}
	fn update_reactions(
		&mut self,
		channel: Id,
		message: Id,
		changed_emoji: Option<&ReactionEmoji>,
		update: impl Fn(&mut Vec<Reaction>) -> Result<(), &'static str>,
	) -> Result<(), &'static str> {
		if self.reactions.users.as_ref().is_some_and(|details| {
			details.message == message
				&& !details.open
				&& changed_emoji.is_none_or(|emoji| details.emoji.same(emoji))
		}) {
			self.reactions.users = None;
		}
		if self.selected != Some(channel)
			|| !self.can_view(channel)
			|| self.freshness == Freshness::Unavailable
			|| !self.gateway_connected
		{
			return Ok(());
		}
		let Some(mut values) = self.timeline.get(message).and_then(|m| m.reactions.clone()) else {
			// A delta cannot reconstruct a missing snapshot. Keep the bounded readback.
			self.refresh_reactions(message);
			return Ok(());
		};
		if update(&mut values).is_err() {
			// Corrupted or out-of-range delta: reconcile via one bounded readback.
			self.refresh_reactions(message);
			return Ok(());
		}
		if self.history_pending
			&& self.reactions.touched_during_history.len() < session_cache::MAX_MUTATIONS
		{
			self.reactions.touched_during_history.insert(message);
		}
		if self.reactions.read.is_some_and(|(id, _)| id == message) {
			// An older readback is in flight; mark dirty so its stale snapshot won't clobber this delta.
			self.queue_reaction_read(message);
		}
		self.timeline.set_reactions(message, Some(values))?;
		self.revision += 1;
		Ok(())
	}
	pub fn refresh_reactions(&mut self, message: Id) {
		if self.queue_reaction_read(message) {
			let _ = self.timeline.set_reactions(message, None);
			self.revision += 1;
		}
	}
	pub(super) fn queue_reaction_read(&mut self, message: Id) -> bool {
		if self.timeline.get(message).is_none() && !self.history_pending {
			return false;
		}
		if self.reactions.dirty.len() >= session_cache::MAX_MUTATIONS
			&& !self.reactions.dirty.contains(&message)
		{
			self.fail(Failure::Capacity);
			return false;
		}
		self.reactions.dirty.insert(message);
		true
	}
	pub fn next_reaction_read(&mut self) -> Option<crate::Command> {
		if self.auth != AuthState::Authenticated
			|| !self.gateway_connected
			|| self.freshness != Freshness::Fresh
			|| self.history_pending
			|| self.reactions.read.is_some()
			|| !self.reactions.in_flight.is_empty()
		{
			return None;
		}
		let channel = self.selected?;
		if !self.can_read_history(channel) {
			return None;
		}
		self.reactions
			.dirty
			.retain(|id| self.timeline.get(*id).is_some());
		let message = self.reactions.dirty.pop_first()?;
		self.reactions.sequence = self.reactions.sequence.wrapping_add(1);
		let request = self.reactions.sequence;
		self.reactions.read = Some((message, request));
		Some(crate::Command::Reactions(Command::Read {
			channel,
			message,
			request,
		}))
	}
	/// Set the desired membership without toggling a state that changed since approval.
	pub fn prepare_set_reaction(
		&mut self,
		message: Id,
		emoji: ReactionEmoji,
		add: bool,
	) -> Result<Option<crate::Command>, &'static str> {
		const UNAVAILABLE: &str =
			"This reaction is unavailable with the current access or pending action";
		if !emoji.valid()
			|| emoji.name.is_none()
			|| self.reactions.busy()
			|| self.reactions.has_pending_write(message)
			|| self.timeline.is_deleted(message)
			|| !self.can_react(message, Some(&emoji), add)
		{
			return Err(UNAVAILABLE);
		}
		let reactions = self
			.timeline
			.get(message)
			.and_then(|message| self.reactions.display(message))
			.ok_or(UNAVAILABLE)?;
		if reactions
			.iter()
			.any(|reaction| reaction.emoji.same(&emoji) && reaction.me)
			== add
		{
			return Ok(None);
		}
		self.prepare_reaction(message, emoji)
			.map(Some)
			.ok_or(UNAVAILABLE)
	}
	pub fn prepare_reaction(
		&mut self,
		message: Id,
		emoji: ReactionEmoji,
	) -> Option<crate::Command> {
		self.prepare_reaction_typed(message, emoji, false)
	}
	/// Toggle a Super Reaction (`?type=1`, entitlement-gated `[restricted]` on Discord).
	pub fn prepare_burst_reaction(
		&mut self,
		message: Id,
		emoji: ReactionEmoji,
	) -> Option<crate::Command> {
		self.prepare_reaction_typed(message, emoji, true)
	}
	fn prepare_reaction_typed(
		&mut self,
		message: Id,
		emoji: ReactionEmoji,
		burst: bool,
	) -> Option<crate::Command> {
		if self.auth != AuthState::Authenticated
			|| !self.gateway_connected
			|| self.freshness != Freshness::Fresh
			|| self.reactions.busy()
			|| !emoji.valid()
			|| emoji.name.is_none()
		{
			return None;
		}
		let channel = self.selected?;
		if self.timeline.is_deleted(message) {
			return None;
		}
		let reactions = self.timeline.get(message)?.reactions.as_ref()?;
		let existing = reactions.iter().find(|r| r.emoji.same(&emoji));
		if existing.is_none() && reactions.len() >= model::MAX_REACTIONS {
			self.status = "Reaction limit reached";
			return None;
		}
		let add = existing.is_none_or(|r| if burst { !r.me_burst } else { !r.me });
		if !self.can_react(message, Some(&emoji), add) {
			return None;
		}
		let mut after = reactions.clone();
		apply_optimistic_toggle(&mut after, &emoji, add, burst)?;
		if self.timeline.set_reactions(message, Some(after)).is_err() {
			return None;
		}
		if self.history_pending
			&& self.reactions.touched_during_history.len() < session_cache::MAX_MUTATIONS
		{
			self.reactions.touched_during_history.insert(message);
		}
		if self.reactions.read.is_some_and(|(id, _)| id == message) {
			self.reactions.read = None;
		}
		self.reactions.dirty.remove(&message);
		self.revision += 1;
		self.reactions.sequence = self.reactions.sequence.wrapping_add(1);
		let request = self.reactions.sequence;
		self.reactions.in_flight.push_back(InFlightWrite {
			message,
			request,
			forum_post: false,
			echoed: false,
			prior_failed: false,
			op: ReactionWriteOp::Set {
				emoji: emoji.clone(),
				add,
				burst,
			},
		});
		self.reactions.sync_writing_head();
		Some(crate::Command::Reactions(Command::Set {
			channel,
			message,
			emoji,
			add,
			burst,
			request,
		}))
	}
	/// Toggle a reaction directly on a forum post's starter message (`message_id == post_id`).
	pub fn prepare_forum_post_reaction(
		&mut self,
		post: Id,
		emoji: ReactionEmoji,
	) -> Option<crate::Command> {
		if post.0 == 0 || !emoji.valid() || emoji.name.is_none() || !self.can_read_history(post) {
			return None;
		}
		let parent = self.channel(post)?.parent_id?;
		if self.selected != Some(parent) || !self.is_forum(parent) {
			return None;
		}
		if !self.demo
			&& (self.auth != AuthState::Authenticated
				|| !self.gateway_connected
				|| self.reactions.busy())
		{
			return None;
		}
		let before = self
			.posts
			.preview_reactions(post)
			.unwrap_or_default()
			.to_vec();
		let existing = before.iter().find(|r| r.emoji.same(&emoji));
		if existing.is_none() && before.len() >= model::MAX_REACTIONS {
			self.status = "Reaction limit reached";
			return None;
		}
		let existing_nonzero = existing.is_some_and(|r| r.count > 0);
		let add = existing.is_none_or(|r| !r.me);
		if add {
			if self.timed_out(post) {
				return None;
			}
			if !existing_nonzero {
				if self.permission(post, model::permissions::ADD_REACTIONS) != Some(true) {
					return None;
				}
				if let Some(id) = emoji.id {
					let (source, custom) = self.custom_emoji(id)?;
					if !self.can_send_custom_emoji(post, source.id, custom) {
						return None;
					}
				}
			}
		}
		let mut after = before;
		apply_optimistic_toggle(&mut after, &emoji, add, false)?;
		self.posts.set_preview_reactions(post, after);
		self.revision += 1;
		if self.demo {
			return None;
		}
		self.reactions.sequence = self.reactions.sequence.wrapping_add(1);
		let request = self.reactions.sequence;
		self.reactions.in_flight.push_back(InFlightWrite {
			message: post,
			request,
			forum_post: true,
			echoed: false,
			prior_failed: false,
			op: ReactionWriteOp::Set {
				emoji: emoji.clone(),
				add,
				burst: false,
			},
		});
		self.reactions.sync_writing_head();
		Some(crate::Command::Reactions(Command::Set {
			channel: post,
			message: post,
			emoji,
			add,
			burst: false,
			request,
		}))
	}
	pub fn prepare_remove_all_reactions(&mut self, message: Id) -> Option<crate::Command> {
		let channel = self.selected?;
		if self.reactions.busy() || !self.can_manage_reactions(channel, message) {
			return None;
		}
		let before = self.timeline.get(message)?.reactions.clone()?;
		if before.is_empty() {
			return None;
		}
		if self
			.timeline
			.set_reactions(message, Some(Vec::new()))
			.is_err()
		{
			return None;
		}
		self.reactions.cancel_read();
		self.reactions.dirty.remove(&message);
		self.revision += 1;
		self.reactions.sequence = self.reactions.sequence.wrapping_add(1);
		let request = self.reactions.sequence;
		self.reactions.in_flight.push_back(InFlightWrite {
			message,
			request,
			forum_post: false,
			echoed: false,
			prior_failed: false,
			op: ReactionWriteOp::RemoveAll { before },
		});
		self.reactions.sync_writing_head();
		Some(crate::Command::Reactions(Command::RemoveAll {
			channel,
			message,
			request,
		}))
	}
	pub fn prepare_remove_emoji_reactions(
		&mut self,
		message: Id,
		emoji: ReactionEmoji,
	) -> Option<crate::Command> {
		let channel = self.selected?;
		if self.reactions.busy()
			|| !emoji.valid()
			|| emoji.name.is_none()
			|| !self.can_manage_reactions(channel, message)
		{
			return None;
		}
		let before = self.timeline.get(message)?.reactions.clone()?;
		if !before.iter().any(|r| r.emoji.same(&emoji)) {
			return None;
		}
		let mut after = before.clone();
		after.retain(|r| !r.emoji.same(&emoji));
		if self.timeline.set_reactions(message, Some(after)).is_err() {
			return None;
		}
		self.reactions.cancel_read();
		self.reactions.dirty.remove(&message);
		self.revision += 1;
		self.reactions.sequence = self.reactions.sequence.wrapping_add(1);
		let request = self.reactions.sequence;
		self.reactions.in_flight.push_back(InFlightWrite {
			message,
			request,
			forum_post: false,
			echoed: false,
			prior_failed: false,
			op: ReactionWriteOp::RemoveEmoji { before },
		});
		self.reactions.sync_writing_head();
		Some(crate::Command::Reactions(Command::RemoveEmoji {
			channel,
			message,
			emoji,
			request,
		}))
	}
	pub fn prepare_remove_user_reaction(
		&mut self,
		message: Id,
		emoji: ReactionEmoji,
		user: Id,
	) -> Option<crate::Command> {
		let channel = self.selected?;
		if user.0 == 0
			|| self.reactions.busy()
			|| !emoji.valid()
			|| emoji.name.is_none()
			|| !self.can_manage_reactions(channel, message)
		{
			return None;
		}
		let before = self.timeline.get(message)?.reactions.clone()?;
		if !before.iter().any(|r| r.emoji.same(&emoji)) {
			return None;
		}
		let mut removed = None;
		if let Some(details) = self.reactions.users.as_mut()
			&& details.message == message
			&& details.emoji.same(&emoji)
			&& let Some(pos) = details.users.iter().position(|r| r.user.id == user)
		{
			let reactor = details.users.remove(pos);
			let bytes = reactor_bytes(&reactor);
			details.bytes = details.bytes.saturating_sub(bytes);
			removed = Some(reactor);
		}
		self.reactions.sequence = self.reactions.sequence.wrapping_add(1);
		let request = self.reactions.sequence;
		self.reactions.in_flight.push_back(InFlightWrite {
			message,
			request,
			forum_post: false,
			echoed: false,
			prior_failed: false,
			op: ReactionWriteOp::RemoveUser {
				emoji: emoji.clone(),
				removed,
			},
		});
		self.reactions.sync_writing_head();
		Some(crate::Command::Reactions(Command::RemoveUser {
			channel,
			message,
			emoji,
			user,
			request,
		}))
	}
	fn is_visible_forum_starter(&self, channel: Id, message: Id) -> bool {
		channel == message
			&& self.gateway_connected
			&& self.can_read_history(channel)
			&& self
				.channel(channel)
				.and_then(|c| c.parent_id)
				.is_some_and(|parent| self.selected == Some(parent) && self.is_forum(parent))
	}
	pub fn apply_reactions(&mut self, event: Event) -> Result<(), &'static str> {
		match event {
			Event::Delta {
				channel,
				message,
				user,
				emoji,
				add,
				burst,
				burst_colors,
			} => {
				if !emoji.valid() || user.0 == 0 {
					return Err("Invalid reaction delta");
				}
				let forum_post = self.is_visible_forum_starter(channel, message);
				let own = self.user.as_ref().is_some_and(|me| me.id == user);
				if own {
					let mut matched_in_flight = false;
					for entry in &mut self.reactions.in_flight {
						if entry.forum_post == forum_post
							&& entry.message == message
							&& let ReactionWriteOp::Set {
								emoji: op_emoji,
								add: op_add,
								burst: op_burst,
							} = &entry.op && op_emoji.same(&emoji)
							&& *op_burst == burst
						{
							matched_in_flight = true;
							if *op_add == add {
								entry.echoed = true;
							}
						}
					}
					if matched_in_flight {
						// Our optimistic timeline already reflects the latest local click for this
						// `(message, emoji, burst)`; ignore intermediate echoes until writes settle.
						return Ok(());
					}
				}
				if forum_post && self.selected != Some(channel) {
					let mut values = self
						.posts
						.preview_reactions(channel)
						.unwrap_or_default()
						.to_vec();
					if apply_delta(&mut values, &emoji, own, add, burst, &burst_colors).is_ok() {
						self.posts.set_preview_reactions(channel, values);
						self.revision += 1;
					}
					return Ok(());
				}
				self.update_reactions(channel, message, Some(&emoji), |values| {
					apply_delta(values, &emoji, own, add, burst, &burst_colors)
				})?;
			}
			Event::Cleared {
				channel,
				message,
				emoji,
			} => {
				if emoji.as_ref().is_some_and(|e| !e.valid()) {
					return Err("Invalid reaction emoji");
				}
				if self.is_visible_forum_starter(channel, message) && self.selected != Some(channel)
				{
					if let Some(current) = self.posts.preview_reactions(channel) {
						let mut values = current.to_vec();
						values.retain(|r| emoji.as_ref().is_some_and(|e| !r.emoji.same(e)));
						self.posts.set_preview_reactions(channel, values);
						self.revision += 1;
					}
					return Ok(());
				}
				self.update_reactions(channel, message, emoji.as_ref(), |values| {
					values.retain(|r| emoji.as_ref().is_some_and(|e| !r.emoji.same(e)));
					Ok(())
				})?;
			}
			Event::Changed { channel, message } => {
				if self.selected == Some(channel)
					&& self.can_view(channel)
					&& self.freshness != Freshness::Unavailable
					&& self.gateway_connected
				{
					self.refresh_reactions(message);
				}
			}
			Event::Read {
				channel,
				message,
				request,
				result,
			} => {
				if self.selected != Some(channel) || self.reactions.read != Some((message, request))
				{
					return Ok(());
				}
				self.reactions.read = None;
				if !self.gateway_connected
					|| self.freshness == Freshness::Unavailable
					|| !self.can_read_history(channel)
				{
					return Ok(());
				}
				match result {
					Ok(reactions)
						if !self.reactions.dirty.contains(&message)
							&& !self.reactions.has_pending_write(message) =>
					{
						self.timeline.set_reactions(message, Some(reactions))?;
						self.revision += 1;
					}
					Ok(_) => {} // A newer invalidation or local write supersedes this older snapshot.
					Err(failure) => {
						self.reactions.dirty.remove(&message); // No retry storm on a rejected read.
						self.status = if self
							.timeline
							.get(message)
							.is_some_and(|m| m.reactions.is_some())
						{
							"Reaction counts could not be refreshed; reload the conversation to retry"
						} else {
							"Reactions unavailable; use Reload reactions to retry"
						};
						if failure == Failure::Forbidden {
							self.apply(crate::Envelope {
								generation: self.generation,
								event: crate::Event::Unavailable(channel),
							});
						}
						if failure.ends_session() {
							self.fail(failure);
						}
					}
				}
			}
			Event::Written {
				channel,
				message,
				request,
				result,
			} => {
				let forum_post = channel == message
					&& self
						.channel(channel)
						.and_then(|c| c.parent_id)
						.is_some_and(|parent| {
							self.selected == Some(parent) && self.is_forum(parent)
						});
				let Some(pos) = self
					.reactions
					.in_flight
					.iter()
					.position(|entry| entry.message == message && entry.request == request)
				else {
					return Ok(());
				};
				if self.selected != Some(channel) && !forum_post {
					return Ok(());
				}
				let entry = self.reactions.in_flight.remove(pos).unwrap();
				self.reactions.sync_writing_head();
				match result {
					Ok(()) => {
						// Optimistic reaction state is already committed in `self.timeline` /
						// `self.posts`; no readback round-trip or `reactions = None` wipe needed.
					}
					Err(failure) => {
						if entry.forum_post {
							if !entry.echoed
								&& let ReactionWriteOp::Set { emoji, add, burst } = entry.op
							{
								let mut superseded = false;
								for other in &mut self.reactions.in_flight {
									if other.forum_post
										&& other.message == message && matches!(
										&other.op,
										ReactionWriteOp::Set { emoji: e, burst: b, .. }
											if e.same(&emoji) && *b == burst
									) {
										other.prior_failed = true;
										superseded = true;
									}
								}
								if !superseded && !entry.prior_failed {
									let mut current = self
										.posts
										.preview_reactions(channel)
										.unwrap_or_default()
										.to_vec();
									if apply_delta(&mut current, &emoji, true, !add, burst, &[])
										.is_ok()
									{
										self.posts.set_preview_reactions(channel, current);
									}
								}
							}
						} else if failure == Failure::Ambiguous {
							// A timed-out write may have succeeded. Read back once; never repeat the write.
							self.refresh_reactions(message);
						} else if !entry.echoed {
							match entry.op {
								ReactionWriteOp::Set { emoji, add, burst } => {
									let mut superseded = false;
									for other in &mut self.reactions.in_flight {
										if !other.forum_post
											&& other.message == message && matches!(
											&other.op,
											ReactionWriteOp::Set { emoji: e, burst: b, .. }
												if e.same(&emoji) && *b == burst
										) {
											other.prior_failed = true;
											superseded = true;
										}
									}
									if !superseded {
										if entry.prior_failed {
											// An earlier write in this toggle burst also failed, so
											// inverting this delta could resurrect a phantom state.
											self.refresh_reactions(message);
										} else if let Some(mut current) = self
											.timeline
											.get(message)
											.and_then(|m| m.reactions.clone())
										{
											if apply_delta(
												&mut current,
												&emoji,
												true,
												!add,
												burst,
												&[],
											)
											.is_ok()
											{
												let _ = self
													.timeline
													.set_reactions(message, Some(current));
											} else {
												self.refresh_reactions(message);
											}
										}
									}
								}
								ReactionWriteOp::RemoveAll { before }
								| ReactionWriteOp::RemoveEmoji { before } => {
									if !self.reactions.dirty.contains(&message) {
										let _ = self.timeline.set_reactions(message, Some(before));
									}
								}
								ReactionWriteOp::RemoveUser {
									emoji,
									removed: Some(reactor),
								} => {
									if let Some(details) = self.reactions.users.as_mut()
										&& details.message == message && details.emoji.same(&emoji)
									{
										merge_reactor(details, reactor, true);
									}
								}
								ReactionWriteOp::RemoveUser { removed: None, .. } => {}
							}
						}
						self.revision += 1;
						self.status = failure.label();
						if failure.ends_session() {
							self.fail(failure);
						}
					}
				}
			}
			Event::Users {
				channel,
				message,
				emoji,
				burst,
				request,
				result,
			} => {
				let Some(details) = &mut self.reactions.users else {
					return Ok(());
				};
				if details.channel != channel
					|| details.message != message
					|| !details.emoji.same(&emoji)
				{
					return Ok(());
				}
				let stream = if burst {
					&mut details.burst
				} else {
					&mut details.normal
				};
				if stream.request != Some(request) {
					return Ok(());
				}
				stream.loading = false;
				stream.request = None;
				match result {
					Ok(users) => {
						if users.len() > REACTION_USER_PAGE
							|| users.iter().any(|user| user.id.0 == 0)
						{
							// Returning an error here would clear the conversation's history.
							stream.error = Some(Failure::Protocol.label());
							return Ok(());
						}
						let full_page = users.len() == REACTION_USER_PAGE;
						if let Some(last) = users.last() {
							stream.after = Some(last.id);
						}
						let mixed = details.users.iter().any(|r| r.burst != burst)
							|| (burst
								&& (!details.normal.exhausted || details.normal.after.is_some()))
							|| (!burst
								&& (!details.burst.exhausted || details.burst.after.is_some()));
						let mut capped = false;
						for user in users {
							if !merge_reactor(details, ReactionReactor { user, burst }, mixed) {
								capped = true;
								break;
							}
						}
						let stream = if burst {
							&mut details.burst
						} else {
							&mut details.normal
						};
						stream.exhausted |=
							!full_page || capped || details.users.len() >= MAX_REACTION_USERS;
					}
					Err(failure) => {
						stream.error = Some(failure.label());
						if failure.ends_session() {
							self.fail(failure);
						}
					}
				}
			}
		}
		Ok(())
	}
}

fn reactor_bytes(reactor: &ReactionReactor) -> usize {
	std::mem::size_of::<ReactionReactor>() + reactor.user.heap_bytes()
}

fn merge_reactor(details: &mut ReactionUsers, reactor: ReactionReactor, sorted: bool) -> bool {
	if let Some(existing) = details
		.users
		.iter_mut()
		.find(|known| known.user.id == reactor.user.id)
	{
		existing.burst |= reactor.burst;
		return true;
	}
	if details.users.len() >= MAX_REACTION_USERS {
		return false;
	}
	let bytes = reactor_bytes(&reactor);
	if details.bytes.saturating_add(bytes) > MAX_REACTION_USER_BYTES {
		return false;
	}
	details.bytes += bytes;
	if sorted {
		let pos = details
			.users
			.partition_point(|known| known.user.id < reactor.user.id);
		details.users.insert(pos, reactor);
	} else {
		details.users.push(reactor);
	}
	true
}

fn apply_optimistic_toggle(
	values: &mut Vec<Reaction>,
	emoji: &ReactionEmoji,
	add: bool,
	burst: bool,
) -> Option<()> {
	if let Some(reaction) = values.iter_mut().find(|r| r.emoji.same(emoji)) {
		let had_details = reaction.count_details.normal > 0 || reaction.count_details.burst > 0;
		let normal = reaction.normal_count();
		let burst_count = reaction.burst_count();
		reaction.count = if add {
			reaction.count.checked_add(1)?
		} else {
			reaction.count.saturating_sub(1)
		};
		if burst {
			reaction.me_burst = add;
			if had_details || add {
				reaction.count_details.normal = normal;
				reaction.count_details.burst = if add {
					burst_count.saturating_add(1)
				} else {
					burst_count.saturating_sub(1)
				};
			}
		} else {
			reaction.me = add;
			if had_details {
				reaction.count_details.normal = if add {
					normal.saturating_add(1)
				} else {
					normal.saturating_sub(1)
				};
				reaction.count_details.burst = burst_count;
			}
		}
	} else if add {
		values.push(Reaction {
			emoji: emoji.clone(),
			count: 1,
			me: !burst,
			me_burst: burst,
			count_details: model::ReactionCountDetails {
				normal: u32::from(!burst),
				burst: u32::from(burst),
			},
			burst_colors: Vec::new(),
		});
	}
	values.retain(|r| r.count > 0);
	Some(())
}

fn apply_delta(
	values: &mut Vec<Reaction>,
	emoji: &ReactionEmoji,
	own: bool,
	add: bool,
	burst: bool,
	burst_colors: &[String],
) -> Result<(), &'static str> {
	if let Some(reaction) = values.iter_mut().find(|r| r.emoji.same(emoji)) {
		let already_me = if burst {
			reaction.me_burst
		} else {
			reaction.me
		};
		// Own Gateway echoes must not double-apply the optimistic toggle or a snapshot.
		if own && already_me == add {
			return Ok(());
		}
		let had_details = reaction.count_details.normal > 0 || reaction.count_details.burst > 0;
		let normal = reaction.normal_count();
		let burst_count = reaction.burst_count();
		reaction.count = if add {
			reaction
				.count
				.checked_add(1)
				.ok_or("Reaction count exceeds capacity")?
		} else {
			reaction.count.saturating_sub(1)
		};
		if burst {
			if had_details || add {
				reaction.count_details.normal = normal;
				reaction.count_details.burst = if add {
					burst_count.saturating_add(1)
				} else {
					burst_count.saturating_sub(1)
				};
			}
			if add && reaction.burst_colors.is_empty() && !burst_colors.is_empty() {
				reaction.burst_colors = burst_colors
					.iter()
					.filter(|c| model::valid_burst_color(c))
					.take(model::MAX_BURST_COLORS)
					.cloned()
					.collect();
			}
		} else if had_details {
			reaction.count_details.normal = if add {
				normal.saturating_add(1)
			} else {
				normal.saturating_sub(1)
			};
			reaction.count_details.burst = burst_count;
		}
		if own {
			if burst {
				reaction.me_burst = add;
			} else {
				reaction.me = add;
			}
		}
	} else if add {
		if values.len() >= model::MAX_REACTIONS {
			return Err("Reaction data exceeds safe capacity");
		}
		values.push(Reaction {
			emoji: emoji.clone(),
			count: 1,
			me: own && !burst,
			me_burst: own && burst,
			count_details: model::ReactionCountDetails {
				normal: u32::from(!burst),
				burst: u32::from(burst),
			},
			burst_colors: if burst {
				burst_colors
					.iter()
					.filter(|c| model::valid_burst_color(c))
					.take(model::MAX_BURST_COLORS)
					.cloned()
					.collect()
			} else {
				Vec::new()
			},
		});
	}
	values.retain(|r| r.count > 0);
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;
	use model::{Channel, Message, User, permissions as p};

	#[test]
	fn account_preferences_coalesce_refreshes_reject_stale_results_and_bound_retries() {
		let mut state = State {
			auth: AuthState::Authenticated,
			gateway_connected: true,
			user: Some(crate::tests::message(1).author),
			..Default::default()
		};
		let now = std::time::Instant::now();
		let Some(crate::Command::ReactionPreferences { request }) =
			state.next_reaction_preferences_read(now)
		else {
			panic!("initial account read")
		};
		assert!(state.next_reaction_preferences_read(now).is_none());
		state.apply_reaction_preferences(request + 1, Ok(vec!["wrong".into()]));
		assert!(state.reaction_preferences.ranked.is_empty());
		state.reaction_preferences.dirty = true; // A gateway update arrived during the read.
		state.apply_reaction_preferences(
			request,
			Ok(vec!["skull_crossbones".into(), "9001".into()]),
		);
		assert_eq!(
			state.reaction_preferences.ranked,
			["skull_crossbones", "9001"]
		);
		assert!(state.reaction_preferences.bytes() <= MAX_REACTION_PREFERENCE_BYTES);
		assert!(state.next_reaction_preferences_read(now).is_none());
		for attempt in 1..=3 {
			let at = now + std::time::Duration::from_secs(attempt * 5);
			let Some(crate::Command::ReactionPreferences { request }) =
				state.next_reaction_preferences_read(at)
			else {
				panic!("bounded retry")
			};
			state.apply_reaction_preferences(request, Err(Failure::Network));
		}
		assert!(
			state
				.next_reaction_preferences_read(now + std::time::Duration::from_secs(60))
				.is_none()
		);
		state.retain_reaction_preferences(Id(999));
		assert!(state.reaction_preferences.ranked.is_empty());
		state.logout();
		assert!(state.reaction_preferences.ranked.is_empty());
	}

	#[test]
	fn reaction_users_are_paged_deduplicated_and_session_only() {
		let mut message = crate::tests::message(10);
		let channel = message.channel;
		let id = message.id;
		let emoji = ReactionEmoji {
			id: None,
			name: Some("👍".into()),
		};
		message.reactions = Some(vec![Reaction {
			count_details: Default::default(),
			burst_colors: Vec::new(),
			emoji: emoji.clone(),
			count: 101,
			me: false,
			me_burst: false,
		}]);
		let mut state = State {
			selected: Some(channel),
			user: Some(message.author.clone()),
			channels: vec![Channel {
				nsfw: false,
				last_pin_timestamp: None,
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				id: channel,
				guild: None,
				parent_id: None,
				kind: 1,
				name: "Synthetic".into(),
				position: 0,
				recipients: vec![],
				last_message: None,
				icon: None,
				member_list_id: None,
				tags: None,
				message_count: None,
			}],
			gateway_connected: true,
			auth: AuthState::Authenticated,
			freshness: Freshness::Fresh,
			..State::default()
		};
		state.timeline.insert(message, false, false).unwrap();
		let commands = state.request_reaction_users(id, emoji.clone(), true);
		assert_eq!(commands.len(), 1);
		let crate::Command::Reactions(Command::Users { request, .. }) = commands[0] else {
			panic!()
		};
		let user = |id| User {
			member_avatar: None,
			username: None,
			primary_guild: None,
			cosmetics: None,
			id: Id(id),
			name: format!("User {id}"),
			avatar: None,
			discriminator: 0,
			kind: Default::default(),
			webhook: false,
		};
		state
			.apply_reactions(Event::Users {
				burst: false,
				channel,
				message: id,
				emoji: emoji.clone(),
				request,
				result: Ok((1..=REACTION_USER_PAGE as u64).map(user).collect()),
			})
			.unwrap();
		let next_commands = state.next_reaction_users_page();
		assert_eq!(next_commands.len(), 1);
		let crate::Command::Reactions(Command::Users {
			after: Some(after),
			request,
			..
		}) = next_commands[0]
		else {
			panic!()
		};
		assert_eq!(after, Id(REACTION_USER_PAGE as u64));
		state
			.apply_reactions(Event::Users {
				burst: false,
				channel,
				message: id,
				emoji,
				request,
				result: Ok(vec![user(100), user(101)]),
			})
			.unwrap();
		let details = state.reactions.users.as_ref().unwrap();
		assert_eq!(details.users.len(), 101);
		assert!(details.exhausted() && details.open);
		state.close_reaction_users();
		assert!(state.reactions.users.is_none());
	}

	#[test]
	fn reaction_users_merges_normal_and_burst_in_order_with_independent_pagination_and_single_request_for_unmixed()
	 {
		let mut message = crate::tests::message(10);
		let channel = message.channel;
		let id = message.id;
		let mixed_emoji = ReactionEmoji {
			id: None,
			name: Some("🔥".into()),
		};
		let plain_emoji = ReactionEmoji {
			id: None,
			name: Some("👍".into()),
		};
		message.reactions = Some(vec![
			Reaction {
				emoji: mixed_emoji.clone(),
				count: 4,
				me: false,
				me_burst: false,
				count_details: model::ReactionCountDetails {
					normal: 2,
					burst: 2,
				},
				burst_colors: vec!["#ffaa00".into()],
			},
			Reaction {
				emoji: plain_emoji.clone(),
				count: 2,
				me: false,
				me_burst: false,
				count_details: model::ReactionCountDetails {
					normal: 2,
					burst: 0,
				},
				burst_colors: Vec::new(),
			},
		]);
		let mut state = State {
			selected: Some(channel),
			user: Some(message.author.clone()),
			channels: vec![Channel {
				nsfw: false,
				last_pin_timestamp: None,
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				id: channel,
				guild: None,
				parent_id: None,
				kind: 1,
				name: "Synthetic".into(),
				position: 0,
				recipients: vec![],
				last_message: None,
				icon: None,
				member_list_id: None,
				tags: None,
				message_count: None,
			}],
			gateway_connected: true,
			auth: AuthState::Authenticated,
			freshness: Freshness::Fresh,
			..State::default()
		};
		state.timeline.insert(message, false, false).unwrap();
		let user = |id| User {
			member_avatar: None,
			username: None,
			primary_guild: None,
			cosmetics: None,
			id: Id(id),
			name: format!("User {id}"),
			avatar: None,
			discriminator: 0,
			kind: Default::default(),
			webhook: false,
		};
		// Unmixed reaction issues only 1 HTTP request and preserves server order verbatim.
		let plain_cmds = state.request_reaction_users(id, plain_emoji.clone(), true);
		assert_eq!(plain_cmds.len(), 1);
		let crate::Command::Reactions(Command::Users {
			burst: false,
			request,
			..
		}) = plain_cmds[0]
		else {
			panic!()
		};
		state
			.apply_reactions(Event::Users {
				channel,
				message: id,
				emoji: plain_emoji,
				burst: false,
				request,
				result: Ok(vec![user(20), user(10)]),
			})
			.unwrap();
		let details = state.reactions.users.as_ref().unwrap();
		assert_eq!(
			details.users.iter().map(|r| r.user.id).collect::<Vec<_>>(),
			vec![Id(20), Id(10)]
		);
		assert!(details.exhausted());

		// Mixed reaction issues both type=0 and type=1 in parallel, merges in order, and deduplicates shared users.
		let mixed_cmds = state.request_reaction_users(id, mixed_emoji.clone(), true);
		assert_eq!(mixed_cmds.len(), 2);
		let crate::Command::Reactions(Command::Users {
			burst: false,
			request: normal_req,
			..
		}) = mixed_cmds[0]
		else {
			panic!()
		};
		let crate::Command::Reactions(Command::Users {
			burst: true,
			request: burst_req,
			..
		}) = mixed_cmds[1]
		else {
			panic!()
		};
		state
			.apply_reactions(Event::Users {
				channel,
				message: id,
				emoji: mixed_emoji.clone(),
				burst: true,
				request: burst_req,
				result: Ok(vec![user(15), user(30)]),
			})
			.unwrap();
		state
			.apply_reactions(Event::Users {
				channel,
				message: id,
				emoji: mixed_emoji,
				burst: false,
				request: normal_req,
				result: Ok(vec![user(5), user(15), user(40)]),
			})
			.unwrap();
		let details = state.reactions.users.as_ref().unwrap();
		assert_eq!(
			details
				.users
				.iter()
				.map(|r| (r.user.id, r.burst))
				.collect::<Vec<_>>(),
			vec![
				(Id(5), false),
				(Id(15), true),
				(Id(30), true),
				(Id(40), false),
			]
		);
		assert!(details.exhausted());
	}

	#[test]
	fn live_reaction_deltas_preserve_counts_echoes_and_history_races() {
		{
			let message = crate::tests::message(10);
			let channel = message.channel;
			let id = message.id;
			let own = message.author.id;
			let emoji = ReactionEmoji {
				id: None,
				name: Some("x".into()),
			};
			let other = ReactionEmoji {
				id: Some(Id(99)),
				name: None,
			};
			let mut state = State {
				selected: Some(channel),
				user: Some(message.author.clone()),
				channels: vec![Channel {
					nsfw: false,
					last_pin_timestamp: None,
					topic: None,
					rate_limit_per_user: 0,
					user_limit: 0,
					id: channel,
					guild: None,
					parent_id: None,
					kind: 1,
					name: "Synthetic".into(),
					position: 0,
					recipients: vec![],
					last_message: None,
					icon: None,
					member_list_id: None,
					tags: None,
					message_count: None,
				}],
				gateway_connected: true,
				auth: AuthState::Authenticated,
				freshness: Freshness::Fresh,
				..State::default()
			};
			state
				.timeline
				.insert(message.clone(), false, false)
				.unwrap();
			let delta = |user, emoji: &ReactionEmoji, add, burst| Event::Delta {
				burst_colors: Vec::new(),
				channel,
				message: id,
				user,
				emoji: emoji.clone(),
				add,
				burst,
			};
			let visible = |s: &State| {
				s.reactions
					.display(s.timeline.get(id).unwrap())
					.unwrap()
					.to_vec()
			};
			state
				.apply_reactions(delta(Id(500), &emoji, true, false))
				.unwrap();
			state
				.apply_reactions(delta(Id(501), &emoji, true, true))
				.unwrap();
			state
				.apply_reactions(delta(Id(500), &other, true, false))
				.unwrap();
			assert_eq!(
				visible(&state).iter().map(|r| r.count).collect::<Vec<_>>(),
				[2, 1]
			);
			// Clean Gateway deltas do not mark the message dirty or force a redundant readback.
			assert!(!state.reactions.invalidated(id));
			// Another user and our own echo update cleanly during an optimistic write.
			let Some(crate::Command::Reactions(Command::Set { request, .. })) =
				state.prepare_reaction(id, emoji.clone())
			else {
				panic!()
			};
			state
				.apply_reactions(delta(Id(502), &emoji, true, false))
				.unwrap();
			assert_eq!(visible(&state)[0].count, 4);
			state
				.apply_reactions(delta(own, &emoji, true, false))
				.unwrap();
			assert_eq!(visible(&state)[0].count, 4);
			assert!(visible(&state)[0].me);
			state
				.apply_reactions(Event::Written {
					channel,
					message: id,
					request,
					result: Err(Failure::RateLimited),
				})
				.unwrap();
			assert_eq!(
				visible(&state)[0].count,
				4,
				"an observed echo survives a late write error"
			);
			// Normal and burst membership are independent, including optimistic removal.
			state
				.apply_reactions(delta(own, &emoji, true, true))
				.unwrap();
			let Some(crate::Command::Reactions(Command::Set {
				request,
				add: false,
				..
			})) = state.prepare_reaction(id, emoji.clone())
			else {
				panic!()
			};
			state
				.apply_reactions(delta(own, &emoji, false, false))
				.unwrap();
			assert_eq!(visible(&state)[0].count, 4);
			assert!(!visible(&state)[0].me && visible(&state)[0].me_burst);
			state
				.apply_reactions(Event::Written {
					channel,
					message: id,
					request,
					result: Ok(()),
				})
				.unwrap();
			assert!(
				state.next_reaction_read().is_none(),
				"Written(Ok) commits optimistically without redundant readback"
			);
			// Explicit readback still ignores stale HTTP snapshots superseded by a live delta.
			assert!(state.queue_reaction_read(id));
			let Some(crate::Command::Reactions(Command::Read { request, .. })) =
				state.next_reaction_read()
			else {
				panic!()
			};
			state
				.apply_reactions(delta(Id(503), &emoji, true, false))
				.unwrap();
			assert_eq!(visible(&state)[0].count, 5);
			state
				.apply_reactions(Event::Read {
					channel,
					message: id,
					request,
					result: Ok(vec![]),
				})
				.unwrap();
			assert_eq!(
				visible(&state)[0].count,
				5,
				"stale HTTP reply cannot undo a live update"
			);
			let Some(crate::Command::Reactions(Command::Read { request, .. })) =
				state.next_reaction_read()
			else {
				panic!()
			};
			state
				.apply_reactions(Event::Read {
					channel,
					message: id,
					request,
					result: Ok(visible(&state)),
				})
				.unwrap();
			let _ = state.history(None);
			state
				.apply_reactions(delta(Id(504), &emoji, true, false))
				.unwrap();
			let mut history_message = message;
			history_message.content = "Newer history content".into();
			state.apply(crate::Envelope {
				generation: state.generation,
				event: crate::Event::History {
					channel,
					request: state.request,
					older: false,
					messages: vec![history_message],
				},
			});
			assert_eq!(
				visible(&state)[0].count,
				6,
				"history must preserve a newer live delta"
			);
			assert_eq!(
				state.timeline.get(id).unwrap().content,
				"Newer history content"
			);
			state
				.apply_reactions(Event::Cleared {
					channel,
					message: id,
					emoji: Some(emoji),
				})
				.unwrap();
			assert_eq!(visible(&state).len(), 1);
			state
				.apply_reactions(delta(Id(500), &other, false, false))
				.unwrap();
			assert!(visible(&state).is_empty());
			state
				.apply_reactions(delta(Id(500), &other, true, false))
				.unwrap();
			state
				.apply_reactions(Event::Cleared {
					channel,
					message: id,
					emoji: None,
				})
				.unwrap();
			assert!(visible(&state).is_empty());
			// A successful write can arrive before our Gateway echo without double-counting.
			let named = ReactionEmoji {
				id: None,
				name: Some("x".into()),
			};
			let Some(crate::Command::Reactions(Command::Set { request, .. })) =
				state.prepare_reaction(id, named.clone())
			else {
				panic!()
			};
			state
				.apply_reactions(Event::Written {
					channel,
					message: id,
					request,
					result: Ok(()),
				})
				.unwrap();
			assert!(state.next_reaction_read().is_none());
			state
				.apply_reactions(delta(own, &named, true, false))
				.unwrap();
			assert_eq!(visible(&state)[0].count, 1);
			state.timeline.set_reactions(id, None).unwrap();
			state
				.apply_reactions(delta(Id(500), &other, true, false))
				.unwrap();
			assert!(
				state.timeline.get(id).unwrap().reactions.is_none(),
				"unknown is not zero"
			);
			assert!(state.next_reaction_read().is_some());
		}
		{
			let mut message = crate::tests::message(10);
			let channel = message.channel;
			let id = message.id;
			let emoji = ReactionEmoji {
				id: None,
				name: Some("x".into()),
			};
			let snapshot = |count| {
				vec![Reaction {
					count_details: Default::default(),
					burst_colors: Vec::new(),
					emoji: emoji.clone(),
					count,
					me: false,
					me_burst: false,
				}]
			};
			message.reactions = Some(snapshot(1));
			let mut state = State {
				selected: Some(channel),
				user: Some(message.author.clone()),
				channels: vec![Channel {
					nsfw: false,
					last_pin_timestamp: None,
					topic: None,
					rate_limit_per_user: 0,
					user_limit: 0,
					id: channel,
					guild: None,
					parent_id: None,
					kind: 1,
					name: "Synthetic".into(),
					position: 0,
					recipients: vec![],
					last_message: None,
					icon: None,
					member_list_id: None,
					tags: None,
					message_count: None,
				}],
				gateway_connected: true,
				auth: AuthState::Authenticated,
				freshness: Freshness::Fresh,
				..State::default()
			};
			state.timeline.insert(message, false, false).unwrap();
			let delta = || Event::Delta {
				burst_colors: Vec::new(),
				channel,
				message: id,
				user: Id(500),
				emoji: emoji.clone(),
				add: true,
				burst: false,
			};
			let visible =
				|s: &State| s.reactions.display(s.timeline.get(id).unwrap()).unwrap()[0].count;
			assert!(state.queue_reaction_read(id));
			assert_eq!(visible(&state), 1);
			let Some(crate::Command::Reactions(Command::Read { request, .. })) =
				state.next_reaction_read()
			else {
				panic!()
			};
			// The HTTP snapshot includes an add whose Gateway event has not arrived yet.
			state
				.apply_reactions(Event::Read {
					channel,
					message: id,
					request,
					result: Ok(snapshot(2)),
				})
				.unwrap();
			assert_eq!(visible(&state), 2);
			assert!(state.next_reaction_read().is_none());
			state.apply(crate::Envelope {
				generation: state.generation,
				event: crate::Event::Reactions(delta()),
			});
			assert_eq!(visible(&state), 3);
			assert!(state.timeline.get(id).unwrap().reactions.is_some());
			assert!(
				state.next_reaction_read().is_none(),
				"ordinary live delta updates in place without triggering an HTTP readback"
			);
			// Explicit refresh repairs cross-transport ordering when requested.
			assert!(state.queue_reaction_read(id));
			let Some(crate::Command::Reactions(Command::Read {
				channel: read_channel,
				message: read_message,
				request,
			})) = state.next_reaction_read()
			else {
				panic!()
			};
			assert_eq!((read_channel, read_message), (channel, id));
			assert!(
				state.next_reaction_read().is_none(),
				"only one verification is in flight"
			);
			assert_eq!(
				visible(&state),
				3,
				"verification must not hide known counts"
			);
			state
				.apply_reactions(Event::Read {
					channel,
					message: id,
					request,
					result: Ok(snapshot(2)),
				})
				.unwrap();
			assert_eq!(
				visible(&state),
				2,
				"verification repairs cross-transport ordering"
			);
			assert!(state.next_reaction_read().is_none());
			for unknown in [false, true] {
				if unknown {
					state.refresh_reactions(id);
				} else {
					assert!(state.queue_reaction_read(id));
				}
				let Some(crate::Command::Reactions(Command::Read { request, .. })) =
					state.next_reaction_read()
				else {
					panic!()
				};
				let mut replacement = crate::tests::message(id.0);
				replacement.content = "New replacement body".into();
				replacement.reactions = Some(snapshot(999));
				state.apply(crate::Envelope {
					generation: state.generation,
					event: crate::Event::Message(replacement),
				});
				assert_eq!(
					state.timeline.get(id).unwrap().content,
					"New replacement body"
				);
				state.apply(crate::Envelope {
					generation: state.generation,
					event: crate::Event::Patch(model::MessagePatch {
						poll: model::Patch::Absent,
						sticker_items: model::Patch::Absent,
						id,
						channel,
						content: model::Patch::Value("New patch body".into()),
						reactions: model::Patch::Value(snapshot(998)),
						mentions: model::Patch::Absent,
						edited: model::Patch::Absent,
						call: model::Patch::Absent,
						embeds: model::Patch::Absent,
						embeds_suppressed: model::Patch::Absent,
						attachments: model::Patch::Absent,
						components: model::Patch::Absent,
						flags: model::Patch::Absent,
						application_id: model::Patch::Absent,
						extra_content: Default::default(),
					}),
				});
				assert_eq!(state.timeline.get(id).unwrap().content, "New patch body");
				let expected = if unknown { None } else { Some(snapshot(2)) };
				assert_eq!(state.timeline.get(id).unwrap().reactions, expected);
				state
					.apply_reactions(Event::Read {
						channel,
						message: id,
						request,
						result: Ok(snapshot(997)),
					})
					.unwrap();
				assert_eq!(state.timeline.get(id).unwrap().reactions, expected);
				let Some(crate::Command::Reactions(Command::Read { request, .. })) =
					state.next_reaction_read()
				else {
					panic!()
				};
				state
					.apply_reactions(Event::Read {
						channel,
						message: id,
						request,
						result: Ok(snapshot(2)),
					})
					.unwrap();
				assert_eq!(visible(&state), 2);
			}

			let events = || {
				[
					delta(),
					Event::Cleared {
						channel,
						message: id,
						emoji: None,
					},
				]
			};
			for event in events() {
				state.apply(crate::Envelope {
					generation: state.generation - 1,
					event: crate::Event::Reactions(event),
				});
				assert_eq!(visible(&state), 2);
				assert!(!state.reactions.invalidated(id));
			}
			state.gateway_connected = false;
			for event in events() {
				state.apply_reactions(event).unwrap();
				assert_eq!(visible(&state), 2);
				assert!(!state.reactions.invalidated(id));
			}
			state.gateway_connected = true;
			state.channels[0].guild = Some(Id(99));
			assert!(
				!state.can_view(channel),
				"unknown guild permissions fail closed"
			);
			for event in events() {
				state.apply_reactions(event).unwrap();
				assert_eq!(visible(&state), 2);
				assert!(!state.reactions.invalidated(id));
			}
			state.channels[0].guild = None;
			state.freshness = Freshness::Unavailable;
			for event in events() {
				state.apply_reactions(event).unwrap();
				assert_eq!(visible(&state), 2);
				assert!(!state.reactions.invalidated(id));
			}
			state.freshness = Freshness::Fresh;
			state.selected = Some(Id(99));
			for event in events() {
				state.apply_reactions(event).unwrap();
				assert_eq!(visible(&state), 2);
				assert!(!state.reactions.invalidated(id));
			}
		}
		{
			let mut values: Vec<_> = (1..=model::MAX_REACTIONS)
				.map(|id| Reaction {
					count_details: Default::default(),
					burst_colors: Vec::new(),
					emoji: ReactionEmoji {
						id: Some(Id(id as u64)),
						name: Some("x".repeat(128)),
					},
					count: 1,
					me: false,
					me_burst: false,
				})
				.collect();
			let extra = ReactionEmoji {
				id: Some(Id(1000)),
				name: None,
			};
			let before = values.clone();
			assert!(apply_delta(&mut values, &extra, false, true, false, &[]).is_err());
			assert_eq!(
				values, before,
				"a rejected new emoji cannot mutate a full list"
			);
			apply_delta(&mut values, &extra, false, false, false, &[]).unwrap();
			assert_eq!(
				values, before,
				"removing an unknown emoji must not create a row"
			);
			let existing = values[0].emoji.clone();
			apply_delta(&mut values, &existing, false, true, false, &[]).unwrap();
			assert_eq!(
				values[0].count, 2,
				"a full list still accepts existing emoji updates"
			);
			assert_eq!(values.len(), model::MAX_REACTIONS);
			values[0].count = u32::MAX;
			let before = values.clone();
			assert!(apply_delta(&mut values, &existing, false, true, true, &[]).is_err());
			assert_eq!(
				values, before,
				"overflow must not change count or membership"
			);
			values[0].me = true;
			apply_delta(&mut values, &existing, true, true, false, &[]).unwrap();
			assert_eq!(
				values[0].count,
				u32::MAX,
				"an own echo remains idempotent at capacity"
			);
			values[0].count = 1;
			apply_delta(&mut values, &existing, true, false, false, &[]).unwrap();
			assert!(!values.iter().any(|r| r.emoji.same(&existing)));
			apply_delta(&mut values, &existing, true, false, false, &[]).unwrap();
			assert!(model::valid_reactions(&values));
			assert_eq!(values.len(), model::MAX_REACTIONS - 1);
		}
	}

	#[test]
	fn reaction_permissions_distinguish_existing_emoji_and_late_reads() {
		let user = User {
			member_avatar: None,
			username: None,
			primary_guild: None,
			cosmetics: None,
			id: Id(2),
			name: "Synthetic".into(),
			avatar: None,
			webhook: false,
			kind: Default::default(),
			discriminator: 0,
		};
		let mut state = State {
			auth: AuthState::Authenticated,
			gateway_connected: true,
			freshness: Freshness::Fresh,
			selected: Some(Id(10)),
			user: Some(user.clone()),
			guilds: vec![model::Guild {
				default_message_notifications: None,
				stickers: None,
				id: Id(1),
				name: "Synthetic".into(),
				icon: None,
				emojis: None,
			}],
			channels: vec![Channel {
				nsfw: false,
				last_pin_timestamp: None,
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				id: Id(10),
				guild: Some(Id(1)),
				kind: 0,
				name: "Synthetic".into(),
				parent_id: None,
				last_message: None,
				position: 0,
				recipients: vec![],
				icon: None,
				member_list_id: None,
				tags: None,
				message_count: None,
			}],
			..State::default()
		};
		state
			.permissions
			.replace(p::Snapshot {
				guilds: vec![p::Guild {
					id: Id(1),
					owner: Some(Id(999)),
					roles: Some(vec![p::Role {
						icon: None,
						unicode_emoji: None,
						name: String::new(),
						color: 0,
						secondary_color: None,
						tertiary_color: None,
						position: 0,
						hoist: false,
						id: Id(1),
						bits: p::VIEW_CHANNEL | p::READ_MESSAGE_HISTORY,
					}]),
					member: Some(p::Member {
						roles: vec![],
						timeout_until: None,
					}),
				}],
				channels: vec![p::Channel {
					id: Id(10),
					guild: Id(1),
					overwrites: Some(vec![]),
				}],
			})
			.unwrap();
		let emoji = ReactionEmoji {
			id: None,
			name: Some("a".into()),
		};
		state
			.timeline
			.insert(
				Message {
					forward_origin: None,
					call: None,
					reply_preview: None,
					poll: None,
					sticker_items: Vec::new(),
					kind: 0,
					id: Id(50),
					channel: Id(10),
					author: user,
					content: "Synthetic".into(),
					reactions: Some(vec![]),
					author_nick: None,
					author_roles: vec![],
					mention_roles: vec![],
					mention_everyone: false,
					suppress_notifications: false,
					tts: false,
					mentions: vec![],
					edited: false,
					edited_at: None,
					revision: 0,
					nonce: None,
					reply_to: None,
					reply_deleted: false,
					interaction: None,
					forwarded: false,
					unsupported: false,
					components: vec![],
					application_id: None,
					flags: 0,
					ephemeral: false,
					extra_content: Default::default(),
					embeds: vec![],
					embeds_suppressed: false,
					attachments: vec![],
				},
				true,
				false,
			)
			.unwrap();
		assert!(state.prepare_reaction(Id(50), emoji.clone()).is_none());
		state
			.timeline
			.set_reactions(
				Id(50),
				Some(vec![Reaction {
					count_details: Default::default(),
					burst_colors: Vec::new(),
					emoji: emoji.clone(),
					count: 1,
					me: false,
					me_burst: false,
				}]),
			)
			.unwrap();
		assert!(matches!(
			state.prepare_reaction(Id(50), emoji.clone()),
			Some(crate::Command::Reactions(Command::Set { add: true, .. }))
		));
		let visible = state
			.reactions
			.display(state.timeline.get(Id(50)).unwrap())
			.unwrap();
		assert!(visible[0].me);
		assert_eq!(visible[0].count, 2);
		let (_, request) = state.reactions.writing.unwrap();
		state
			.apply_reactions(Event::Written {
				channel: Id(10),
				message: Id(50),
				request,
				result: Err(Failure::Forbidden),
			})
			.unwrap();
		let visible = state
			.reactions
			.display(state.timeline.get(Id(50)).unwrap())
			.unwrap();
		assert!(!visible[0].me);
		assert_eq!(visible[0].count, 1);
		state.reactions.reset();
		state
			.timeline
			.set_reactions(
				Id(50),
				Some(vec![Reaction {
					count_details: Default::default(),
					burst_colors: Vec::new(),
					emoji: emoji.clone(),
					count: 1,
					me: true,
					me_burst: false,
				}]),
			)
			.unwrap();
		assert!(matches!(
			state.prepare_reaction(Id(50), emoji.clone()),
			Some(crate::Command::Reactions(Command::Set { add: false, .. }))
		));
		assert!(
			state
				.reactions
				.display(state.timeline.get(Id(50)).unwrap())
				.unwrap()
				.is_empty()
		);
		let (_, request) = state.reactions.writing.unwrap();
		state
			.apply_reactions(Event::Written {
				channel: Id(10),
				message: Id(50),
				request,
				result: Err(Failure::RateLimited),
			})
			.unwrap();
		assert!(
			state
				.reactions
				.display(state.timeline.get(Id(50)).unwrap())
				.unwrap()[0]
				.me
		);
		state.reactions.reset();
		state.refresh_reactions(Id(50));
		let Some(crate::Command::Reactions(Command::Read { request, .. })) =
			state.next_reaction_read()
		else {
			panic!()
		};
		state
			.permissions
			.guilds
			.get_mut(&Id(1))
			.unwrap()
			.roles
			.as_mut()
			.unwrap()[0]
			.bits = p::VIEW_CHANNEL;
		state.permissions.clear_cache();
		state
			.apply_reactions(Event::Read {
				channel: Id(10),
				message: Id(50),
				request,
				result: Ok(vec![Reaction {
					count_details: Default::default(),
					burst_colors: Vec::new(),
					emoji,
					count: 1,
					me: true,
					me_burst: false,
				}]),
			})
			.unwrap();
		assert!(state.timeline.get(Id(50)).unwrap().reactions.is_none());
		state.refresh_reactions(Id(50));
		assert!(state.next_reaction_read().is_none());
		assert!(
			state.can_mark_read(Id(50)),
			"Observed live messages may be marked read without history permission"
		);
		let Some(crate::Command::MarkRead { request, .. }) = state.prepare_mark_read(Id(50)) else {
			panic!()
		};
		state
			.permissions
			.guilds
			.get_mut(&Id(1))
			.unwrap()
			.roles
			.as_mut()
			.unwrap()[0]
			.bits = 0;
		state.permissions.clear_cache();
		state
			.apply_read_state(crate::read_state::Event::Result {
				channel: Id(10),
				message: Id(50),
				request,
				result: Ok(()),
			})
			.unwrap();
		assert!(state.read_marker(Id(10)).is_none());
		assert!(!state.can_mark_read(Id(50)));
		state
			.permissions
			.guilds
			.get_mut(&Id(1))
			.unwrap()
			.roles
			.as_mut()
			.unwrap()[0]
			.bits = p::VIEW_CHANNEL;
		state.permissions.clear_cache();
		assert!(
			state.read_marker(Id(10)).flatten().is_none(),
			"A late success cannot record a revoked read marker"
		);
	}

	#[test]
	fn a_malformed_reaction_user_page_fails_only_its_own_list() {
		let message = crate::tests::message(10);
		let (channel, id) = (message.channel, message.id);
		let emoji = ReactionEmoji {
			id: None,
			name: Some("x".into()),
		};
		let user = |id| User {
			id: Id(id),
			..message.author.clone()
		};
		for users in [
			(1..=(REACTION_USER_PAGE as u64 + 1))
				.map(user)
				.collect::<Vec<_>>(),
			vec![user(0)],
		] {
			let mut state = State {
				selected: Some(channel),
				gateway_connected: true,
				auth: AuthState::Authenticated,
				freshness: Freshness::Fresh,
				..State::default()
			};
			state
				.timeline
				.insert(message.clone(), false, false)
				.unwrap();
			state.reactions.users = Some(ReactionUsers {
				channel,
				message: id,
				emoji: emoji.clone(),
				normal: ReactorStream {
					loading: true,
					request: Some(1),
					..ReactorStream::default()
				},
				burst: ReactorStream::default(),
				users: vec![],
				open: true,
				bytes: 0,
			});
			state.apply(crate::Envelope {
				generation: state.generation,
				event: crate::Event::Reactions(Event::Users {
					channel,
					message: id,
					emoji: emoji.clone(),
					burst: false,
					request: 1,
					result: Ok(users),
				}),
			});
			assert!(state.timeline.get(id).is_some());
			assert_eq!(state.freshness, Freshness::Fresh);
			let details = state.reactions.users.as_ref().unwrap();
			assert!(
				details.normal.error.is_some()
					&& details.users.is_empty()
					&& !details.normal.loading
			);
		}
	}
}
