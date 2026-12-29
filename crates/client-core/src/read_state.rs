use crate::{
	State,
	auth::{AuthState, Failure},
};
use model::{Channel, Freshness, Id, Patch};
use std::collections::BTreeMap;

pub enum Event {
	Snapshot {
		entries: Option<Vec<(Id, Option<Id>, u32)>>,
		version: Option<u64>,
		partial: bool,
	},
	Ack {
		channel: Id,
		message: Option<Id>,
		manual: bool,
		mention_count: Option<u32>,
		version: Option<u64>,
	},
	Latest(Vec<(Id, Patch<Id>)>),
	Result {
		channel: Id,
		message: Id,
		request: u64,
		result: Result<(), Failure>,
	},
	GuildAck {
		guild: Id,
		request: u64,
		result: Result<(), Failure>,
	},
	/// `acked` leading channels were confirmed before any failure.
	AllAck {
		request: u64,
		acked: usize,
		result: Result<(), Failure>,
	},
}
impl Event {
	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ match self {
				Self::Snapshot { entries, .. } => entries.as_ref().map_or(0, |entries| {
					entries.capacity() * size_of::<(Id, Option<Id>, u32)>()
				}),
				Self::Latest(entries) => entries.capacity() * size_of::<(Id, Patch<Id>)>(),
				_ => 0,
			}
	}
}
enum Pending {
	Channel {
		channel: Id,
		message: Id,
		request: u64,
		epoch: u64,
		manual: bool,
		mention_count: Option<u32>,
	},
	Guild {
		guild: Id,
		request: u64,
		channels: Vec<(Id, u64, Id)>,
	},
	All {
		request: u64,
		/// In request order; a forgotten channel leaves `None` so `acked` still lines up.
		channels: Vec<Option<(Id, u64, Id)>>,
		scope: Scope,
		/// More unread channels remained past `MAX_BULK_ACK`.
		more: bool,
	},
}

/// Channels a bulk acknowledgement covers.
#[derive(Clone)]
enum Scope {
	/// Every server channel and direct message.
	All,
	/// Accessible children and threads within one category.
	Category(Id),
	/// Channels of these servers, sorted and bounded by the folder guild limit.
	Guilds(Box<[Id]>),
	/// The bounded set explicitly shown when the user marked their Inbox page read.
	Inbox(Box<[Id]>),
}

pub const INBOX_PAGE_LIMIT: usize = 100;
impl Scope {
	fn guilds(guilds: &[Id]) -> Self {
		let mut guilds = guilds
			.iter()
			.copied()
			.take(model::guild_folders::MAX_GUILDS)
			.collect::<Vec<_>>();
		guilds.sort_unstable();
		guilds.dedup();
		Self::Guilds(guilds.into())
	}
	fn includes(&self, state: &State, channel: &Channel) -> bool {
		match self {
			Self::All => true,
			Self::Category(category) => state.channel(*category).is_some_and(|parent| {
				parent.kind == 4
					&& parent.guild.is_some()
					&& channel.guild == parent.guild
					&& state
						.notification_path(channel.id)
						.is_some_and(|path| path.contains(&Some(*category)))
			}),
			Self::Guilds(guilds) => channel
				.guild
				.is_some_and(|guild| guilds.binary_search(&guild).is_ok()),
			Self::Inbox(channels) => {
				channels.binary_search(&channel.id).is_ok()
					&& state.can_read_history(channel.id)
					&& !state.message_request(channel.id)
					&& !state.spam_direct(channel.id)
			}
		}
	}
}

