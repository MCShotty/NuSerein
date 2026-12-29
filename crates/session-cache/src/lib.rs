//! Explicitly bounded RAM timeline. Patches live for a page; tombstones live for this window.
use model::{Id, Message, MessagePatch, Patch};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_MESSAGES: usize = 500;
pub const MAX_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_MUTATIONS: usize = 1024;

#[derive(Clone, Copy, Default)]
struct MemberChanges {
	name: bool,
	username: bool,
	avatar: bool,
	roles: bool,
	nick: bool,
}

fn keep_author_identity(message: &mut Message, previous: &Message, updated: MemberChanges) {
	if updated.name {
		message.author.name.clone_from(&previous.author.name);
	}
	if updated.username {
		message
			.author
			.username
			.clone_from(&previous.author.username);
	}
	if updated.avatar {
		message
			.author
			.member_avatar
			.clone_from(&previous.author.member_avatar);
	}
	if updated.roles || (message.author_roles.is_empty() && !previous.author_roles.is_empty()) {
		message.author_roles.clone_from(&previous.author_roles);
	}
	if updated.nick {
		message.author_nick.clone_from(&previous.author_nick);
	} else if message.author_nick.is_none()
		&& let Some(nick) = previous.author_nick.as_deref().filter(|n| !n.is_empty())
	{
		message.author_nick = Some(nick.to_owned());
	}
}

