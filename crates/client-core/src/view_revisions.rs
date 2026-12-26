//! Filter frequent unrelated events out of expensive navigation cache keys.
//!
//! Keys still advance for every unclassified event and every local revision change.
//! This conservative fallback keeps new event kinds and existing local mutation paths safe.
use crate::{Event, State};

#[derive(Default)]
pub(super) struct Revisions {
	catalog_skipped: u64,
	channels_skipped: u64,
	mention_evictions: u64,
	labels_skipped: u64,
	rail_skipped: u64,
	timeline_skipped: u64,
}

impl State {
	fn filtered_revision(&self, skipped: u64) -> u64 {
		self.revision
			.wrapping_sub(skipped)
			.wrapping_add(self.navigation_index.invalidations.get())
	}

	/// Guild/emoji catalog and folder rows; unrelated message traffic reuses these caches.
	pub fn catalog_revision(&self) -> u64 {
		self.filtered_revision(self.navigation_index.view_revisions.catalog_skipped)
	}

	/// Sidebar row membership/order, including DM recency and voice participants.
	pub fn channel_list_revision(&self) -> u64 {
		self.filtered_revision(self.navigation_index.view_revisions.channels_skipped)
			.wrapping_add(self.navigation_index.view_revisions.mention_evictions)
	}
	/// An incoming message can evict another conversation's last observed mention.
	/// Refresh only sidebar membership/counts; ordinary traffic still reuses its rows.
	pub(super) fn note_evicted_mention(&mut self) {
		let changes = &mut self.navigation_index.view_revisions.mention_evictions;
		*changes = changes.wrapping_add(1);
	}

	/// Channel and role names used by timeline mentions.
	pub fn channel_labels_revision(&self) -> u64 {
		self.filtered_revision(self.navigation_index.view_revisions.labels_skipped)
	}

	/// Notification rail membership and unread/mention badges.
	pub fn rail_revision(&self) -> u64 {
		self.filtered_revision(self.navigation_index.view_revisions.rail_skipped)
	}

	/// Selected timeline content, geometry, mentions, and author display state.
	/// Unrelated traffic (typing, presence, voice, read states, or off-channel messages)
	/// leaves this revision unchanged so the timeline skips full-window fingerprinting.
	pub fn timeline_revision(&self) -> u64 {
		self.filtered_revision(self.navigation_index.view_revisions.timeline_skipped)
	}

