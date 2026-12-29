//! Bounded per-channel contiguous history interval tracking.
use super::{Id, Result, StoreError, params};
use crate::HistoryPageQuery;
use rusqlite::{Connection, OptionalExtension, Transaction};

pub(super) const MAX_HISTORY_RANGES_PER_CHANNEL: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct HistoryRange {
	pub(super) start_id: Id,
	pub(super) end_id: Id,
	pub(super) reaches_oldest: bool,
}

fn parse_range_row(row: &rusqlite::Row<'_>) -> Result<HistoryRange> {
	for column in 0..=1 {
		let value = row
			.get_ref(column)?
			.as_str()
			.map_err(|_| StoreError::Incompatible)?;
		if value.is_empty() || value.len() > 20 || !value.bytes().all(|b| b.is_ascii_digit()) {
			return Err(StoreError::Incompatible);
		}
	}
	let start_id = row
		.get::<_, String>(0)?
		.parse::<Id>()
		.map_err(|_| StoreError::Incompatible)?;
	let end_id = row
		.get::<_, String>(1)?
		.parse::<Id>()
		.map_err(|_| StoreError::Incompatible)?;
	let reaches_oldest = match row.get_ref(2)? {
		rusqlite::types::ValueRef::Integer(0) => false,
		rusqlite::types::ValueRef::Integer(1) => true,
		_ => return Err(StoreError::Incompatible),
	};
	if start_id.0 == 0 || end_id.0 == 0 || start_id > end_id {
		return Err(StoreError::Incompatible);
	}
	Ok(HistoryRange {
		start_id,
		end_id,
		reaches_oldest,
	})
}

pub(super) fn load_ranges(
	connection: &Connection,
	account: &str,
	channel: &str,
) -> Result<Vec<HistoryRange>> {
	let mut statement = connection.prepare_cached(
		"SELECT start_id,end_id,reaches_oldest FROM history_ranges WHERE account=?1 AND channel=?2 ORDER BY length(start_id),start_id LIMIT 33",
	)?;
	let mut rows = statement.query(params![account, channel])?;
	let mut ranges = Vec::new();
	while let Some(row) = rows.next()? {
		if ranges.len() >= MAX_HISTORY_RANGES_PER_CHANNEL {
			return Err(StoreError::Capacity);
		}
		ranges.push(parse_range_row(row)?);
	}
	Ok(ranges)
}

pub(super) fn latest_range(
	connection: &Connection,
	account: &str,
	channel: &str,
) -> Result<Option<HistoryRange>> {
	let mut statement = connection.prepare_cached(
		"SELECT start_id,end_id,reaches_oldest FROM history_ranges WHERE account=?1 AND channel=?2 ORDER BY length(end_id) DESC,end_id DESC LIMIT 1",
	)?;
	let mut rows = statement.query(params![account, channel])?;
	rows.next()?.map(parse_range_row).transpose()
}

