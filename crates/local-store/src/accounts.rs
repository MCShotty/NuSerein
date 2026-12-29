//! Saved-account roster and account-scoped GIF preferences.
use super::{Id, LocalStore, OptionalExtension, Result, StoreError, params};

impl LocalStore {
	/// Saved GIF favorites for one account, newest first. Rejected rows are skipped.
	pub fn gif_favorites(&self, account: Id) -> Result<Vec<model::Gif>> {
		let mut statement = self.0.prepare(
			"SELECT id,title,url,preview,width,height FROM gif_favorites WHERE account=?1 ORDER BY position LIMIT 100",
		)?;
		let rows = statement.query_map([account.to_string()], |row| {
			Ok(model::Gif {
				id: row.get(0)?,
				title: row.get(1)?,
				url: row.get(2)?,
				preview: row.get(3)?,
				width: row.get::<_, u32>(4)?,
				height: row.get::<_, u32>(5)?,
			})
		})?;
		let mut favorites = Vec::new();
		for gif in rows {
			let gif = gif?;
			if gif.valid()
				&& !favorites
					.iter()
					.any(|known: &model::Gif| known.id == gif.id)
			{
				favorites.push(gif);
			}
		}
		Ok(favorites)
	}
	/// Replaces the account's favorites atomically; the list is bounded like the in-memory one.
	pub fn save_gif_favorites(&mut self, account: Id, favorites: &[model::Gif]) -> Result<()> {
		if favorites.len() > model::MAX_GIF_FAVORITES || !favorites.iter().all(model::Gif::valid) {
			return Err(StoreError::Capacity);
		}
		let transaction = self.0.transaction()?;
		transaction.execute(
			"DELETE FROM gif_favorites WHERE account=?1",
			[account.to_string()],
		)?;
		for (position, gif) in favorites.iter().enumerate() {
			transaction.execute(
				"INSERT INTO gif_favorites VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
				rusqlite::params![
					account.to_string(),
					position as i64,
					gif.id,
					gif.title,
					gif.url,
					gif.preview,
					gif.width,
					gif.height
				],
			)?;
		}
		transaction.commit()?;
		Ok(())
	}
	/// A small ordered list of keys. Catalog membership is checked by the live client.
	pub fn soundboard_favorites(&self, account: Id) -> Result<Vec<model::soundboard::Favorite>> {
		let raw: Option<Option<String>> = self.0.query_row(
			"SELECT CASE WHEN length(CAST(value AS BLOB))<=2048 THEN value END FROM soundboard_favorites WHERE account=?1",
			[account.to_string()], |row| row.get(0),
		).optional()?;
		let favorites = match raw {
			None => Vec::new(),
			Some(Some(raw)) => serde_json::from_str(&raw).map_err(|_| StoreError::Incompatible)?,
			Some(None) => return Err(StoreError::Incompatible),
		};
		if !model::soundboard::valid_favorites(&favorites) {
			return Err(StoreError::Incompatible);
		}
		Ok(favorites)
	}

	pub fn save_soundboard_favorites(
		&self,
		account: Id,
		favorites: &[model::soundboard::Favorite],
	) -> Result<()> {
		if account.0 == 0 || !model::soundboard::valid_favorites(favorites) {
			return Err(StoreError::Capacity);
		}
		let value = serde_json::to_string(favorites).map_err(|_| StoreError::Incompatible)?;
		if value.len() > 2048 {
			return Err(StoreError::Capacity);
		}
		let saved = self.0.execute(
			"INSERT INTO soundboard_favorites(account,value) SELECT account,?2 FROM accounts WHERE account=?1 ON CONFLICT(account) DO UPDATE SET value=excluded.value",
			params![account.to_string(),value],
		)?;
		if saved == 0 {
			return Err(StoreError::Incompatible);
		}
		Ok(())
	}

