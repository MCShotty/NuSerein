//! History requests, reading positions and pagination.
use super::{Command, Freshness, Id, ReadingCursor, State, auth::Failure};

impl State {
	/// Latest classified failure for the visible history request, not a global app error.
	pub fn history_failure(&self) -> Option<Failure> {
		let (channel, request, failure) = self.history_failure?;
		(!self.history_pending && self.selected == Some(channel) && self.request == request)
			.then_some(failure)
	}

	pub(super) fn record_history_failure(&mut self, channel: Id, failure: Failure) {
		self.history_failure = Some((channel, self.request, failure));
	}

	/// Refresh around a retained reading anchor without jumping to the end of the conversation.
	pub fn refresh_history_at(&mut self, channel: Id, anchor: Id) -> Option<Command> {
		if self.selected != Some(channel)
			|| !self.gateway_connected
			|| self.history_pending
			|| !self.can_read_history(channel)
			|| self
				.timeline
				.get(anchor)
				.is_none_or(|message| message.channel != channel)
		{
			return None;
		}
		let command = self.open_target_window(anchor)?;
		self.history_navigation.mark_anchor_refresh();
		Some(command)
	}

	pub fn history(&mut self, before: Option<Id>) -> Command {
		if let Some(parent) = self.selected.filter(|id| self.is_forum(*id)) {
			self.reload_forum_posts(parent);
			return self
				.request_forum_posts(parent, false)
				.unwrap_or(Command::CancelSearch);
		}
		self.history_range(before, None)
	}
	pub(super) fn open_scrolled_window(&mut self, message: Id) -> Option<Command> {
		if message.0 <= 1 || self.timeline.is_deleted(message) {
			return None;
		}
		let after = Id(message.0 - 1);
		if self.timeline.get(message).is_none() {
			self.timeline.clear_window_preserving_deletions();
		}
		self.newer_cursor = None;
		self.newer_may_have_more = false;
		self.revision += 1;
		let command = self.history_range(None, Some(after));
		if self.history_pending {
			self.timeline.begin_page(false);
			self.timeline_unvalidated_load = true;
			self.history_targeted = true;
			self.search_target = Some(message);
			self.restore_scroll = true;
		} else {
			self.timeline_unvalidated_load = false;
			self.history_targeted = false;
		}
		self.enforce_resident_budget();
		Some(command)
	}
	pub fn reading(&self, channel: Id) -> Option<ReadingCursor> {
		self.reading
			.iter()
			.find(|(id, _)| *id == channel)
			.map(|(_, cursor)| *cursor)
	}
	pub fn remember_reading(&mut self, channel: Id, cursor: ReadingCursor) {
		if channel.0 == 0 {
			return;
		}
		self.reading.retain(|(id, _)| *id != channel);
		self.reading.push((channel, cursor));
		if self.reading.len() > Self::MAX_READING_CURSORS {
			self.reading.remove(0);
		}
	}
	pub(super) fn history_range(&mut self, before: Option<Id>, after: Option<Id>) -> Command {
		self.history_failure = None;
		self.reply_previews.cancel_pending();
		if self.selected.is_some_and(|channel| {
			self.history_navigation
				.target(channel, self.request)
				.is_some()
		}) {
			self.search_target = None;
			self.restore_scroll = false;
		}
		self.history_navigation.clear();
		self.typing.clear();
		if before.is_none() {
			self.newer_cursor = None;
			self.newer_may_have_more = false;
		}
		if before.is_none() && after.is_none() {
			self.history_targeted = false;
		}
		let Some(channel) = self.selected.filter(|id| {
			self.channels
				.iter()
				.any(|channel| channel.id == *id && channel.supports_text())
		}) else {
			self.arrived_home();
			self.search_target = None;
			self.reply = None;
			self.invalidate_members();
			self.timeline.clear();
			self.timeline_unvalidated_load = false;
			self.history_targeted = false;
			self.cancel_history();
			self.freshness = Freshness::Unavailable;
			self.status = "Conversation no longer available in navigation";
			return self.clear_search();
		};
		if !self.can_read_history(channel) {
			self.cancel_history();
			self.timeline.clear();
			self.timeline_unvalidated_load = false;
			self.history_targeted = false;
			self.reply = None;
			self.freshness = if self.can_view(channel) && self.gateway_connected {
				Freshness::Fresh
			} else {
				Freshness::Unavailable
			};
			self.status = "Message history is unavailable with the current permissions";
			return self.clear_search();
		}
		if self.search.as_ref().is_some_and(|s| s.loading && s.pins)
			|| self.archives.as_ref().is_some_and(|s| s.loading)
		{
			self.clear_search();
		}
		if before.is_none() {
			self.search_target = None;
		}
		self.reactions.cancel_read();
		let was_validated_fresh =
			self.freshness == Freshness::Fresh && !self.timeline_unvalidated_load;
		self.request += 1;
		self.history_before = before;
		self.history_after = after;
		self.history_pending = true;
		self.freshness = Freshness::Loading;
		if before.is_none() && after.is_some() {
			self.timeline_unvalidated_load = !was_validated_fresh || self.timeline.is_empty();
			self.timeline.begin_append();
		} else {
			self.timeline_unvalidated_load =
				before.is_none() || !was_validated_fresh || self.timeline.is_empty();
			self.timeline.begin_page(before.is_some());
		}
		Command::History {
			channel,
			before,
			after,
			request: self.request,
		}
	}
	pub fn can_load_older(&self) -> bool {
		self.selected
			.is_some_and(|channel| self.can_read_history(channel))
			&& self.gateway_connected
			&& self.freshness == Freshness::Fresh
			&& !self.history_pending
			&& !self.older_exhausted
			&& self.timeline.row_count() != 0
	}
	pub fn older_history(&mut self) -> Option<Command> {
		if !self.can_load_older() {
			return None;
		}
		let before = self.timeline.row_ids().next()?;
		Some(self.history(Some(before)))
	}
	pub(super) fn cancel_history(&mut self) {
		self.history_failure = None;
		self.history_navigation.clear();
		self.typing.clear();
		self.reactions.reset();
		self.polls.reset();
		self.interactions.reset();
		self.search_target = None;
		self.restore_scroll = false;
		self.request += 1;
		self.history_pending = false;
		self.history_after = None;
		self.newer_cursor = None;
		self.newer_may_have_more = false;
		self.timeline.cancel_page();
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{Envelope, Event, auth::AuthState};
	use model::{Channel, Guild, permissions as p};

	#[test]
	fn opening_saved_cursor_without_history_permission_keeps_live_messages_working() {
		let mut state = State {
			auth: AuthState::Authenticated,
			gateway_connected: true,
			user: Some(crate::tests::message(1).author),
			guilds: vec![Guild {
				id: Id(10),
				name: "Synthetic".into(),
				icon: None,
				default_message_notifications: None,
				stickers: None,
				emojis: None,
			}],
			channels: vec![
				Channel {
					id: Id(1),
					guild: Some(Id(10)),
					parent_id: None,
					kind: 0,
					name: "chat".into(),
					topic: None,
					rate_limit_per_user: 0,
					user_limit: 0,
					nsfw: false,
					last_pin_timestamp: None,
					position: 0,
					recipients: vec![],
					last_message: Some(Id(10)),
					icon: None,
					member_list_id: None,
					tags: None,
					message_count: None,
				},
				Channel {
					id: Id(2),
					guild: Some(Id(10)),
					parent_id: None,
					kind: 0,
					name: "other".into(),
					topic: None,
					rate_limit_per_user: 0,
					user_limit: 0,
					nsfw: false,
					last_pin_timestamp: None,
					position: 1,
					recipients: vec![],
					last_message: None,
					icon: None,
					member_list_id: None,
					tags: None,
					message_count: None,
				},
			],
			selected: Some(Id(2)),
			freshness: Freshness::Fresh,
			..State::default()
		};
		state
			.permissions
			.replace(p::Snapshot {
				guilds: vec![p::Guild {
					id: Id(10),
					owner: Some(Id(99)),
					roles: Some(vec![p::Role {
						id: Id(10),
						name: "@everyone".into(),
						bits: p::VIEW_CHANNEL,
						color: 0,
						secondary_color: None,
						tertiary_color: None,
						position: 0,
						hoist: false,
						icon: None,
						unicode_emoji: None,
					}]),
					member: Some(p::Member {
						roles: vec![],
						timeout_until: None,
					}),
				}],
				channels: vec![
					p::Channel {
						id: Id(1),
						guild: Id(10),
						overwrites: Some(vec![]),
					},
					p::Channel {
						id: Id(2),
						guild: Id(10),
						overwrites: Some(vec![]),
					},
				],
			})
			.unwrap();
		state.remember_reading(
			Id(1),
			ReadingCursor {
				message: Some(Id(10)),
				inset: 12.0,
			},
		);

		let command = state.select(Id(1));
		assert!(matches!(command, Some(Command::CancelSearch)));
		assert!(!state.history_pending);
		assert!(!state.history_targeted);
		assert!(!state.timeline_unvalidated_load);
		assert!(state.search_target.is_none());
		assert!(!state.restore_scroll);
		assert_eq!(state.freshness, Freshness::Fresh);

		// A missing-message patch must not buffer in timeline.patches (proves timeline.loading == false).
		let before_bytes = state.timeline.retained_bytes();
		state
			.timeline
			.patch(crate::message_actions::content_patch(
				Id(1),
				Id(55),
				"unbuffered".into(),
			))
			.unwrap();
		assert_eq!(state.timeline.retained_bytes(), before_bytes);

		let live = crate::tests::message(20);
		state.apply(Envelope {
			generation: state.generation,
			event: Event::Message(live),
		});
		assert!(state.timeline.get(Id(20)).is_some());
	}
}