pub(super) fn select_range_for_query(
	connection: &Connection,
	account: &str,
	channel: &str,
	page: HistoryPageQuery,
) -> Result<Option<HistoryRange>> {
	if let Some(around) = page.around {
		let mut statement = connection.prepare_cached(
			"SELECT start_id,end_id,reaches_oldest FROM history_ranges WHERE account=?1 AND channel=?2 AND (length(start_id),start_id)<=(length(?3),?3) AND (length(end_id),end_id)>=(length(?3),?3) ORDER BY length(end_id) DESC,end_id DESC LIMIT 1",
		)?;
		let mut rows = statement.query(params![account, channel, around.to_string()])?;
		rows.next()?.map(parse_range_row).transpose()
	} else if let Some(after) = page.after {
		if after.0 == 0 {
			let mut statement = connection.prepare_cached(
				"SELECT start_id,end_id,reaches_oldest FROM history_ranges WHERE account=?1 AND channel=?2 ORDER BY length(start_id),start_id LIMIT 1",
			)?;
			let mut rows = statement.query(params![account, channel])?;
			let range = rows.next()?.map(parse_range_row).transpose()?;
			Ok(range.filter(|r| r.reaches_oldest || r.start_id == Id(1)))
		} else if after.0 == u64::MAX {
			Ok(None)
		} else {
			let next = Id(after.0 + 1);
			let mut statement = connection.prepare_cached(
				"SELECT start_id,end_id,reaches_oldest FROM history_ranges WHERE account=?1 AND channel=?2 AND (length(start_id),start_id)<=(length(?3),?3) AND (length(end_id),end_id)>(length(?4),?4) ORDER BY length(start_id),start_id LIMIT 1",
			)?;
			let mut rows = statement.query(params![
				account,
				channel,
				next.to_string(),
				after.to_string()
			])?;
			rows.next()?.map(parse_range_row).transpose()
		}
	} else if let Some(before) = page.before {
		let prev = Id(before.0.saturating_sub(1));
		let mut statement = connection.prepare_cached(
			"SELECT start_id,end_id,reaches_oldest FROM history_ranges WHERE account=?1 AND channel=?2 AND (length(start_id),start_id)<(length(?3),?3) AND (length(end_id),end_id)>=(length(?4),?4) ORDER BY length(end_id) DESC,end_id DESC LIMIT 1",
		)?;
		let mut rows = statement.query(params![
			account,
			channel,
			before.to_string(),
			prev.to_string()
		])?;
		rows.next()?.map(parse_range_row).transpose()
	} else {
		latest_range(connection, account, channel)
	}
}

pub(super) fn range_reaches_oldest(
	connection: &Connection,
	account: &str,
	channel: &str,
	first: Id,
) -> Result<bool> {
	let exists: bool = connection.query_row(
		"SELECT EXISTS(SELECT 1 FROM history_ranges WHERE account=?1 AND channel=?2 AND start_id=?3 AND reaches_oldest=1)",
		params![account, channel, first.to_string()],
		|row| row.get(0),
	)?;
	Ok(exists)
}

fn write_ranges(
	transaction: &Transaction<'_>,
	account: &str,
	channel: &str,
	ranges: &[HistoryRange],
) -> Result<()> {
	transaction.execute(
		"DELETE FROM history_ranges WHERE account=?1 AND channel=?2",
		params![account, channel],
	)?;
	if ranges.is_empty() {
		return Ok(());
	}
	let mut insert = transaction.prepare_cached(
		"INSERT INTO history_ranges(account,channel,start_id,end_id,reaches_oldest) VALUES(?1,?2,?3,?4,?5)",
	)?;
	for range in ranges {
		insert.execute(params![
			account,
			channel,
			range.start_id.to_string(),
			range.end_id.to_string(),
			range.reaches_oldest,
		])?;
	}
	Ok(())
}

/// Merge one or more verified intervals into `history_ranges`, enforcing the
/// per-channel cap and deleting cached rows inside any evicted oldest range.
pub(super) fn merge_ranges(
	transaction: &Transaction<'_>,
	account: &str,
	channel: &str,
	additions: &[HistoryRange],
) -> Result<()> {
	if additions.is_empty() {
		return Ok(());
	}
	for addition in additions {
		if addition.start_id.0 == 0 || addition.end_id.0 == 0 || addition.start_id > addition.end_id
		{
			return Err(StoreError::Capacity);
		}
	}
	let existing = load_ranges(transaction, account, channel)?;
	let mut combined = existing.clone();
	combined.extend_from_slice(additions);
	combined.sort_by_key(|r| (r.start_id, r.end_id));
	let mut merged: Vec<HistoryRange> = Vec::with_capacity(combined.len());
	for range in combined {
		if let Some(last) = merged.last_mut()
			&& last.end_id.0.saturating_add(1) >= range.start_id.0
		{
			last.end_id = last.end_id.max(range.end_id);
			last.reaches_oldest |= range.reaches_oldest;
		} else {
			merged.push(range);
		}
	}
	let mut evicted_any = false;
	while merged.len() > MAX_HISTORY_RANGES_PER_CHANNEL {
		evicted_any = true;
		let evicted = merged.remove(0);
		transaction.execute(
			"DELETE FROM messages WHERE account=?1 AND channel=?2 AND (length(id),id)>=(length(?3),?3) AND (length(id),id)<=(length(?4),?4)",
			params![
				account,
				channel,
				evicted.start_id.to_string(),
				evicted.end_id.to_string()
			],
		)?;
		if evicted.reaches_oldest {
			transaction.execute(
				"DELETE FROM history_starts WHERE account=?1 AND channel=?2 AND first=?3",
				params![account, channel, evicted.start_id.to_string()],
			)?;
		}
	}
	if evicted_any {
		transaction.execute(
			"UPDATE history_sync SET complete=0,evicted=1 WHERE account=?1 AND channel=?2",
			params![account, channel],
		)?;
	}
	if merged == existing {
		return Ok(());
	}
	write_ranges(transaction, account, channel, &merged)
}