#[derive(Default)]
pub struct Timeline {
	// None preserves only the position of a message deleted while it was loaded.
	messages: BTreeMap<Id, Option<Box<Message>>>,
	payload_count: usize,
	bytes: usize,
	changed: BTreeSet<Id>,
	member_changes: BTreeMap<Id, MemberChanges>,
	provisional: BTreeSet<Id>,
	patches: BTreeMap<Id, MessagePatch>,
	patch_bytes: usize,
	deleted: BTreeSet<Id>,
	loading: bool,
	retain_older: bool,
	older_evicted: bool,
	replace: bool,
	preserve_deleted_messages: bool,
}
impl Timeline {
	pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Message> {
		self.messages
			.iter()
			.filter(|(id, _)| !self.deleted.contains(id))
			.filter_map(|(_, message)| message.as_deref())
	}
	pub fn get(&self, id: Id) -> Option<&Message> {
		self.get_display(id).filter(|_| !self.is_deleted(id))
	}
	/// Includes deleted payloads for display only; never service actions or persistence.
	pub fn display_iter(&self) -> impl DoubleEndedIterator<Item = &Message> {
		self.messages.values().filter_map(Option::as_deref)
	}
	pub fn get_display(&self, id: Id) -> Option<&Message> {
		self.messages.get(&id).and_then(Option::as_deref)
	}
	pub fn apply_author_membership(&mut self, user: Id, roles: &[Id], nick: Option<&str>) -> bool {
		self.apply_author_membership_inner(user, roles, nick, None)
	}
	pub fn apply_author_membership_with_profile(
		&mut self,
		user: Id,
		roles: &[Id],
		nick: Option<&str>,
		profile: &model::User,
	) -> bool {
		self.apply_author_membership_inner(user, roles, nick, Some(profile))
	}
	fn apply_author_membership_inner(
		&mut self,
		user: Id,
		roles: &[Id],
		nick: Option<&str>,
		profile: Option<&model::User>,
	) -> bool {
		if user.0 == 0 {
			return false;
		}
		let profile = profile.filter(|profile| {
			profile.id == user && !profile.webhook && profile.heap_bytes() <= 16 * 1024
		});
		let mut any = false;
		for message in self.messages.values_mut().flatten() {
			if message.author.id != user || message.author.webhook {
				continue;
			}
			let next_roles =
				(!roles.is_empty() && message.author_roles != roles).then(|| roles.to_vec());
			let next_nick = nick.filter(|n| !n.is_empty()).and_then(|n| {
				(message.author_nick.as_deref() != Some(n))
					.then(|| n.chars().take(128).collect::<String>())
			});
			let next_name = profile.filter(|profile| profile.name != message.author.name);
			let next_username =
				profile.filter(|profile| profile.username != message.author.username);
			if next_roles.is_none()
				&& next_nick.is_none()
				&& next_name.is_none()
				&& next_username.is_none()
			{
				continue;
			}
			let updated = MemberChanges {
				name: next_name.is_some(),
				username: next_username.is_some(),
				roles: next_roles.is_some(),
				nick: next_nick.is_some(),
				..MemberChanges::default()
			};
			let before = message.bytes();
			if let Some(roles) = next_roles {
				message.author_roles = roles;
			}
			if let Some(nick) = next_nick {
				message.author_nick = Some(nick);
			}
			if let Some(profile) = next_name {
				message.author.name.clone_from(&profile.name);
			}
			if let Some(profile) = next_username {
				message.author.username.clone_from(&profile.username);
			}
			self.bytes = self
				.bytes
				.saturating_sub(before)
				.saturating_add(message.bytes());
			if self.loading {
				let changes = self.member_changes.entry(message.id).or_default();
				changes.name |= updated.name;
				changes.username |= updated.username;
				changes.roles |= updated.roles;
				changes.nick |= updated.nick;
			}
			any = true;
		}
		if any {
			while self.row_count() > MAX_MESSAGES || self.row_bytes() > MAX_BYTES {
				let item = if self.retain_older {
					self.messages.pop_last()
				} else {
					self.older_evicted = true;
					self.messages.pop_first()
				};
				if let Some((id, old)) = item {
					self.member_changes.remove(&id);
					self.provisional.remove(&id);
					if let Some(old) = old {
						self.bytes -= old.bytes();
						self.payload_count -= 1;
					}
				}
			}
		}
		any
	}
	/// Live partial identity updates include authoritative clears, unlike older message snapshots.
	pub fn apply_author_identity(&mut self, update: &model::MemberIdentity) {
		if !update.valid() {
			return;
		}
		let updated = MemberChanges {
			name: !update.departed
				&& update.profile.is_some()
				&& update.global_name != model::GlobalNameUpdate::Unchanged,
			username: !update.departed && update.profile.is_some(),
			avatar: !matches!(update.avatar, Patch::Absent)
				|| (!update.departed
					&& update
						.profile
						.as_ref()
						.is_some_and(|profile| profile.member_avatar.is_some())),
			roles: matches!(update.roles, Patch::Value(_)),
			nick: !matches!(update.nick, Patch::Absent),
		};
		for message in self.messages.values_mut().flatten() {
			if message.author.id != update.user || message.author.webhook {
				continue;
			}
			let before = message.bytes();
			update.apply_profile(&mut message.author);
			match &update.avatar {
				Patch::Absent => {}
				Patch::Null => {
					message.author.member_avatar = Some(Box::new(model::GuildAvatar {
						guild: update.guild,
						hash: None,
					}))
				}
				Patch::Value(hash) => {
					message.author.member_avatar = Some(Box::new(model::GuildAvatar {
						guild: update.guild,
						hash: Some(hash.clone()),
					}))
				}
			}
			match &update.nick {
				Patch::Value(nick) => {
					message.author_nick = (!nick.is_empty()).then(|| nick.clone())
				}
				Patch::Null => message.author_nick = None,
				Patch::Absent => {}
			}
			if let Patch::Value(roles) = &update.roles {
				message.author_roles.clone_from(roles);
			}
			self.bytes = self
				.bytes
				.saturating_sub(before)
				.saturating_add(message.bytes());
			if self.loading
				&& (updated.name
					|| updated.username
					|| updated.avatar
					|| updated.roles
					|| updated.nick)
			{
				let changes = self.member_changes.entry(message.id).or_default();
				changes.name |= updated.name;
				changes.username |= updated.username;
				changes.avatar |= updated.avatar;
				changes.roles |= updated.roles;
				changes.nick |= updated.nick;
			}
		}
		while self.row_bytes() > MAX_BYTES {
			let old = if self.retain_older {
				self.messages.pop_last()
			} else {
				self.older_evicted = true;
				self.messages.pop_first()
			};
			if let Some((id, old)) = old {
				self.member_changes.remove(&id);
				self.provisional.remove(&id);
				if let Some(old) = old {
					self.bytes -= old.bytes();
					self.payload_count -= 1;
				}
			}
		}
	}
	pub fn set_preserve_deleted_messages(&mut self, enabled: bool) {
		if self.preserve_deleted_messages == enabled {
			return;
		}
		self.preserve_deleted_messages = enabled;
		if !enabled {
			for id in &self.deleted {
				if let Some(old) = self.messages.get_mut(id).and_then(Option::take) {
					self.bytes -= old.bytes();
					self.payload_count -= 1;
				}
			}
		}
	}
	pub fn drop_live_history(&mut self) {
		self.cancel_page();
		self.messages.retain(|id, message| {
			let keep = self.preserve_deleted_messages && self.deleted.contains(id);
			if !keep && let Some(message) = message {
				self.bytes -= message.bytes();
				self.payload_count -= 1;
			}
			keep
		});
	}
	pub fn is_deleted(&self, id: Id) -> bool {
		self.deleted.contains(&id)
	}
	/// A separately fetched range inherits live mutations, without clearing the displayed window.
	pub fn history_range(&self, ids: &[Id]) -> Result<Self, &'static str> {
		let mut fresh = Self {
			deleted: self.deleted.clone(),
			preserve_deleted_messages: self.preserve_deleted_messages,
			loading: true,
			..Self::default()
		};
		for id in ids {
			if let Some(patch) = self.patches.get(id) {
				fresh.patch(patch.clone())?;
			}
			if self.changed.contains(id)
				&& let Some(message) = self.get(*id)
			{
				fresh.insert(message.clone(), true, false)?;
			} else if let Some(updated) = self.member_changes.get(id)
				&& let Some(message) = self.get(*id)
			{
				fresh.insert(message.clone(), false, false)?;
				fresh.member_changes.insert(*id, *updated);
			}
		}
		Ok(fresh)
	}
	/// Drop a retained deleted payload while keeping the tombstone.
	/// History cannot restore the body. A second call is a no-op.
	pub fn discard_preserved(&mut self, id: Id) -> bool {
		if !self.deleted.contains(&id) {
			return false;
		}
		let Some(old) = self.messages.get_mut(&id).and_then(Option::take) else {
			return false;
		};
		self.bytes -= old.bytes();
		self.payload_count -= 1;
		true
	}
	pub fn len(&self) -> usize {
		self.iter().count()
	}
	pub fn is_empty(&self) -> bool {
		self.iter().next().is_none()
	}
	/// Reading positions, including ID-only placeholders for previously loaded messages.
	pub fn row_ids(&self) -> impl DoubleEndedIterator<Item = Id> {
		self.messages.keys().copied()
	}
	/// Whether any unverified provisional cached rows are currently staged in RAM.
	pub fn has_provisional(&self) -> bool {
		!self.provisional.is_empty()
	}
	/// Reading positions excluding unverified provisional rows staged during loading.
	pub fn verified_row_ids(&self) -> impl DoubleEndedIterator<Item = Id> + '_ {
		self.messages
			.keys()
			.copied()
			.filter(|id| !self.provisional.contains(id))
	}
	/// Oldest verified row ID, excluding unverified provisional rows.
	pub fn oldest_verified_id(&self) -> Option<Id> {
		self.verified_row_ids().next()
	}
	/// Newest verified row ID, excluding unverified provisional rows.
	pub fn newest_verified_id(&self) -> Option<Id> {
		self.verified_row_ids().next_back()
	}
	/// Capacity eviction removed rows that an exhausted history page had covered.
	pub fn older_evicted(&self) -> bool {
		self.older_evicted
	}
	/// A short history page establishes the start again; subsequent eviction invalidates it.
	pub fn mark_start_loaded(&mut self) {
		self.older_evicted = false;
	}
	pub fn row_count(&self) -> usize {
		self.messages.len()
	}
	/// Live and deleted payloads; empty row storage is also charged during eviction.
	pub fn bytes(&self) -> usize {
		self.bytes
	}
	fn row_bytes(&self) -> usize {
		self.bytes + self.row_count() * size_of::<Option<Box<Message>>>()
	}
	fn remove_message_row(&mut self, id: Id) {
		self.member_changes.remove(&id);
		if let Some(Some(message)) = self.messages.remove(&id) {
			self.bytes -= message.bytes();
			self.payload_count -= 1;
		}
	}
	fn evict_provisional(&mut self) {
		for id in std::mem::take(&mut self.provisional) {
			if !self.deleted.contains(&id) {
				self.remove_message_row(id);
			}
		}
	}
	/// Conservative retained allocation estimate, including reconciliation state and
	/// B-tree node slack. This is a budget charge, not an allocator/RSS measurement.
	pub fn retained_bytes(&self) -> usize {
		size_of::<Self>()
			+ self.bytes
			+ tree_bytes::<(Id, Option<Box<Message>>)>(self.messages.len())
			+ tree_bytes::<Id>(self.changed.len())
			+ tree_bytes::<(Id, MemberChanges)>(self.member_changes.len())
			+ tree_bytes::<Id>(self.provisional.len())
			+ tree_bytes::<Id>(self.deleted.len())
			+ tree_bytes::<(Id, MessagePatch)>(self.patches.len())
			+ self.patch_bytes
			- self.patches.len() * size_of::<MessagePatch>()
	}
	pub fn begin_page(&mut self, older: bool) {
		// Set eviction direction before live events can race the history response.
		self.retain_older = older;
		self.replace = !older;
		self.loading = true;
		self.changed.clear();
		self.member_changes.clear();
		self.evict_provisional();
		self.patches.clear();
		self.patch_bytes = 0;
	}
	pub fn begin_append(&mut self) {
		self.retain_older = false;
		self.replace = false;
		self.loading = true;
		self.changed.clear();
		self.member_changes.clear();
		self.evict_provisional();
		self.patches.clear();
		self.patch_bytes = 0;
	}
	pub fn cancel_page(&mut self) {
		// Failure stops reconciliation, drops unverified provisional rows, and preserves
		// the verified window the user was reading.
		self.loading = false;
		self.evict_provisional();
		self.changed.clear();
		self.member_changes.clear();
		self.patches.clear();
		self.patch_bytes = 0;
	}
	fn remember(&mut self, id: Id) -> Result<(), &'static str> {
		if self.loading {
			if self.changed.len() >= MAX_MUTATIONS && !self.changed.contains(&id) {
				return Err("Reconciliation capacity exceeded; reload required");
			}
			self.changed.insert(id);
		}
		Ok(())
	}
	pub fn insert(
		&mut self,
		message: Message,
		live: bool,
		older: bool,
	) -> Result<(), &'static str> {
		self.observe_deleted_reference(&message)?;
		if self.deleted.contains(&message.id) {
			return Ok(());
		}
		let mut message = message;
		if live {
			self.remember(message.id)?;
			self.provisional.remove(&message.id);
			if let Some(old) = self.patches.remove(&message.id) {
				self.patch_bytes -= patch_bytes(&old);
				apply_patch(&mut message, &old);
				if !Self::valid_message(&message) {
					return Err("Message exceeds safe capacity");
				}
			}
		}
		message.reply_deleted |= matches!(message.kind, 19 | 23)
			&& message.reply_to.is_some_and(|target| {
				target.0 != 0 && target < message.id && self.is_deleted(target)
			});
		if let Some(patch) = self.patches.get(&message.id) {
			apply_patch(&mut message, patch);
		} else if !live && self.changed.contains(&message.id) {
			return Ok(());
		}
		if let Some(previous) = self.get(message.id) {
			if let (Some(next), Some(old)) = (&mut message.poll, &previous.poll) {
				next.retain_results(old);
			}
			if previous
				.edited_at
				.is_some_and(|old| message.edited_at.is_none_or(|new| new < old))
			{
				return Ok(());
			}
			let updated = if live {
				MemberChanges::default()
			} else {
				self.member_changes
					.get(&message.id)
					.copied()
					.unwrap_or_default()
			};
			keep_author_identity(&mut message, previous, updated);
			message.revision = previous.revision
				+ u64::from(
					previous.poll != message.poll
						|| previous.content != message.content
						|| previous.mentions != message.mentions
						|| previous.mention_roles != message.mention_roles
						|| previous.mention_everyone != message.mention_everyone
						|| previous.reactions != message.reactions
						|| previous.edited != message.edited
						|| previous.unsupported != message.unsupported
						|| previous.kind != message.kind
						|| previous.reply_deleted != message.reply_deleted
						|| previous.sticker_items != message.sticker_items
						|| previous.extra_content != message.extra_content
						|| previous.embeds != message.embeds
						|| previous.attachments != message.attachments
						|| previous.embeds_suppressed != message.embeds_suppressed
						|| previous.flags != message.flags
						|| previous.components != message.components
						|| previous.application_id != message.application_id
						|| previous.author_roles != message.author_roles
						|| previous.author_nick != message.author_nick,
				);
		}
		self.bytes += message.bytes();
		match self.messages.insert(message.id, Some(Box::new(message))) {
			Some(Some(old)) => self.bytes -= old.bytes(),
			_ => self.payload_count += 1,
		}
		while self.row_count() > MAX_MESSAGES || self.row_bytes() > MAX_BYTES {
			let item = if older || self.retain_older {
				self.messages.pop_last()
			} else {
				self.older_evicted = true;
				self.messages.pop_first()
			};
			if let Some((id, old)) = item {
				self.member_changes.remove(&id);
				self.provisional.remove(&id);
				if let Some(old) = old {
					self.bytes -= old.bytes();
					self.payload_count -= 1;
				}
			}
		}
		Ok(())
	}
	/// Shared admission check for an atomic history page and a single message.
	pub fn valid_message(message: &Message) -> bool {
		message.bytes() <= MAX_BYTES
			&& message.poll.as_ref().is_none_or(|poll| poll.valid())
			&& (!message.reply_deleted
				|| (matches!(message.kind, 19 | 23)
					&& message
						.reply_to
						.is_some_and(|target| target.0 != 0 && target < message.id)))
			&& message.content.len() <= 64 * 1024
			&& model::valid_mentions(&message.mentions)
			&& model::valid_mention_roles(&message.mention_roles)
			&& message.author_roles.capacity() <= model::permissions::MAX_MEMBER_ROLES
			&& message.author_roles.iter().all(|role| role.0 != 0)
			&& message
				.author_nick
				.as_ref()
				.is_none_or(|nick| nick.len() <= 512)
			&& message.application_id.is_none_or(|id| id.0 != 0)
			&& model::valid_stickers(&message.sticker_items, model::MAX_MESSAGE_STICKERS)
			&& model::valid_components(&message.components)
			&& model::valid_embeds(&message.embeds)
			&& model::valid_attachments(&message.attachments)
			&& message
				.reactions
				.as_ref()
				.is_none_or(|r| model::valid_reactions(r))
	}
	/// Preserve explicit deletion knowledge even when a correlated response must
	/// not replace the source's newer loaded body.
	pub fn observe_deleted_reference(&mut self, message: &Message) -> Result<(), &'static str> {
		if !Self::valid_message(message) {
			return Err("Message exceeds safe capacity");
		}
		if message.reply_deleted
			&& let Some(target) = message.reply_to
		{
			self.delete(target)?;
			if let Some(source) = self.messages.get_mut(&message.id).and_then(Option::as_mut)
				&& source.channel == message.channel
				&& source.reply_to == Some(target)
				&& matches!(source.kind, 19 | 23)
				&& !source.reply_deleted
			{
				source.reply_deleted = true;
				source.revision += 1;
			}
		}
		Ok(())
	}
	pub fn seed_cache(&mut self, items: Vec<Message>) -> Result<(), &'static str> {
		for item in items {
			self.insert(item, false, false)?;
		}
		Ok(())
	}
	/// Show one disk page while preserving the in-flight request's live mutation fences.
	/// Cached rows remain provisional until the corresponding service page arrives.
	pub fn seed_cached_page(
		&mut self,
		items: Vec<Message>,
		replace: bool,
	) -> Result<(), &'static str> {
		if !self.loading
			|| items.len() > 50
			|| items.iter().any(|item| !Self::valid_message(item))
			|| items.iter().map(Message::bytes).sum::<usize>() > MAX_BYTES
		{
			return Err("Invalid cached history page");
		}
		self.replace |= replace;
		self.evict_provisional();
		for item in items {
			let id = item.id;
			if self.messages.contains_key(&id) || self.deleted.contains(&id) {
				continue;
			}
			if let Err(err) = self.insert(item, false, self.retain_older) {
				self.evict_provisional();
				return Err(err);
			}
			if self.messages.contains_key(&id) {
				self.provisional.insert(id);
			}
		}
		Ok(())
	}
	pub fn finish_page(
		&mut self,
		mut items: Vec<Message>,
		older: bool,
	) -> Result<(), &'static str> {
		if items.iter().any(|item| !Self::valid_message(item)) {
			self.cancel_page();
			return Err("Message exceeds safe capacity");
		}
		self.retain_older = older;
		// Evict every unverified provisional row not confirmed by this authoritative service page
		// so disjoint SQLite islands can never remain spliced across an uncached gap.
		if !self.provisional.is_empty() {
			let returned: BTreeSet<_> = items.iter().map(|item| item.id).collect();
			let unconfirmed: Vec<Id> = self
				.provisional
				.iter()
				.copied()
				.filter(|id| !returned.contains(id))
				.collect();
			for id in unconfirmed {
				self.provisional.remove(&id);
				if !self.deleted.contains(&id) {
					self.remove_message_row(id);
				}
			}
		}
		// Inherit only requested rows, before replacement or eviction removes their metadata.
		for item in &mut items {
			if let Some(previous) = self.get_display(item.id) {
				keep_author_identity(
					item,
					previous,
					self.member_changes
						.get(&item.id)
						.copied()
						.unwrap_or_default(),
				);
			}
		}
		if self.replace {
			self.messages.retain(|id, message| {
				let keep = self.changed.contains(id)
					|| (self.preserve_deleted_messages && self.deleted.contains(id));
				if !keep && let Some(message) = message {
					self.bytes -= message.bytes();
					self.payload_count -= 1;
				}
				keep
			});
			self.provisional.retain(|id| self.messages.contains_key(id));
		}
		for item in items {
			if let Err(err) = self.insert(item, false, older) {
				self.cancel_page();
				return Err(err);
			}
		}
		self.loading = false;
		self.changed.clear();
		self.member_changes.clear();
		self.provisional.clear();
		self.patches.clear();
		self.patch_bytes = 0;
		Ok(())
	}
	pub fn patch(&mut self, patch: MessagePatch) -> Result<(), &'static str> {
		if self.deleted.contains(&patch.id) {
			return Ok(());
		}
		if matches!(&patch.poll, Patch::Value(Some(poll)) if !poll.valid())
			|| matches!(&patch.content, Patch::Value(s) if s.len() > 64 * 1024)
			|| matches!(&patch.reactions, Patch::Value(r) if !model::valid_reactions(r))
			|| matches!(&patch.mentions, Patch::Value(users) if !model::valid_mentions(users))
			|| matches!(&patch.application_id, Patch::Value(id) if id.0 == 0)
			|| matches!(&patch.sticker_items, Patch::Value(s) if !model::valid_stickers(s,model::MAX_MESSAGE_STICKERS))
			|| matches!(&patch.components, Patch::Value(c) if !model::valid_components(c))
			|| matches!(&patch.embeds, Patch::Value(embeds) if !model::valid_embeds(embeds))
			|| matches!(&patch.attachments, Patch::Value(attachments) if !model::valid_attachments(attachments))
		{
			return Err("Message patch exceeds capacity");
		}
		let provisional = self.loading && self.provisional.contains(&patch.id);
		if provisional {
			if self.patches.get(&patch.id).is_some_and(|previous| {
				matches!((&previous.edited, &patch.edited), (Patch::Value(old), Patch::Value(new)) if new < old)
			}) {
				return Ok(());
			}
			let id = patch.id;
			self.merge_pending_patch(patch.clone())?;
			if let Some(Some(message)) = self.messages.get_mut(&id) {
				let before = message.bytes();
				apply_patch(message, &patch);
				let after = message.bytes();
				self.bytes = self.bytes - before + after;
			}
			while self.row_count() > MAX_MESSAGES || self.row_bytes() > MAX_BYTES {
				let item = if self.retain_older {
					self.messages.pop_last()
				} else {
					self.older_evicted = true;
					self.messages.pop_first()
				};
				if let Some((evicted_id, old)) = item {
					self.member_changes.remove(&evicted_id);
					self.provisional.remove(&evicted_id);
					if let Some(old) = old {
						self.bytes -= old.bytes();
						self.payload_count -= 1;
					}
				}
			}
			return Ok(());
		}
		if let Some(Some(existing)) = self.messages.get(&patch.id) {
			let mut updated = existing.as_ref().clone();
			apply_patch(&mut updated, &patch);
			if !Self::valid_message(&updated) {
				return Err("Message exceeds safe capacity");
			}
			self.remember(patch.id)?;
			if let Some(Some(old)) = self.messages.remove(&patch.id) {
				self.bytes -= old.bytes();
				self.payload_count -= 1;
			}
			// Once hydrated, changed protects this record from the in-flight history page.
			if let Some(old) = self.patches.remove(&patch.id) {
				self.patch_bytes -= patch_bytes(&old);
			}
			self.insert(updated, true, false)?;
		} else {
			self.remember(patch.id)?;
			if self.loading {
				if self.patches.get(&patch.id).is_some_and(|previous| {
					matches!((&previous.edited, &patch.edited), (Patch::Value(old), Patch::Value(new)) if new < old)
				}) {
					return Ok(());
				}
				self.merge_pending_patch(patch)?;
			}
		}
		Ok(())
	}
	/// Reconcile `mention_roles` and `mention_everyone` on an existing row without altering `MessagePatch`.
	pub fn update_message_mentions(
		&mut self,
		id: Id,
		mention_roles: Vec<Id>,
		mention_everyone: bool,
	) -> Result<(), &'static str> {
		if !model::valid_mention_roles(&mention_roles) {
			return Err("Message patch exceeds capacity");
		}
		if self.deleted.contains(&id) {
			return Ok(());
		}
		let changed = match self.messages.get(&id).and_then(Option::as_ref) {
			Some(message) => {
				message.mention_roles != mention_roles
					|| message.mention_everyone != mention_everyone
			}
			None => return Ok(()),
		};
		if !changed {
			return Ok(());
		}
		if self.loading && self.changed.len() >= MAX_MUTATIONS && !self.changed.contains(&id) {
			return Err("Reconciliation capacity exceeded; reload required");
		}
		let current_row_bytes = self.row_bytes();
		let Some(Some(message)) = self.messages.get_mut(&id) else {
			return Ok(());
		};
		let before = message.bytes();
		let old_roles = std::mem::replace(&mut message.mention_roles, mention_roles);
		let old_everyone = std::mem::replace(&mut message.mention_everyone, mention_everyone);
		let after = message.bytes();
		if !Self::valid_message(message) || current_row_bytes - before + after > MAX_BYTES {
			message.mention_roles = old_roles;
			message.mention_everyone = old_everyone;
			return Err("Message exceeds safe capacity");
		}
		message.revision += 1;
		self.bytes = self.bytes - before + after;
		self.remember(id)?;
		Ok(())
	}
	fn merge_pending_patch(&mut self, patch: MessagePatch) -> Result<(), &'static str> {
		let bytes = self.patch_bytes;
		let id = patch.id;
		let merged = match self.patches.get(&id).cloned() {
			Some(mut existing) => {
				if !matches!(patch.poll, Patch::Absent) {
					existing.poll = patch.poll;
				}
				if !matches!(patch.flags, Patch::Absent) {
					existing.flags = patch.flags;
				}
				if !matches!(patch.sticker_items, Patch::Absent) {
					existing.sticker_items = patch.sticker_items;
				}
				if !matches!(patch.components, Patch::Absent) {
					existing.components = patch.components;
				}
				if !matches!(patch.application_id, Patch::Absent) {
					existing.application_id = patch.application_id;
				}
				if !matches!(patch.content, Patch::Absent) {
					existing.content = patch.content;
				}
				if !matches!(patch.reactions, Patch::Absent) {
					existing.reactions = patch.reactions;
				}
				if !matches!(patch.mentions, Patch::Absent) {
					existing.mentions = patch.mentions;
				}
				if matches!(patch.edited, Patch::Value(_))
					|| (matches!(patch.edited, Patch::Null)
						&& !matches!(existing.edited, Patch::Value(_)))
				{
					existing.edited = patch.edited;
				}
				if !matches!(patch.call, Patch::Absent) {
					existing.call = patch.call;
				}
				if !matches!(patch.embeds, Patch::Absent) {
					existing.embeds = patch.embeds;
				}
				if !matches!(patch.attachments, Patch::Absent) {
					existing.attachments = patch.attachments;
				}
				if !matches!(patch.embeds_suppressed, Patch::Absent) {
					existing.embeds_suppressed = patch.embeds_suppressed;
				}
				existing.extra_content.merge(&patch.extra_content);
				existing
			}
			None => patch,
		};
		let replaced = self.patches.get(&id).map_or(0, patch_bytes);
		let next = patch_bytes(&merged);
		if bytes - replaced + next > 1024 * 1024 {
			return Err("Pending patch byte budget exceeded; reload required");
		}
		self.patch_bytes = bytes - replaced + next;
		self.patches.insert(id, merged);
		Ok(())
	}
	pub fn delete(&mut self, id: Id) -> Result<(), &'static str> {
		if self.deleted.len() >= MAX_MUTATIONS && !self.deleted.contains(&id) {
			return Err("Deletion reconciliation capacity exceeded; reload required");
		}
		self.remember(id)?;
		self.deleted.insert(id);
		self.member_changes.remove(&id);
		if !self.preserve_deleted_messages {
			self.discard_preserved(id);
		}
		if let Some(old) = self.patches.remove(&id) {
			self.patch_bytes -= patch_bytes(&old);
		}
		Ok(())
	}
	pub fn clear(&mut self) {
		*self = Self::default();
	}
	/// Change the reading range within the same channel without forgetting known
	/// deletions. Use `clear` when changing channel/session ownership instead.
	pub fn clear_window_preserving_deletions(&mut self) {
		let deleted = std::mem::take(&mut self.deleted);
		*self = Self {
			deleted,
			preserve_deleted_messages: self.preserve_deleted_messages,
			..Self::default()
		};
	}
	pub fn set_reactions(
		&mut self,
		id: Id,
		reactions: Option<Vec<model::Reaction>>,
	) -> Result<(), &'static str> {
		if reactions
			.as_ref()
			.is_some_and(|r| !model::valid_reactions(r))
		{
			return Err("Reaction data exceeds safe capacity");
		}
		if self.is_deleted(id) {
			return Ok(());
		}
		// Take the footprint before borrowing a live row mutably.
		let retained = self.row_bytes();
		let Some(message) = self.messages.get_mut(&id).and_then(Option::as_mut) else {
			return Ok(());
		};
		let old = message.bytes();
		let new = reactions.as_ref().map_or(0, |r| {
			model::reaction_bytes(r)
				+ r.capacity().saturating_sub(r.len()) * size_of::<model::Reaction>()
		});
		let previous = message.reactions.as_ref().map_or(0, |r| {
			model::reaction_bytes(r)
				+ r.capacity().saturating_sub(r.len()) * size_of::<model::Reaction>()
		});
		if retained - previous + new > MAX_BYTES {
			return Err("Reaction data exceeds timeline capacity");
		}
		message.reactions = reactions;
		message.revision += 1;
		self.bytes = self.bytes - old + message.bytes();
		Ok(())
	}
}
fn tree_bytes<T>(len: usize) -> usize {
	if len == 0 {
		0
	} else {
		// Charge node occupancy slack plus a root, with child/parent pointer space.
		(len + 11) * 3 * (size_of::<T>() + 2 * size_of::<usize>())
	}
}
fn patch_bytes(patch: &MessagePatch) -> usize {
	let content = match &patch.content {
		Patch::Value(value) => value.capacity(),
		_ => 0,
	};
	size_of::<MessagePatch>()
		+ match &patch.poll {
			Patch::Value(Some(poll)) => poll.bytes(),
			_ => 0,
		} + content
		+ match &patch.sticker_items {
			Patch::Value(s) => model::sticker_bytes(s),
			_ => 0,
		} + match &patch.components {
		Patch::Value(c) => model::component_bytes(c),
		_ => 0,
	} + match &patch.reactions {
		Patch::Value(r) => {
			model::reaction_bytes(r)
				+ r.capacity().saturating_sub(r.len()) * size_of::<model::Reaction>()
		}
		_ => 0,
	} + match &patch.mentions {
		Patch::Value(users) => model::mention_bytes(users),
		_ => 0,
	} + match &patch.call {
		Patch::Value(call) => call.bytes(),
		_ => 0,
	} + match &patch.embeds {
		Patch::Value(value) => {
			model::embed_bytes(value)
				+ value.capacity().saturating_sub(value.len()) * size_of::<model::Embed>()
		}
		_ => 0,
	} + match &patch.attachments {
		Patch::Value(value) => {
			model::attachment_bytes(value)
				+ value.capacity().saturating_sub(value.len()) * size_of::<model::Attachment>()
		}
		_ => 0,
	}
}
// Reuse ordinary edit allocations, but do not retain a large field after it shrinks.
// The fourfold / 1 KiB hysteresis avoids reallocating on small or oscillating edits.
fn oversized_capacity(capacity: usize, len: usize, item_size: usize) -> bool {
	capacity.saturating_mul(item_size) > 1024 && capacity > len.saturating_mul(4)
}
fn clone_compact_vec<T: Clone>(target: &mut Vec<T>, source: &Vec<T>) {
	if source.is_empty() {
		*target = Vec::new();
	} else if oversized_capacity(target.capacity(), source.len(), size_of::<T>()) {
		*target = source.clone();
	} else {
		target.clone_from(source);
	}
}
/// Apply a previously bounded patch (the caller must validate component and payload limits).
pub fn apply_patch(message: &mut Message, patch: &MessagePatch) {
	if matches!(patch.edited,Patch::Value(new) if message.edited_at.is_some_and(|old|new<old)) {
		return;
	}
	match &patch.mentions {
		Patch::Value(users) => clone_compact_vec(&mut message.mentions, users),
		Patch::Null => message.mentions = Vec::new(),
		Patch::Absent => {}
	}
	match &patch.reactions {
		Patch::Absent => {}
		Patch::Null => message.reactions = Some(vec![]),
		Patch::Value(r) => message.reactions = Some(r.clone()),
	}
	let was_wrapper_suppressed = message.flags & 4 != 0;
	match patch.flags {
		Patch::Value(flags) => {
			message.flags = flags;
			message.ephemeral = flags & 64 != 0;
		}
		Patch::Null => {
			message.flags = 0;
			message.ephemeral = false;
		}
		Patch::Absent => {}
	}
	// Gateway updates describe the outer message, never edits to its frozen snapshot, except
	// `SUPPRESS_EMBEDS` on the outer wrapper.
	if message.forwarded {
		match patch.embeds_suppressed {
			Patch::Value(true) => message.embeds_suppressed = true,
			Patch::Value(false) | Patch::Null if was_wrapper_suppressed => {
				message.embeds_suppressed = false;
			}
			_ => {}
		}
		message.revision += 1;
		return;
	}
	match &patch.poll {
		Patch::Absent => {}
		Patch::Null => message.poll = None,
		Patch::Value(value) => {
			let mut value = value.clone();
			if let (Some(next), Some(previous)) = (&mut value, &message.poll) {
				next.retain_results(previous);
			}
			message.poll = value;
		}
	}
	match &patch.sticker_items {
		Patch::Value(s) => clone_compact_vec(&mut message.sticker_items, s),
		Patch::Null => message.sticker_items = Vec::new(),
		Patch::Absent => {}
	}
	match &patch.components {
		Patch::Value(c) => clone_compact_vec(&mut message.components, c),
		Patch::Null => message.components = Vec::new(),
		Patch::Absent => {}
	}
	match &patch.application_id {
		Patch::Value(id) => message.application_id = Some(*id),
		Patch::Null => message.application_id = None,
		Patch::Absent => {}
	}
	match &patch.content {
		Patch::Value(s) => {
			if s.is_empty() || oversized_capacity(message.content.capacity(), s.len(), 1) {
				message.content = s.clone();
			} else {
				message.content.clone_from(s);
			}
		}
		Patch::Null => message.content = String::new(),
		Patch::Absent => {}
	}
	match &patch.edited {
		Patch::Value(at) => {
			message.edited = true;
			message.edited_at = Some(*at);
		}
		Patch::Null => {
			// Discord never un-edits a message; a partial unfurl/flag update can include
			// `"edited_timestamp": null` without erasing an earlier edit.
			if !message.edited {
				message.edited_at = None;
			}
		}
		Patch::Absent => {}
	}
	match &patch.call {
		Patch::Value(call) => message.call = Some(call.clone()),
		Patch::Null => message.call = None,
		Patch::Absent => {}
	}
	match &patch.embeds {
		Patch::Value(embeds) => clone_compact_vec(&mut message.embeds, embeds),
		Patch::Null => message.embeds = Vec::new(),
		Patch::Absent => {}
	}
	match &patch.attachments {
		Patch::Value(attachments) => clone_compact_vec(&mut message.attachments, attachments),
		Patch::Null => message.attachments = Vec::new(),
		Patch::Absent => {}
	}
	match patch.embeds_suppressed {
		Patch::Value(suppressed) => message.embeds_suppressed = suppressed,
		Patch::Null => message.embeds_suppressed = false,
		Patch::Absent => {}
	}
	patch.extra_content.apply(&mut message.extra_content);
	message.revision += 1;
}