const PENDING_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Default)]
pub struct ReadState {
	pub(crate) activity: crate::notifications::Activity,
	entries: BTreeMap<Id, (Option<Id>, u64)>,
	known: bool,
	version: Option<u64>,
	revision: u64,
	pending: Option<Pending>,
	pending_since: Option<std::time::Instant>,
	/// A capped or reconnect-interrupted bulk acknowledgement asks for its next batch.
	continue_all: Option<Scope>,
	pub(crate) status: Option<(Id, &'static str)>,
}
impl ReadState {
	/// True once a complete service snapshot arrived, so a channel without a row was never read.
	pub(crate) fn known(&self) -> bool {
		self.known
	}
	fn pending_active(&self) -> bool {
		self.pending.is_some()
			&& self
				.pending_since
				.is_none_or(|at| at.elapsed() < PENDING_TIMEOUT)
	}
	fn expire_pending(&mut self) {
		if self.pending.is_some()
			&& self
				.pending_since
				.is_some_and(|at| at.elapsed() >= PENDING_TIMEOUT)
		{
			self.cancel();
		}
	}
	pub fn status(&self, channel: Id) -> Option<&'static str> {
		self.status
			.filter(|(id, _)| *id == channel)
			.map(|(_, text)| text)
	}
	pub fn reset(&mut self) {
		*self = Self {
			revision: self.revision.wrapping_add(1),
			..Self::default()
		};
	}
	/// Drops pending work. Whole-account/folder batches keep their established resume behavior;
	/// the Inbox action is a single explicit batch and does not retry after interruption.
	pub fn cancel(&mut self) {
		self.activity.clear_notifications();
		self.status = None;
		self.pending_since = None;
		if let Some(Pending::All {
			scope, channels, ..
		}) = self.pending.take()
		{
			if matches!(scope, Scope::Inbox(_)) {
				self.status = channels.into_iter().flatten().next().map(|(channel, ..)| {
					(
						channel,
						"Inbox mark as read was interrupted; check unread state before trying again",
					)
				});
			} else {
				self.continue_all = Some(scope);
			}
		}
	}
	pub fn forget(&mut self, channel: Id) {
		self.entries.remove(&channel);
		self.activity.forget(channel);
		if self.status(channel).is_some() {
			self.status = None;
		}
		let cancel = match self.pending.as_mut() {
			Some(Pending::Channel {
				channel: pending, ..
			}) => *pending == channel,
			Some(Pending::Guild { channels, .. }) => {
				channels.retain(|(id, ..)| *id != channel);
				channels.is_empty()
			}
			Some(Pending::All { channels, .. }) => {
				for slot in channels.iter_mut() {
					if slot.is_some_and(|(id, ..)| id == channel) {
						*slot = None;
					}
				}
				channels.iter().all(Option::is_none)
			}
			None => false,
		};
		if cancel {
			self.cancel();
		}
	}
}
impl State {
	/// Unread navigation uses loaded metadata only and never opens a call or acknowledges history.
	pub fn next_unread_channel(&self, previous: bool) -> Option<Id> {
		if !self.gateway_connected {
			return None;
		}
		let mut channels: Vec<_> = self
			.channels
			.iter()
			.filter(|channel| {
				self.can_read_history(channel.id)
					&& channel.kind != 4
					&& !self.message_request_pending(channel.id)
					&& !self.spam_direct(channel.id)
			})
			.collect();
		let guilds: std::collections::BTreeMap<_, _> = self
			.guild_folders
			.as_ref()
			.map(|settings| {
				settings
					.folders
					.iter()
					.flat_map(|folder| &folder.guild_ids)
					.enumerate()
					.map(|(rank, id)| (*id, rank))
					.collect()
			})
			.unwrap_or_else(|| {
				self.guilds
					.iter()
					.enumerate()
					.map(|(rank, guild)| (guild.id, rank))
					.collect()
			});
		channels.sort_by_cached_key(|channel| {
			if channel.guild.is_none() {
				(
					0,
					0,
					i32::MIN,
					std::cmp::Reverse(self.channel_activity(channel)),
					0,
					channel.id,
				)
			} else {
				let category = self
					.notification_path(channel.id)
					.into_iter()
					.flatten()
					.flatten()
					.filter_map(|id| self.channel(id))
					.find(|parent| parent.kind == 4);
				(
					1,
					channel
						.guild
						.and_then(|id| guilds.get(&id).copied())
						.unwrap_or(usize::MAX),
					category.map_or(i32::MIN, |category| category.position),
					std::cmp::Reverse(Id(0)),
					channel.position,
					channel.id,
				)
			}
		});
		let current = self
			.selected
			.and_then(|selected| channels.iter().position(|channel| channel.id == selected));
		let len = channels.len();
		for offset in 1..=len {
			let index = match current {
				Some(current) if previous => (current + len - offset) % len,
				Some(current) => (current + offset) % len,
				None if previous => len - offset,
				None => offset - 1,
			};
			let channel = channels[index];
			if Some(channel.id) == self.selected {
				continue;
			}
			let ping = self.unread_count(channel.id) > 0;
			let muted = if channel.guild.is_some() {
				self.muted_for_guild_rail(channel)
			} else {
				self.dm_muted(channel.id) == Some(true)
			};
			if ping || (self.channel_unread(channel) == Some(true) && !muted) {
				return Some(channel.id);
			}
		}
		None
	}
	/// Steps through readable non-voice channels with unread mentions (`mention_count > 0`)
	/// in sidebar/folder order.
	pub fn next_unread_mention_channel(&self, previous: bool) -> Option<Id> {
		if !self.gateway_connected && !self.demo {
			return None;
		}
		let mut channels: Vec<_> = self
			.channels
			.iter()
			.filter(|channel| {
				self.can_read_history(channel.id)
					&& channel.kind != 4
					&& !self.message_request_pending(channel.id)
					&& !self.spam_direct(channel.id)
			})
			.collect();
		let guilds: std::collections::BTreeMap<_, _> = self
			.guild_folders
			.as_ref()
			.map(|settings| {
				settings
					.folders
					.iter()
					.flat_map(|folder| &folder.guild_ids)
					.enumerate()
					.map(|(rank, id)| (*id, rank))
					.collect()
			})
			.unwrap_or_else(|| {
				self.guilds
					.iter()
					.enumerate()
					.map(|(rank, guild)| (guild.id, rank))
					.collect()
			});
		channels.sort_by_cached_key(|channel| {
			if channel.guild.is_none() {
				(
					0,
					0,
					i32::MIN,
					std::cmp::Reverse(self.channel_activity(channel)),
					0,
					channel.id,
				)
			} else {
				let category = self
					.notification_path(channel.id)
					.into_iter()
					.flatten()
					.flatten()
					.filter_map(|id| self.channel(id))
					.find(|parent| parent.kind == 4);
				(
					1,
					channel
						.guild
						.and_then(|id| guilds.get(&id).copied())
						.unwrap_or(usize::MAX),
					category.map_or(i32::MIN, |category| category.position),
					std::cmp::Reverse(Id(0)),
					channel.position,
					channel.id,
				)
			}
		});
		let current = self
			.selected
			.and_then(|selected| channels.iter().position(|channel| channel.id == selected));
		let len = channels.len();
		for offset in 1..=len {
			let index = match current {
				Some(current) if previous => (current + len - offset) % len,
				Some(current) => (current + offset) % len,
				None if previous => len - offset,
				None => offset - 1,
			};
			let channel = channels[index];
			if Some(channel.id) == self.selected {
				continue;
			}
			if self.unread_count(channel.id) > 0 {
				return Some(channel.id);
			}
		}
		None
	}
	/// Steps through readable non-voice channels in the current server (or Home DM list) without opening calls.
	pub fn next_channel_in_scope(&self, guild: Option<Id>, previous: bool) -> Option<Id> {
		let mut channels: Vec<_> = self
			.channels
			.iter()
			.filter(|channel| {
				channel.guild == guild
					&& channel.kind != 4
					&& (channel.supports_text() || matches!(channel.kind, 15 | 16))
					&& self.can_read_history(channel.id)
					&& !self.message_request_pending(channel.id)
					&& !self.spam_direct(channel.id)
			})
			.collect();
		if channels.is_empty() {
			return None;
		}
		channels.sort_by_cached_key(|channel| {
			if guild.is_none() {
				(
					i32::MIN,
					std::cmp::Reverse(self.channel_activity(channel)),
					0,
					channel.id,
				)
			} else {
				let category = self
					.notification_path(channel.id)
					.into_iter()
					.flatten()
					.flatten()
					.filter_map(|id| self.channel(id))
					.find(|parent| parent.kind == 4);
				(
					category.map_or(i32::MIN, |category| category.position),
					std::cmp::Reverse(Id(0)),
					channel.position,
					channel.id,
				)
			}
		});
		let len = channels.len();
		let current = self
			.selected
			.and_then(|selected| channels.iter().position(|channel| channel.id == selected));
		let next = match current {
			Some(_) if len == 1 => return None,
			Some(index) if previous => (index + len - 1) % len,
			Some(index) => (index + 1) % len,
			None if previous => len - 1,
			None => 0,
		};
		Some(channels[next].id)
	}
	/// Steps across Home (`None`) and joined servers in folder order.
	pub fn next_guild_in_rail(&self, current: Option<Id>, previous: bool) -> Option<Option<Id>> {
		let mut rail: Vec<Option<Id>> = vec![None];
		let mut seen = std::collections::BTreeSet::new();
		if let Some(settings) = &self.guild_folders {
			for folder in &settings.folders {
				for &id in &folder.guild_ids {
					if self.guild(id).is_some() && seen.insert(id) {
						rail.push(Some(id));
					}
				}
			}
		}
		for guild in &self.guilds {
			if seen.insert(guild.id) {
				rail.push(Some(guild.id));
			}
		}
		if rail.len() <= 1 {
			return None;
		}
		let pos = rail.iter().position(|entry| *entry == current).unwrap_or(0);
		let next = if previous {
			(pos + rail.len() - 1) % rail.len()
		} else {
			(pos + 1) % rail.len()
		};
		Some(rail[next])
	}
	pub fn read_marker(&self, channel: Id) -> Option<Option<Id>> {
		if !self.gateway_connected
			|| !self.can_view(channel)
			|| !self
				.channel(channel)
				.is_some_and(|c| c.supports_text() || matches!(c.kind, 15 | 16))
		{
			return None;
		}
		(self.read_state.known || self.read_state.entries.contains_key(&channel)).then(|| {
			self.read_state
				.entries
				.get(&channel)
				.and_then(|(id, _)| *id)
		})
	}
	pub fn unread(&self, channel: Id) -> Option<bool> {
		self.channel_unread(self.channel(channel)?)
	}
	/// Shared unread visibility for sidebar rows and notification badges.
	pub fn channel_unread(&self, channel: &model::Channel) -> Option<bool> {
		if !self.gateway_connected
			|| !self.can_view(channel.id)
			|| !(channel.supports_text() || matches!(channel.kind, 15 | 16))
		{
			return None;
		}
		if self
			.personal_channel_flags(channel.id)
			.is_some_and(|flags| {
				flags & model::channel_visibility::UNREADS_ONLY_MENTIONS != 0
					|| matches!(channel.kind, 15 | 16)
						&& flags & model::channel_visibility::NEW_FORUM_THREADS_OFF != 0
			}) {
			return Some(self.mention_count(channel.id) > 0);
		}
		let read = match self.read_state.entries.get(&channel.id) {
			Some((id, _)) => *id,
			None if self.read_state.known => None,
			None => return None,
		};
		let latest = channel.last_message?;
		let unread = read.is_none_or(|read| latest > read);
		if unread
			&& let Some(marker) = read
			&& self.selected == Some(channel.id)
			&& self.freshness == Freshness::Fresh
			&& !self.history_targeted
			&& self.history_before.is_none()
			&& self.history_after.is_none()
			&& !self.history_pending
			&& self
				.timeline
				.iter()
				.next_back()
				.is_some_and(|message| message.id <= marker)
		{
			return Some(false);
		}
		Some(unread)
	}
	pub fn missed(&self, channel: Id) -> Option<bool> {
		match self.unread(channel) {
			Some(unread) => Some(unread),
			None if self.unread_count(channel) > 0 => Some(true),
			None => None,
		}
	}
	fn history_window_ready(&self) -> bool {
		if self.freshness == Freshness::Fresh {
			!self.history_pending
		} else {
			self.freshness == Freshness::Loading
				&& self.history_pending
				&& !self.history_targeted
				&& self.history_before.is_none()
				&& self.history_after.is_none()
		}
	}
	pub fn show_missed_banner(&self) -> bool {
		self.auth == AuthState::Authenticated
			&& self.gateway_connected
			&& self.history_window_ready()
			&& self.selected.is_some_and(|channel| {
				self.can_read_history(channel) && self.missed(channel) == Some(true)
			})
	}
	pub fn can_jump_unread(&self) -> bool {
		self.show_missed_banner()
			&& self
				.selected
				.is_some_and(|channel| self.read_marker(channel).is_some())
	}
	/// Explicit unread navigation may replace a pending targeted page in this channel.
	/// It never acknowledges messages and preserves the existing safe offline fallback.
	pub fn open_channel_unread(
		&mut self,
		guild: Option<Id>,
		channel: Id,
	) -> Result<Option<crate::Command>, &'static str> {
		let command = self.open_chat_link(guild, channel, None)?;
		if self.auth != AuthState::Authenticated
			|| !self.gateway_connected
			|| !self.can_read_history(channel)
			|| self.missed(channel) != Some(true)
		{
			return Ok(command);
		}
		let Some(marker) = self.read_marker(channel) else {
			return Ok(command);
		};
		if self.can_jump_unread() {
			return Ok(self.open_unread().or(command));
		}
		Ok(Some(self.open_after_window(marker.unwrap_or(Id(0)))))
	}

	/// Scroll to a loaded unread boundary, or request its first bounded page.
	/// Zero is only a pagination cursor for a known empty marker.
	pub fn open_unread(&mut self) -> Option<crate::Command> {
		if !self.can_jump_unread() {
			return None;
		}
		let after = self.read_marker(self.selected?)?.unwrap_or(Id(0));
		if self.freshness == Freshness::Fresh
			&& !self.history_pending
			&& (self.older_exhausted
				|| self
					.timeline
					.row_ids()
					.next()
					.is_some_and(|first| first <= after))
			&& let Some(target) = self
				.timeline
				.iter()
				.find(|message| message.id > after)
				.map(|message| message.id)
		{
			self.search_target = Some(target);
			self.revision += 1;
			return None;
		}
		Some(self.open_after_window(after))
	}
	/// The message the service counts as the selected channel's latest while the loaded page
	/// is the live edge: the newest page, without targeted browsing or a page in flight.
	/// Older pagination must still retain the exact latest message. On the newest page, metadata
	/// above the timeline's newest row has outlived a deleted message. Acknowledging that ID,
	/// as the official client does, is what clears the phantom unread.
	pub fn live_edge_latest(&self) -> Option<Id> {
		let channel = self.selected?;
		if self.history_targeted
			|| self.history_after.is_some()
			|| self.history_pending
			|| self.freshness != Freshness::Fresh
			|| !self.gateway_connected
			|| !self.can_read_history(channel)
			|| self.timeline.has_provisional()
		{
			return None;
		}
		let latest = self.channel(channel)?.last_message?;
		let newest_live_verified = || {
			self.timeline
				.verified_row_ids()
				.rev()
				.find_map(|id| self.timeline.get(id).map(|m| m.id))
		};
		if self.history_before.is_some() {
			return newest_live_verified()
				.is_some_and(|newest| newest == latest)
				.then_some(latest);
		}
		newest_live_verified()
			.is_none_or(|newest| newest <= latest)
			.then_some(latest)
	}
	pub fn can_load_newer(&self) -> bool {
		self.auth == AuthState::Authenticated
			&& self.gateway_connected
			&& self.freshness == Freshness::Fresh
			&& !self.history_pending
			// Nothing newer exists beyond the live edge; stale latest metadata is not a page.
			&& self.live_edge_latest().is_none()
			&& self
				.selected
				.is_some_and(|channel| self.can_read_history(channel))
			&& self.forward_cursor().is_some_and(|last| {
				self.selected
					.and_then(|id| self.channel(id))
					.is_some_and(|channel| {
						channel.last_message.map_or(
							self.newer_may_have_more
								|| (self.history_targeted && self.history_after.is_none()),
							|latest| {
								latest > last
									&& (self.newer_may_have_more
										|| self.newer_cursor.is_some()
										|| self.history_after.is_none())
							},
						)
					})
			})
	}
	pub fn newer_history(&mut self) -> Option<crate::Command> {
		if !self.can_load_newer() {
			return None;
		}
		Some(self.history_range(None, Some(self.forward_cursor()?)))
	}
	fn forward_cursor(&self) -> Option<Id> {
		self.timeline
			.verified_row_ids()
			.rev()
			.find_map(|id| self.timeline.get(id).map(|m| m.id))
			.max(self.newer_cursor)
	}
	fn open_after_window(&mut self, after: Id) -> crate::Command {
		self.timeline.clear_window_preserving_deletions();
		self.history_targeted = true;
		self.revision += 1;
		let command = self.history_range(None, Some(after));
		self.enforce_resident_budget();
		command
	}
	pub fn can_mark_read(&self, message: Id) -> bool {
		self.auth == AuthState::Authenticated
			&& self.gateway_connected
			&& self.freshness == Freshness::Fresh
			&& !self.read_state.pending_active()
			&& (self
				.timeline
				.get(message)
				.is_some_and(|m| Some(m.channel) == self.selected)
				|| self.live_edge_latest() == Some(message))
			&& self.selected.is_some_and(|channel| {
				self.can_view(channel)
					&& !self.spam_direct(channel)
					&& self
						.read_marker(channel)
						.flatten()
						.is_none_or(|read| message > read)
			})
	}
	pub fn prepare_mark_read(&mut self, message: Id) -> Option<crate::Command> {
		if !self.can_mark_read(message) {
			return None;
		}
		let channel = self.selected?;
		Some(self.mark_read_command(channel, message, false, None))
	}
	/// Explicit sidebar acknowledgement uses known channel metadata without navigating.
	pub fn can_mark_channel_read(&self, channel: Id) -> bool {
		if self.channel(channel).is_some_and(|source| source.kind == 4) {
			return self.can_bulk_ack(&Scope::Category(channel));
		}
		self.auth == AuthState::Authenticated
			&& self.gateway_connected
			&& !self.read_state.pending_active()
			&& !self.spam_direct(channel)
			&& self
				.channel(channel)
				.is_some_and(|source| source.last_message.is_some())
			&& self.unread(channel) == Some(true)
	}
	pub fn prepare_mark_channel_read(&mut self, channel: Id) -> Option<crate::Command> {
		if self.channel(channel).is_some_and(|source| source.kind == 4) {
			return self.prepare_bulk_ack(Scope::Category(channel));
		}
		self.read_state.expire_pending();
		if !self.can_mark_channel_read(channel) {
			return None;
		}
		let message = self.channel(channel)?.last_message?;
		Some(self.mark_read_command(channel, message, false, None))
	}
	/// Leaving a channel acknowledges the latest message the reader had on screen there,
	/// even when a short conversation never let them scroll toward the bottom.
	pub fn prepare_mark_left_channel_read(
		&mut self,
		channel: Id,
		message: Id,
	) -> Option<crate::Command> {
		self.read_state.expire_pending();
		if self.auth != AuthState::Authenticated
			|| !self.gateway_connected
			|| self.read_state.pending_active()
			|| self.spam_direct(channel)
			|| self
				.channel(channel)?
				.last_message
				.is_none_or(|latest| message > latest)
			|| self
				.read_marker(channel)?
				.is_some_and(|read| message <= read)
		{
			return None;
		}
		Some(self.mark_read_command(channel, message, false, None))
	}
	pub fn can_mark_unread(&self, message: Id) -> bool {
		self.auth == AuthState::Authenticated
			&& self.gateway_connected
			&& self.freshness == Freshness::Fresh
			&& !self.read_state.pending_active()
			&& message.0 > 0
			&& self
				.timeline
				.get(message)
				.is_some_and(|m| Some(m.channel) == self.selected)
			&& self.selected.is_some_and(|channel| {
				self.can_view(channel)
					&& !self.spam_direct(channel)
					&& self
						.read_marker(channel)
						.flatten()
						.is_some_and(|read| message <= read)
			})
	}
	pub fn prepare_mark_unread(&mut self, message: Id) -> Option<crate::Command> {
		self.read_state.expire_pending();
		if !self.can_mark_unread(message) {
			return None;
		}
		let channel = self.selected?;
		let cursor = Id(message.0 - 1);
		let mention_count = self
			.private_loaded_unread_count(channel, cursor)
			.or_else(|| self.loaded_guild_mentions(channel, cursor));
		Some(self.mark_read_command(channel, cursor, true, mention_count))
	}
	fn private_loaded_unread_count(&self, channel: Id, after: Id) -> Option<u32> {
		self.channel(channel)
			.filter(|known| known.guild.is_none())
			.map(|_| self.loaded_private_unreads(channel, Some(after)))
	}
	fn loaded_private_unreads(&self, channel: Id, after: Option<Id>) -> u32 {
		const RECIPIENT_REMOVE: u8 = 2;
		let count = self
			.timeline
			.iter()
			.filter(|message| {
				message.channel == channel
					&& after.is_none_or(|cursor| message.id > cursor)
					&& message.kind != RECIPIENT_REMOVE
			})
			.count();
		u32::try_from(count).unwrap_or(u32::MAX)
	}
	fn loaded_guild_mentions(&self, channel: Id, after: Id) -> Option<u32> {
		if self
			.channel(channel)
			.is_none_or(|known| known.guild.is_none())
		{
			return None;
		}
		let Some(previous) = self.read_marker(channel).flatten() else {
			return Some(self.mention_count(channel));
		};
		if after >= previous {
			return Some(self.mention_count(channel));
		}
		let added = self
			.timeline
			.iter()
			.filter(|message| {
				message.channel == channel
					&& message.id > after
					&& message.id <= previous
					&& self.counts_toward_mention_badge(message)
			})
			.count();
		Some(
			self.mention_count(channel)
				.saturating_add(u32::try_from(added).unwrap_or(u32::MAX)),
		)
	}
	fn manual_private_count(
		&self,
		channel: Id,
		after: Option<Id>,
		echoed: Option<u32>,
	) -> Option<u32> {
		if echoed.is_some() {
			return echoed;
		}
		if let Some(Pending::Channel {
			channel: pending,
			message,
			manual: true,
			mention_count,
			..
		}) = &self.read_state.pending
			&& *pending == channel
			&& after == Some(*message)
		{
			return *mention_count;
		}
		if self
			.channel(channel)
			.is_some_and(|known| known.guild.is_some())
		{
			return after.and_then(|cursor| self.loaded_guild_mentions(channel, cursor));
		}
		let loaded = self.loaded_private_unreads(channel, after);
		if loaded > 0 {
			Some(loaded)
		} else {
			Some(self.unread_count(channel))
		}
	}
	pub fn can_mark_guild_read(&self, guild: Id) -> bool {
		self.auth == AuthState::Authenticated
			&& self.gateway_connected
			&& !self.read_state.pending_active()
			&& self.guilds.iter().any(|g| g.id == guild)
			&& self.channels.iter().any(|channel| {
				channel.guild == Some(guild)
					&& channel.last_message.is_some()
					&& self.unread(channel.id) == Some(true)
			})
	}
	pub fn prepare_mark_guild_read(&mut self, guild: Id) -> Option<crate::Command> {
		self.read_state.expire_pending();
		if !self.can_mark_guild_read(guild) {
			return None;
		}
		let channels = self
			.unread_acks(&Scope::Guilds(Box::new([guild])))
			.take(crate::MAX_NAV)
			.collect::<Vec<_>>();
		if channels.is_empty() {
			return None;
		}
		self.read_state.revision = self.read_state.revision.wrapping_add(1);
		let request = self.read_state.revision;
		self.read_state.pending = Some(Pending::Guild {
			guild,
			request,
			channels,
		});
		self.read_state.pending_since = Some(std::time::Instant::now());
		self.read_state.status = None;
		Some(crate::Command::MarkGuildRead { guild, request })
	}
	/// Unread channels in `scope` the account can see.
	fn unread_acks<'a>(&'a self, scope: &'a Scope) -> impl Iterator<Item = (Id, u64, Id)> + 'a {
		self.channels
			.iter()
			.filter(move |channel| {
				scope.includes(self, channel)
					&& !self.spam_direct(channel.id)
					&& self.unread(channel.id) == Some(true)
			})
			.filter_map(|channel| {
				let message = channel.last_message?;
				let epoch = self
					.read_state
					.entries
					.get(&channel.id)
					.map_or(0, |(_, epoch)| *epoch);
				Some((channel.id, epoch, message))
			})
	}
	fn can_bulk_ack(&self, scope: &Scope) -> bool {
		self.auth == AuthState::Authenticated
			&& self.gateway_connected
			&& !self.read_state.pending_active()
			&& self.unread_acks(scope).next().is_some()
	}
	pub fn can_mark_all_read(&self) -> bool {
		self.can_bulk_ack(&Scope::All)
	}
	/// Any unread channel in these servers, such as a server folder.
	pub fn can_mark_guilds_read(&self, guilds: &[Id]) -> bool {
		self.can_bulk_ack(&Scope::guilds(guilds))
	}
	/// One bulk acknowledgement for every unread channel; capped batches continue on success.
	pub fn prepare_mark_all_read(&mut self) -> Option<crate::Command> {
		self.prepare_bulk_ack(Scope::All)
	}
	/// One bulk acknowledgement for the unread channels of these servers.
	pub fn prepare_mark_guilds_read(&mut self, guilds: &[Id]) -> Option<crate::Command> {
		self.prepare_bulk_ack(Scope::guilds(guilds))
	}
	/// Mark only the conversations submitted by the visible Inbox page, never the rest of the account.
	pub fn prepare_mark_inbox_read(&mut self, shown: &[Id]) -> Option<crate::Command> {
		if shown.is_empty() || shown.len() > INBOX_PAGE_LIMIT {
			return None;
		}
		let mut channels = shown.to_vec();
		channels.sort_unstable();
		channels.dedup();
		self.prepare_bulk_ack(Scope::Inbox(channels.into()))
	}
	fn prepare_bulk_ack(&mut self, scope: Scope) -> Option<crate::Command> {
		self.read_state.expire_pending();
		if !self.can_bulk_ack(&scope) {
			return None;
		}
		let (channels, more) = {
			let mut unread = self.unread_acks(&scope);
			let channels = unread
				.by_ref()
				.take(crate::MAX_BULK_ACK)
				.collect::<Vec<_>>();
			(channels, unread.next().is_some())
		};
		self.read_state.revision = self.read_state.revision.wrapping_add(1);
		let request = self.read_state.revision;
		let acks = channels
			.iter()
			.map(|(channel, _, message)| (*channel, *message))
			.collect();
		self.read_state.pending = Some(Pending::All {
			request,
			channels: channels.into_iter().map(Some).collect(),
			scope,
			more,
		});
		self.read_state.pending_since = Some(std::time::Instant::now());
		self.read_state.continue_all = None;
		self.read_state.status = None;
		Some(crate::Command::MarkAllRead {
			request,
			channels: acks,
		})
	}
	/// Next batch after a capped bulk acknowledgement succeeded or a reconnect interrupted one.
	pub fn continue_mark_all_read(&mut self) -> Option<crate::Command> {
		self.read_state.expire_pending();
		// Kept while another read or a reconnect is in progress.
		if self.read_state.continue_all.is_none()
			|| self.auth != AuthState::Authenticated
			|| !self.gateway_connected
			|| self.read_state.pending_active()
		{
			return None;
		}
		let scope = self.read_state.continue_all.take()?;
		self.prepare_bulk_ack(scope)
	}
	pub fn pending_all_ack(&self, request: u64) -> bool {
		matches!(
			&self.read_state.pending,
			Some(Pending::All { request: pending, .. }) if *pending == request
		)
	}
	pub fn pending_guild_ack(&self, guild: Id, request: u64) -> bool {
		matches!(
			&self.read_state.pending,
			Some(Pending::Guild {
				guild: pending_guild,
				request: pending_request,
				..
			}) if *pending_guild == guild && *pending_request == request
		)
	}
	/// Clear an expired pending read-state request so subsequent marks are never wedged.
	pub fn expire_stale_read_state(&mut self) {
		self.read_state.expire_pending();
	}
	fn mark_read_command(
		&mut self,
		channel: Id,
		message: Id,
		manual: bool,
		mention_count: Option<u32>,
	) -> crate::Command {
		self.read_state.revision = self.read_state.revision.wrapping_add(1);
		let request = self.read_state.revision;
		let epoch = self
			.read_state
			.entries
			.get(&channel)
			.map_or(0, |(_, epoch)| *epoch);
		self.read_state.pending = Some(Pending::Channel {
			channel,
			message,
			request,
			epoch,
			manual,
			mention_count,
		});
		self.read_state.pending_since = Some(std::time::Instant::now());
		self.read_state.status = None;
		crate::Command::MarkRead {
			channel,
			message,
			request,
			manual,
			mention_count,
		}
	}
	pub fn observe_last_message(&mut self, channel: Id, message: Id) {
		if let Some(index) = self.channel_index(channel) {
			let channel = &mut self.channels[index];
			self.read_state.activity.observe_latest(channel.id, message);
			if channel.last_message.is_none_or(|id| message > id) {
				channel.last_message = Some(message);
			}
		}
	}
	pub fn apply_read_state(&mut self, event: Event) -> Result<(), &'static str> {
		let new_channel = match &event {
			Event::Ack { channel, .. } | Event::Result { channel, .. } => Some(*channel),
			_ => None,
		};
		if new_channel.is_some_and(|id| !self.read_state.entries.contains_key(&id))
			&& self.read_state.entries.len() >= crate::MAX_NAV
		{
			self.read_state.cancel();
			return Err("Read-state capacity exceeded");
		}
		match event {
			Event::Snapshot {
				entries,
				version,
				partial,
			} => {
				if entries.as_ref().is_some_and(|items| {
					items.len() > crate::MAX_NAV
						|| items.capacity() * size_of::<(Id, Option<Id>, u32)>() > 16 * 1024 * 1024
				}) {
					self.read_state.reset();
					return Err("Read-state capacity exceeded");
				}
				self.read_state = ReadState {
					revision: self.read_state.revision.wrapping_add(1),
					known: entries.is_some() && !partial,
					version,
					..ReadState::default()
				};
				for channel in &self.channels {
					if let Some(message) = channel.last_message {
						self.read_state.activity.observe_latest(channel.id, message);
					}
				}
				for (channel, message, count) in entries.unwrap_or_default() {
					// Unjoined forum posts load after READY; keep their service cursors.
					if self
						.channel(channel)
						.is_some_and(|c| !c.supports_text() && !matches!(c.kind, 15 | 16))
					{
						continue;
					}
					self.read_state.activity.set_count(channel, count);
					if self
						.read_state
						.entries
						.insert(channel, (message, self.read_state.revision))
						.is_some()
					{
						self.read_state.reset();
						return Err("Duplicate channel read state");
					}
				}
				if self.read_state.known {
					self.startup_warnings.read_state = false;
				}
			}
			Event::Ack {
				channel,
				message,
				manual,
				mention_count,
				version,
			} => {
				if !self
					.channel(channel)
					.is_some_and(|c| c.supports_text() || matches!(c.kind, 15 | 16))
					|| matches!((self.read_state.version,version),(Some(old),Some(new)) if new<old)
				{
					return Ok(());
				}
				// Automatic ACKs may race an HTTP read acknowledgement. Keep that request
				// eligible to advance the cursor, but never cross a manual-unread update.
				let previous_epoch = self
					.read_state
					.entries
					.get(&channel)
					.map_or(0, |(_, epoch)| *epoch);
				self.read_state.version = version.or(self.read_state.version);
				self.read_state.revision = self.read_state.revision.wrapping_add(1);
				let current = self
					.read_state
					.entries
					.get(&channel)
					.and_then(|(id, _)| *id);
				let message = if manual {
					message
				} else {
					message.max(current)
				};
				let mention_count = if manual {
					self.manual_private_count(channel, message, mention_count)
				} else {
					mention_count
				};
				self.read_state
					.activity
					.ack(channel, message, mention_count);
				self.read_state
					.entries
					.insert(channel, (message, self.read_state.revision));
				if !manual {
					let revision = self.read_state.revision;
					let advance = |epoch: &mut u64, target: Id| {
						if *epoch == previous_epoch && message.is_none_or(|id| id < target) {
							*epoch = revision;
						}
					};
					match &mut self.read_state.pending {
						Some(Pending::Channel {
							channel: pending,
							message: target,
							epoch,
							manual: false,
							..
						}) if *pending == channel => advance(epoch, *target),
						Some(Pending::Guild { channels, .. }) => {
							for (pending, epoch, target) in channels {
								if *pending == channel {
									advance(epoch, *target);
								}
							}
						}
						Some(Pending::All { channels, .. }) => {
							for (pending, epoch, target) in channels.iter_mut().flatten() {
								if *pending == channel {
									advance(epoch, *target);
								}
							}
						}
						_ => {}
					}
				}
				if self.read_state.status(channel).is_some() {
					self.read_state.status = None;
				}
			}
			Event::Latest(channels) => {
				if channels.len() > crate::MAX_NAV {
					return Err("Channel update capacity exceeded");
				}
				for (id, latest) in channels {
					if let Some(index) = self.channel_index(id) {
						let channel = &mut self.channels[index];
						if let Some(previous) = channel.last_message {
							self.read_state
								.activity
								.observe_latest(channel.id, previous);
						}
						match latest {
							Patch::Value(id) => {
								self.read_state.activity.observe_latest(channel.id, id);
								if channel.last_message.is_none_or(|current| id > current) {
									channel.last_message = Some(id);
								}
							}
							Patch::Null => channel.last_message = None,
							Patch::Absent => {}
						}
					}
				}
			}
			Event::Result {
				channel,
				message,
				request,
				result,
			} => {
				let Some(Pending::Channel {
					channel: pending_channel,
					message: pending_message,
					request: pending_request,
					epoch,
					manual,
					mention_count,
				}) = self.read_state.pending
				else {
					return Ok(());
				};
				if (channel, message, request)
					!= (pending_channel, pending_message, pending_request)
				{
					return Ok(());
				}
				self.read_state.pending = None;
				self.read_state.pending_since = None;
				if !self.can_view(channel) {
					self.read_state.status = None;
					return Ok(());
				}
				match result {
					Ok(()) => {
						if self.channel(channel).is_some()
							&& self
								.read_state
								.entries
								.get(&channel)
								.map_or(0, |(_, epoch)| *epoch)
								== epoch
						{
							self.read_state.revision = self.read_state.revision.wrapping_add(1);
							let current = self
								.read_state
								.entries
								.get(&channel)
								.and_then(|(id, _)| *id);
							let next = if manual {
								Some(message)
							} else {
								Some(message).max(current)
							};
							if manual {
								self.read_state.activity.ack(channel, next, mention_count);
							} else {
								let latest = self.channel(channel).and_then(|c| c.last_message);
								self.read_state.activity.ack_local(channel, message, latest);
							}
							self.read_state
								.entries
								.insert(channel, (next, self.read_state.revision));
						}
						self.read_state.status = None;
					}
					Err(failure) => {
						if failure.ends_session() {
							self.fail(failure);
						} else if self
							.read_state
							.entries
							.get(&channel)
							.map_or(0, |(_, epoch)| *epoch)
							== epoch
						{
							self.read_state.status = Some((
								channel,
								match failure {
									Failure::Ambiguous => {
										"Read status could not be confirmed · unread markers may be out of date"
									}
									_ => {
										"Read status could not sync · unread markers may be out of date"
									}
								},
							));
						}
					}
				}
			}
			Event::GuildAck {
				guild,
				request,
				result,
			} => {
				let Some(Pending::Guild {
					guild: pending_guild,
					request: pending_request,
					..
				}) = &self.read_state.pending
				else {
					return Ok(());
				};
				if (*pending_guild, *pending_request) != (guild, request) {
					return Ok(());
				}
				let Some(Pending::Guild { channels, .. }) = self.read_state.pending.take() else {
					return Ok(());
				};
				self.read_state.pending_since = None;
				self.finish_bulk_ack(channels, result);
			}
			Event::AllAck {
				request,
				acked,
				result,
			} => {
				if !self.pending_all_ack(request) {
					return Ok(());
				}
				let Some(Pending::All {
					mut channels,
					scope,
					more,
					..
				}) = self.read_state.pending.take()
				else {
					return Ok(());
				};
				self.read_state.pending_since = None;
				let failed = channels.split_off(acked.min(channels.len()));
				self.finish_bulk_ack(channels.into_iter().flatten().collect(), Ok(()));
				match result {
					Ok(()) => self.read_state.continue_all = more.then_some(scope),
					Err(failure) => {
						self.finish_bulk_ack(failed.into_iter().flatten().collect(), Err(failure))
					}
				}
			}
		}
		Ok(())
	}
	/// Confirm only channel epochs still belonging to this successful bulk request.
	fn finish_bulk_ack(&mut self, channels: Vec<(Id, u64, Id)>, result: Result<(), Failure>) {
		match result {
			Ok(()) => {
				self.read_state.revision = self.read_state.revision.wrapping_add(1);
				let revision = self.read_state.revision;
				for (channel, epoch, message) in channels {
					if !self.can_view(channel) {
						continue;
					}
					if !self.read_state.entries.contains_key(&channel)
						&& self.read_state.entries.len() >= crate::MAX_NAV
					{
						continue;
					}
					if self
						.read_state
						.entries
						.get(&channel)
						.map_or(0, |(_, current)| *current)
						!= epoch
					{
						continue;
					}
					let latest = self.channel(channel).and_then(|c| c.last_message);
					self.read_state.activity.ack_local(channel, message, latest);
					self.read_state
						.entries
						.insert(channel, (Some(message), revision));
				}
				self.read_state.status = None;
			}
			Err(failure) => {
				if failure.ends_session() {
					self.fail(failure);
				} else if let Some((channel, ..)) = channels.first() {
					self.read_state.status = Some((
						*channel,
						match failure {
							Failure::Ambiguous => {
								"Read status could not be confirmed · unread markers may be out of date"
							}
							_ => "Read status could not sync · unread markers may be out of date",
						},
					));
				}
			}
		}
	}
}

