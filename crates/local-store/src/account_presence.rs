use super::{LocalStore, Result, StoreError};
use model::{CustomStatusEmoji, Id, MAX_SAVED_ACCOUNTS, OwnPresence, PresenceStatus};
use std::collections::BTreeMap;

const MAX_EMOJI_JSON_BYTES: usize = 512;

#[derive(serde::Serialize, serde::Deserialize)]
struct StoredEmoji {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	id: Option<String>,
	name: String,
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	animated: bool,
}

impl StoredEmoji {
	fn encode(emoji: &CustomStatusEmoji) -> Result<String> {
		let stored = Self {
			id: emoji.id.map(|id| id.to_string()),
			name: emoji.name.clone(),
			animated: emoji.animated,
		};
		let json = serde_json::to_string(&stored).map_err(|_| StoreError::Capacity)?;
		if json.len() > MAX_EMOJI_JSON_BYTES {
			return Err(StoreError::Capacity);
		}
		Ok(json)
	}

	fn decode(raw: &str) -> Option<CustomStatusEmoji> {
		if raw.len() > MAX_EMOJI_JSON_BYTES {
			return None;
		}
		let stored: Self = serde_json::from_str(raw).ok()?;
		let id = match stored.id {
			None => None,
			Some(id) => Some(id.parse::<Id>().ok()?),
		};
		let emoji = CustomStatusEmoji {
			id,
			name: stored.name,
			animated: stored.animated,
		};
		emoji.valid().then_some(emoji)
	}
}

impl LocalStore {
	pub fn account_presences(&self) -> Result<BTreeMap<Id, OwnPresence>> {
		let mut query = self.0.prepare(
			"SELECT account, status, CASE WHEN typeof(custom_status)='text' AND length(CAST(custom_status AS BLOB))<=512 THEN custom_status ELSE NULL END, expires, CASE WHEN emoji IS NULL THEN NULL WHEN typeof(emoji)='text' AND length(CAST(emoji AS BLOB))<=512 THEN emoji ELSE '' END FROM account_presence",
		)?;
		let mut rows = query.query([])?;
		let mut presences = BTreeMap::new();
		while presences.len() < MAX_SAVED_ACCOUNTS {
			let Some(row) = rows.next()? else {
				break;
			};
			let account: String = row.get(0)?;
			let status: String = row.get(1)?;
			let custom_status: Option<String> = row.get(2)?;
			let expires: Option<i64> = row.get(3)?;
			let emoji_raw: Option<String> = row.get(4)?;
			let Some(custom_status) = custom_status else {
				continue;
			};
			let Ok(account) = account.parse::<Id>() else {
				continue;
			};
			if account.0 == 0 {
				continue;
			}
			let Some(status) = PresenceStatus::parse(&status) else {
				continue;
			};
			let expires_at_ms = match expires {
				None => None,
				Some(expires) if expires > 0 => u64::try_from(expires).ok(),
				Some(_) => continue,
			};
			let emoji = match emoji_raw {
				None => None,
				Some(raw) => match StoredEmoji::decode(&raw) {
					Some(emoji) => Some(emoji),
					None => continue,
				},
			};
			let presence = OwnPresence {
				status,
				custom_status,
				emoji,
				expires_at_ms,
			};
			if !presence.valid() {
				continue;
			}
			presences.insert(account, presence);
		}
		Ok(presences)
	}