#[cfg(test)]
mod tests {
	use super::*;
	fn empty_patch(id: u64) -> MessagePatch {
		MessagePatch {
			poll: model::Patch::Absent,
			id: Id(id),
			channel: Id(1),
			sticker_items: Patch::Absent,
			flags: Patch::Absent,
			components: Patch::Absent,
			application_id: Patch::Absent,
			extra_content: Default::default(),
			reactions: Patch::Absent,
			content: Patch::Absent,
			mentions: Patch::Absent,
			edited: Patch::Absent,
			call: Patch::Absent,
			embeds: Patch::Absent,
			embeds_suppressed: Patch::Absent,
			attachments: Patch::Absent,
		}
	}

	#[test]
	fn shrinking_patches_release_excess_capacity_and_preserve_budget_accounting() {
		{
			let mut timeline = Timeline::default();
			let mut row = message(1);
			row.content = "x".repeat(8192);
			row.mentions = Vec::with_capacity(100);
			row.mentions.push(row.author.clone());
			timeline.insert(row, false, false).unwrap();
			let before = timeline.bytes();
			let mut patch = empty_patch(1);
			patch.content = Patch::Value("short".into());
			patch.mentions = Patch::Value(vec![message(1).author]);
			timeline.begin_page(false);
			timeline.patch(patch).unwrap();
			let row = timeline.get(Id(1)).unwrap();
			assert_eq!(row.content, "short");
			assert_eq!(row.content.capacity(), 5);
			assert_eq!(row.mentions.len(), 1);
			assert_eq!(row.mentions.capacity(), 1);
			assert_eq!(timeline.bytes(), row.bytes());
			assert!(before - timeline.bytes() >= 8192 - 5 + 99 * size_of::<model::User>());
			// The smaller allocation must not weaken protection against an older history page.
			timeline.finish_page(vec![message(1)], false).unwrap();
			assert_eq!(timeline.get(Id(1)).unwrap().content, "short");
		}
		{
			for null in [false, true] {
				let mut row = message(1);
				row.content = "x".repeat(8192);
				row.mentions = Vec::with_capacity(100);
				row.sticker_items = Vec::with_capacity(3);
				row.components = Vec::with_capacity(40);
				row.embeds = Vec::with_capacity(10);
				row.attachments = Vec::with_capacity(10);
				let mut patch = empty_patch(1);
				patch.content = if null {
					Patch::Null
				} else {
					Patch::Value(String::new())
				};
				patch.mentions = if null {
					Patch::Null
				} else {
					Patch::Value(vec![])
				};
				patch.sticker_items = if null {
					Patch::Null
				} else {
					Patch::Value(vec![])
				};
				patch.components = if null {
					Patch::Null
				} else {
					Patch::Value(vec![])
				};
				patch.embeds = if null {
					Patch::Null
				} else {
					Patch::Value(vec![])
				};
				patch.attachments = if null {
					Patch::Null
				} else {
					Patch::Value(vec![])
				};
				apply_patch(&mut row, &patch);
				assert!(row.content.is_empty());
				assert_eq!(row.content.capacity(), 0);
				assert_eq!(row.mentions.capacity(), 0);
				assert_eq!(row.sticker_items.capacity(), 0);
				assert_eq!(row.components.capacity(), 0);
				assert_eq!(row.embeds.capacity(), 0);
				assert_eq!(row.attachments.capacity(), 0);
			}
		}
		{
			let mut row = message(1);
			row.content = "x".repeat(8192);
			let pointer = row.content.as_ptr();
			let mut patch = empty_patch(1);
			apply_patch(&mut row, &patch);
			assert_eq!(row.content.as_ptr(), pointer);
			patch.content = Patch::Value("y".repeat(4096));
			patch.edited = Patch::Value(2);
			apply_patch(&mut row, &patch);
			assert_eq!(row.content.as_ptr(), pointer);
			assert_eq!(row.content.capacity(), 8192);
			patch.content = Patch::Null;
			patch.edited = Patch::Value(1);
			apply_patch(&mut row, &patch);
			assert_eq!(row.content.len(), 4096);
			assert_eq!(row.content.as_ptr(), pointer);
		}
	}