	/// Display-only identity updates do not change server/channel membership, labels or badges.
	pub(super) fn skip_identity_navigation(&mut self) {
		let revisions = &mut self.navigation_index.view_revisions;
		revisions.catalog_skipped = revisions.catalog_skipped.wrapping_add(1);
		revisions.channels_skipped = revisions.channels_skipped.wrapping_add(1);
		revisions.labels_skipped = revisions.labels_skipped.wrapping_add(1);
		revisions.rail_skipped = revisions.rail_skipped.wrapping_add(1);
	}
	pub(super) fn filter_view_revisions(&mut self, event: &Event) {
		let guild_message = matches!(event, Event::Message(message)
		if self.channel(message.channel).is_some_and(|channel| {
			let transitions_unread = !message.ephemeral
				&& self
					.user
					.as_ref()
					.is_none_or(|owner| message.author.id != owner.id)
				&& (self.channel_unread(channel) == Some(false)
					|| (self.read_state.known()
						&& self.gateway_connected
						&& self.can_view(channel.id)
						&& channel.last_message.is_none()));
			channel.guild.is_some()
				&& !transitions_unread
				// Threads reorder on new activity; our own messages acknowledge their
				// conversation. Ordinary text-channel traffic after unread changes neither.
				&& !matches!(channel.kind, 10..=12)
				&& self
					.user
					.as_ref()
					.is_none_or(|owner| message.author.id != owner.id)
				// An ordinary guild message has no badge work to repeat here.
				&& ((message.mentions.is_empty()
					&& !message.mention_everyone
					&& message.mention_roles.is_empty())
					|| !self.counts_toward_mention_badge(message))
		}));
		let selected = self.selected;
		let off_timeline = match event {
			Event::Typing(_)
			| Event::DirectPresence(_)
			| Event::MemberPresence { .. }
			| Event::Voice(_) => true,
			Event::ReadState(read_state) => match read_state {
				crate::read_state::Event::Snapshot { .. }
				| crate::read_state::Event::AllAck { .. } => false,
				crate::read_state::Event::Ack { channel, .. }
				| crate::read_state::Event::Result { channel, .. } => selected != Some(*channel),
				crate::read_state::Event::Latest(entries) => {
					selected.is_none_or(|ch| !entries.iter().any(|(id, _)| *id == ch))
				}
				crate::read_state::Event::GuildAck { guild, .. } => selected
					.and_then(|ch| self.channel(ch))
					.is_none_or(|ch| ch.guild != Some(*guild)),
			},
			Event::Message(message) => {
				selected != Some(message.channel)
					&& !self.matches_thread_starter(message.channel, message.id)
			}
			Event::Patch(patch) => {
				selected != Some(patch.channel)
					&& !self.matches_thread_starter(patch.channel, patch.id)
			}
			Event::Delete { channel, id } => {
				selected != Some(*channel) && !self.matches_thread_starter(*channel, *id)
			}
			Event::DeleteBulk { channel, ids } => {
				selected != Some(*channel)
					&& !selected.is_some_and(|thread| {
						ids.contains(&thread) && self.matches_thread_starter(*channel, thread)
					})
			}
			Event::ReplyPreview(preview) => selected != Some(preview.channel),
			Event::Reactions(
				crate::reactions::Event::Delta { channel, .. }
				| crate::reactions::Event::Cleared { channel, .. }
				| crate::reactions::Event::Changed { channel, .. }
				| crate::reactions::Event::Read { channel, .. }
				| crate::reactions::Event::Written { channel, .. }
				| crate::reactions::Event::Users { channel, .. },
			) => selected != Some(*channel),
			_ => false,
		};
		let revisions = &mut self.navigation_index.view_revisions;
		// These events cannot replace guild catalogs or channel/role labels. Message
		// arrival still changes unread badges and DM sorting; member lists affect text
		// geometry, so the timeline keeps its ordinary revision/fingerprint checks.
		if matches!(
			event,
			Event::Message(_)
				| Event::Patch(_)
				| Event::Delete { .. }
				| Event::DeleteBulk { .. }
				| Event::ReadState(_)
				| Event::Reactions(_)
				| Event::Members(_)
				| Event::Voice(_)
				| Event::ReplyPreview(_)
		) {
			revisions.catalog_skipped = revisions.catalog_skipped.wrapping_add(1);
			revisions.labels_skipped = revisions.labels_skipped.wrapping_add(1);
		}
		let metadata_unchanged = matches!(
			event,
			Event::Patch(_) | Event::Reactions(_) | Event::Members(_) | Event::ReplyPreview(_)
		);
		if metadata_unchanged || guild_message {
			revisions.channels_skipped = revisions.channels_skipped.wrapping_add(1);
		}
		if metadata_unchanged {
			revisions.rail_skipped = revisions.rail_skipped.wrapping_add(1);
		}
		if off_timeline {
			revisions.timeline_skipped = revisions.timeline_skipped.wrapping_add(1);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::Envelope;
	use model::{Channel, Id};

	fn keys(state: &State) -> [u64; 4] {
		[
			state.catalog_revision(),
			state.channel_list_revision(),
			state.channel_labels_revision(),
			state.rail_revision(),
		]
	}

	#[test]
	fn preview_reads_update_content_without_rebuilding_navigation() {
		let mut state = State {
			auth: crate::auth::AuthState::Authenticated,
			gateway_connected: true,
			freshness: model::Freshness::Fresh,
			selected: Some(Id(1)),
			channels: vec![Channel {
				nsfw: false,
				last_pin_timestamp: None,
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				id: Id(1),
				guild: None,
				parent_id: None,
				position: 0,
				name: "Synthetic".into(),
				kind: 1,
				recipients: vec![],
				last_message: Some(Id(2)),
				icon: None,
				member_list_id: None,
				tags: None,
				message_count: None,
			}],
			..State::default()
		};
		let mut reply = crate::tests::message(2);
		reply.reply_to = Some(Id(1));
		state.timeline.insert(reply, false, false).unwrap();
		let commands = state.sync_visible_reply_previews(&[Id(1)]);
		let request = commands
			.iter()
			.find_map(|command| match command {
				crate::Command::ReplyPreview { request, .. } => Some(*request),
				_ => None,
			})
			.unwrap();
		let before = keys(&state);
		let revision = state.revision;
		state.apply(Envelope {
			generation: state.generation,
			event: Event::ReplyPreview(crate::reply_previews::ResultEvent {
				channel: Id(1),
				message: Id(1),
				request,
				result: Err(crate::auth::Failure::Network),
			}),
		});
		assert!(state.revision > revision);
		assert_eq!(keys(&state), before);
		assert_eq!(
			state.reply_preview_status(Id(1)),
			crate::reply_previews::Status::Failed
		);
	}

	#[test]
	fn message_churn_preserves_catalogs_and_guild_rows_but_updates_dm_order_and_badges() {
		let mut state = State {
			channels: vec![Channel {
				nsfw: false,
				last_pin_timestamp: None,
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				id: Id(1),
				guild: Some(Id(10)),
				parent_id: None,
				position: 0,
				name: "Synthetic".into(),
				kind: 0,
				recipients: vec![],
				last_message: None,
				icon: None,
				member_list_id: None,
				tags: None,
				message_count: None,
			}],
			..State::default()
		};
		for id in 1..=10 {
			state.apply(Envelope {
				generation: state.generation,
				event: Event::Message(crate::tests::message(id)),
			});
			assert_eq!(keys(&state), [0, 0, 0, id]);
		}
		state.channels[0].guild = None;
		state.channels[0].kind = 1;
		state.invalidate_navigation();
		let before = keys(&state);
		state.apply(Envelope {
			generation: state.generation,
			event: Event::Message(crate::tests::message(11)),
		});
		assert_eq!(
			keys(&state),
			[before[0], before[1] + 1, before[2], before[3] + 1]
		);
		assert_eq!(state.channel(Id(1)).unwrap().last_message, Some(Id(11)));
	}

	#[test]
	fn incoming_guild_mentions_invalidate_sidebar_membership() {
		let mut message = crate::tests::message(20);
		let mut owner = message.author.clone();
		owner.id = Id(99);
		message.mentions = vec![owner.clone()];
		let mut state = State {
			user: Some(owner),
			channels: vec![Channel {
				nsfw: false,
				last_pin_timestamp: None,
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				id: message.channel,
				guild: Some(Id(10)),
				parent_id: None,
				position: 0,
				name: "Synthetic".into(),
				kind: 0,
				recipients: vec![],
				last_message: None,
				icon: None,
				member_list_id: None,
				tags: None,
				message_count: None,
			}],
			..State::default()
		};
		let before = keys(&state);
		state.apply(Envelope {
			generation: state.generation,
			event: Event::Message(message),
		});
		assert_eq!(
			keys(&state),
			[before[0], before[1] + 1, before[2], before[3] + 1]
		);
	}

	#[test]
	fn local_changes_explicit_invalidation_and_unclassified_events_refresh_all_keys() {
		let mut state = State::default();
		state.apply(Envelope {
			generation: state.generation,
			event: Event::Message(crate::tests::message(1)),
		});
		let mut before = keys(&state);
		state.revision += 1;
		assert_eq!(keys(&state), before.map(|key| key + 1));
		before = keys(&state);
		state.invalidate_navigation();
		assert_eq!(keys(&state), before.map(|key| key + 1));
		before = keys(&state);
		state.apply(Envelope {
			generation: state.generation,
			event: Event::Disconnected,
		});
		assert!(
			keys(&state)
				.into_iter()
				.zip(before)
				.all(|(after, before)| after > before)
		);
		before = keys(&state);
		state.apply(Envelope {
			generation: state.generation + 1,
			event: Event::Message(crate::tests::message(2)),
		});
		assert_eq!(keys(&state), before);
		state.logout();
		assert_eq!(keys(&state), [0; 4]);
	}

	#[test]
	fn timeline_revision_ignores_unrelated_events() {
		let mut state = State {
			auth: crate::auth::AuthState::Authenticated,
			gateway_connected: true,
			freshness: model::Freshness::Fresh,
			selected: Some(Id(1)),
			channels: vec![
				Channel {
					nsfw: false,
					last_pin_timestamp: None,
					topic: None,
					rate_limit_per_user: 0,
					user_limit: 0,
					id: Id(1),
					guild: Some(Id(10)),
					parent_id: None,
					position: 0,
					name: "selected".into(),
					kind: 0,
					recipients: vec![],
					last_message: None,
					icon: None,
					member_list_id: None,
					tags: None,
					message_count: None,
				},
				Channel {
					nsfw: false,
					last_pin_timestamp: None,
					topic: None,
					rate_limit_per_user: 0,
					user_limit: 0,
					id: Id(2),
					guild: Some(Id(10)),
					parent_id: None,
					position: 1,
					name: "other".into(),
					kind: 0,
					recipients: vec![],
					last_message: None,
					icon: None,
					member_list_id: None,
					tags: None,
					message_count: None,
				},
			],
			..State::default()
		};
		let before = state.timeline_revision();
		let mut off_channel = crate::tests::message(10);
		off_channel.channel = Id(2);
		state.apply(Envelope {
			generation: state.generation,
			event: Event::Message(off_channel),
		});
		assert_eq!(state.timeline_revision(), before);
		let mut on_channel = crate::tests::message(11);
		on_channel.channel = Id(1);
		state.apply(Envelope {
			generation: state.generation,
			event: Event::Message(on_channel),
		});
		assert_eq!(state.timeline_revision(), before + 1);
	}
}
