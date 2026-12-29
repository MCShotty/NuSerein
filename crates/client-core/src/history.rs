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
			&& self.timeline.oldest_verified_id().is_some()
	}
	pub fn older_history(&mut self) -> Option<Command> {
		if !self.can_load_older() {
			return None;
		}
		let before = self.timeline.oldest_verified_id()?;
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

	fn text_channel(id: u64, last_message: Option<Id>) -> Channel {
		Channel {
			id: Id(id),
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
			last_message,
			icon: None,
			member_list_id: None,
			tags: None,
			message_count: None,
		}
	}

	#[test]
	fn verified_pagination_cursors_never_jump_across_provisional_rows() {
		let mut state = State {
			auth: AuthState::Authenticated,
			gateway_connected: true,
			user: Some(crate::tests::message(1).author),
			channels: vec![text_channel(1, Some(Id(500)))],
			selected: Some(Id(1)),
			freshness: Freshness::Fresh,
			..State::default()
		};
		// Only provisional rows exist: older_history() must not issue before=<provisional>.
		state.timeline.begin_page(false);
		state
			.timeline
			.seed_cached_page(vec![crate::tests::message(10)], false)
			.unwrap();
		assert!(state.timeline.has_provisional());
		assert!(!state.can_load_older());
		assert!(state.older_history().is_none());
		assert!(state.live_edge_latest().is_none());

		// Mix verified newer rows with an older provisional row: older_history() uses oldest verified.
		let mut verified = crate::tests::message(100);
		verified.id = Id(100);
		let mut verified_new = crate::tests::message(110);
		verified_new.id = Id(110);
		state.timeline.insert(verified, false, false).unwrap();
		state.timeline.insert(verified_new, false, false).unwrap();
		assert_eq!(state.timeline.row_ids().next(), Some(Id(10)));
		assert_eq!(state.timeline.oldest_verified_id(), Some(Id(100)));
		let Some(Command::History {
			before: Some(before),
			..
		}) = state.older_history()
		else {
			panic!("expected older history command");
		};
		assert_eq!(before, Id(100));

		// Provisional newer row cannot masquerade as the live edge or jump forward cursor.
		let mut state = State {
			auth: AuthState::Authenticated,
			gateway_connected: true,
			user: Some(crate::tests::message(1).author),
			channels: vec![text_channel(1, Some(Id(500)))],
			selected: Some(Id(1)),
			freshness: Freshness::Fresh,
			history_targeted: true,
			newer_may_have_more: true,
			..State::default()
		};
		state
			.timeline
			.insert(crate::tests::message(20), false, false)
			.unwrap();
		state.timeline.begin_page(false);
		state
			.timeline
			.seed_cached_page(vec![crate::tests::message(500)], false)
			.unwrap();
		let Some(Command::History {
			after: Some(after), ..
		}) = state.newer_history()
		else {
			panic!("expected newer history command");
		};
		assert_eq!(after, Id(20));
		assert!(state.live_edge_latest().is_none());
	}

	#[test]
	fn history_reducer_recovers_from_bad_rows_and_uses_raw_count_for_exhaustion() {
		let mut state = State {
			auth: AuthState::Authenticated,
			gateway_connected: true,
			user: Some(crate::tests::message(1).author),
			channels: vec![text_channel(1, Some(Id(100)))],
			selected: Some(Id(1)),
			freshness: Freshness::Fresh,
			..State::default()
		};
		// 50 raw messages where 1 is ephemeral must NOT mark older_exhausted = true.
		state.history(None);
		let request = state.request;
		let mut page: Vec<_> = (1..=50).map(crate::tests::message).collect();
		page[49].ephemeral = true;
		state.apply(Envelope {
			generation: state.generation,
			event: Event::History {
				channel: Id(1),
				request,
				older: false,
				messages: page,
			},
		});
		assert_eq!(state.freshness, Freshness::Fresh);
		assert!(!state.older_exhausted);
		assert_eq!(state.timeline.len(), 49);

		// Duplicate row in a history page is skipped without killing the authenticated session.
		state.history(None);
		let request = state.request;
		state.apply(Envelope {
			generation: state.generation,
			event: Event::History {
				channel: Id(1),
				request,
				older: false,
				messages: vec![crate::tests::message(20), crate::tests::message(20)],
			},
		});
		assert_eq!(state.auth, AuthState::Authenticated);
		assert!(state.gateway_connected);
		assert_eq!(state.freshness, Freshness::Fresh);
		assert_eq!(state.timeline.len(), 1);
		assert!(!state.older_exhausted);

		// Scope error fails only the history load and keeps the live session authenticated.
		state.history(Some(Id(20)));
		let request = state.request;
		state.apply(Envelope {
			generation: state.generation,
			event: Event::History {
				channel: Id(1),
				request,
				older: true,
				messages: vec![crate::tests::message(20)],
			},
		});
		assert_eq!(state.auth, AuthState::Authenticated);
		assert!(state.gateway_connected);
		assert_eq!(state.freshness, Freshness::Stale);
		assert_eq!(
			state.history_failure(),
			Some(Failure::ProtocolAt("history-page-scope"))
		);
	}

	#[test]
	fn delete_falls_back_to_previous_message_and_null_message_count_clears() {
		let mut state = State {
			auth: AuthState::Authenticated,
			gateway_connected: true,
			user: Some(crate::tests::message(1).author),
			channels: vec![Channel {
				message_count: Some(5),
				..text_channel(1, Some(Id(30)))
			}],
			selected: Some(Id(1)),
			freshness: Freshness::Fresh,
			..State::default()
		};
		for id in [10, 20, 30] {
			state
				.timeline
				.insert(crate::tests::message(id), false, false)
				.unwrap();
		}
		state.apply(Envelope {
			generation: state.generation,
			event: Event::ChannelChanged(model::ChannelPatch {
				id: Id(1),
				parent_id: model::Patch::Absent,
				name: model::Patch::Absent,
				topic: model::Patch::Absent,
				rate_limit_per_user: model::Patch::Absent,
				user_limit: model::Patch::Absent,
				nsfw: model::Patch::Absent,
				last_pin_timestamp: model::Patch::Absent,
				icon: model::Patch::Absent,
				kind: model::Patch::Absent,
				position: model::Patch::Absent,
				last_message: model::Patch::Absent,
				tags: model::Patch::Absent,
				message_count: model::Patch::Null,
			}),
		});
		assert_eq!(state.channels[0].message_count, None);

		state.apply(Envelope {
			generation: state.generation,
			event: Event::Delete {
				channel: Id(1),
				id: Id(30),
			},
		});
		assert_eq!(state.channels[0].last_message, Some(Id(20)));

		state.apply(Envelope {
			generation: state.generation,
			event: Event::DeleteBulk {
				channel: Id(1),
				ids: vec![Id(20)],
			},
		});
		assert_eq!(state.channels[0].last_message, Some(Id(10)));
	}

	#[test]
	fn reconnect_sweeps_clear_stale_subsystems_and_keep_joined_call_on_resync() {
		let mut guild_channel = text_channel(20, Some(Id(50)));
		guild_channel.guild = Some(Id(10));
		guild_channel.kind = 0;
		let mut voice_channel = text_channel(21, None);
		voice_channel.guild = Some(Id(10));
		voice_channel.kind = 2;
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
			channels: vec![guild_channel, voice_channel],
			selected: Some(Id(20)),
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
						id: Id(20),
						guild: Id(10),
						overwrites: Some(vec![]),
					},
					p::Channel {
						id: Id(21),
						guild: Id(10),
						overwrites: Some(vec![]),
					},
				],
			})
			.unwrap();
		state.posts.parent = Some(Id(20));
		state.posts.more = true;
		state.posts.loaded = 12;
		state.gifs.sync_pending = Some(7);
		state.reporting.loading = true;
		state.reporting.target = Some(model::reporting::Target {
			channel: Id(20),
			message: Id(50),
			scope: model::reporting::Scope::Message,
		});
		state.voice.status_requested = Some(Id(10));
		state.apply(Envelope {
			generation: state.generation,
			event: Event::Disconnected,
		});
		assert!(state.posts.parent.is_none());
		assert!(!state.posts.more && state.posts.loaded == 0);
		assert!(state.gifs.sync_pending.is_none());
		assert!(!state.reporting.loading);
		assert!(state.voice.status_requested.is_none());

		state.voice.status_requested = Some(Id(10));
		state.apply(Envelope {
			generation: state.generation,
			event: Event::Resumed,
		});
		assert!(state.voice.status_requested.is_none());
		assert!(state.request_voice_channel_statuses().is_some());

		// Event::Resync preserves a joined call in reconnecting state (#1627), while
		// Event::PermissionsChanged terminates it.
		state.voice.active = Some(crate::voice::Call {
			channel: Id(20),
			guild: Some(Id(10)),
			connected_at: Some(std::time::Instant::now()),
			stage_revision: 0,
			media_mode: crate::voice::MediaMode::Dave,
			stage_consent: false,
			channel_started_at: None,
			server_muted: false,
			server_deafened: false,
			stage: crate::voice::StageParticipation::default(),
			initial_request: 9,
			request: 9,
			phase: crate::voice::Phase::Connected,
			muted: false,
			deafened: false,
			participants: vec![],
			camera: false,
			watched_streams: vec![],
			stream_viewers: vec![],
			error: None,
			reconnecting: None,
		});
		state.apply(Envelope {
			generation: state.generation,
			event: Event::Resync,
		});
		let call = state.voice.active.as_ref().expect("call survives resync");
		assert_eq!(
			call.reconnecting,
			Some((1, crate::voice::CONNECTION_CLOSED))
		);

		// Offline permission reconciliation must wait for READY before ending a reconnecting call.
		let previous = state.permission_access();
		state.gateway_connected = false;
		state.reconcile_permissions(previous);
		assert!(state.voice.active.is_some());
		state.gateway_connected = true;

		state.apply(Envelope {
			generation: state.generation,
			event: Event::PermissionsChanged,
		});
		let call = state.voice.active.as_ref().expect("failed call retained");
		assert_eq!(call.phase, crate::voice::Phase::Failed);
		assert!(call.reconnecting.is_none());
	}
}