	#[test]
	#[ignore = "synthetic release workload; run with --release --ignored --nocapture"]
	fn edited_message_capacity_workload() {
		for source_len in [64, 7000] {
			let mut samples = Vec::new();
			let mut retained = (0, 0, 0);
			for sample in 0..6 {
				let mut elapsed = std::time::Duration::ZERO;
				for _ in 0..100 {
					let mut timeline = Timeline::default();
					for id in 1..=MAX_MESSAGES as u64 {
						let mut row = message(id);
						row.content = "x".repeat(source_len);
						timeline.insert(row, false, false).unwrap();
					}
					assert_eq!(timeline.len(), MAX_MESSAGES);
					let before = timeline.bytes();
					let patches: Vec<_> = (1..=MAX_MESSAGES as u64)
						.map(|id| {
							let mut patch = empty_patch(id);
							patch.content = Patch::Value("edited".into());
							patch
						})
						.collect();
					let start = std::time::Instant::now();
					for patch in patches {
						std::hint::black_box(&mut timeline).patch(patch).unwrap();
					}
					elapsed += start.elapsed();
					assert_eq!(timeline.len(), MAX_MESSAGES);
					assert!(timeline.iter().all(|row| row.content == "edited"));
					retained = (
						before,
						timeline.bytes(),
						timeline
							.iter()
							.map(|row| row.content.capacity())
							.sum::<usize>(),
					);
				}
				if sample != 0 {
					samples.push(elapsed.as_secs_f64() * 1_000_000.0 / 100.0);
				}
			}
			samples.sort_by(f64::total_cmp);
			eprintln!(
				"edited_message_capacity {source_len}->6 bytes: 500 rows; before {} / after {} estimated bytes; content capacity {}; median {:.3} us per 500 edits; five samples {samples:?}",
				retained.0, retained.1, retained.2, samples[2]
			);
		}
	}

	#[test]
	fn forwarded_snapshot_survives_outer_body_updates() {
		let mut original = message(1);
		original.forwarded = true;
		original.embeds = vec![model::Embed {
			title: Some("Frozen embed".into()),
			..Default::default()
		}];
		let mut timeline = Timeline::default();
		timeline.insert(original.clone(), false, false).unwrap();
		timeline
			.patch(MessagePatch {
				poll: model::Patch::Absent,
				flags: Patch::Absent,
				sticker_items: Patch::Absent,
				components: Patch::Absent,
				application_id: Patch::Absent,
				id: Id(1),
				channel: Id(1),
				content: Patch::Value(String::new()),
				mentions: Patch::Absent,
				reactions: Patch::Value(vec![]),
				edited: Patch::Absent,
				call: Patch::Absent,
				embeds: Patch::Null,
				attachments: Patch::Null,
				embeds_suppressed: Patch::Null,
				extra_content: Default::default(),
			})
			.unwrap();
		let updated = timeline.get(Id(1)).unwrap();
		assert!(updated.forwarded);
		assert_eq!(updated.content, original.content);
		assert_eq!(updated.embeds, original.embeds);
		assert!(updated.revision > original.revision);
	}

	#[test]
	fn explicit_deleted_references_remove_targets_in_both_arrival_orders() {
		{
			for source_first in [false, true] {
				let mut timeline = Timeline::default();
				let mut source = message(100);
				source.reply_to = Some(Id(50));
				source.kind = 19;
				source.reply_deleted = true;
				if !source_first {
					timeline.insert(message(50), false, false).unwrap();
				}
				timeline.insert(source.clone(), false, false).unwrap();
				if source_first {
					timeline.insert(message(50), false, false).unwrap();
				}
				assert!(timeline.is_deleted(Id(50)));
				assert!(timeline.get(Id(50)).is_none());
				assert!(timeline.get(Id(100)).unwrap().reply_deleted);
				source.reply_deleted = false; // Older/partial service knowledge cannot undo deletion.
				timeline.insert(source, false, false).unwrap();
				assert!(timeline.get(Id(100)).unwrap().reply_deleted);
				timeline.clear_window_preserving_deletions();
				timeline.insert(message(50), false, false).unwrap();
				assert!(timeline.get(Id(50)).is_none());
			}
			let mut timeline = Timeline::default();
			let mut source = message(100);
			source.reply_to = Some(Id(50));
			timeline.insert(source.clone(), false, false).unwrap();
			let revision = timeline.get(Id(100)).unwrap().revision;
			source.kind = 19;
			source.reply_deleted = true;
			timeline.insert(source, false, false).unwrap();
			assert_eq!(timeline.get(Id(100)).unwrap().revision, revision + 1);
			for target in [None, Some(Id(0)), Some(Id(100)), Some(Id(101))] {
				let mut invalid = message(100);
				invalid.kind = 19;
				invalid.reply_deleted = true;
				invalid.reply_to = target;
				assert!(Timeline::default().insert(invalid, false, false).is_err());
			}
		}
		{
			let mut timeline = Timeline::default();
			timeline.delete(Id(50)).unwrap();
			for (id, kind, target, expected) in [
				(100, 0, 50, false),
				(101, 19, 50, true),
				(102, 23, 50, true),
				(40, 19, 50, false),
			] {
				let mut source = message(id);
				source.kind = kind;
				source.reply_to = Some(Id(target));
				timeline.insert(source, false, false).unwrap();
				let loaded = timeline.get(Id(id)).unwrap();
				assert_eq!(loaded.kind, kind);
				assert_eq!(loaded.reply_deleted, expected);
				assert!(Timeline::valid_message(loaded));
			}
			let mut source = message(200);
			source.kind = 23;
			source.reply_to = Some(Id(60));
			timeline.insert(source.clone(), false, false).unwrap();
			source.reply_deleted = true;
			timeline.observe_deleted_reference(&source).unwrap();
			assert_eq!(timeline.get(Id(200)).unwrap().kind, 23);
			assert!(timeline.get(Id(200)).unwrap().reply_deleted);
			assert!(timeline.is_deleted(Id(60)));
		}
	}
	#[test]
	fn same_channel_range_reset_keeps_only_bounded_deletion_guards() {
		let mut timeline = Timeline::default();
		timeline.insert(message(100), false, false).unwrap();
		timeline.begin_page(false);
		for id in 1..=MAX_MUTATIONS as u64 {
			timeline.delete(Id(id)).unwrap();
		}
		let retained = timeline.retained_bytes();
		timeline.clear_window_preserving_deletions();
		assert_eq!(timeline.row_count(), 0);
		assert_eq!(timeline.bytes(), 0);
		assert!(timeline.retained_bytes() < retained);
		assert!(timeline.is_deleted(Id(100)));
		assert!(!timeline.is_deleted(Id(2000)));
		timeline.begin_page(true);
		timeline.finish_page(vec![message(100)], true).unwrap();
		assert_eq!(timeline.row_count(), 0);
		assert!(timeline.delete(Id(2000)).is_err()); // Reset does not defeat guard cap.
		timeline.clear();
		assert!(!timeline.is_deleted(Id(100)));
		timeline.insert(message(100), false, false).unwrap();
		assert_eq!(timeline.row_count(), 1);
	}
	#[test]
	fn identity_updates_keep_reconciliation_state_only_while_loading() {
		let mut timeline = Timeline::default();
		let mut update = model::MemberIdentity {
			global_name: model::GlobalNameUpdate::Unchanged,
			guild: Id(10),
			user: Id(2),
			profile: None,
			avatar: Patch::Absent,
			nick: Patch::Value("Synthetic Nick".into()),
			roles: Patch::Absent,
			departed: false,
		};
		for id in 1..=MAX_MESSAGES as u64 * 3 {
			timeline.insert(message(id), true, false).unwrap();
			timeline.apply_author_identity(&update);
		}
		assert_eq!(timeline.row_count(), MAX_MESSAGES);
		assert!(timeline.changed.is_empty());

		let id = Id(MAX_MESSAGES as u64 * 3);
		timeline.begin_page(false);
		update.nick = Patch::Value("New Nick".into());
		timeline.apply_author_identity(&update);
		assert!(timeline.member_changes.contains_key(&id));
		let mut stale = message(id.0);
		stale.author_nick = Some("Old Nick".into());
		stale.content = "Updated message body".into();
		timeline.finish_page(vec![stale], false).unwrap();
		assert_eq!(
			timeline.get(id).unwrap().author_nick.as_deref(),
			Some("New Nick")
		);
		assert_eq!(timeline.get(id).unwrap().content, "Updated message body");
		assert!(timeline.member_changes.is_empty());
	}

	#[test]
	fn member_list_updates_survive_an_older_in_flight_page() {
		for older in [false, true] {
			let mut timeline = Timeline::default();
			let mut original = message(1);
			original.author_nick = Some("Old Nick".into());
			original.author_roles = vec![Id(10)];
			timeline.insert(original.clone(), false, false).unwrap();
			timeline.begin_page(older);
			assert!(timeline.apply_author_membership(Id(2), &[Id(20)], Some("New Nick")));
			original.content = "Updated message body".into();
			timeline.finish_page(vec![original], older).unwrap();
			let actual = timeline.get(Id(1)).unwrap();
			assert_eq!(actual.author_nick.as_deref(), Some("New Nick"));
			assert_eq!(actual.author_roles, vec![Id(20)]);
			assert_eq!(actual.content, "Updated message body");
		}
	}