#[cfg(test)]
mod navigation_tests {
	use super::*;
	use crate::{Command, Envelope, Event as CoreEvent, Reply};
	use model::{Channel, Message, User};
	fn message(id: u64) -> Message {
		Message {
			forward_origin: None,
			call: None,
			reply_preview: None,
			poll: None,
			sticker_items: Vec::new(),
			id: Id(id),
			channel: Id(1),
			author: User {
				member_avatar: None,
				username: None,
				primary_guild: None,
				cosmetics: None,
				id: Id(9),
				name: "Synthetic".into(),
				avatar: None,
				webhook: false,
				kind: Default::default(),
				discriminator: 0,
			},
			content: "Synthetic unread message".into(),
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
			kind: 0,
			unsupported: false,
			components: vec![],
			application_id: None,
			flags: 0,
			ephemeral: false,
			extra_content: Default::default(),
			embeds: vec![],
			attachments: vec![],
			embeds_suppressed: false,
		}
	}
	fn state(marker: Option<Id>) -> State {
		let mut state = State {
			user: Some(message(1).author),
			auth: AuthState::Authenticated,
			gateway_connected: true,
			freshness: Freshness::Fresh,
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
				kind: 1,
				position: 0,
				name: "Synthetic DM".into(),
				recipients: vec![],
				last_message: Some(Id(500)),
				icon: None,
				member_list_id: None,
				tags: None,
				message_count: None,
			}],
			..Default::default()
		};
		state
			.apply_read_state(Event::Snapshot {
				entries: Some(vec![(Id(1), marker, 0)]),
				version: None,
				partial: false,
			})
			.unwrap();
		state.timeline.insert(message(500), false, false).unwrap();
		state.drafts.insert(Id(1), "Preserve draft".into());
		state.reply = Some(Reply::to(Id(500)));
		state
	}
	#[test]
	fn indexed_acknowledgements_validate_current_channel_identity_and_kind() {
		let mut state = state(Some(Id(100)));
		let target = state.channels[0].clone();
		state.channels = (1000..21_000)
			.map(|id| {
				let mut channel = target.clone();
				channel.id = Id(id);
				channel
			})
			.chain([target.clone()])
			.collect();
		state.invalidate_navigation();
		assert!(state.channel(Id(1)).is_some()); // Warm the ordinary navigation index.
		let ack = |channel, message| Event::Ack {
			channel,
			message: Some(Id(message)),
			manual: false,
			mention_count: Some(3),
			version: None,
		};
		state.apply_read_state(ack(Id(1), 501)).unwrap();
		assert_eq!(state.read_marker(Id(1)), Some(Some(Id(501))));
		assert_eq!(state.mention_count(Id(1)), 3);
		let last = state.channels.len() - 1;
		state.channels.swap(0, last);
		assert_eq!(state.channel_index(Id(1)), Some(0));
		state.channels.swap(0, last); // Same allocation/length; the cached ID must still be checked.
		state.channels.last_mut().unwrap().kind = 4;
		state.apply_read_state(ack(Id(1), 502)).unwrap();
		assert!(state.read_marker(Id(1)).is_none());
		assert_eq!(state.read_state.entries[&Id(1)].0, Some(Id(501)));
		let last = state.channels.last_mut().unwrap();
		last.id = Id(777);
		last.kind = 1;
		state.invalidate_navigation();
		state.apply_read_state(ack(Id(1), 503)).unwrap();
		assert!(state.read_marker(Id(1)).is_none());
		assert_eq!(state.read_state.entries[&Id(1)].0, Some(Id(501)));
		state.apply_read_state(ack(Id(777), 504)).unwrap();
		assert_eq!(state.read_marker(Id(777)), Some(Some(Id(504))));
		state.logout();
		assert!(state.channel_index(Id(777)).is_none());
	}

	#[test]
	fn explicit_unread_navigation_replaces_pending_targets_without_ack_or_draft_loss() {
		let mut state = state(Some(Id(100)));
		let _ = state.open_after_window(Id(250));
		let retired = state.request;
		assert!(!state.can_jump_unread());
		assert!(state.open_chat_link(None, Id(1), None).unwrap().is_none());
		assert!(state.open_unread().is_none());
		let Some(Command::History {
			after: Some(Id(100)),
			request,
			..
		}) = state.open_channel_unread(None, Id(1)).unwrap()
		else {
			panic!("must start at the unread boundary")
		};
		assert_ne!(request, retired);
		assert!(state.read_state.pending.is_none());
		assert_eq!(state.drafts[&Id(1)], "Preserve draft");
		apply(
			&mut state,
			CoreEvent::History {
				channel: Id(1),
				request: retired,
				older: false,
				messages: vec![message(300)],
			},
		);
		assert!(state.timeline.get(Id(300)).is_none());
		assert_eq!(state.read_marker(Id(1)), Some(Some(Id(100))));
	}

	#[test]
	fn newest_live_cursor_skips_deleted_tail_payloads_and_placeholders() {
		for preserve in [false, true] {
			let mut state = state(Some(Id(100)));
			state.timeline.clear();
			state.set_preserve_deleted_messages(preserve);
			for id in 1..=500 {
				state.timeline.insert(message(id), false, false).unwrap();
			}
			for id in [Id(499), Id(500)] {
				state.timeline.delete(id).unwrap();
			}
			assert_eq!(state.timeline.get_display(Id(500)).is_some(), preserve);
			assert_eq!(state.forward_cursor(), Some(Id(498)));
			// Recent history may acknowledge metadata for an already deleted latest row.
			assert_eq!(state.live_edge_latest(), Some(Id(500)));
			state.history_before = Some(Id(1));
			assert_eq!(state.live_edge_latest(), None);
			state.channels[0].last_message = Some(Id(498));
			assert_eq!(state.live_edge_latest(), Some(Id(498)));
			state.newer_cursor = Some(Id(501));
			assert_eq!(state.forward_cursor(), Some(Id(501)));
			state.newer_cursor = None;
			for id in 1..=498 {
				state.timeline.delete(Id(id)).unwrap();
			}
			assert_eq!(state.forward_cursor(), None);
			assert_eq!(state.live_edge_latest(), None);
			state.history_before = None;
			assert_eq!(state.live_edge_latest(), Some(Id(498)));
		}
	}
	#[test]
	fn unread_tail_check_preserves_partial_markers_and_deleted_only_histories() {
		for preserve in [false, true] {
			let mut state = state(Some(Id(497)));
			state.timeline.clear();
			state.set_preserve_deleted_messages(preserve);
			for id in 1..=500 {
				state.timeline.insert(message(id), false, false).unwrap();
			}
			for id in [Id(499), Id(500)] {
				state.timeline.delete(id).unwrap();
			}
			assert_eq!(state.unread(Id(1)), Some(true));
			state.read_state.entries.get_mut(&Id(1)).unwrap().0 = Some(Id(498));
			assert_eq!(state.unread(Id(1)), Some(false));
			for id in 1..=498 {
				state.timeline.delete(Id(id)).unwrap();
			}
			// Deleted-only history cannot establish that every unread row is loaded.
			assert_eq!(state.unread(Id(1)), Some(true));
		}
	}
	#[test]
	#[ignore = "synthetic release workload; run directly after building"]
	fn timeline_cursor_workload() {
		use std::{hint::black_box, time::Instant};
		for deleted_tail in [false, true] {
			let mut state = state(Some(Id(500)));
			state.channels[0].last_message = Some(Id(501));
			state.timeline.clear();
			state.set_preserve_deleted_messages(true);
			for id in 1..=500 {
				state.timeline.insert(message(id), false, false).unwrap();
			}
			if deleted_tail {
				for id in 491..=500 {
					state.timeline.delete(Id(id)).unwrap();
				}
			}
			let expected = Some(Id(if deleted_tail { 490 } else { 500 }));
			assert_eq!(state.forward_cursor(), expected);
			assert_eq!(state.live_edge_latest(), Some(Id(501)));
			assert_eq!(state.unread(Id(1)), Some(false));
			let mut times = Vec::with_capacity(5);
			for batch in 0..6 {
				let started = Instant::now();
				for _ in 0..100_000 {
					black_box(black_box(&state).live_edge_latest());
					black_box(black_box(&state).forward_cursor());
					black_box(black_box(&state).unread(Id(1)));
				}
				let elapsed = started.elapsed();
				if batch != 0 {
					times.push(elapsed);
				}
			}
			let range = (*times.iter().min().unwrap(), *times.iter().max().unwrap());
			times.sort_unstable();
			println!(
				"Synthetic timeline cursors: 100000 live-edge/forward/unread query triples, 500 rows, read marker 500/latest metadata 501, retained deleted tail {deleted_tail}; median {:?}, range {:?}; {} estimated timeline bytes. Excludes rendering, process RSS and live compatibility.",
				times[2],
				range,
				state.timeline.retained_bytes()
			);
		}
	}
	#[test]
	fn marking_a_dm_or_group_unread_restores_the_badge_count() {
		{
			for kind in [1, 3] {
				for ack_first in [false, true] {
					let mut state = state(Some(Id(500)));
					state.channels[0].kind = kind;
					state.timeline.insert(message(498), false, false).unwrap();
					state.timeline.insert(message(499), false, false).unwrap();
					let mut removed = message(501);
					removed.kind = 2;
					state.timeline.insert(removed, false, false).unwrap();
					assert_eq!(state.unread_count(Id(1)), 0);
					let Command::MarkRead {
						channel,
						message,
						request,
						manual,
						mention_count,
					} = state.prepare_mark_unread(Id(498)).unwrap()
					else {
						panic!("mark unread");
					};
					assert!(manual);
					assert_eq!((message, mention_count), (Id(497), Some(3)));
					let ack = Event::Ack {
						channel,
						message: Some(message),
						manual: true,
						mention_count: None,
						version: None,
					};
					let result = Event::Result {
						channel,
						message,
						request,
						result: Ok(()),
					};
					if ack_first {
						state.apply_read_state(ack).unwrap();
						state.apply_read_state(result).unwrap();
					} else {
						state.apply_read_state(result).unwrap();
						state.apply_read_state(ack).unwrap();
					}
					assert_eq!(state.unread(Id(1)), Some(true));
					assert_eq!(state.unread_directs(None), vec![Id(1)]);
					assert_eq!(state.unread_count(Id(1)), 3);
				}
			}
		}
		{
			let mut state = state(Some(Id(100)));
			state.selected = None;
			assert!(state.can_mark_channel_read(Id(1)));
			let Some(Command::MarkRead {
				channel,
				message,
				request,
				manual: false,
				mention_count: None,
			}) = state.prepare_mark_channel_read(Id(1))
			else {
				panic!("sidebar acknowledgement")
			};
			assert_eq!((channel, message), (Id(1), Id(500)));
			assert!(state.selected.is_none());
			assert_eq!(state.drafts[&Id(1)], "Preserve draft");
			assert!(state.prepare_mark_channel_read(Id(1)).is_none());
			state
				.apply_read_state(Event::Result {
					channel,
					message,
					request,
					result: Ok(()),
				})
				.unwrap();
			assert!(!state.can_mark_channel_read(Id(1)));
			state.gateway_connected = false;
			assert!(state.prepare_mark_channel_read(Id(1)).is_none());
			assert!(state.prepare_mark_channel_read(Id(999)).is_none());
		}
	}
	#[test]
	fn mark_all_read_keeps_confirmed_chunks_when_a_later_one_fails() {
		let mut state = state(Some(Id(100)));
		let mut other = state.channels[0].clone();
		other.id = Id(2);
		state.channels.push(other);
		state
			.apply_read_state(Event::Snapshot {
				entries: Some(vec![(Id(1), Some(Id(100)), 0), (Id(2), Some(Id(100)), 0)]),
				version: None,
				partial: false,
			})
			.unwrap();
		let Some(Command::MarkAllRead { request, channels }) = state.prepare_mark_all_read() else {
			panic!("mark all read");
		};
		assert_eq!(channels, vec![(Id(1), Id(500)), (Id(2), Id(500))]);
		assert!(!state.can_mark_all_read());
		state
			.apply_read_state(Event::AllAck {
				request,
				acked: 1,
				result: Err(Failure::RateLimited),
			})
			.unwrap();
		assert_eq!(state.unread(Id(1)), Some(false));
		assert_eq!(state.unread(Id(2)), Some(true));
		assert!(state.read_state.status(Id(2)).is_some());
		assert!(state.continue_mark_all_read().is_none());
		let Some(Command::MarkAllRead { request, channels }) = state.prepare_mark_all_read() else {
			panic!("retry");
		};
		assert_eq!(channels, vec![(Id(2), Id(500))]);
		state
			.apply_read_state(Event::AllAck {
				request,
				acked: 1,
				result: Ok(()),
			})
			.unwrap();
		assert_eq!(state.unread(Id(2)), Some(false));
		assert!(!state.can_mark_all_read());
		assert!(state.continue_mark_all_read().is_none());
	}
	fn with_unread_dms(count: u64) -> State {
		let mut state = state(Some(Id(100)));
		let template = state.channels[0].clone();
		state.channels.extend((2..=count).map(|id| Channel {
			id: Id(id),
			..template.clone()
		}));
		state
			.apply_read_state(Event::Snapshot {
				entries: Some((1..=count).map(|id| (Id(id), Some(Id(100)), 0)).collect()),
				version: None,
				partial: false,
			})
			.unwrap();
		state
	}
	#[test]
	fn mark_all_read_keeps_ack_positions_when_a_pending_channel_is_forgotten() {
		let mut state = with_unread_dms(3);
		let Some(Command::MarkAllRead { request, channels }) = state.prepare_mark_all_read() else {
			panic!("mark all read");
		};
		assert_eq!(channels.len(), 3);
		state.read_state.forget(Id(1));
		state
			.apply_read_state(Event::AllAck {
				request,
				acked: 2,
				result: Err(Failure::RateLimited),
			})
			.unwrap();
		assert_eq!(state.unread(Id(2)), Some(false));
		assert_eq!(
			state.unread(Id(3)),
			Some(true),
			"the failed channel stays unread"
		);
	}
	#[test]
	fn mark_all_read_continuation_waits_for_another_pending_read() {
		let count = crate::MAX_BULK_ACK as u64 + 2;
		let mut state = with_unread_dms(count);
		let Some(Command::MarkAllRead { request, channels }) = state.prepare_mark_all_read() else {
			panic!("first batch");
		};
		assert_eq!(channels.len(), crate::MAX_BULK_ACK);
		state
			.apply_read_state(Event::AllAck {
				request,
				acked: channels.len(),
				result: Ok(()),
			})
			.unwrap();
		let Some(Command::MarkRead {
			channel,
			message,
			request,
			..
		}) = state.prepare_mark_channel_read(Id(count))
		else {
			panic!("channel read");
		};
		assert!(state.continue_mark_all_read().is_none());
		state
			.apply_read_state(Event::Result {
				channel,
				message,
				request,
				result: Ok(()),
			})
			.unwrap();
		let Some(Command::MarkAllRead { channels, .. }) = state.continue_mark_all_read() else {
			panic!("remaining batch");
		};
		assert_eq!(channels, vec![(Id(count - 1), Id(500))]);
	}
	#[test]
	fn inbox_ack_cannot_include_hidden_rows_or_retry_after_disconnect() {
		let mut state = with_unread_dms(3);
		assert!(
			state
				.prepare_mark_inbox_read(&[Id(2); INBOX_PAGE_LIMIT + 1])
				.is_none()
		);
		let Some(Command::MarkAllRead { channels, .. }) =
			state.prepare_mark_inbox_read(&[Id(2), Id(2)])
		else {
			panic!("Inbox acknowledgement");
		};
		assert_eq!(channels, [(Id(2), Id(500))]);
		assert!(state.prepare_mark_inbox_read(&[Id(3)]).is_none());
		apply(&mut state, CoreEvent::Disconnected);
		assert!(state.read_state.status(Id(2)).is_some());
		assert!(state.read_state.status(Id(3)).is_none());
		apply(&mut state, CoreEvent::Resumed);
		assert!(state.continue_mark_all_read().is_none());
	}

	#[test]
	fn mark_all_read_resumes_after_a_disconnect() {
		let mut state = with_unread_dms(2);
		assert!(state.prepare_mark_all_read().is_some());
		apply(&mut state, CoreEvent::Disconnected);
		assert!(state.continue_mark_all_read().is_none());
		apply(&mut state, CoreEvent::Resumed);
		let Some(Command::MarkAllRead { channels, .. }) = state.continue_mark_all_read() else {
			panic!("interrupted batch retries");
		};
		assert_eq!(channels.len(), 2);
		assert!(state.continue_mark_all_read().is_none());
	}
	fn apply(state: &mut State, event: CoreEvent) {
		state.apply(Envelope {
			generation: state.generation,
			event,
		});
	}
	#[test]
	fn read_failure_is_scoped_and_service_ack_resolves_it_in_either_order() {
		{
			for ack_first in [false, true] {
				let mut state = state(Some(Id(100)));
				let mut other = state.channels[0].clone();
				other.id = Id(2);
				state.channels.push(other);
				let Command::MarkRead {
					channel,
					message,
					request,
					manual: false,
					mention_count: None,
				} = state.prepare_mark_read(Id(500)).unwrap()
				else {
					panic!("expected read acknowledgement");
				};
				state.select(Id(2));
				let ack = Event::Ack {
					channel,
					message: Some(message),
					manual: false,
					mention_count: None,
					version: None,
				};
				if ack_first {
					state.apply_read_state(ack).unwrap();
				}
				state
					.apply_read_state(Event::Result {
						channel,
						message,
						request,
						result: Err(Failure::Ambiguous),
					})
					.unwrap();
				assert!(state.read_state.status(Id(2)).is_none());
				assert_eq!(state.read_state.status(Id(1)).is_some(), !ack_first);
				if !ack_first {
					assert!(
						state
							.read_state
							.status(Id(1))
							.unwrap()
							.starts_with("Read status")
					);
					state
						.apply_read_state(Event::Ack {
							channel,
							message: Some(message),
							manual: false,
							mention_count: None,
							version: None,
						})
						.unwrap();
				}
				assert!(state.read_state.status(Id(1)).is_none());
				assert_eq!(state.read_marker(Id(1)), Some(Some(message)));
			}
		}
		{
			for marker in [None, Some(Id(100))] {
				let mut state = state(marker);
				let start = marker.unwrap_or(Id(0)).0;
				assert!(state.can_jump_unread());
				assert!(
					matches!(state.open_unread(),Some(Command::History {before:None,after:Some(after),..}) if after.0==start)
				);
				assert!(state.history_targeted && state.history_pending);
				assert!(!state.can_jump_unread() && !state.can_load_newer());
				let mut incoming = message(501);
				incoming.author.id = Id(8);
				apply(&mut state, CoreEvent::Message(incoming));
				assert!(state.timeline.get(Id(501)).is_none());
				// Deletion racing the response cannot become the scroll target.
				apply(
					&mut state,
					CoreEvent::Delete {
						channel: Id(1),
						id: Id(start + 1),
					},
				);
				page(
					&mut state,
					(start + 1..=start + 50).map(message).rev().collect(),
				);
				assert_eq!(state.search_target, Some(Id(start + 2)));
				assert_eq!(state.timeline.iter().count(), 49);
				assert_eq!(state.read_marker(Id(1)), Some(marker));
				assert_eq!(state.drafts[&Id(1)], "Preserve draft");
				assert_eq!(state.reply_target(), Some(Id(500)));
				assert!(state.read_state.pending.is_none());
				assert!(
					matches!(state.newer_history(),Some(Command::History {before:None,after:Some(after),..}) if after.0==start+50)
				);
				page(
					&mut state,
					(start + 51..=start + 100).map(message).collect(),
				);
				assert!(state.search_target.is_none());
				assert_eq!(state.timeline.iter().count(), 99);
				assert_eq!(
					state.timeline.iter().next().map(|m| m.id),
					Some(Id(start + 2))
				);
				assert_eq!(
					state.timeline.iter().last().map(|m| m.id),
					Some(Id(start + 100))
				);
				// Opened at the first message, the window keeps the start through newer pages.
				assert_eq!(state.older_exhausted, marker.is_none());
				assert_eq!(state.can_load_older(), marker.is_some());
				assert_eq!(state.read_marker(Id(1)), Some(marker));
				let Command::History { before, after, .. } = state.history(None) else {
					panic!()
				};
				assert!(before.is_none() && after.is_none() && !state.history_targeted);
			}
		}
	}
	fn page(state: &mut State, messages: Vec<Message>) {
		apply(
			state,
			CoreEvent::History {
				channel: Id(1),
				request: state.request,
				messages,
				older: false,
			},
		);
	}
	#[test]
	fn historical_sends_confirm_without_splicing_a_live_tail_in_either_order() {
		{
			for gateway_first in [false, true] {
				let mut state = state(Some(Id(100)));
				state.open_unread().unwrap();
				page(&mut state, (101..=150).map(message).collect());
				let Command::Send { nonce, .. } = state.prepare_send().unwrap() else {
					panic!()
				};
				let mut sent = message(501);
				sent.nonce = Some(nonce.clone());
				if gateway_first {
					apply(&mut state, CoreEvent::Message(sent.clone()));
				}
				apply(
					&mut state,
					CoreEvent::SendResult {
						nonce,
						result: Ok(sent.clone()),
					},
				);
				if !gateway_first {
					apply(&mut state, CoreEvent::Message(sent));
				}
				assert!(state.timeline.get(Id(501)).is_none());
				assert_eq!(state.channels[0].last_message, Some(Id(501)));
				assert!(
					state
						.pending
						.iter()
						.all(|p| p.delivery == model::Delivery::Confirmed)
				);
				assert!(matches!(
					state.newer_history(),
					Some(Command::History {
						after: Some(Id(150)),
						..
					})
				));
			}
		}
		{
			for invalid in 0..6 {
				let mut state = state(Some(Id(100)));
				match invalid {
					0 => state.gateway_connected = false,
					1 => state.auth = AuthState::Unauthenticated,
					2 => state.freshness = Freshness::Stale,
					3 => state.history_pending = true,
					4 => state.read_state.reset(),
					_ => state.channels.clear(),
				}
				assert!(!state.can_jump_unread());
				assert!(state.open_unread().is_none());
				assert_eq!(state.timeline.row_count(), 1);
				assert_eq!(state.drafts[&Id(1)], "Preserve draft");
			}
			let mut state = state(Some(Id(100)));
			state.open_unread().unwrap();
			page(&mut state, vec![message(100)]);
			assert_ne!(state.freshness, Freshness::Fresh);
			assert!(state.timeline.get(Id(100)).is_none());
			let mut state = self::state(Some(Id(100)));
			state.open_unread().unwrap();
			let stale = state.request;
			state.history(None);
			apply(
				&mut state,
				CoreEvent::History {
					channel: Id(1),
					request: stale,
					older: false,
					messages: vec![message(101)],
				},
			);
			assert!(state.timeline.get(Id(101)).is_none());
			page(&mut state, vec![]);
			assert!(!state.history_targeted && state.search_target.is_none());
			state.open_unread().unwrap();
			page(&mut state, vec![]);
			assert!(
				state
					.status
					.starts_with("No messages returned after this boundary")
			);
			assert!(state.history_targeted && state.search_target.is_none());
			assert!(!state.can_load_newer());
			assert!(state.read_state.pending.is_none());
		}
	}
	#[test]
	fn deleted_pages_and_unknown_latest_keep_a_forward_cursor_without_resurrecting_messages() {
		{
			let mut state = state(Some(Id(100)));
			state.open_unread().unwrap();
			apply(
				&mut state,
				CoreEvent::DeleteBulk {
					channel: Id(1),
					ids: (101..=150).map(Id).collect(),
				},
			);
			apply(
				&mut state,
				CoreEvent::Delete {
					channel: Id(1),
					id: Id(500),
				},
			);
			page(&mut state, (101..=150).map(message).collect());
			assert_eq!(state.timeline.iter().count(), 0);
			assert!(state.search_target.is_none());
			assert!(matches!(
				state.newer_history(),
				Some(Command::History {
					after: Some(Id(150)),
					..
				})
			));
			page(&mut state, (151..=200).map(message).collect());
			let mut reply = message(601);
			reply.reply_to = Some(Id(151));
			reply.reply_deleted = true;
			reply.kind = 19;
			apply(&mut state, CoreEvent::Message(reply));
			assert!(state.timeline.is_deleted(Id(151)));
			assert!(state.timeline.get(Id(601)).is_none());
			assert!(matches!(
				state.newer_history(),
				Some(Command::History {
					after: Some(Id(200)),
					..
				})
			));
			page(&mut state, vec![]);
			assert!(!state.can_load_newer());
		}
		{
			let mut state = state(Some(Id(100)));
			state.open_unread().unwrap();
			page(&mut state, (101..=150).map(message).collect());
			let previous_cursor = state.newer_cursor;
			let could_load_newer = state.can_load_newer();
			state.open_target_window(Id(50)).unwrap();
			let request = state.request;
			apply(
				&mut state,
				CoreEvent::History {
					channel: Id(1),
					request,
					older: false,
					messages: vec![],
				},
			);
			assert_eq!(state.newer_cursor, previous_cursor);
			assert_eq!(state.can_load_newer(), could_load_newer);
			assert!(
				state.timeline.get(Id(101)).is_some(),
				"missing targets preserve the current history"
			);
			assert!(state.search_target.is_none());
		}
	}

	#[test]
	fn keyboard_channel_and_server_navigation_steps_safely_in_order() {
		let state = State {
			auth: crate::auth::AuthState::Authenticated,
			gateway_connected: true,
			guilds: vec![
				model::Guild {
					id: Id(10),
					name: "Alpha".into(),
					icon: None,
					default_message_notifications: None,
					stickers: None,
					emojis: None,
				},
				model::Guild {
					id: Id(20),
					name: "Beta".into(),
					icon: None,
					default_message_notifications: None,
					stickers: None,
					emojis: None,
				},
			],
			..State::default()
		};
		assert_eq!(state.next_guild_in_rail(None, false), Some(Some(Id(10))));
		assert_eq!(
			state.next_guild_in_rail(Some(Id(10)), false),
			Some(Some(Id(20)))
		);
		assert_eq!(state.next_guild_in_rail(Some(Id(20)), false), Some(None));
		assert_eq!(state.next_guild_in_rail(None, true), Some(Some(Id(20))));
	}

	#[test]
	fn send_result_reconciles_own_read_state_without_flashing_unread_directs() {
		let mut state = state(Some(Id(500)));
		assert_eq!(state.unread_directs(None), Vec::<Id>::new());
		assert_eq!(state.channel_unread(&state.channels[0]), Some(false));

		let Command::Send { nonce, .. } = state.prepare_send().unwrap() else {
			panic!("expected send command");
		};
		let mut sent = message(501);
		sent.author = state.user.clone().unwrap();
		sent.channel = Id(1);
		sent.nonce = Some(nonce.clone());

		apply(
			&mut state,
			CoreEvent::SendResult {
				nonce,
				result: Ok(sent.clone()),
			},
		);
		assert_eq!(state.channel_unread(&state.channels[0]), Some(false));
		assert_eq!(state.unread_directs(None), Vec::<Id>::new());

		apply(&mut state, CoreEvent::Message(sent));
		assert_eq!(state.channel_unread(&state.channels[0]), Some(false));
		assert_eq!(state.unread_directs(None), Vec::<Id>::new());

		let mut incoming = message(502);
		incoming.author = model::User {
			member_avatar: None,
			username: None,
			primary_guild: None,
			cosmetics: None,
			id: Id(999),
			name: "Recipient".into(),
			avatar: None,
			webhook: false,
			kind: Default::default(),
			discriminator: 0,
		};
		incoming.channel = Id(1);
		apply(&mut state, CoreEvent::Message(incoming));
		assert_eq!(state.channel_unread(&state.channels[0]), Some(true));
		assert_eq!(state.unread_directs(None), vec![Id(1)]);
	}

	#[test]
	fn bulk_reads_survive_older_automatic_acks_but_not_manual_updates() {
		for guild in [false, true] {
			for manual in [false, true] {
				let mut state = state(Some(Id(100)));
				let Command::MarkAllRead { request, .. } = state.prepare_mark_all_read().unwrap()
				else {
					panic!("bulk read")
				};
				if guild {
					let Some(Pending::All { channels, .. }) = state.read_state.pending.take()
					else {
						panic!("pending bulk")
					};
					state.read_state.pending = Some(Pending::Guild {
						guild: Id(42),
						request,
						channels: channels.into_iter().flatten().collect(),
					});
				}
				if manual {
					state
						.apply_read_state(Event::Ack {
							channel: Id(1),
							message: Some(Id(99)),
							manual: true,
							mention_count: None,
							version: None,
						})
						.unwrap();
				}
				state
					.apply_read_state(Event::Ack {
						channel: Id(1),
						message: Some(Id(100)),
						manual: false,
						mention_count: Some(1),
						version: None,
					})
					.unwrap();
				state
					.apply_read_state(if guild {
						Event::GuildAck {
							guild: Id(42),
							request,
							result: Ok(()),
						}
					} else {
						Event::AllAck {
							request,
							acked: 1,
							result: Ok(()),
						}
					})
					.unwrap();
				assert_eq!(
					state.read_marker(Id(1)),
					Some(Some(Id(if manual { 100 } else { 500 })))
				);
				assert_eq!(state.unread(Id(1)), Some(manual));
			}
		}
	}

	#[test]
	fn stale_latest_metadata_cannot_clear_a_newer_service_baseline_or_rewind_last_message() {
		for latest in [Patch::Value(Id(500)), Patch::Null] {
			let mut state = state(Some(Id(100)));
			let Command::MarkRead {
				channel,
				message,
				request,
				..
			} = state.prepare_mark_read(Id(500)).unwrap()
			else {
				panic!("read")
			};
			state.observe_last_message(channel, Id(600));
			state
				.apply_read_state(Event::Ack {
					channel,
					message: Some(Id(100)),
					manual: false,
					mention_count: Some(2),
					version: None,
				})
				.unwrap();
			let is_value = matches!(latest, Patch::Value(Id(500)));
			state
				.apply_read_state(Event::Latest(vec![(channel, latest)]))
				.unwrap();
			if is_value {
				assert_eq!(state.channels[0].last_message, Some(Id(600)));
			}
			state
				.apply_read_state(Event::Result {
					channel,
					message,
					request,
					result: Ok(()),
				})
				.unwrap();
			assert_eq!(state.mention_count(channel), 2);
		}
	}

	#[test]
	fn automatic_ack_racing_read_result_does_not_restore_unread() {
		for manual_unread in [false, true] {
			let mut state = state(Some(Id(100)));
			let mut other = state.channels[0].clone();
			other.id = Id(2);
			state.channels.push(other);
			let Command::MarkRead {
				channel,
				message,
				request,
				..
			} = state.prepare_mark_read(Id(500)).unwrap()
			else {
				panic!("expected read acknowledgement");
			};
			if manual_unread {
				state
					.apply_read_state(Event::Ack {
						channel,
						message: Some(Id(99)),
						manual: true,
						mention_count: None,
						version: None,
					})
					.unwrap();
			}
			state
				.apply_read_state(Event::Ack {
					channel,
					message: Some(Id(100)),
					manual: false,
					mention_count: None,
					version: None,
				})
				.unwrap();
			state.select(Id(2));
			state
				.apply_read_state(Event::Result {
					channel,
					message,
					request,
					result: Ok(()),
				})
				.unwrap();
			state.select(channel);
			assert_eq!(
				state.read_marker(channel),
				Some(Some(Id(if manual_unread { 100 } else { 500 })))
			);
			assert_eq!(state.unread(channel), Some(manual_unread));
		}
	}

	#[test]
	fn expired_pending_read_state_unsticks_automatically() {
		let mut state = state(Some(Id(100)));
		assert!(state.prepare_mark_read(Id(500)).is_some());
		assert!(!state.can_mark_read(Id(500)));
		state.read_state.pending_since =
			Some(std::time::Instant::now() - PENDING_TIMEOUT - std::time::Duration::from_secs(1));
		assert!(state.can_mark_read(Id(500)));
		assert!(state.prepare_mark_read(Id(500)).is_some());
	}
}