	pub fn save_account_presence(&self, account: Id, presence: &OwnPresence) -> Result<()> {
		if account.0 == 0 || !presence.valid() {
			return Err(StoreError::Capacity);
		}
		let expires = match presence.expires_at_ms {
			None => None,
			Some(expires) => Some(i64::try_from(expires).map_err(|_| StoreError::Capacity)?),
		};
		let emoji = match &presence.emoji {
			None => None,
			Some(emoji) => Some(StoredEmoji::encode(emoji)?),
		};
		self.0.execute(
			"INSERT INTO account_presence(account,status,custom_status,expires,emoji) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(account) DO UPDATE SET status=excluded.status, custom_status=excluded.custom_status, expires=excluded.expires, emoji=excluded.emoji",
			rusqlite::params![
				account.to_string(),
				presence.status.wire(),
				presence.custom_status,
				expires,
				emoji
			],
		)?;
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use rusqlite::Connection;

	#[test]
	fn account_presence_round_trips_unicode_and_custom_emojis() {
		let store = LocalStore::initialize(Connection::open_in_memory().unwrap()).unwrap();
		let unicode = OwnPresence {
			status: PresenceStatus::DoNotDisturb,
			custom_status: "Focusing".into(),
			emoji: Some(CustomStatusEmoji::unicode("🎯")),
			expires_at_ms: Some(1_900_000_000_000),
		};
		let custom = OwnPresence {
			status: PresenceStatus::Idle,
			custom_status: String::new(),
			emoji: Some(CustomStatusEmoji::custom(Id(424242), "wave_party", true)),
			expires_at_ms: None,
		};
		let plain = OwnPresence {
			status: PresenceStatus::Online,
			custom_status: "Hello".into(),
			emoji: None,
			expires_at_ms: None,
		};
		store.save_account_presence(Id(1), &unicode).unwrap();
		store.save_account_presence(Id(2), &custom).unwrap();
		store.save_account_presence(Id(3), &plain).unwrap();

		let loaded = store.account_presences().unwrap();
		assert_eq!(loaded.get(&Id(1)), Some(&unicode));
		assert_eq!(loaded.get(&Id(2)), Some(&custom));
		assert_eq!(loaded.get(&Id(3)), Some(&plain));

		// Clearing the emoji overwrites the persisted value with NULL.
		let cleared = OwnPresence {
			emoji: None,
			..unicode.clone()
		};
		store.save_account_presence(Id(1), &cleared).unwrap();
		assert_eq!(
			store.account_presences().unwrap().get(&Id(1)),
			Some(&cleared)
		);
	}

	#[test]
	fn account_presence_migrates_legacy_schema_without_emoji_and_skips_corrupt_emoji() {
		let connection = Connection::open_in_memory().unwrap();
		connection
			.execute_batch(
				"PRAGMA user_version=33;
				CREATE TABLE account_presence(
					account TEXT PRIMARY KEY NOT NULL,
					status TEXT NOT NULL CHECK(status IN ('online','idle','dnd','invisible')),
					custom_status TEXT NOT NULL CHECK(typeof(custom_status)='text' AND length(CAST(custom_status AS BLOB))<=512),
					expires INTEGER CHECK(expires IS NULL OR (typeof(expires)='integer' AND expires>=0))
				);
				INSERT INTO account_presence(account,status,custom_status,expires) VALUES('10','online','Legacy status',NULL);",
			)
			.unwrap();
		let store = LocalStore::initialize(connection).unwrap();
		let loaded = store.account_presences().unwrap();
		assert_eq!(
			loaded.get(&Id(10)),
			Some(&OwnPresence {
				status: PresenceStatus::Online,
				custom_status: "Legacy status".into(),
				emoji: None,
				expires_at_ms: None,
			})
		);

		let with_emoji = OwnPresence {
			status: PresenceStatus::Online,
			custom_status: "Updated".into(),
			emoji: Some(CustomStatusEmoji::unicode("🔥")),
			expires_at_ms: None,
		};
		store.save_account_presence(Id(10), &with_emoji).unwrap();
		assert_eq!(
			store.account_presences().unwrap().get(&Id(10)),
			Some(&with_emoji)
		);

		// Oversized or malformed emoji rows are skipped rather than crashing the load.
		store
			.0
			.execute_batch(&format!(
				"PRAGMA ignore_check_constraints=ON;
				INSERT INTO account_presence(account,status,custom_status,expires,emoji) VALUES('11','online','Bad',NULL,'{}');
				INSERT INTO account_presence(account,status,custom_status,expires,emoji) VALUES('12','online','BadJson',NULL,'not-json');
				PRAGMA ignore_check_constraints=OFF;",
				"x".repeat(MAX_EMOJI_JSON_BYTES + 1)
			))
			.unwrap();
		let loaded = store.account_presences().unwrap();
		assert_eq!(loaded.get(&Id(10)), Some(&with_emoji));
		assert!(!loaded.contains_key(&Id(11)));
		assert!(!loaded.contains_key(&Id(12)));
	}
}