	#[test]
	fn member_snapshot_profile_survives_an_older_in_flight_page() {
		for older in [false, true] {
			let mut timeline = Timeline::default();
			let mut original = message(1);
			original.author.name = "Old Display".into();
			original.author.username = Some("old_account".into());
			original.author.avatar = Some("0123456789abcdef0123456789abcdef".into());
			let mut profile = original.author.clone();
			profile.name = "New Display".into();
			profile.username = Some("new_account".into());
			profile.avatar = None;
			timeline.insert(original.clone(), false, false).unwrap();
			timeline.begin_page(older);
			assert!(timeline.apply_author_membership_with_profile(Id(2), &[], None, &profile));
			original.content = "New message body".into();
			timeline.finish_page(vec![original], older).unwrap();
			let actual = timeline.get(Id(1)).unwrap();
			assert_eq!(actual.author.name, "New Display");
			assert_eq!(actual.author.username.as_deref(), Some("new_account"));
			assert!(actual.author.avatar.is_some());
			assert_eq!(actual.content, "New message body");
		}
	}

	#[test]
	fn partial_profile_preserves_existing_author_artwork() {
		let mut timeline = Timeline::default();
		let mut row = message(1);
		row.author.avatar = Some("0123456789abcdef0123456789abcdef".into());
		row.author.member_avatar = Some(Box::new(model::GuildAvatar {
			guild: Id(10),
			hash: Some("fedcba9876543210fedcba9876543210".into()),
		}));
		let mut profile = row.author.clone();
		profile.name = "Updated Name".into();
		profile.avatar = None;
		profile.member_avatar = None;
		timeline.insert(row, false, false).unwrap();
		timeline.apply_author_identity(&model::MemberIdentity {
			global_name: model::GlobalNameUpdate::Set,
			guild: Id(10),
			user: Id(2),
			profile: Some(profile),
			avatar: Patch::Absent,
			nick: Patch::Absent,
			roles: Patch::Absent,
			departed: false,
		});
		let author = &timeline.get(Id(1)).unwrap().author;
		assert_eq!(author.name, "Updated Name");
		assert!(author.avatar.is_some());
		assert!(author.member_avatar.as_ref().unwrap().hash.is_some());
	}

	#[test]
	fn identity_clears_survive_history_without_discarding_its_body() {
		let mut timeline = Timeline::default();
		let mut row = message(1);
		row.author_nick = Some("Old Nick".into());
		row.author_roles = vec![Id(10)];
		row.author.member_avatar = Some(Box::new(model::GuildAvatar {
			guild: Id(10),
			hash: Some("fedcba9876543210fedcba9876543210".into()),
		}));
		timeline.insert(row.clone(), false, false).unwrap();
		timeline.begin_page(false);
		timeline.apply_author_identity(&model::MemberIdentity {
			global_name: model::GlobalNameUpdate::Unchanged,
			guild: Id(10),
			user: Id(2),
			profile: None,
			avatar: Patch::Null,
			nick: Patch::Null,
			roles: Patch::Value(vec![]),
			departed: false,
		});
		row.content = "Updated message body".into();
		timeline.finish_page(vec![row], false).unwrap();
		let actual = timeline.get(Id(1)).unwrap();
		assert_eq!(actual.content, "Updated message body");
		assert!(actual.author_nick.is_none());
		assert!(actual.author_roles.is_empty());
		assert!(actual.author.member_avatar.as_ref().unwrap().hash.is_none());
	}

	#[test]
	fn member_reconciliation_updates_only_changed_fields_and_stays_bounded() {
		for update_nick in [false, true] {
			let mut timeline = Timeline::default();
			let mut original = message(1);
			original.author_nick = Some("Old Nick".into());
			original.author_roles = vec![Id(10)];
			timeline.insert(original.clone(), false, false).unwrap();
			timeline.begin_page(false);
			if update_nick {
				timeline.apply_author_membership(Id(2), &[Id(10)], Some("New Nick"));
				original.author_roles = vec![Id(30)];
			} else {
				timeline.apply_author_membership(Id(2), &[Id(20)], None);
				original.author_nick = Some("Page Nick".into());
			}
			timeline
				.seed_cached_page(vec![original.clone()], true)
				.unwrap();
			let mut range = timeline.history_range(&[Id(1)]).unwrap();
			original.content = "Page body".into();
			for target in [&mut timeline, &mut range] {
				target.finish_page(vec![original.clone()], false).unwrap();
				let actual = target.get(Id(1)).unwrap();
				assert_eq!(actual.content, "Page body");
				assert_eq!(
					actual.author_nick.as_deref(),
					Some(if update_nick { "New Nick" } else { "Page Nick" })
				);
				assert_eq!(
					actual.author_roles,
					vec![Id(if update_nick { 30 } else { 20 })]
				);
				assert!(target.member_changes.is_empty());
			}
		}

		let mut timeline = Timeline::default();
		timeline.insert(message(1), false, false).unwrap();
		timeline.begin_page(false);
		timeline.apply_author_membership(Id(2), &[], Some("New Nick"));
		timeline.finish_page(vec![], false).unwrap();
		assert!(timeline.get(Id(1)).is_none());

		let mut timeline = Timeline::default();
		timeline.begin_page(false);
		for id in 1..=MAX_MESSAGES as u64 * 3 {
			timeline.insert(message(id), false, false).unwrap();
			timeline.apply_author_membership(Id(2), &[], Some("New Nick"));
			assert!(timeline.member_changes.len() <= MAX_MESSAGES);
		}
		timeline.cancel_page();
		assert!(timeline.member_changes.is_empty());
	}

	#[test]
	fn retained_estimate_charges_rows_mutation_guards_and_pending_patch_capacity() {
		let mut timeline = Timeline::default();
		let empty = timeline.retained_bytes();
		timeline.insert(message(1), false, false).unwrap();
		assert!(timeline.retained_bytes() > empty + timeline.bytes());
		timeline.begin_page(false);
		timeline.delete(Id(2)).unwrap(); // A guard without a loaded row.
		let guarded = timeline.retained_bytes();
		assert_eq!(timeline.row_count(), 1);
		let mut content = String::with_capacity(8192);
		content.push_str("Pending patch");
		timeline
			.patch(MessagePatch {
				poll: model::Patch::Absent,
				flags: Patch::Absent,
				sticker_items: Patch::Absent,
				components: Patch::Absent,
				application_id: Patch::Absent,
				id: Id(3),
				channel: Id(1),
				content: Patch::Value(content),
				extra_content: Default::default(),
				reactions: Patch::Absent,
				mentions: Patch::Absent,
				edited: Patch::Absent,
				call: Patch::Absent,
				embeds: Patch::Absent,
				attachments: Patch::Absent,
				embeds_suppressed: Patch::Absent,
			})
			.unwrap();
		assert!(timeline.retained_bytes() >= guarded + 8192);
		let pending = timeline.retained_bytes();
		timeline.cancel_page();
		assert!(timeline.retained_bytes() < pending);
		assert!(timeline.retained_bytes() > empty);
		assert!(timeline.deleted.contains(&Id(2)));
		timeline.clear();
		assert_eq!(timeline.retained_bytes(), empty);
	}
	#[test]
	fn deleted_rows_keep_payloads_reject_late_content_and_hide_from_get() {
		{
			let mut timeline = Timeline::default();
			timeline.set_preserve_deleted_messages(true);
			let mut loaded = message(10);
			loaded.content = "x".repeat(64 * 1024);
			loaded.author.name = "Synthetic author".repeat(20);
			loaded.mentions = vec![loaded.author.clone()];
			loaded.embeds = vec![model::Embed {
				title: Some("Synthetic embed".into()),
				..Default::default()
			}];
			loaded.attachments = vec![model::Attachment {
				duration_ms: None,
				waveform: Vec::new(),
				id: Id(20),
				filename: "SPOILER_synthetic.png".into(),
				description: Some("Synthetic attachment".into()),
				content_type: Some("image/png".into()),
				size: 100,
				spoiler: true,
				media: model::EmbedMedia {
					url: Some("https://cdn.discordapp.com/attachments/1/20/synthetic.png".into()),
					..Default::default()
				},
			}];
			timeline.insert(loaded, false, false).unwrap();
			let positions = timeline.row_ids().collect::<Vec<_>>();
			let retained_bytes = timeline.bytes();
			assert!(retained_bytes > 64 * 1024);
			timeline.begin_page(false);
			timeline.delete(Id(10)).unwrap();
			timeline.delete(Id(10)).unwrap();
			timeline.delete(Id(5)).unwrap(); // Never loaded: guard only, no fabricated row.
			assert_eq!(timeline.row_ids().collect::<Vec<_>>(), positions);
			assert_eq!(timeline.row_count(), 1);
			assert!(timeline.messages[&Id(10)].is_some());
			assert!(timeline.get_display(Id(10)).is_some());
			assert!(timeline.get(Id(10)).is_none());
			assert_eq!(timeline.len(), 0);
			assert!(timeline.is_empty());
			assert_eq!(timeline.iter().count(), 0);
			assert_eq!(timeline.display_iter().count(), 1);
			assert_eq!(timeline.bytes(), retained_bytes);
			timeline
				.patch(MessagePatch {
					poll: model::Patch::Absent,
					flags: Patch::Absent,
					sticker_items: Patch::Absent,
					components: Patch::Absent,
					application_id: Patch::Absent,
					id: Id(10),
					channel: Id(1),
					content: Patch::Value("late body".into()),
					extra_content: Default::default(),
					reactions: Patch::Absent,
					mentions: Patch::Absent,
					edited: Patch::Absent,
					call: Patch::Absent,
					embeds: Patch::Absent,
					attachments: Patch::Absent,
					embeds_suppressed: Patch::Absent,
				})
				.unwrap();
			timeline
				.finish_page(vec![message(5), message(10)], false)
				.unwrap();
			timeline.insert(message(10), true, false).unwrap();
			timeline.insert(message(10), false, false).unwrap();
			timeline.set_reactions(Id(10), Some(Vec::new())).unwrap();
			assert_eq!(timeline.row_ids().collect::<Vec<_>>(), positions);
			assert_eq!(timeline.bytes(), retained_bytes);
			assert!(timeline.patches.is_empty());
			timeline.begin_page(true);
			timeline.finish_page(vec![message(4)], true).unwrap();
			assert_eq!(timeline.row_ids().collect::<Vec<_>>(), [Id(4), Id(10)]);
			timeline.begin_page(false);
			timeline
				.finish_page(vec![message(10), message(11)], false)
				.unwrap();
			assert_eq!(timeline.row_ids().collect::<Vec<_>>(), [Id(10), Id(11)]);
			assert!(timeline.get(Id(10)).is_none());
			assert!(timeline.get_display(Id(10)).is_some());
			timeline.clear();
			assert_eq!(timeline.row_count(), 0);
			timeline.insert(message(10), false, false).unwrap();
			assert_eq!(timeline.len(), 1);
		}
		{
			let mut timeline = Timeline::default();
			for id in 1001..=1500 {
				timeline.insert(message(id), false, false).unwrap();
			}
			timeline.delete(Id(1001)).unwrap();
			timeline.delete(Id(1500)).unwrap();
			assert_eq!(timeline.len(), 498);
			assert_eq!(timeline.row_count(), MAX_MESSAGES);
			timeline.insert(message(1501), true, false).unwrap();
			assert_eq!(timeline.row_ids().next(), Some(Id(1002)));
			assert_eq!(timeline.len(), 499);
			timeline.begin_page(true);
			timeline.finish_page(vec![message(1000)], true).unwrap();
			assert_eq!(timeline.row_ids().next_back(), Some(Id(1500)));
			assert!(timeline.get(Id(1500)).is_none());
			timeline.begin_page(true);
			timeline.finish_page(vec![message(999)], true).unwrap();
			assert_eq!(timeline.row_ids().next_back(), Some(Id(1499)));
			assert_eq!(timeline.len(), MAX_MESSAGES);
			timeline.insert(message(1500), false, false).unwrap();
			assert_eq!(timeline.row_ids().next_back(), Some(Id(1499)));
			timeline.begin_page(false);
			timeline.cancel_page();
			for id in 2000..2100 {
				let mut large = message(id);
				large.content = "x".repeat(64 * 1024);
				timeline.insert(large, true, false).unwrap();
				if id % 3 == 0 {
					timeline.delete(Id(id)).unwrap();
				}
				assert!(timeline.row_count() <= MAX_MESSAGES);
				assert!(timeline.row_bytes() <= MAX_BYTES);
				assert_eq!(timeline.len(), timeline.iter().count());
			}
			assert!(timeline.row_count() < MAX_MESSAGES);
			assert!(timeline.row_count() > timeline.len());
		}
		{
			let mut timeline = Timeline::default();
			timeline.insert(message(5000), false, false).unwrap();
			for id in 1..=MAX_MUTATIONS as u64 {
				timeline.delete(Id(id)).unwrap();
			}
			assert_eq!(timeline.row_ids().collect::<Vec<_>>(), [Id(5000)]);
			assert_eq!(timeline.deleted.len(), MAX_MUTATIONS);
			timeline.delete(Id(1)).unwrap();
			assert!(timeline.delete(Id(5000)).is_err());
			assert!(timeline.get(Id(5000)).is_some());
			timeline.clear();
			timeline.insert(message(5000), false, false).unwrap();
			timeline.delete(Id(5000)).unwrap();
			assert_eq!(timeline.row_count(), 1);
			assert!(timeline.is_empty());
		}
	}