	/// Switcher roster, most recently used first. Damaged rows are skipped, never fatal.
	pub fn accounts(&self) -> Result<Vec<model::SavedAccount>> {
		Ok(self.ordered_accounts()?.0)
	}
	/// Valid rows newest first, bounded, plus the IDs of every row that cannot produce a
	/// usable account. Filtering happens before the bound, so a row the switcher could never
	/// offer — a damaged ID or avatar written outside this client — cannot hide a real one.
	pub(super) fn ordered_accounts(&self) -> Result<(Vec<model::SavedAccount>, Vec<String>)> {
		ordered_accounts_from(&self.0)
	}
	/// Records whether the credential store holds this account's own entry. Separate from
	/// `save_account` so an identity refresh can never claim a token that was never written.
	pub fn set_account_token(&self, account: Id, has_token: bool) -> Result<()> {
		self.0.execute(
			"UPDATE accounts SET has_token=?2 WHERE account=?1",
			params![account.to_string(), i64::from(has_token)],
		)?;
		Ok(())
	}
	/// Remembers one account and returns the IDs pruned to keep the roster bounded.
	/// Callers own removing the pruned accounts' credential-store entries.
	pub fn save_account(&mut self, account: &model::SavedAccount) -> Result<Vec<Id>> {
		if !account.is_valid() {
			return Err(StoreError::Capacity);
		}
		let transaction = self.0.transaction()?;
		transaction.execute(
			"INSERT INTO accounts(account,name,display,avatar,discriminator,touched) VALUES(?1,?2,?3,?4,?5,
             MAX(unixepoch('subsec')*1000,(SELECT IFNULL(MAX(touched),0)+1 FROM accounts)))
             ON CONFLICT(account) DO UPDATE SET name=excluded.name,display=excluded.display,avatar=excluded.avatar,discriminator=excluded.discriminator,touched=excluded.touched",
			params![
				account.id.to_string(),
				account.name,
				account.display,
				account.avatar,
				account.discriminator
			],
		)?;
		// Keep the newest valid rows and drop everything else, damaged rows included, so a row
		// that cannot be offered never costs a real account its place.
		let (keep, damaged) = ordered_accounts_from(&transaction)?;
		let keep: std::collections::BTreeSet<Id> = keep.into_iter().map(|a| a.id).collect();
		let mut pruned = Vec::new();
		{
			let mut query = transaction.prepare("SELECT account FROM accounts")?;
			let mut rows = query.query([])?;
			while let Some(row) = rows.next()? {
				let stored: String = row.get(0)?;
				match stored.parse::<Id>() {
					Ok(id) if keep.contains(&id) => {}
					Ok(id) => pruned.push(id),
					Err(_) => {}
				}
			}
		}
		for id in &pruned {
			let account_id = id.to_string();
			transaction.execute(
				"INSERT INTO cache_cleanup(account,channel,forget) VALUES(?1,NULL,1) ON CONFLICT(account) DO UPDATE SET channel=NULL,forget=1",
				[&account_id],
			)?;
			transaction.execute(
				"DELETE FROM soundboard_favorites WHERE account=?1",
				[&account_id],
			)?;
			transaction.execute("DELETE FROM accounts WHERE account=?1", [&account_id])?;
		}
		for id in damaged {
			transaction.execute("DELETE FROM soundboard_favorites WHERE account=?1", [&id])?;
			transaction.execute("DELETE FROM accounts WHERE account=?1", [&id])?;
		}
		transaction.commit()?;
		Ok(pruned)
	}
	pub fn forget_account(&mut self, account: Id) -> Result<()> {
		self.cleanup_cache_scope(account, None, true)
	}
}

fn ordered_accounts_from(
	connection: &rusqlite::Connection,
) -> Result<(Vec<model::SavedAccount>, Vec<String>)> {
	let mut query = connection.prepare(
		"SELECT account,name,display,avatar,discriminator,has_token FROM accounts ORDER BY touched DESC,account",
	)?;
	let mut rows = query.query([])?;
	let mut accounts = Vec::new();
	let mut damaged = Vec::new();
	while let Some(row) = rows.next()? {
		let stored: String = row.get(0)?;
		let account = stored.parse::<Id>().ok().map(|id| {
			Ok::<_, rusqlite::Error>(model::SavedAccount {
				id,
				name: row.get(1)?,
				display: row.get(2)?,
				avatar: row.get(3)?,
				discriminator: row.get::<_, i64>(4)?.clamp(0, 9999) as u16,
				has_token: row.get::<_, i64>(5)? == 1,
			})
		});
		match account {
			Some(account) if account.as_ref().is_ok_and(model::SavedAccount::is_valid) => {
				accounts.push(account?);
			}
			_ => damaged.push(stored),
		}
	}
	accounts.truncate(model::MAX_SAVED_ACCOUNTS);
	Ok((accounts, damaged))
}