/// Remove or trim ranges strictly older than `cutoff` when Force Sync completes.
pub(super) fn prune_ranges_before(
	transaction: &Transaction<'_>,
	account: &str,
	channel: &str,
	cutoff: Id,
) -> Result<()> {
	let existing = load_ranges(transaction, account, channel)?;
	let mut kept = Vec::with_capacity(existing.len());
	for range in &existing {
		if range.end_id < cutoff {
			continue;
		}
		if range.start_id < cutoff {
			kept.push(HistoryRange {
				start_id: cutoff,
				end_id: range.end_id,
				reaches_oldest: false,
			});
		} else {
			kept.push(*range);
		}
	}
	if kept != existing {
		write_ranges(transaction, account, channel, &kept)?;
	}
	transaction.execute(
		"DELETE FROM history_starts WHERE account=?1 AND channel=?2 AND (length(first),first)<(length(?3),?3)",
		params![account, channel, cutoff.to_string()],
	)?;
	Ok(())
}

/// Trim or delete ranges after `evict_history` removed oldest rows in a channel.
pub(super) fn trim_ranges_after_eviction(
	transaction: &Transaction<'_>,
	account: &str,
	channel: &str,
	evicted_ids: &[Id],
) -> Result<()> {
	if evicted_ids.is_empty() {
		return Ok(());
	}
	let existing = load_ranges(transaction, account, channel)?;
	let mut kept = Vec::with_capacity(existing.len());
	let mut query = transaction.prepare_cached(
		"SELECT id FROM messages WHERE account=?1 AND channel=?2 AND (length(id),id)>(length(?3),?3) AND (length(id),id)<=(length(?4),?4) ORDER BY length(id),id LIMIT 1",
	)?;
	for range in &existing {
		let max_evicted = evicted_ids
			.iter()
			.copied()
			.filter(|id| *id >= range.start_id && *id <= range.end_id)
			.max();
		let Some(max_evicted) = max_evicted else {
			kept.push(*range);
			continue;
		};
		let next_start: Option<String> = query
			.query_row(
				params![
					account,
					channel,
					max_evicted.to_string(),
					range.end_id.to_string()
				],
				|row| row.get(0),
			)
			.optional()?;
		if let Some(next_start) = next_start {
			let next_start = next_start
				.parse::<Id>()
				.map_err(|_| StoreError::Incompatible)?;
			kept.push(HistoryRange {
				start_id: next_start,
				end_id: range.end_id,
				reaches_oldest: false,
			});
		}
	}
	drop(query);
	if kept != existing {
		write_ranges(transaction, account, channel, &kept)?;
	}
	Ok(())
}