	#[test]
	fn page_membership_preserves_original_and_explicit_values() {
		{
			for older in [false, true] {
				let mut timeline = Timeline::default();
				for id in 1..=3 {
					let mut row = message(id);
					row.author_roles = vec![Id(10)];
					row.author_nick = Some("Original nickname".into());
					timeline.insert(row, false, false).unwrap();
				}
				timeline.begin_page(older);
				let mut explicit = message(2);
				explicit.author_roles = vec![Id(20)];
				explicit.author_nick = Some("Explicit nickname".into());
				let mut duplicate = explicit.clone();
				duplicate.id = Id(3);
				timeline
					.finish_page(vec![message(1), explicit, duplicate, message(3)], older)
					.unwrap();
				for id in [1, 3] {
					let row = timeline.get(Id(id)).unwrap();
					assert_eq!(row.author_roles, [Id(10)]);
					assert_eq!(row.author_nick.as_deref(), Some("Original nickname"));
				}
				let row = timeline.get(Id(2)).unwrap();
				assert_eq!(row.author_roles, [Id(20)]);
				assert_eq!(row.author_nick.as_deref(), Some("Explicit nickname"));
			}
			let mut timeline = Timeline::default();
			for id in 100..164 {
				let mut row = message(id);
				row.content = "x".repeat(64 * 1024);
				row.author_roles = vec![Id(10)];
				row.author_nick = Some("Original nickname".into());
				timeline.insert(row, false, false).unwrap();
			}
			timeline.begin_page(true);
			let mut first = message(1);
			first.content = "x".repeat(64 * 1024);
			// First evict the highest ID, then free bytes before reinserting it.
			timeline
				.finish_page(vec![first, message(1), message(163)], true)
				.unwrap();
			let row = timeline.get(Id(163)).unwrap();
			assert_eq!(row.author_roles, [Id(10)]);
			assert_eq!(row.author_nick.as_deref(), Some("Original nickname"));
		}
		{
			let update = |extra_content| MessagePatch {
				poll: model::Patch::Absent,
				flags: Patch::Absent,
				sticker_items: Patch::Absent,
				components: Patch::Absent,
				application_id: Patch::Absent,
				id: Id(1),
				channel: Id(1),
				extra_content,
				reactions: Patch::Absent,
				content: Patch::Absent,
				mentions: Patch::Absent,
				edited: Patch::Absent,
				call: Patch::Absent,
				embeds: Patch::Absent,
				embeds_suppressed: Patch::Absent,
				attachments: Patch::Absent,
			};
			let sticker = model::Sticker {
				id: Id(90),
				name: "Wave".into(),
				description: String::new(),
				tags: String::new(),
				format_type: 1,
				guild_id: None,
				pack_id: None,
				available: true,
			};
			let mut sticker_timeline = Timeline::default();
			sticker_timeline.begin_page(false);
			let mut sticker_patch = update(Default::default());
			sticker_patch.sticker_items = Patch::Value(vec![sticker.clone()]);
			sticker_timeline.patch(sticker_patch).unwrap();
			sticker_timeline.patch(update(Default::default())).unwrap();
			sticker_timeline
				.finish_page(vec![message(1)], false)
				.unwrap();
			assert_eq!(
				sticker_timeline.get(Id(1)).unwrap().sticker_items,
				vec![sticker]
			);
			let mut clear = update(Default::default());
			clear.sticker_items = Patch::Null;
			sticker_timeline.patch(clear).unwrap();
			assert!(
				sticker_timeline
					.get(Id(1))
					.unwrap()
					.sticker_items
					.is_empty()
			);
			let mut original = message(1);
			original.extra_content.sticker_items = true;
			original.extra_content.poll = true;
			let mut timeline = Timeline::default();
			timeline.begin_page(false);
			timeline
				.patch(update(model::ExtraContentPatch {
					components: Patch::Value(true),
					..Default::default()
				}))
				.unwrap();
			timeline
				.patch(update(model::ExtraContentPatch {
					poll: Patch::Null,
					components_v2: Patch::Value(true),
					..Default::default()
				}))
				.unwrap();
			timeline
				.patch(update(model::ExtraContentPatch {
					components: Patch::Value(false),
					..Default::default()
				}))
				.unwrap();
			timeline.finish_page(vec![original.clone()], false).unwrap();
			let current = timeline.get(Id(1)).unwrap();
			assert!(!current.extra_content.poll && !current.extra_content.components);
			assert!(current.extra_content.sticker_items && current.extra_content.components_v2);

			timeline.begin_page(false);
			timeline
				.patch(update(model::ExtraContentPatch {
					sticker_items: Patch::Null,
					stickers: Patch::Value(true),
					..Default::default()
				}))
				.unwrap();
			timeline
				.patch(update(model::ExtraContentPatch {
					components_v2: Patch::Null,
					..Default::default()
				}))
				.unwrap();
			timeline.finish_page(vec![original], false).unwrap();
			let current = timeline.get(Id(1)).unwrap();
			assert_eq!(
				current.extra_content,
				model::ExtraContent {
					stickers: true,
					..Default::default()
				}
			);
			let mut cleared = update(model::ExtraContentPatch {
				stickers: Patch::Null,
				..Default::default()
			});
			cleared.edited = Patch::Value(10);
			timeline.patch(cleared).unwrap();
			let mut stale = update(model::ExtraContentPatch {
				poll: Patch::Value(true),
				..Default::default()
			});
			stale.edited = Patch::Value(9);
			timeline.patch(stale).unwrap();
			assert!(!timeline.get(Id(1)).unwrap().extra_content.any());

			let mut replacement = timeline.get(Id(1)).unwrap().clone();
			let before = replacement.revision;
			replacement.extra_content.components = true;
			timeline.insert(replacement, true, false).unwrap();
			assert_eq!(timeline.get(Id(1)).unwrap().revision, before + 1);
			let mut replacement = timeline.get(Id(1)).unwrap().clone();
			replacement.unsupported = true;
			timeline.insert(replacement.clone(), true, false).unwrap();
			assert_eq!(timeline.get(Id(1)).unwrap().revision, before + 2);
			timeline.begin_page(false);
			timeline.delete(Id(1)).unwrap();
			timeline
				.patch(update(model::ExtraContentPatch {
					poll: Patch::Value(true),
					..Default::default()
				}))
				.unwrap();
			timeline.finish_page(vec![replacement], false).unwrap();
			assert!(timeline.is_empty());
			assert!(timeline.get_display(Id(1)).is_none());
			assert_eq!(timeline.bytes(), 0);
		}
	}

	#[test]
	#[ignore = "synthetic release benchmark; run with --release --ignored --nocapture"]
	fn page_membership_benchmark() {
		for mode in ["recent", "older", "append"] {
			let mut samples = Vec::new();
			for sample in 0..6 {
				let mut elapsed = std::time::Duration::ZERO;
				for _ in 0..100 {
					let mut timeline = Timeline::default();
					for id in 1000..1500 {
						let mut row = message(id);
						row.author_roles = (1..=512).map(Id).collect();
						row.author_nick = Some("Synthetic nickname".into());
						timeline.insert(row, false, false).unwrap();
					}
					let older = mode == "older";
					if mode == "append" {
						timeline.begin_append();
					} else {
						timeline.begin_page(older);
					}
					let first = match mode {
						"older" => 950,
						"append" => 1500,
						_ => 1450,
					};
					let items = (first..first + 50).map(message).collect();
					let start = std::time::Instant::now();
					std::hint::black_box(&mut timeline)
						.finish_page(items, older)
						.unwrap();
					elapsed += start.elapsed();
					assert_eq!(
						timeline.get(Id(first)).unwrap().author_roles.len(),
						if mode == "recent" { 512 } else { 0 }
					);
					assert!(timeline.bytes() <= MAX_BYTES);
				}
				if sample != 0 {
					samples.push(elapsed.as_secs_f64() * 1_000_000.0 / 100.0);
				}
			}
			samples.sort_by(f64::total_cmp);
			eprintln!(
				"page_membership {mode}: median {:.3} us; five 100-page samples {samples:?}",
				samples[2]
			);
		}
	}

	#[test]
	fn mention_patches_survive_stale_pages_and_release_replaced_users() {
		let mut timeline = Timeline::default();
		let mut original = message(1);
		original.mentions = vec![original.author.clone()];
		timeline.insert(original.clone(), false, false).unwrap();
		let before = timeline.bytes;
		let patch = MessagePatch {
			poll: model::Patch::Absent,
			flags: Patch::Absent,
			sticker_items: Patch::Absent,
			components: Patch::Absent,
			application_id: Patch::Absent,
			extra_content: Default::default(),
			reactions: model::Patch::Absent,
			id: Id(1),
			channel: original.channel,
			content: Patch::Absent,
			mentions: Patch::Value(vec![]),
			edited: Patch::Absent,
			call: Patch::Absent,
			embeds: Patch::Absent,
			embeds_suppressed: Patch::Absent,
			attachments: Patch::Absent,
		};
		timeline.patch(patch.clone()).unwrap();
		assert!(timeline.get(Id(1)).unwrap().mentions.is_empty());
		assert!(timeline.bytes < before);
		timeline.clear();
		timeline.begin_page(false);
		timeline.patch(patch).unwrap();
		timeline.finish_page(vec![original], false).unwrap();
		assert!(timeline.get(Id(1)).unwrap().mentions.is_empty());
	}
	fn message(id: u64) -> Message {
		Message {
			reply_preview: None,
			forward_origin: None,
			call: None,
			poll: None,
			flags: 0,
			sticker_items: vec![],
			components: vec![],
			application_id: None,
			ephemeral: false,
			reactions: Some(vec![]),
			id: Id(id),
			channel: Id(1),
			author: model::User {
				member_avatar: None,
				username: None,
				primary_guild: None,
				cosmetics: None,
				avatar: None,
				webhook: false,
				kind: Default::default(),
				discriminator: 0,
				id: Id(2),
				name: "Synthetic".into(),
			},
			content: "before".into(),
			edited: false,
			edited_at: None,
			revision: 0,
			nonce: None,
			reply_to: None,
			kind: 0,
			reply_deleted: false,
			interaction: None,
			forwarded: false,
			unsupported: false,
			extra_content: Default::default(),
			attachments: Vec::new(),
			embeds: Vec::new(),
			author_nick: None,
			author_roles: vec![],
			mention_roles: vec![],
			mention_everyone: false,
			tts: false,
			suppress_notifications: false,
			mentions: Vec::new(),
			embeds_suppressed: false,
		}
	}
	#[test]
	fn pending_and_cancelled_older_pages_preserve_the_reading_window() {
		{
			let mut timeline = Timeline::default();
			for id in 1..=MAX_MESSAGES as u64 {
				timeline.insert(message(id), false, false).unwrap();
			}
			timeline.begin_page(true);
			timeline.insert(message(501), true, false).unwrap();
			assert!(timeline.get(Id(1)).is_some());
			assert!(timeline.get(Id(501)).is_none());
			timeline.cancel_page(); // Failed/queue-rejected page does not change reading position.
			timeline.insert(message(502), true, false).unwrap();
			assert!(timeline.get(Id(1)).is_some());
			assert!(timeline.get(Id(502)).is_none());
			timeline.begin_page(true);
			timeline.finish_page(vec![message(0)], true).unwrap();
			timeline.begin_page(true); // A further older-page failure preserves that older window.
			timeline.cancel_page();
			timeline.insert(message(503), true, false).unwrap();
			assert!(timeline.get(Id(0)).is_some());
			assert!(timeline.get(Id(503)).is_none());
			timeline.begin_page(false); // Jump/reload latest resets retention immediately.
			timeline.insert(message(504), true, false).unwrap();
			assert!(timeline.get(Id(0)).is_none());
			assert!(timeline.get(Id(504)).is_some());
			timeline.cancel_page();
			timeline.insert(message(505), true, false).unwrap();
			assert!(timeline.get(Id(505)).is_some());
			assert_eq!(timeline.len(), MAX_MESSAGES);
			assert!(timeline.bytes() <= MAX_BYTES);
		}
		{
			let mut timeline = Timeline::default();
			for id in 1001..=1500 {
				timeline.insert(message(id), false, false).unwrap();
			}
			timeline.begin_page(true);
			timeline
				.finish_page((951..=1000).map(message).collect(), true)
				.unwrap();
			assert_eq!(timeline.iter().next().unwrap().id, Id(951));
			assert_eq!(timeline.iter().next_back().unwrap().id, Id(1450));
			timeline.insert(message(1501), true, false).unwrap();
			assert_eq!(timeline.iter().next().unwrap().id, Id(951));
			assert!(timeline.get(Id(1501)).is_none()); // live arrivals do not evict the reading anchor
			assert_eq!(timeline.len(), MAX_MESSAGES);

			timeline.clear();
			timeline.begin_page(false);
			for (at, content) in [(20, "new edit"), (10, "old edit")] {
				timeline
					.patch(MessagePatch {
						poll: model::Patch::Absent,
						flags: Patch::Absent,
						sticker_items: Patch::Absent,
						components: Patch::Absent,
						application_id: Patch::Absent,
						extra_content: Default::default(),
						reactions: model::Patch::Absent,
						id: Id(1),
						channel: Id(1),
						content: Patch::Value(content.into()),
						edited: Patch::Value(at),
						call: Patch::Absent,
						embeds: Patch::Absent,
						mentions: Patch::Absent,
						embeds_suppressed: Patch::Absent,
						attachments: Patch::Absent,
					})
					.unwrap();
			}
			timeline.insert(message(1), true, false).unwrap();
			assert_eq!(timeline.get(Id(1)).unwrap().content, "new edit");
			timeline.finish_page(vec![message(1)], false).unwrap();
			assert_eq!(timeline.get(Id(1)).unwrap().edited_at, Some(20));

			timeline.begin_page(false);
			timeline.delete(Id(1)).unwrap();
			timeline.cancel_page();
			timeline.begin_page(false);
			timeline
				.finish_page(vec![message(1), message(2)], false)
				.unwrap();
			assert!(timeline.get(Id(1)).is_none());
			assert_eq!(timeline.get(Id(2)).unwrap().content, "before");
		}
	}