#[cfg(test)]
mod tests {
	use super::*;
	use rusqlite::Connection;

	fn entry(id: u64) -> model::SavedAccount {
		model::SavedAccount {
			id: Id(id),
			name: format!("synthetic{id}"),
			display: Some(format!("Synthetic {id}")),
			avatar: None,
			discriminator: 0,
			has_token: false,
		}
	}

	#[test]
	fn pruning_ninth_account_records_atomic_cache_cleanup_intent_and_purges_on_finish() {
		let mut store = LocalStore::initialize(Connection::open_in_memory().unwrap()).unwrap();
		for id in 1..=(model::MAX_SAVED_ACCOUNTS as u64) {
			assert!(store.save_account(&entry(id)).unwrap().is_empty());
		}
		for account in [1_u64, 2] {
			store.0.execute(
				"INSERT INTO messages(account,channel,id,author,name,content,edited,unsupported) VALUES(?1,'2','10','4','Synthetic','cached',0,0)",
				[account.to_string()],
			).unwrap();
			store.0.execute(
				"INSERT INTO history_ranges(account,channel,start_id,end_id,reaches_oldest) VALUES(?1,'2','10','10',0)",
				[account.to_string()],
			).unwrap();
		}
		store.save_draft(Id(1), Id(2), "pruned draft").unwrap();
		store.save_draft(Id(2), Id(2), "retained draft").unwrap();
		store
			.save_soundboard_favorites(Id(1), &[(None, Id(11))])
			.unwrap();
		store
			.save_soundboard_favorites(Id(2), &[(None, Id(12))])
			.unwrap();

		// A failure recording the durable cleanup intent must roll back the upsert and prune together.
		store
			.0
			.execute_batch(
				"CREATE TRIGGER reject_pruned_cleanup BEFORE INSERT ON cache_cleanup BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;",
			)
			.unwrap();
		let overflow_id = model::MAX_SAVED_ACCOUNTS as u64 + 1;
		assert_eq!(
			store.save_account(&entry(overflow_id)),
			Err(StoreError::Unavailable)
		);
		let accounts = store.accounts().unwrap();
		assert_eq!(accounts.len(), model::MAX_SAVED_ACCOUNTS);
		assert!(accounts.iter().any(|account| account.id == Id(1)));
		assert!(!accounts.iter().any(|account| account.id == Id(overflow_id)));
		assert_eq!(
			store.soundboard_favorites(Id(1)).unwrap(),
			vec![(None, Id(11))]
		);
		store
			.0
			.execute_batch("DROP TRIGGER reject_pruned_cleanup;")
			.unwrap();

		// Saving the 9th account atomically prunes account 1 and records its durable cleanup row.
		let pruned = store.save_account(&entry(overflow_id)).unwrap();
		assert_eq!(pruned, vec![Id(1)]);
		let accounts = store.accounts().unwrap();
		assert_eq!(accounts.len(), model::MAX_SAVED_ACCOUNTS);
		assert!(!accounts.iter().any(|account| account.id == Id(1)));
		assert!(accounts.iter().any(|account| account.id == Id(overflow_id)));
		assert!(store.soundboard_favorites(Id(1)).unwrap().is_empty());

		let pending: i64 = store
			.0
			.query_row(
				"SELECT count(*) FROM cache_cleanup WHERE account='1' AND channel IS NULL AND forget=1",
				[],
				|row| row.get(0),
			)
			.unwrap();
		assert_eq!(pending, 1);

		// Finishing durable cleanups purges the pruned account's cached data without touching others.
		store.finish_cache_cleanups().unwrap();
		assert!(store.load_channel(Id(1), Id(2)).unwrap().is_empty());
		assert!(store.load_drafts(Id(1)).unwrap().is_empty());
		let remaining: i64 = store
			.0
			.query_row("SELECT count(*) FROM cache_cleanup", [], |row| row.get(0))
			.unwrap();
		assert_eq!(remaining, 0);
		assert_eq!(store.load_channel(Id(2), Id(2)).unwrap().len(), 1);
		assert_eq!(store.load_drafts(Id(2)).unwrap()[&Id(2)], "retained draft");
		assert_eq!(
			store.soundboard_favorites(Id(2)).unwrap(),
			vec![(None, Id(12))]
		);
	}
}
