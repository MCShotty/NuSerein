//! Byte-bounded cache removal. Durable intents prevent interrupted cleanup from
//! exposing the remainder on the next launch.
use super::{Id, LocalStore, OptionalExtension, Result, StoreError, params};

pub(super) const CLEANUP_BYTES: i64 = 4 * 1024 * 1024;
const CACHE_TABLES: &[&str] = &[
	"messages",
	"member_displays",
	"expression_catalogs",
	"sticker_pack_hints",
	"server_displays",
	"channels",
	"history_starts",
	"history_ranges",
	"history_channels",
	"history_tombstones",
	"history_sync",
	"sync_checkpoints",
	// Parent links remain available until every corresponding data/coverage row is gone.
	"history_scopes",
];
const ACCOUNT_TABLES: &[&str] = &[
	"drafts",
	"gif_favorites",
	"soundboard_favorites",
	"channel_preferences",
	"account_presence",
	"accounts",
];

impl LocalStore {
	pub(super) fn cleanup_cache_scope(
		&mut self,
		account: Id,
		channel: Option<Id>,
		forget: bool,
	) -> Result<()> {
		if account.0 == 0 || channel.is_some_and(|id| id.0 == 0) || forget && channel.is_some() {
			return Err(StoreError::Capacity);
		}
		self.0.execute("INSERT INTO cache_cleanup(account,channel,forget) VALUES(?1,?2,?3) ON CONFLICT(account) DO UPDATE SET channel=CASE WHEN cache_cleanup.channel IS NULL OR excluded.channel IS NULL OR cache_cleanup.channel!=excluded.channel THEN NULL ELSE cache_cleanup.channel END,forget=max(cache_cleanup.forget,excluded.forget)",params![account.to_string(),channel.map(|id|id.to_string()),forget])?;
		self.finish_cache_cleanups()
	}
	pub(super) fn finish_cache_cleanups(&mut self) -> Result<()> {
		loop {
			let pending: Option<(String, Option<String>, bool)> = self
				.0
				.query_row(
					"SELECT account,channel,forget FROM cache_cleanup LIMIT 1",
					[],
					|row| {
						for column in 0..=1 {
							let field = row.get_ref(column)?;
							if !matches!(field, rusqlite::types::ValueRef::Null)
								&& field.as_str()?.len() > 20
							{
								return Err(rusqlite::Error::InvalidQuery);
							}
						}
						Ok((row.get(0)?, row.get(1)?, row.get(2)?))
					},
				)
				.optional()?;
			let Some((account, channel, forget)) = pending else {
				return Ok(());
			};
			let account = account
				.parse::<Id>()
				.map_err(|_| StoreError::Incompatible)?;
			let channel = channel
				.map(|id| id.parse::<Id>())
				.transpose()
				.map_err(|_| StoreError::Incompatible)?;
			if let Some(channel) = channel {
				self.cleanup_channel_descendants(account, channel)?;
			} else {
				for table in CACHE_TABLES {
					self.delete_cache_rows(table, account, None)?;
				}
			}
			if forget {
				for table in ACCOUNT_TABLES {
					self.delete_cache_rows(table, account, None)?;
				}
			}
			self.0.execute(
				"DELETE FROM cache_cleanup WHERE account=?1",
				[account.to_string()],
			)?;
			self.reclaim_history_space()?;
		}
	}
	/// Indexed depth-first cleanup needs at most eight retained IDs. A child's
	/// parent link is removed last, so the durable root intent survives interruption.
	fn cleanup_channel_descendants(&mut self, account: Id, root: Id) -> Result<()> {
		let mut path = vec![root];
		self.advance_cleanup_revision(account, root)?;
		while let Some(channel) = path.last().copied() {
			let child: Option<String> = self
				.0
				.query_row(
					"SELECT channel FROM history_scopes WHERE account=?1 AND parent=?2 ORDER BY channel LIMIT 1",
					params![account.to_string(), channel.to_string()],
					|row| {
						let text = row.get_ref(0)?.as_str()?;
						if text.is_empty() || text.len() > 20 {
							return Err(rusqlite::Error::InvalidQuery);
						}
						Ok(text.to_owned())
					},
				)
				.optional()?;
			if let Some(child) = child {
				let child = child.parse::<Id>().map_err(|_| StoreError::Incompatible)?;
				if child.0 == 0 || path.contains(&child) || path.len() >= 8 {
					return Err(StoreError::Incompatible);
				}
				self.advance_cleanup_revision(account, child)?;
				path.push(child);
				continue;
			}
			for table in [
				"messages",
				"channels",
				"history_starts",
				"history_ranges",
				"history_tombstones",
				"history_sync",
			] {
				self.delete_cache_rows(table, account, Some(("channel", channel)))?;
			}
			// Keep the advanced revision as a tombstone for already admitted pages.
			// Account-wide cache cleanup retires it together with the active checkpoint.
			self.delete_cache_rows("history_scopes", account, Some(("channel", channel)))?;
			path.pop();
		}
		Ok(())
	}
	/// Remove cached history, member displays, expression catalogs, and server display
	/// hints belonging only to `(account, guild)`. Unions channels recorded in
	/// `history_scopes` for `(account, guild)` with the caller-provided `channels` slice
	/// so ordinarily browsed channels (never written to `history_scopes`) are wiped too.
	/// Other guilds, DMs, other accounts, and account-wide Force Sync checkpoints are preserved.
	pub fn clear_server_history(&mut self, account: Id, guild: Id, channels: &[Id]) -> Result<()> {
		if account.0 == 0 || guild.0 == 0 || channels.iter().any(|id| id.0 == 0) {
			return Err(StoreError::Capacity);
		}
		let account_text = account.to_string();
		let guild_text = guild.to_string();
		let mut targets: std::collections::BTreeSet<Id> = channels.iter().copied().collect();
		loop {
			let next: Option<String> = self
				.0
				.query_row(
					"SELECT channel FROM history_scopes WHERE account=?1 AND guild=?2 ORDER BY channel LIMIT 1",
					params![account_text, guild_text],
					|row| {
						let text = row.get_ref(0)?.as_str()?;
						if text.is_empty() || text.len() > 20 {
							return Err(rusqlite::Error::InvalidQuery);
						}
						Ok(text.to_owned())
					},
				)
				.optional()?;
			let Some(channel) = next else {
				break;
			};
			let channel = channel
				.parse::<Id>()
				.map_err(|_| StoreError::Incompatible)?;
			targets.remove(&channel);
			self.cleanup_channel_descendants(account, channel)?;
		}
		for channel in targets {
			let scoped_guild: Option<Option<String>> = self
				.0
				.query_row(
					"SELECT guild FROM history_scopes WHERE account=?1 AND channel=?2",
					params![account_text, channel.to_string()],
					|row| row.get(0),
				)
				.optional()?;
			if let Some(existing_guild) = scoped_guild
				&& existing_guild.as_deref() != Some(guild_text.as_str())
			{
				continue;
			}
			self.cleanup_channel_descendants(account, channel)?;
		}
		for table in ["member_displays", "expression_catalogs", "server_displays"] {
			self.delete_cache_rows(table, account, Some(("guild", guild)))?;
		}
		self.0.execute(
			"DELETE FROM sync_checkpoints WHERE account=?1 AND scope=?2",
			params![account_text, guild_text],
		)?;
		self.reclaim_history_space()?;
		Ok(())
	}
	fn advance_cleanup_revision(&self, account: Id, channel: Id) -> Result<()> {
		self.0.execute("INSERT INTO history_channels(account,channel,revision) VALUES(?1,?2,1) ON CONFLICT(account,channel) DO UPDATE SET revision=revision+1",params![account.to_string(),channel.to_string()])?;
		Ok(())
	}
	/// The caller owns its access/epoch fence. All dynamic identifiers come from
	/// the fixed table/column lists here, never from persisted or remote text.
	pub(super) fn delete_cache_rows(
		&mut self,
		table: &str,
		account: Id,
		scope: Option<(&str, Id)>,
	) -> Result<usize> {
		if !CACHE_TABLES.contains(&table) && !ACCOUNT_TABLES.contains(&table) {
			return Err(StoreError::Incompatible);
		}
		if scope.is_some_and(|(column, _)| !matches!(column, "channel" | "guild")) {
			return Err(StoreError::Incompatible);
		}
		let charge = self.cache_row_charge(table, None)?;
		let filter = match scope {
			Some((column, _)) => format!("account=?1 AND {column}=?2"),
			None => "account=?1".to_owned(),
		};
		let sql = format!("SELECT rowid,{charge} FROM {table} WHERE {filter} LIMIT 128");
		let mut removed = 0;
		loop {
			let mut query = self.0.prepare_cached(&sql)?;
			let mut values = vec![account.to_string()];
			if let Some((_, id)) = scope {
				values.push(id.to_string());
			}
			let mut rows = query.query(rusqlite::params_from_iter(values))?;
			let mut victims = Vec::new();
			let mut bytes = 0i64;
			while let Some(row) = rows.next()? {
				let row_bytes: i64 = row.get(1)?;
				if row_bytes < 0 {
					return Err(StoreError::Incompatible);
				}
				if !victims.is_empty() && bytes.saturating_add(row_bytes) > CLEANUP_BYTES {
					break;
				}
				victims.push(row.get::<_, i64>(0)?);
				bytes = bytes.saturating_add(row_bytes);
			}
			drop(rows);
			drop(query);
			if victims.is_empty() {
				return Ok(removed);
			}
			let transaction = self.0.transaction()?;
			for rowid in &victims {
				transaction.execute(&format!("DELETE FROM {table} WHERE rowid=?1"), [rowid])?;
			}
			transaction.commit()?;
			removed += victims.len();
			self.reclaim_history_space()?;
		}
	}
	pub(super) fn cache_row_charge(&self, table: &str, alias: Option<&str>) -> Result<String> {
		if !CACHE_TABLES.contains(&table) && !ACCOUNT_TABLES.contains(&table) {
			return Err(StoreError::Incompatible);
		}
		let prefix = alias.map(|alias| format!("{alias}.")).unwrap_or_default();
		let mut query = self.0.prepare(&format!("PRAGMA table_info({table})"))?;
		let mut rows = query.query([])?;
		let mut expression = "256".to_owned();
		while let Some(row) = rows.next()? {
			let name: String = row.get(1)?;
			if !name
				.bytes()
				.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
			{
				return Err(StoreError::Incompatible);
			}
			expression.push_str(&format!(
				"+coalesce(length(CAST({prefix}{name} AS BLOB)),0)"
			));
		}
		Ok(expression)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use rusqlite::Connection;
	fn store() -> LocalStore {
		LocalStore::initialize(Connection::open_in_memory().unwrap()).unwrap()
	}
	#[test]
	fn interrupted_channel_cleanup_finishes_before_store_is_returned() {
		let mut store = store();
		for (account, channel) in [(1, 2), (1, 3), (9, 2)] {
			store.0.execute("INSERT INTO messages(account,channel,id,author,name,content,edited,unsupported) VALUES(?1,?2,'10','4','Display','cached',0,0)",params![account.to_string(),channel.to_string()]).unwrap();
			store.0.execute("INSERT INTO history_ranges(account,channel,start_id,end_id,reaches_oldest) VALUES(?1,?2,'10','10',0)",params![account.to_string(),channel.to_string()]).unwrap();
		}
		store
			.save_draft(Id(1), Id(2), "draft survives cache cleanup")
			.unwrap();
		store
			.0
			.execute(
				"INSERT INTO cache_cleanup(account,channel,forget) VALUES('1','2',0)",
				[],
			)
			.unwrap();
		store = LocalStore::initialize(store.0).unwrap();
		assert!(store.load_channel(Id(1), Id(2)).unwrap().is_empty());
		assert_eq!(store.load_channel(Id(1), Id(3)).unwrap().len(), 1);
		assert_eq!(store.load_channel(Id(9), Id(2)).unwrap().len(), 1);
		assert_eq!(
			store.load_drafts(Id(1)).unwrap()[&Id(2)],
			"draft survives cache cleanup"
		);
		let pending: i64 = store
			.0
			.query_row("SELECT count(*) FROM cache_cleanup", [], |row| row.get(0))
			.unwrap();
		assert_eq!(pending, 0);
	}
	#[test]
	fn failed_cleanup_keeps_intent_and_forget_recovers_without_other_account_loss() {
		let mut store = store();
		store.0.execute_batch("INSERT INTO messages(account,channel,id,author,name,content,edited,unsupported) VALUES('1','2','9','4','Display','cached',0,0); INSERT INTO history_ranges(account,channel,start_id,end_id,reaches_oldest) VALUES('1','2','9','9',0); INSERT INTO messages(account,channel,id,author,name,content,edited,unsupported) VALUES('9','2','9','4','Other','cached',0,0); INSERT INTO history_ranges(account,channel,start_id,end_id,reaches_oldest) VALUES('9','2','9','9',0); CREATE TRIGGER reject_cache_delete BEFORE DELETE ON messages WHEN old.account='1' BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;").unwrap();
		store.save_draft(Id(1), Id(2), "remove on forget").unwrap();
		store
			.save_draft(Id(9), Id(2), "preserve other account")
			.unwrap();
		assert_eq!(store.forget_account(Id(1)), Err(StoreError::Unavailable));
		let pending: i64 = store
			.0
			.query_row(
				"SELECT count(*) FROM cache_cleanup WHERE account='1' AND forget=1",
				[],
				|row| row.get(0),
			)
			.unwrap();
		assert_eq!(pending, 1);
		store
			.0
			.execute_batch("DROP TRIGGER reject_cache_delete;")
			.unwrap();
		store = LocalStore::initialize(store.0).unwrap();
		assert!(store.load_drafts(Id(1)).unwrap().is_empty());
		assert!(store.load_channel(Id(1), Id(2)).unwrap().is_empty());
		assert_eq!(
			store.load_drafts(Id(9)).unwrap()[&Id(2)],
			"preserve other account"
		);
		assert_eq!(store.load_channel(Id(9), Id(2)).unwrap().len(), 1);
	}
}