	#[test]
	fn embed_only_mutations_merge_clear_and_survive_late_history() {
		{
			let embed = |title: &str| model::Embed {
				title: Some(title.into()),
				..Default::default()
			};
			let update = |embeds| MessagePatch {
				poll: model::Patch::Absent,
				flags: Patch::Absent,
				sticker_items: Patch::Absent,
				components: Patch::Absent,
				application_id: Patch::Absent,
				extra_content: Default::default(),
				reactions: model::Patch::Absent,
				id: Id(1),
				channel: Id(1),
				content: Patch::Absent,
				edited: Patch::Absent,
				call: Patch::Absent,
				embeds,
				mentions: Patch::Absent,
				embeds_suppressed: Patch::Absent,
				attachments: Patch::Absent,
			};
			let mut timeline = Timeline::default();
			timeline.begin_page(false);
			timeline
				.patch(update(Patch::Value(vec![embed("first")])))
				.unwrap();
			let mut suppression = update(Patch::Absent);
			suppression.embeds_suppressed = Patch::Value(true);
			timeline.patch(suppression).unwrap();
			timeline.insert(message(1), true, false).unwrap();
			assert_eq!(
				timeline.get(Id(1)).unwrap().embeds[0].title.as_deref(),
				Some("first")
			);
			assert!(timeline.get(Id(1)).unwrap().embeds_suppressed);
			let revision = timeline.get(Id(1)).unwrap().revision;
			timeline
				.patch(update(Patch::Value(vec![embed("newer")])))
				.unwrap();
			timeline.finish_page(vec![message(1)], false).unwrap();
			assert_eq!(
				timeline.get(Id(1)).unwrap().embeds[0].title.as_deref(),
				Some("newer")
			);
			assert!(timeline.get(Id(1)).unwrap().revision > revision);
			for clear in [Patch::Null, Patch::Value(Vec::new())] {
				timeline.begin_page(false);
				let mut old = message(1);
				old.embeds = vec![embed("stale")];
				timeline.patch(update(clear)).unwrap();
				timeline.finish_page(vec![old], false).unwrap();
				assert!(timeline.get(Id(1)).unwrap().embeds.is_empty());
				assert_eq!(
					timeline.bytes(),
					timeline.iter().map(Message::bytes).sum::<usize>()
				);
			}
			timeline.clear();
			timeline.begin_page(false);
			let large = model::Embed {
				description: Some("x".repeat(16_384)),
				..Default::default()
			};
			let mut rejected = false;
			for id in 1..100 {
				let mut patch = update(Patch::Value(vec![large.clone()]));
				patch.id = Id(id);
				if timeline.patch(patch).is_err() {
					rejected = true;
					break;
				}
			}
			assert!(
				rejected,
				"Pending embeds must share the one MiB patch budget"
			);
		}
		{
			let attachment = |id| model::Attachment {
				duration_ms: None,
				waveform: Vec::new(),
				id: Id(id),
				filename: "synthetic.png".into(),
				description: None,
				content_type: Some("image/png".into()),
				size: 1024,
				media: model::EmbedMedia {
					url: Some(format!(
						"https://cdn.discordapp.com/attachments/1/{id}/synthetic.png"
					)),
					width: 640,
					height: 480,
					..Default::default()
				},
				spoiler: false,
			};
			let update = |attachments| MessagePatch {
				poll: model::Patch::Absent,
				flags: Patch::Absent,
				sticker_items: Patch::Absent,
				components: Patch::Absent,
				application_id: Patch::Absent,
				extra_content: Default::default(),
				reactions: model::Patch::Absent,
				id: Id(1),
				channel: Id(1),
				content: Patch::Absent,
				edited: Patch::Absent,
				call: Patch::Absent,
				embeds: Patch::Absent,
				mentions: Patch::Absent,
				embeds_suppressed: Patch::Absent,
				attachments,
			};
			let mut timeline = Timeline::default();
			timeline.begin_page(false);
			timeline
				.patch(update(Patch::Value(vec![attachment(10)])))
				.unwrap();
			timeline.patch(update(Patch::Absent)).unwrap();
			timeline.insert(message(1), true, false).unwrap();
			assert_eq!(timeline.get(Id(1)).unwrap().attachments[0].id, Id(10));
			let revision = timeline.get(Id(1)).unwrap().revision;
			timeline
				.patch(update(Patch::Value(vec![attachment(11)])))
				.unwrap();
			timeline.finish_page(vec![message(1)], false).unwrap();
			assert_eq!(timeline.get(Id(1)).unwrap().attachments[0].id, Id(11));
			assert!(timeline.get(Id(1)).unwrap().revision > revision);
			for clear in [Patch::Null, Patch::Value(Vec::new())] {
				timeline.begin_page(false);
				let mut old = message(1);
				old.attachments = vec![attachment(10)];
				timeline.patch(update(clear)).unwrap();
				timeline.finish_page(vec![old], false).unwrap();
				assert!(timeline.get(Id(1)).unwrap().attachments.is_empty());
				assert_eq!(
					timeline.bytes(),
					timeline.iter().map(Message::bytes).sum::<usize>()
				);
			}
			timeline.begin_page(false);
			timeline.delete(Id(1)).unwrap();
			timeline
				.patch(update(Patch::Value(vec![attachment(12)])))
				.unwrap();
			timeline.finish_page(vec![message(1)], false).unwrap();
			assert!(timeline.is_empty());
			assert!(timeline.get_display(Id(1)).is_none());
			timeline.clear();
			timeline.begin_page(false);
			let mut large = attachment(10);
			large.media.url = Some(format!("https://cdn.discordapp.com/{}", "x".repeat(1900)));
			large.media.proxy_url = large.media.url.clone();
			let mut rejected = false;
			for id in 1..100 {
				let mut patch = update(Patch::Value(vec![large.clone(); model::MAX_ATTACHMENTS]));
				patch.id = Id(id);
				if timeline.patch(patch).is_err() {
					rejected = true;
					break;
				}
			}
			assert!(
				rejected,
				"Pending attachments share the one MiB mutation budget"
			);
			assert!(
				!timeline.patches.is_empty(),
				"The budget test uses valid attachments"
			);
		}
	}
	#[test]
	fn newer_cached_pages_retire_only_rows_covered_by_the_service() {
		let mut short = Timeline::default();
		short.insert(message(100), false, false).unwrap();
		short.begin_append();
		short
			.seed_cached_page(vec![message(101), message(102), message(103)], false)
			.unwrap();
		let mut changed = message(102);
		changed.content = "Live edit".into();
		short.insert(changed, true, false).unwrap();
		short.finish_page(vec![message(103)], false).unwrap();
		assert!(short.get(Id(100)).is_some());
		assert!(short.get(Id(101)).is_none());
		assert_eq!(short.get(Id(102)).unwrap().content, "Live edit");
		assert!(short.get(Id(103)).is_some());

		let mut empty = Timeline::default();
		empty.insert(message(100), false, false).unwrap();
		empty.begin_append();
		empty.seed_cached_page(vec![message(101)], false).unwrap();
		empty.finish_page(vec![], false).unwrap();
		assert!(empty.get(Id(100)).is_some());
		assert!(empty.get(Id(101)).is_none());

		let mut full = Timeline::default();
		full.insert(message(100), false, false).unwrap();
		full.begin_append();
		full.seed_cached_page(vec![message(101), message(200)], false)
			.unwrap();
		full.finish_page((102..152).map(message).collect(), false)
			.unwrap();
		assert!(
			full.get(Id(101)).is_none(),
			"the returned interval covers the missing row"
		);
		assert!(
			full.get(Id(200)).is_none(),
			"unconfirmed provisional row beyond the full page must be evicted to prevent gaps"
		);
		assert!(!full.has_provisional());
	}

	#[test]
	fn mutations_win_over_late_history_and_memory_is_bounded() {
		let mut t = Timeline::default();
		t.begin_page(false);
		t.delete(Id(1)).unwrap();
		t.patch(MessagePatch {
			poll: model::Patch::Absent,
			flags: Patch::Absent,
			sticker_items: Patch::Absent,
			components: Patch::Absent,
			application_id: Patch::Absent,
			extra_content: Default::default(),
			reactions: model::Patch::Absent,
			id: Id(2),
			channel: Id(1),
			content: Patch::Value("after".into()),
			edited: Patch::Value(1),
			call: Patch::Absent,
			embeds: Patch::Absent,
			mentions: Patch::Absent,
			embeds_suppressed: Patch::Absent,
			attachments: Patch::Absent,
		})
		.unwrap();
		t.finish_page(vec![message(1), message(2)], false).unwrap();
		assert!(t.get(Id(1)).is_none());
		assert!(t.get_display(Id(1)).is_none());
		t.patch(MessagePatch {
			poll: model::Patch::Absent,
			flags: Patch::Absent,
			sticker_items: Patch::Absent,
			components: Patch::Absent,
			application_id: Patch::Absent,
			extra_content: Default::default(),
			reactions: model::Patch::Absent,
			id: Id(1),
			channel: Id(1),
			content: Patch::Value("late edit".into()),
			edited: Patch::Absent,
			call: Patch::Absent,
			embeds: Patch::Absent,
			mentions: Patch::Absent,
			embeds_suppressed: Patch::Absent,
			attachments: Patch::Absent,
		})
		.unwrap();
		t.insert(message(1), false, false).unwrap();
		assert!(t.get(Id(1)).is_none());
		assert_eq!(t.get(Id(2)).unwrap().content, "after");
		let mut old = message(2);
		old.edited = true;
		old.edited_at = Some(0);
		t.insert(old, true, false).unwrap();
		assert_eq!(t.get(Id(2)).unwrap().content, "after");
		for id in 3..10_000 {
			t.insert(message(id), true, false).unwrap();
		}
		assert_eq!(t.len(), MAX_MESSAGES);
		assert!(t.bytes() <= MAX_BYTES);
		t.clear();
		assert_eq!(t.bytes(), 0);
		t.begin_page(false);
		t.seed_cache(vec![message(1), message(2)]).unwrap();
		t.finish_page(vec![message(2)], false).unwrap();
		assert!(t.get(Id(1)).is_none());
	}

	#[test]
	fn provisional_patch_survives_finish_page_and_forwarded_suppress_and_null_edited_work() {
		let mut t = Timeline::default();
		let mut cached = message(10);
		cached.content = "stale cached".into();
		cached.edited = true;
		cached.edited_at = Some(500);
		t.begin_page(false);
		t.seed_cached_page(vec![cached], false).unwrap();
		// Live embed unfurl arrives while the channel is still loading provisional rows.
		let mut unfurl = empty_patch(10);
		unfurl.embeds = Patch::Value(vec![model::Embed {
			kind: "rich".into(),
			title: Some("Unfurled".into()),
			..Default::default()
		}]);
		unfurl.edited = Patch::Null;
		t.patch(unfurl).unwrap();
		// Immediately visible on provisional row, without erasing edited state.
		assert_eq!(t.get(Id(10)).unwrap().embeds.len(), 1);
		assert!(t.get(Id(10)).unwrap().edited);
		// Authoritative REST page arrives with fresh content and no embeds yet; finish_page must
		// replace stale content AND re-apply the live unfurl patch on top.
		let mut fresh = message(10);
		fresh.content = "fresh server content".into();
		fresh.edited = true;
		fresh.edited_at = Some(500);
		t.finish_page(vec![fresh], false).unwrap();
		let final_row = t.get(Id(10)).unwrap();
		assert_eq!(final_row.content, "fresh server content");
		assert_eq!(final_row.embeds.len(), 1);
		assert_eq!(final_row.embeds[0].title.as_deref(), Some("Unfurled"));
		assert!(final_row.edited);
		// Forwarded message receives outer SUPPRESS_EMBEDS patch.
		let mut forwarded = message(20);
		forwarded.forwarded = true;
		forwarded.embeds = vec![model::Embed {
			kind: "rich".into(),
			title: Some("Snapshot embed".into()),
			..Default::default()
		}];
		t.insert(forwarded, true, false).unwrap();
		let mut suppress = empty_patch(20);
		suppress.flags = Patch::Value(4);
		suppress.embeds_suppressed = Patch::Value(true);
		t.patch(suppress).unwrap();
		assert!(t.get(Id(20)).unwrap().embeds_suppressed);
	}