pub(super) fn mark_range_reaches_oldest(
	transaction: &Transaction<'_>,
	account: &str,
	channel: &str,
	first: Id,
) -> Result<()> {
	transaction.execute(
		"UPDATE history_ranges SET reaches_oldest=1 WHERE account=?1 AND channel=?2 AND start_id=?3",
		params![account, channel, first.to_string()],
	)?;
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{Appearance, HistoryCoverage, LocalStore, SyncCheckpoint};
	use model::{Message, OwnPresence, PresenceStatus, ReadingPreferences, User};

	fn make_message(id: u64, channel: u64, content: &str) -> Message {
		Message {
			reply_preview: None,
			forward_origin: None,
			call: None,
			poll: None,
			sticker_items: Vec::new(),
			flags: 0,
			ephemeral: false,
			application_id: None,
			components: Vec::new(),
			reactions: None,
			id: Id(id),
			channel: Id(channel),
			author: User {
				id: Id(42),
				name: "Synthetic".into(),
				username: None,
				avatar: None,
				member_avatar: None,
				primary_guild: None,
				cosmetics: None,
				webhook: false,
				kind: model::AccountKind::Human,
				discriminator: 0,
			},
			content: content.into(),
			edited: false,
			edited_at: None,
			reply_to: None,
			unsupported: false,
			extra_content: Default::default(),
			kind: 0,
			reply_deleted: false,
			forwarded: false,
			interaction: None,
			nonce: None,
			revision: 0,
			embeds: Vec::new(),
			author_nick: None,
			author_roles: Vec::new(),
			mention_roles: Vec::new(),
			mention_everyone: false,
			suppress_notifications: false,
			tts: false,
			mentions: Vec::new(),
			embeds_suppressed: false,
			attachments: Vec::new(),
		}
	}

	fn open_mem() -> LocalStore {
		LocalStore::initialize(Connection::open_in_memory().unwrap()).unwrap()
	}

	#[test]
	fn disjoint_islands_are_never_returned_adjacent() {
		let mut store = open_mem();
		let old_2025 = 1_388_620_800_000_000_000_u64;
		let dec_2026_a = 1_579_000_000_000_000_000_u64;
		let dec_2026_b = dec_2026_a + 100;
		let dec_2026_c = dec_2026_a + 200;

		store
			.save_channel(
				Id(1),
				Id(2),
				&[make_message(old_2025, 2, "June 2025")],
				false,
			)
			.unwrap();
		store
			.save_channel(
				Id(1),
				Id(2),
				&[
					make_message(dec_2026_a, 2, "Dec 2026 A"),
					make_message(dec_2026_b, 2, "Dec 2026 B"),
				],
				false,
			)
			.unwrap();

		// load_channel / latest returns ONLY the newest contiguous range.
		let latest = store.load_channel(Id(1), Id(2)).unwrap();
		assert_eq!(
			latest.iter().map(|m| m.id.0).collect::<Vec<_>>(),
			vec![dec_2026_a, dec_2026_b]
		);

		// before(dec_2026_a) MUST NOT jump across the gap to old_2025.
		assert!(
			store
				.load_history_page(
					Id(1),
					Id(2),
					HistoryPageQuery {
						before: Some(Id(dec_2026_a)),
						limit: 50,
						..HistoryPageQuery::default()
					}
				)
				.unwrap()
				.is_empty()
		);

		// before(dec_2026_b) stays strictly inside the Dec 2026 range.
		let before_b = store
			.load_history_page(
				Id(1),
				Id(2),
				HistoryPageQuery {
					before: Some(Id(dec_2026_b)),
					limit: 50,
					..HistoryPageQuery::default()
				},
			)
			.unwrap();
		assert_eq!(
			before_b.iter().map(|m| m.id.0).collect::<Vec<_>>(),
			vec![dec_2026_a]
		);

		// after(old_2025) MUST NOT jump across the gap to Dec 2026.
		assert!(
			store
				.load_history_page(
					Id(1),
					Id(2),
					HistoryPageQuery {
						after: Some(Id(old_2025)),
						limit: 50,
						..HistoryPageQuery::default()
					}
				)
				.unwrap()
				.is_empty()
		);

		// after(dec_2026_a) returns only dec_2026_b.
		let after_a = store
			.load_history_page(
				Id(1),
				Id(2),
				HistoryPageQuery {
					after: Some(Id(dec_2026_a)),
					limit: 50,
					..HistoryPageQuery::default()
				},
			)
			.unwrap();
		assert_eq!(
			after_a.iter().map(|m| m.id.0).collect::<Vec<_>>(),
			vec![dec_2026_b]
		);

		// around() never mixes disjoint ranges, and returns empty in the gap.
		let around_2025 = store
			.load_history_page(
				Id(1),
				Id(2),
				HistoryPageQuery {
					around: Some(Id(old_2025)),
					limit: 50,
					..HistoryPageQuery::default()
				},
			)
			.unwrap();
		assert_eq!(
			around_2025.iter().map(|m| m.id.0).collect::<Vec<_>>(),
			vec![old_2025]
		);
		let around_2026 = store
			.load_history_page(
				Id(1),
				Id(2),
				HistoryPageQuery {
					around: Some(Id(dec_2026_a)),
					limit: 50,
					..HistoryPageQuery::default()
				},
			)
			.unwrap();
		assert_eq!(
			around_2026.iter().map(|m| m.id.0).collect::<Vec<_>>(),
			vec![dec_2026_a, dec_2026_b]
		);
		assert!(
			store
				.load_history_page(
					Id(1),
					Id(2),
					HistoryPageQuery {
						around: Some(Id(old_2025 + 1_000)),
						limit: 50,
						..HistoryPageQuery::default()
					}
				)
				.unwrap()
				.is_empty()
		);

		// save_changes (conservative) keeps a non-adjacent live snowflake in its own range.
		store
			.save_changes(
				Id(1),
				Id(2),
				&[make_message(dec_2026_c, 2, "Live C")],
				&[Id(dec_2026_a), Id(dec_2026_b), Id(dec_2026_c)],
				false,
			)
			.unwrap();
		let after_conservative = store.load_channel(Id(1), Id(2)).unwrap();
		assert_eq!(
			after_conservative
				.iter()
				.map(|m| m.id.0)
				.collect::<Vec<_>>(),
			vec![dec_2026_c]
		);

		// save_changes_contiguous extends the newest anchored range, still never touching old_2025.
		let dec_2026_d = dec_2026_c + 500;
		store
			.save_changes_contiguous(
				Id(1),
				Id(2),
				&[make_message(dec_2026_d, 2, "Live D")],
				&[Id(dec_2026_c), Id(dec_2026_d)],
				false,
				true,
			)
			.unwrap();
		let after_contiguous = store.load_channel(Id(1), Id(2)).unwrap();
		assert_eq!(
			after_contiguous.iter().map(|m| m.id.0).collect::<Vec<_>>(),
			vec![dec_2026_c, dec_2026_d]
		);
	}

	#[test]
	fn v34_to_v35_migration_clears_only_unranged_messages_and_preserves_user_data() {
		let mut store = open_mem();
		store.save_draft(Id(1), Id(2), "keep draft").unwrap();
		store.save_appearance(Appearance::Dark).unwrap();
		let prefs = ReadingPreferences {
			zoom_percent: 125,
			..Default::default()
		};
		store.save_reading_preferences(prefs).unwrap();
		let account = model::SavedAccount {
			id: Id(1),
			name: "synthetic".into(),
			display: Some("Synthetic".into()),
			avatar: None,
			discriminator: 0,
			has_token: true,
		};
		store.save_account(&account).unwrap();
		store
			.save_soundboard_favorites(Id(1), &[(None, Id(77))])
			.unwrap();
		let presence = OwnPresence {
			status: PresenceStatus::Idle,
			custom_status: "keep status".into(),
			emoji: None,
			expires_at_ms: None,
		};
		store.save_account_presence(Id(1), &presence).unwrap();
		store
			.save_channel(Id(1), Id(2), &[make_message(100, 2, "old msg")], true)
			.unwrap();
		store
			.0
			.execute(
				"INSERT INTO history_sync(account,channel,job,request,cutoff,upper_id,next_before,complete,evicted) VALUES('1','2','1','1','50','200',NULL,1,0)",
				[],
			)
			.unwrap();
		// Simulate a schema v34 database.
		store
			.0
			.execute_batch("DROP TABLE history_ranges; PRAGMA user_version=34;")
			.unwrap();

		let store = LocalStore::initialize(store.0).unwrap();
		let version: u32 = store
			.0
			.pragma_query_value(None, "user_version", |r| r.get(0))
			.unwrap();
		assert_eq!(version, crate::NATIVE_SCHEMA);
		assert_eq!(version, 35);

		let msgs: i64 = store
			.0
			.query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
			.unwrap();
		let starts: i64 = store
			.0
			.query_row("SELECT count(*) FROM history_starts", [], |r| r.get(0))
			.unwrap();
		let syncs: i64 = store
			.0
			.query_row("SELECT count(*) FROM history_sync", [], |r| r.get(0))
			.unwrap();
		let total: i64 = store
			.0
			.query_row(
				"SELECT count FROM history_totals WHERE singleton=1",
				[],
				|r| r.get(0),
			)
			.unwrap();
		assert_eq!((msgs, starts, syncs, total), (0, 0, 0, 0));

		assert_eq!(store.accounts().unwrap().len(), 1);
		assert_eq!(store.load_drafts(Id(1)).unwrap()[&Id(2)], "keep draft");
		assert_eq!(store.appearance().unwrap(), Appearance::Dark);
		assert_eq!(store.reading_preferences().unwrap(), prefs);
		assert_eq!(
			store.soundboard_favorites(Id(1)).unwrap(),
			vec![(None, Id(77))]
		);
		assert_eq!(
			store.account_presences().unwrap().get(&Id(1)),
			Some(&presence)
		);
	}

	#[test]
	fn force_sync_completion_prunes_pre_cutoff_orphans_and_ranges() {
		let mut store = open_mem();
		const EPOCH: i64 = 1_420_070_400_000;
		let cutoff = Id(500 << 22);
		let upper = Id(600 << 22);
		let old_ghost = Id(100 << 22);
		let recent = Id(550 << 22);

		store
			.save_channel(Id(1), Id(2), &[make_message(old_ghost.0, 2, "ghost")], true)
			.unwrap();
		store
			.save_sync_checkpoint(
				Id(1),
				&SyncCheckpoint {
					job: 1,
					scope: None,
					started_ms: ((upper.0 - 1) >> 22) as i64 + EPOCH,
					cutoff_ms: (cutoff.0 >> 22) as i64 + EPOCH,
					payload: Vec::new(),
				},
			)
			.unwrap();
		let coverage = HistoryCoverage {
			job: 1,
			request: 1,
			cutoff,
			upper,
			before: None,
			next_before: None,
			complete: true,
			revision: 0,
		};
		store
			.save_sync_page(
				Id(1),
				Id(2),
				&[make_message(recent.0, 2, "recent")],
				&coverage,
			)
			.unwrap();
		let raw_count: i64 = store
			.0
			.query_row(
				"SELECT count(*) FROM messages WHERE account='1' AND channel='2'",
				[],
				|r| r.get(0),
			)
			.unwrap();
		assert_eq!(raw_count, 1);
		let loaded = store.load_channel(Id(1), Id(2)).unwrap();
		assert_eq!(loaded.len(), 1);
		assert_eq!(loaded[0].id, recent);
		assert!(
			store
				.load_history_page(
					Id(1),
					Id(2),
					HistoryPageQuery {
						around: Some(old_ghost),
						limit: 10,
						..HistoryPageQuery::default()
					}
				)
				.unwrap()
				.is_empty()
		);
	}

	#[test]
	fn history_ranges_cap_evicts_oldest_range_and_its_messages() {
		let mut store = open_mem();
		store
			.0
			.execute(
				"INSERT INTO history_sync(account,channel,job,request,cutoff,upper_id,next_before,complete,evicted) VALUES('1','2','1','1','1','4000',NULL,1,0)",
				[],
			)
			.unwrap();
		for i in 0..35_u64 {
			let id = (i + 1) * 100;
			store
				.save_channel(Id(1), Id(2), &[make_message(id, 2, "island")], i == 0)
				.unwrap();
		}
		let ranges = load_ranges(&store.0, "1", "2").unwrap();
		assert_eq!(ranges.len(), MAX_HISTORY_RANGES_PER_CHANNEL);
		assert_eq!(ranges[0].start_id, Id(400));
		assert_eq!(ranges.last().unwrap().end_id, Id(3500));
		let remaining_msgs: i64 = store
			.0
			.query_row(
				"SELECT count(*) FROM messages WHERE account='1' AND channel='2'",
				[],
				|r| r.get(0),
			)
			.unwrap();
		assert_eq!(remaining_msgs, MAX_HISTORY_RANGES_PER_CHANNEL as i64);
		let (complete, evicted): (bool, bool) = store
			.0
			.query_row(
				"SELECT complete,evicted FROM history_sync WHERE account='1' AND channel='2'",
				[],
				|r| Ok((r.get(0)?, r.get(1)?)),
			)
			.unwrap();
		assert!(!complete && evicted);
		assert!(
			!store
				.history_coverage(Id(1), Id(2))
				.unwrap()
				.unwrap()
				.complete
		);
	}

	#[test]
	fn clear_server_history_is_scoped_to_one_guild() {
		let mut store = open_mem();
		const EPOCH: i64 = 1_420_070_400_000;
		store
			.save_sync_checkpoint(
				Id(1),
				&SyncCheckpoint {
					job: 1,
					scope: None,
					started_ms: EPOCH,
					cutoff_ms: EPOCH,
					payload: Vec::new(),
				},
			)
			.unwrap();
		let cov = HistoryCoverage {
			job: 1,
			request: 1,
			cutoff: Id(1),
			upper: Id(1_000),
			before: None,
			next_before: None,
			complete: true,
			revision: 0,
		};
		// Guild 10 channel 100 + archived thread 101; Guild 20 channel 200; DM channel 300.
		store
			.save_sync_page_scoped(
				Id(1),
				Id(100),
				&[make_message(10, 100, "g10")],
				&cov,
				Some(Id(10)),
				None,
			)
			.unwrap();
		store
			.save_sync_page_scoped(
				Id(1),
				Id(101),
				&[make_message(11, 101, "g10 thread")],
				&cov,
				Some(Id(10)),
				Some(Id(100)),
			)
			.unwrap();
		// Guild 10 ordinarily browsed channel 102 (never recorded in history_scopes).
		store
			.save_channel(
				Id(1),
				Id(102),
				&[make_message(14, 102, "browsed g10")],
				true,
			)
			.unwrap();
		store
			.save_sync_page_scoped(
				Id(1),
				Id(200),
				&[make_message(12, 200, "g20")],
				&cov,
				Some(Id(20)),
				None,
			)
			.unwrap();
		store
			.save_channel(Id(1), Id(300), &[make_message(13, 300, "dm")], true)
			.unwrap();
		store
			.save_server_displays(
				Id(1),
				&[
					crate::ServerDisplay {
						guild: Id(10),
						name: Some("Guild 10".into()),
						icon: None,
					},
					crate::ServerDisplay {
						guild: Id(20),
						name: Some("Guild 20".into()),
						icon: None,
					},
				],
			)
			.unwrap();
		// Other account in Guild 10 survives.
		store
			.save_sync_checkpoint(
				Id(2),
				&SyncCheckpoint {
					job: 1,
					scope: Some(Id(10)),
					started_ms: EPOCH,
					cutoff_ms: EPOCH,
					payload: Vec::new(),
				},
			)
			.unwrap();
		store
			.save_sync_page_scoped(
				Id(2),
				Id(100),
				&[make_message(10, 100, "other account")],
				&cov,
				Some(Id(10)),
				None,
			)
			.unwrap();

		// Passing Id(200) (scoped to Guild 20) must not delete Guild 20; duplicates dedupe.
		store
			.clear_server_history(Id(1), Id(10), &[Id(102), Id(102), Id(100), Id(200)])
			.unwrap();

		assert!(store.load_channel(Id(1), Id(100)).unwrap().is_empty());
		assert!(store.load_channel(Id(1), Id(101)).unwrap().is_empty());
		assert!(store.load_channel(Id(1), Id(102)).unwrap().is_empty());
		for table in ["messages", "history_ranges", "history_starts", "channels"] {
			let left: i64 = store
				.0
				.query_row(
					&format!("SELECT count(*) FROM {table} WHERE account='1' AND channel='102'"),
					[],
					|r| r.get(0),
				)
				.unwrap();
			assert_eq!(left, 0, "{table} should be cleared for browsed channel 102");
		}
		assert_eq!(store.load_channel(Id(1), Id(200)).unwrap().len(), 1);
		assert_eq!(store.load_channel(Id(1), Id(300)).unwrap().len(), 1);
		assert_eq!(store.load_channel(Id(2), Id(100)).unwrap().len(), 1);
		assert!(store.load_sync_checkpoint(Id(1)).unwrap().is_some());
		assert!(store.load_sync_checkpoint(Id(2)).unwrap().is_some());
		assert_eq!(
			store.load_server_displays(Id(1)).unwrap(),
			vec![crate::ServerDisplay {
				guild: Id(20),
				name: Some("Guild 20".into()),
				icon: None,
			}]
		);
	}

	#[test]
	fn ephemeral_rows_are_skipped_without_failing_channel_load() {
		let mut store = open_mem();
		store
			.save_channel(
				Id(1),
				Id(2),
				&[
					make_message(10, 2, "normal before"),
					make_message(11, 2, "normal placeholder"),
					make_message(12, 2, "normal after"),
				],
				true,
			)
			.unwrap();
		store
			.0
			.execute(
				"UPDATE messages SET original_flags='64' WHERE account='1' AND channel='2' AND id='11'",
				[],
			)
			.unwrap();
		let loaded = store.load_channel(Id(1), Id(2)).unwrap();
		assert_eq!(
			loaded.iter().map(|m| m.id.0).collect::<Vec<_>>(),
			vec![10, 12]
		);
		let by_ids = store
			.load_messages_by_ids(Id(1), Id(2), &[Id(10), Id(11), Id(12)])
			.unwrap();
		assert_eq!(
			by_ids.iter().map(|m| m.id.0).collect::<Vec<_>>(),
			vec![10, 12]
		);

		// Corrupt non-numeric flags still fail loudly.
		store
			.0
			.execute(
				"UPDATE messages SET original_flags='bad' WHERE account='1' AND channel='2' AND id='11'",
				[],
			)
			.unwrap();
		assert!(matches!(
			store.load_channel(Id(1), Id(2)),
			Err(StoreError::Incompatible)
		));
	}

	#[test]
	fn update_cached_messages_only_updates_existing_rows_without_adding_gaps() {
		let mut store = open_mem();
		store
			.save_channel(Id(1), Id(2), &[make_message(10, 2, "original")], true)
			.unwrap();
		let mut edited = make_message(10, 2, "edited bg");
		edited.edited = true;
		edited.reactions = Some(vec![model::Reaction {
			emoji: model::ReactionEmoji {
				id: None,
				name: Some("🔥".into()),
			},
			count: 2,
			me: true,
			me_burst: false,
			count_details: Default::default(),
			burst_colors: Vec::new(),
		}]);
		let missing = make_message(999_999, 2, "must not insert");
		assert_eq!(
			store
				.update_cached_messages(Id(1), Id(2), &[edited.clone(), missing])
				.unwrap(),
			1
		);
		let loaded = store.load_channel(Id(1), Id(2)).unwrap();
		assert_eq!(loaded.len(), 1);
		assert_eq!(loaded[0].content, "edited bg");
		assert_eq!(loaded[0].reactions, edited.reactions);
		assert_eq!(load_ranges(&store.0, "1", "2").unwrap().len(), 1);
		assert!(!store.update_cached_message(Id(1), Id(2), &edited).unwrap());
	}
}
