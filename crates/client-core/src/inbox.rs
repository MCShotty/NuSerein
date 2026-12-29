//! One bounded, on-demand page of the account's recent mentions.
use crate::{
	Command, State,
	auth::{AuthState, Failure},
};
use model::{Id, Message};

pub const PAGE_SIZE: usize = 25;
pub const MAX_BYTES: usize = 1024 * 1024;
pub const MAX_WIRE: usize = 2 * 1024 * 1024;
/// Bounded expandable previews inside the Inbox Unread tab.
pub const MAX_PREVIEW_CHANNELS: usize = 4;
pub const MAX_PREVIEW_MESSAGES: usize = 5;
pub const MAX_PREVIEW_BYTES: usize = 64 * 1024;

/// Server-side query parameters for `GET /users/@me/mentions` (unofficial normal-client route).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MentionsFilter {
	pub roles: bool,
	pub everyone: bool,
	pub guild: Option<Id>,
}

impl Default for MentionsFilter {
	fn default() -> Self {
		Self {
			roles: true,
			everyone: true,
			guild: None,
		}
	}
}

#[derive(Clone)]
pub struct UnreadPreview {
	pub messages: Vec<Message>,
	pub error: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
	Saved,
	Dismiss {
		channel: Id,
		message: Id,
	},
	Save {
		channel: Id,
		message: Id,
		due_at: Option<i128>,
	},
	Unsave {
		channel: Id,
		message: Id,
	},
}
impl Action {
	pub fn write(&self) -> bool {
		!matches!(self, Self::Saved)
	}
	pub fn valid(&self) -> bool {
		match self {
			Self::Saved => true,
			Self::Dismiss { channel, message } | Self::Unsave { channel, message } => {
				channel.0 != 0 && message.0 != 0
			}
			Self::Save {
				channel,
				message,
				due_at,
			} => {
				channel.0 != 0
					&& message.0 != 0
					&& due_at.is_none_or(|at| (0..=253_402_300_799_999_999_999).contains(&at))
			}
		}
	}
}
pub enum Outcome {
	Saved(Vec<model::inbox::SavedMessage>),
	SavedOne(Box<model::inbox::SavedMessage>),
	Done,
}
impl Outcome {
	pub fn bytes(&self) -> usize {
		match self {
			Self::Saved(items) => {
				items.capacity() * size_of::<model::inbox::SavedMessage>()
					+ items
						.iter()
						.map(model::inbox::SavedMessage::bytes)
						.sum::<usize>()
			}
			Self::SavedOne(item) => item.bytes(),
			Self::Done => 0,
		}
	}
}

#[derive(Default)]
pub struct View {
	pub messages: Vec<Message>,
	pub loading: bool,
	pub error: Option<&'static str>,
	pub before: Option<Id>,
	pub next: Option<Id>,
	pub loaded: bool,
	pub request: u64,
	pub filter: MentionsFilter,
	pub saved: Vec<model::inbox::SavedMessage>,
	pub saved_loaded: bool,
	pub operation: Option<Action>,
	/// A service echo marks the snapshot stale without retiring an accepted write.
	pub stale: bool,
	/// Closing/navigation retires cached content, but the one pending write can still settle.
	pub detached_write: bool,
	/// Strictly bounded unread channel previews (at most `MAX_PREVIEW_CHANNELS` × `MAX_PREVIEW_MESSAGES`).
	pub unread_previews: std::collections::BTreeMap<Id, UnreadPreview>,
	pub preview_order: Vec<Id>,
	pub preview_loading: Option<(Id, u64)>,
	pub preview_sequence: u64,
}