	#[test]
	fn pending_patches_with_spare_capacity_drain_to_zero_and_provisional_growth_enforces_cap() {
		let mut t = Timeline::default();
		t.begin_page(false);
		let mut content = String::with_capacity(4096);
		content.push_str("short");
		let mut first = empty_patch(1);
		first.content = Patch::Value(content);
		t.patch(first).unwrap();
		let mut second = empty_patch(1);
		let mut updated = String::with_capacity(8192);
		updated.push_str("next");
		second.content = Patch::Value(updated);
		t.patch(second).unwrap();
		assert!(t.patch_bytes > 0);
		t.delete(Id(1)).unwrap();
		assert!(t.patches.is_empty());
		assert_eq!(t.patch_bytes, 0);

		let mut budgeted = Timeline::default();
		budgeted.begin_page(false);
		let mut seeded = Vec::new();
		for id in 1..=49_u64 {
			let mut row = message(id);
			row.content = "a".repeat(60 * 1024);
			seeded.push(row);
		}
		let mut small = message(50);
		small.content = "a".into();
		seeded.push(small);
		budgeted.seed_cached_page(seeded, false).unwrap();
		// Fill within 16 KiB of MAX_BYTES before growing provisional row 50 by >64 KiB.
		let mut next_id = 51_u64;
		while budgeted.row_bytes() + 16 * 1024 < MAX_BYTES {
			let mut row = message(next_id);
			row.content = "b".repeat(16 * 1024);
			budgeted.insert(row, false, false).unwrap();
			next_id += 1;
		}
		let rows_before = budgeted.row_count();
		let mut growth = empty_patch(50);
		growth.content = Patch::Value("c".repeat(64 * 1024));
		growth.embeds = Patch::Value(vec![model::Embed {
			kind: "rich".into(),
			title: Some("d".repeat(256)),
			description: Some("e".repeat(4096)),
			..Default::default()
		}]);
		budgeted.patch(growth).unwrap();
		assert!(budgeted.row_count() < rows_before);
		assert!(budgeted.row_bytes() <= MAX_BYTES);
		assert!(budgeted.bytes() <= MAX_BYTES);
	}

	#[test]
	fn merge_pending_patch_preserves_call_and_live_insert_retires_stale_patch() {
		let mut t = Timeline::default();
		t.begin_page(false);
		let mut first = empty_patch(10);
		first.content = Patch::Value("before".into());
		t.patch(first).unwrap();
		let mut second = empty_patch(10);
		second.call = Patch::Value(Box::new(model::CallInfo {
			participants: vec![Id(1), Id(2)],
			ended_at: Some(999),
		}));
		t.patch(second).unwrap();
		assert!(t.patch_bytes >= size_of::<model::CallInfo>() + 2 * size_of::<Id>());
		t.finish_page(vec![message(10)], false).unwrap();
		let applied = t.get(Id(10)).unwrap();
		assert_eq!(applied.content, "before");
		assert_eq!(applied.call.as_deref().and_then(|c| c.ended_at), Some(999));

		// Live insert retires pending patch so stale history page cannot overwrite it.
		let mut t2 = Timeline::default();
		t2.begin_page(false);
		let mut old_patch = empty_patch(20);
		old_patch.content = Patch::Value("old-patch".into());
		old_patch.edited = Patch::Value(10);
		t2.patch(old_patch).unwrap();
		let mut live_row = message(20);
		live_row.content = "newer-live".into();
		live_row.edited = true;
		live_row.edited_at = Some(20);
		t2.insert(live_row, true, false).unwrap();
		assert!(t2.patches.is_empty());
		assert_eq!(t2.patch_bytes, 0);
		let mut stale_history = message(20);
		stale_history.content = "stale-history".into();
		t2.finish_page(vec![stale_history], false).unwrap();
		assert_eq!(t2.get(Id(20)).unwrap().content, "newer-live");
	}

	#[test]
	fn failed_patch_preserves_row_finish_page_clears_loading_and_mentions_reconcile() {
		let mut t = Timeline::default();
		let mut base = message(30);
		base.content = "x".repeat(60 * 1024);
		t.insert(base, false, false).unwrap();
		// Rejecting an oversized patch leaves the existing row intact.
		let mut bad = empty_patch(30);
		bad.content = Patch::Value("y".repeat(64 * 1024 + 1));
		assert!(t.patch(bad).is_err());
		assert_eq!(t.get(Id(30)).unwrap().content.len(), 60 * 1024);

		// Invalid finish_page clears loading instead of sticking in loading=true.
		t.begin_page(false);
		let mut invalid = message(31);
		invalid.content = "z".repeat(64 * 1024 + 1);
		assert!(t.finish_page(vec![invalid], false).is_err());
		assert!(!t.loading);

		// update_message_mentions reconciles role/everyone mentions and bumps revision.
		let before_rev = t.get(Id(30)).unwrap().revision;
		t.update_message_mentions(Id(30), vec![Id(7), Id(8)], true)
			.unwrap();
		let updated = t.get(Id(30)).unwrap();
		assert_eq!(updated.mention_roles, vec![Id(7), Id(8)]);
		assert!(updated.mention_everyone);
		assert_eq!(updated.revision, before_rev + 1);
	}

	#[test]
	fn update_message_mentions_enforces_max_bytes_and_remember_atomicity() {
		// 1. Exceeding MAX_BYTES restores original mention_roles/mention_everyone and revision.
		let mut t = Timeline::default();
		let mut id = 1_u64;
		while t.row_bytes() + 60 * 1024 < MAX_BYTES {
			let mut row = message(id);
			row.content = "a".repeat(60 * 1024);
			t.insert(row, false, false).unwrap();
			id += 1;
		}
		// Fill remaining room to within ~200 bytes of MAX_BYTES.
		let remaining = MAX_BYTES.saturating_sub(t.row_bytes());
		let mut filler = message(id);
		let pad = remaining.saturating_sub(filler.bytes() + 300);
		filler.content = "b".repeat(pad);
		t.insert(filler, false, false).unwrap();
		let target_id = Id(1);
		let before_rev = t.get(target_id).unwrap().revision;
		let before_bytes = t.bytes();
		let roles: Vec<Id> = (1..=64).map(Id).collect(); // 512 bytes > remaining headroom
		assert!(t.update_message_mentions(target_id, roles, true).is_err());
		let intact = t.get(target_id).unwrap();
		assert!(intact.mention_roles.is_empty());
		assert!(!intact.mention_everyone);
		assert_eq!(intact.revision, before_rev);
		assert_eq!(t.bytes(), before_bytes);

		// 2. When loading and changed is at MAX_MUTATIONS, update_message_mentions fails without mutating.
		let mut t2 = Timeline::default();
		t2.insert(message(10), false, false).unwrap();
		t2.begin_page(false);
		for i in 100..(100 + MAX_MUTATIONS as u64) {
			t2.changed.insert(Id(i));
		}
		let rev_before = t2.get(Id(10)).unwrap().revision;
		let bytes_before = t2.bytes();
		assert!(
			t2.update_message_mentions(Id(10), vec![Id(5)], true)
				.is_err()
		);
		let row = t2.get(Id(10)).unwrap();
		assert!(row.mention_roles.is_empty());
		assert!(!row.mention_everyone);
		assert_eq!(row.revision, rev_before);
		assert_eq!(t2.bytes(), bytes_before);
	}

	#[test]
	fn full_page_finish_evicts_disjoint_provisional_rows_in_both_directions() {
		// Reproduces the 06/28/2025 -> 12/08/2026 gap leak on older == true pagination.
		let old_2025 = 1_388_620_800_000_000_000_u64;
		let dec_2026_base = 1_579_000_000_000_000_000_u64;
		let dec_2026_live = dec_2026_base + 100;
		let mut older = Timeline::default();
		older.insert(message(dec_2026_live), false, false).unwrap();
		older.begin_page(true);
		older
			.seed_cached_page(vec![message(old_2025)], false)
			.unwrap();
		assert!(older.has_provisional());
		assert_eq!(older.oldest_verified_id(), Some(Id(dec_2026_live)));
		assert_eq!(older.newest_verified_id(), Some(Id(dec_2026_live)));
		let verified_ids: Vec<Id> = older.verified_row_ids().collect();
		assert_eq!(verified_ids, vec![Id(dec_2026_live)]);
		let page: Vec<Message> = (dec_2026_base..dec_2026_base + 50).map(message).collect();
		older.finish_page(page, true).unwrap();
		assert!(older.get(Id(old_2025)).is_none());
		assert!(!older.has_provisional());
		assert_eq!(older.len(), 51);
		assert_eq!(older.oldest_verified_id(), Some(Id(dec_2026_base)));
		assert_eq!(older.newest_verified_id(), Some(Id(dec_2026_live)));
		assert_eq!(
			older.bytes(),
			older.iter().map(Message::bytes).sum::<usize>()
		);

		// Reproduces the mirror leak on older == false (forward) pagination.
		let mut newer = Timeline::default();
		newer.insert(message(old_2025), false, false).unwrap();
		newer.begin_append();
		newer
			.seed_cached_page(vec![message(dec_2026_live)], false)
			.unwrap();
		assert!(newer.has_provisional());
		assert_eq!(newer.oldest_verified_id(), Some(Id(old_2025)));
		assert_eq!(newer.newest_verified_id(), Some(Id(old_2025)));
		let forward_page: Vec<Message> = (old_2025 + 1..old_2025 + 51).map(message).collect();
		newer.finish_page(forward_page, false).unwrap();
		assert!(newer.get(Id(dec_2026_live)).is_none());
		assert!(!newer.has_provisional());
		assert_eq!(newer.len(), 51);
		assert_eq!(newer.oldest_verified_id(), Some(Id(old_2025)));
		assert_eq!(newer.newest_verified_id(), Some(Id(old_2025 + 50)));
		assert_eq!(
			newer.bytes(),
			newer.iter().map(Message::bytes).sum::<usize>()
		);
	}

	#[test]
	fn cancel_page_removes_provisional_rows_and_restores_byte_counts() {
		let mut timeline = Timeline::default();
		let verified = message(1_000);
		timeline.insert(verified.clone(), false, false).unwrap();
		let bytes_before = timeline.bytes();
		let retained_before = timeline.retained_bytes();
		assert!(!timeline.has_provisional());

		timeline.begin_page(true);
		// Includes both a brand-new provisional gap row and an already-verified row ID.
		timeline
			.seed_cached_page(vec![message(50), message(1_000)], false)
			.unwrap();
		assert!(timeline.has_provisional());
		assert!(timeline.get(Id(50)).is_some());
		assert_eq!(timeline.oldest_verified_id(), Some(Id(1_000)));
		assert_eq!(timeline.newest_verified_id(), Some(Id(1_000)));

		// Provisional patch on row 50 must not keep row 50 alive after cancel_page.
		let mut patch = empty_patch(50);
		patch.content = Patch::Value("edited provisional".into());
		timeline.patch(patch).unwrap();

		timeline.cancel_page();
		assert!(!timeline.has_provisional());
		assert!(timeline.get(Id(50)).is_none());
		assert!(timeline.get(Id(1_000)).is_some());
		assert_eq!(timeline.len(), 1);
		assert_eq!(timeline.bytes(), bytes_before);
		assert_eq!(timeline.retained_bytes(), retained_before);
		assert_eq!(timeline.payload_count, 1);

		// Replacing seed_cached_page also cleans up provisional rows when cancelled.
		timeline.begin_page(false);
		timeline
			.seed_cached_page(vec![message(2_000)], true)
			.unwrap();
		assert!(timeline.has_provisional());
		timeline.cancel_page();
		assert!(!timeline.has_provisional());
		assert!(timeline.get(Id(2_000)).is_none());
		assert!(timeline.get(Id(1_000)).is_some());
		assert_eq!(timeline.bytes(), bytes_before);
	}
}