impl State {
	pub fn can_load_mentions(&self) -> bool {
		self.demo || (self.auth == AuthState::Authenticated && self.gateway_connected)
	}
	pub fn request_mentions(&mut self, before: Option<Id>) -> Option<Command> {
		let filter = self.inbox.filter;
		self.request_mentions_filtered(before, filter)
	}
	pub fn request_mentions_filtered(
		&mut self,
		before: Option<Id>,
		filter: MentionsFilter,
	) -> Option<Command> {
		let filter_changed = filter != self.inbox.filter;
		let write_pending =
			self.inbox.loading && self.inbox.operation.as_ref().is_some_and(Action::write);
		if !self.can_load_mentions()
			|| write_pending
			|| (self.inbox.loading && !filter_changed)
			|| (!filter_changed
				&& before.is_some_and(|before| {
					Some(before) != self.inbox.next
						&& !(self.inbox.error.is_some() && Some(before) == self.inbox.before)
				})) {
			return None;
		}
		let before = if filter_changed { None } else { before };
		self.inbox = View {
			request: self.inbox.request.wrapping_add(1),
			loading: true,
			before,
			filter,
			saved: std::mem::take(&mut self.inbox.saved),
			saved_loaded: self.inbox.saved_loaded,
			stale: self.inbox.stale,
			unread_previews: std::mem::take(&mut self.inbox.unread_previews),
			preview_order: std::mem::take(&mut self.inbox.preview_order),
			preview_loading: self.inbox.preview_loading,
			preview_sequence: self.inbox.preview_sequence,
			..Default::default()
		};
		Some(Command::Mentions {
			before,
			filter,
			request: self.inbox.request,
		})
	}
	pub(crate) fn prune_unread_previews_channels(
		&mut self,
		removed: &std::collections::BTreeSet<Id>,
	) {
		self.inbox
			.unread_previews
			.retain(|channel, _| !removed.contains(channel));
		self.inbox
			.preview_order
			.retain(|channel| !removed.contains(channel));
		if self
			.inbox
			.preview_loading
			.is_some_and(|(channel, _)| removed.contains(&channel))
		{
			self.inbox.preview_loading = None;
		}
	}
	pub(crate) fn prune_unread_previews_messages(&mut self, channel: Id, ids: &[Id]) {
		if let Some(preview) = self.inbox.unread_previews.get_mut(&channel) {
			preview.messages.retain(|m| !ids.contains(&m.id));
		}
	}
	pub(crate) fn invalidate_unread_preview_message(&mut self, channel: Id, id: Id) {
		if self
			.inbox
			.unread_previews
			.get(&channel)
			.is_some_and(|preview| preview.messages.iter().any(|m| m.id == id))
		{
			self.inbox.unread_previews.remove(&channel);
			self.inbox.preview_order.retain(|c| *c != channel);
		}
	}
	pub fn request_unread_preview(&mut self, channel: Id) -> Option<Command> {
		if !self.can_load_mentions()
			|| !self.can_read_history(channel)
			|| self
				.inbox
				.preview_loading
				.is_some_and(|(loading, _)| loading == channel)
		{
			return None;
		}
		if self.demo {
			let mut messages: Vec<Message> = self
				.timeline
				.iter()
				.filter(|m| m.channel == channel)
				.rev()
				.take(MAX_PREVIEW_MESSAGES)
				.cloned()
				.collect();
			if messages.is_empty()
				&& let Some(ch) = self.channel(channel)
			{
				let author = ch
					.recipients
					.first()
					.cloned()
					.or_else(|| self.user.clone())
					.unwrap_or_else(|| model::User {
						id: Id(1),
						name: "Synthetic".into(),
						username: None,
						avatar: None,
						member_avatar: None,
						webhook: false,
						kind: Default::default(),
						discriminator: 0,
						primary_guild: None,
						cosmetics: None,
					});
				messages.push(Message {
					id: ch.last_message.unwrap_or(channel),
					channel,
					author,
					author_nick: None,
					author_roles: vec![],
					content: format!("Latest unread preview in {}", self.conversation_name(ch)),
					mentions: vec![],
					mention_roles: vec![],
					mention_everyone: false,
					suppress_notifications: false,
					tts: false,
					edited: false,
					edited_at: None,
					revision: 0,
					nonce: None,
					reply_to: None,
					reply_deleted: false,
					reply_preview: None,
					interaction: None,
					kind: 0,
					flags: 0,
					ephemeral: false,
					forwarded: false,
					forward_origin: None,
					call: None,
					unsupported: false,
					extra_content: Default::default(),
					attachments: vec![],
					embeds: vec![],
					embeds_suppressed: false,
					components: vec![],
					sticker_items: vec![],
					application_id: None,
					reactions: None,
					poll: None,
				});
			}
			self.store_unread_preview(channel, Ok(messages));
			return None;
		}
		self.inbox.preview_sequence = self.inbox.preview_sequence.wrapping_add(1);
		let request = self.inbox.preview_sequence;
		self.inbox.preview_loading = Some((channel, request));
		Some(Command::UnreadPreview { channel, request })
	}
	pub fn apply_unread_preview(
		&mut self,
		channel: Id,
		request: u64,
		result: Result<Vec<Message>, Failure>,
	) {
		if self.inbox.preview_loading != Some((channel, request)) {
			return;
		}
		self.inbox.preview_loading = None;
		if !self.can_load_mentions() || !self.can_read_history(channel) {
			return;
		}
		if let Err(failure) = &result
			&& failure.ends_session()
			&& *failure != Failure::Capacity
		{
			self.fail(*failure);
			return;
		}
		self.store_unread_preview(channel, result);
	}
	fn store_unread_preview(&mut self, channel: Id, result: Result<Vec<Message>, Failure>) {
		let entry = match result {
			Ok(mut messages) => {
				messages.retain(|m| m.channel == channel);
				messages.truncate(MAX_PREVIEW_MESSAGES);
				messages.shrink_to_fit();
				let total_bytes: usize = messages.iter().map(Message::bytes).sum();
				if total_bytes > MAX_PREVIEW_BYTES {
					UnreadPreview {
						messages: Vec::new(),
						error: Some("Preview messages exceed the display budget"),
					}
				} else {
					UnreadPreview {
						messages,
						error: None,
					}
				}
			}
			Err(failure) => UnreadPreview {
				messages: Vec::new(),
				error: Some(failure.label()),
			},
		};
		self.inbox.preview_order.retain(|id| *id != channel);
		self.inbox.unread_previews.insert(channel, entry);
		self.inbox.preview_order.push(channel);
		while self.inbox.preview_order.len() > MAX_PREVIEW_CHANNELS {
			let oldest = self.inbox.preview_order.remove(0);
			self.inbox.unread_previews.remove(&oldest);
		}
		// Enforce aggregate preview byte cap across all retained channels.
		while self.unread_preview_bytes() > MAX_PREVIEW_BYTES && self.inbox.preview_order.len() > 1
		{
			let oldest = self.inbox.preview_order.remove(0);
			self.inbox.unread_previews.remove(&oldest);
		}
	}
	fn unread_preview_bytes(&self) -> usize {
		self.inbox
			.unread_previews
			.values()
			.map(|preview| {
				preview.messages.capacity() * size_of::<Message>()
					+ preview.messages.iter().map(Message::bytes).sum::<usize>()
			})
			.sum()
	}
	pub fn request_inbox_action(&mut self, action: Action) -> Option<Command> {
		if !self.can_load_mentions() || self.inbox.loading || !self.inbox_action_allowed(&action) {
			return None;
		}
		self.inbox.request = self.inbox.request.wrapping_add(1);
		self.inbox.loading = true;
		self.inbox.error = None;
		self.inbox.detached_write = false;
		if !action.write() {
			self.inbox.stale = false;
		}
		self.inbox.operation = Some(action.clone());
		Some(Command::InboxAction {
			request: self.inbox.request,
			action,
		})
	}
	pub fn inbox_action_allowed(&self, action: &Action) -> bool {
		if !action.valid() || !self.can_load_mentions() {
			return false;
		}
		match action {
			Action::Saved => true,
			Action::Dismiss { channel, message } => {
				self.can_read_history(*channel)
					&& self
						.inbox
						.messages
						.iter()
						.any(|item| item.channel == *channel && item.id == *message)
			}
			Action::Save {
				channel, message, ..
			} => {
				self.can_read_history(*channel)
					&& (self
						.inbox
						.saved
						.iter()
						.any(|item| item.channel == *channel && item.message == *message)
						|| self
							.inbox
							.messages
							.iter()
							.any(|item| item.channel == *channel && item.id == *message)
						|| self.timeline.iter().any(|item| {
							item.channel == *channel && item.id == *message && !item.ephemeral
						}))
			}
			Action::Unsave { channel, message } => self
				.inbox
				.saved
				.iter()
				.any(|item| item.channel == *channel && item.message == *message),
		}
	}
	pub fn apply_inbox_action(&mut self, request: u64, result: Result<Outcome, Failure>) {
		if !self.inbox.loading || self.inbox.request != request {
			return;
		}
		let write = self.inbox.operation.as_ref().is_some_and(Action::write);
		let may_settle =
			self.can_load_mentions() || (write && self.auth == AuthState::Authenticated);
		if !may_settle {
			self.inbox.loading = false;
			self.inbox.operation = None;
			self.inbox.detached_write = false;
			return;
		}
		let Some(action) = self.inbox.operation.take() else {
			self.inbox.loading = false;
			return;
		};
		self.inbox.loading = false;
		let detached = std::mem::take(&mut self.inbox.detached_write);
		if let Err(failure) = result {
			self.inbox.error = Some(failure.label());
			self.status = failure.label();
			if failure.ends_session() && failure != Failure::Capacity {
				self.fail(failure);
			}
			return;
		}
		if detached {
			self.status = "Inbox updated";
			return;
		}
		match (action, result.unwrap()) {
			(Action::Saved, Outcome::Saved(mut items))
				if model::inbox::valid_saved(&items)
					&& items.capacity() * size_of::<model::inbox::SavedMessage>()
						+ items
							.iter()
							.map(model::inbox::SavedMessage::bytes)
							.sum::<usize>() <= model::inbox::MAX_BYTES =>
			{
				for item in &mut items {
					if !self.can_read_history(item.channel) {
						item.body = None;
					}
				}
				self.inbox.saved = items;
				self.inbox.saved_loaded = true;
			}
			(
				Action::Save {
					channel,
					message,
					due_at,
				},
				Outcome::SavedOne(mut item),
			) if item.valid()
				&& item.channel == channel
				&& item.message == message
				&& item.due_at == due_at =>
			{
				if !self.can_read_history(channel) {
					item.body = None;
				}
				self.inbox
					.saved
					.retain(|row| !(row.channel == channel && row.message == message));
				if self.inbox.saved.len() < model::inbox::MAX_SAVED
					&& self
						.inbox
						.saved
						.iter()
						.map(model::inbox::SavedMessage::bytes)
						.sum::<usize>() + item.bytes()
						+ (self.inbox.saved.len() + 1) * size_of::<model::inbox::SavedMessage>()
						<= model::inbox::MAX_BYTES
				{
					self.inbox.saved.push(*item);
					self.inbox.saved.shrink_to_fit();
				} else {
					self.inbox.saved.clear();
					self.inbox.saved_loaded = false;
				}
			}
			(Action::Dismiss { channel, message }, Outcome::Done) => self
				.inbox
				.messages
				.retain(|item| !(item.channel == channel && item.id == message)),
			(Action::Unsave { channel, message }, Outcome::Done) => self
				.inbox
				.saved
				.retain(|item| !(item.channel == channel && item.message == message)),
			_ => {
				self.inbox.error = Some("Inbox response was invalid or did not confirm the change")
			}
		}
		if self.inbox.error.is_none() {
			self.status = "Inbox updated";
		}
	}
	pub(crate) fn interrupt_inbox(&mut self) {
		let write = self.inbox.loading && self.inbox.operation.as_ref().is_some_and(Action::write);
		// Disconnect/Resync/Ready retire the transport request, so do not leave detached_write spinning.
		self.inbox.operation = None;
		self.clear_mentions();
		if write {
			self.inbox.error = Some("Inbox outcome unknown; refresh before retrying");
		}
	}
	pub fn clear_mentions(&mut self) -> Command {
		let operation = self.inbox.operation.take().filter(Action::write);
		let pending = self.inbox.loading && operation.is_some();
		self.inbox = View {
			request: self.inbox.request.wrapping_add(u64::from(!pending)),
			loading: pending,
			detached_write: pending,
			operation,
			..Default::default()
		};
		Command::CancelMentions
	}
	pub fn apply_mentions(&mut self, request: u64, result: Result<Vec<Message>, Failure>) {
		if !self.inbox.loading || self.inbox.request != request {
			return;
		}
		if !self.can_load_mentions() {
			self.inbox.loading = false;
			return;
		}
		self.inbox.loading = false;
		match result {
			Ok(mut messages)
				if messages.len() <= PAGE_SIZE
					&& messages.capacity() <= PAGE_SIZE
					&& messages.iter().map(Message::bytes).sum::<usize>() <= MAX_BYTES
					&& messages.iter().all(|message| {
						message.id.0 != 0
							&& message.channel.0 != 0
							&& self.inbox.before.is_none_or(|before| message.id < before)
					}) && messages.windows(2).all(|pair| pair[0].id > pair[1].id) =>
			{
				self.inbox.next =
					(messages.len() == PAGE_SIZE).then(|| messages.last().unwrap().id);
				messages.retain(|message| self.can_read_history(message.channel));
				self.inbox.messages = messages;
				self.inbox.loaded = true;
			}
			Ok(_) => self.inbox.error = Some("Mention results were invalid or too large"),
			Err(failure) => {
				self.inbox.error = Some(failure.label());
				if failure.ends_session() && failure != Failure::Capacity {
					self.fail(failure);
				}
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{Envelope, Event};
	use model::{Channel, badges::BadgeSettings, guild_folders::Settings as FolderSettings};

	fn online_state() -> State {
		let user = crate::tests::message(1).author;
		let mut state = State {
			auth: AuthState::Authenticated,
			gateway_connected: true,
			user: Some(user),
			channels: vec![Channel {
				id: Id(1),
				guild: None,
				parent_id: None,
				kind: 1,
				name: "dm".into(),
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				nsfw: false,
				last_pin_timestamp: None,
				position: 0,
				recipients: vec![],
				last_message: Some(Id(1)),
				icon: None,
				member_list_id: None,
				tags: None,
				message_count: None,
			}],
			selected: Some(Id(1)),
			guild_folders: Some(FolderSettings::default()),
			..State::default()
		};
		state
			.timeline
			.insert(crate::tests::message(1), false, false)
			.unwrap();
		state
	}

	#[test]
	fn disconnect_resync_and_ready_interrupt_folders_badges_and_inbox() {
		let badge = BadgeSettings {
			order: vec![model::badges::id::ACCOUNT_AGE],
			hidden: vec![],
		};
		for kind in [0_u8, 1, 2] {
			let mut state = online_state();
			assert!(state.load_guild_folders().is_some());
			assert!(state.save_badge_settings(badge.clone()).is_some());
			assert!(
				state
					.request_inbox_action(Action::Save {
						channel: Id(1),
						message: Id(1),
						due_at: None,
					})
					.is_some()
			);
			assert!(state.folders_pending && state.badge_editor.saving && state.inbox.loading);
			let event = match kind {
				0 => Event::Disconnected,
				1 => Event::Resync,
				_ => Event::Ready {
					permissions: Default::default(),
					user: state.user.clone().unwrap(),
					guilds: vec![],
					channels: state.channels.clone(),
				},
			};
			state.apply(Envelope {
				generation: state.generation,
				event,
			});
			assert!(!state.folders_pending);
			assert!(state.folders_error.is_some());
			assert!(!state.badge_editor.saving);
			assert!(!state.inbox.loading);
			assert!(state.inbox.operation.is_none());
			assert_eq!(
				state.inbox.error,
				Some("Inbox outcome unknown; refresh before retrying")
			);
		}
	}

	#[test]
	fn offline_mentions_and_saved_reads_clear_inbox_loading() {
		let mut state = online_state();
		let Command::Mentions { request, .. } = state.request_mentions(None).unwrap() else {
			panic!("mentions command");
		};
		state.gateway_connected = false;
		state.apply_mentions(request, Ok(vec![]));
		assert!(!state.inbox.loading);

		state.gateway_connected = true;
		let Command::InboxAction { request, .. } =
			state.request_inbox_action(Action::Saved).unwrap()
		else {
			panic!("saved command");
		};
		state.gateway_connected = false;
		state.apply_inbox_action(request, Ok(Outcome::Saved(vec![])));
		assert!(!state.inbox.loading);
		assert!(state.inbox.operation.is_none());
	}
}
