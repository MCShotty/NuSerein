//! Offline release component timings for local-store startup paths.
//! Build with `cargo test --release --locked -p local-store --test startup_bench --no-run`,
//! then run each ignored test in the produced executable with `--nocapture --test-threads=1`.
use local_store::{AppPreferences, Appearance, LocalStore, cache_budget::CacheBudget};
use model::{Id, OwnPresence, PresenceStatus, ReadingPreferences, SavedAccount};
use std::{path::PathBuf, time::Instant};

struct TempDir(PathBuf);

impl TempDir {
	fn new(label: &str) -> Self {
		let path = std::env::temp_dir().join(format!(
			"serein-startup-bench-{label}-{}-{}",
			std::process::id(),
			std::time::SystemTime::now()
				.duration_since(std::time::UNIX_EPOCH)
				.unwrap_or_default()
				.as_nanos()
		));
		let _ = std::fs::remove_dir_all(&path);
		std::fs::create_dir_all(&path).unwrap();
		Self(path)
	}
}

impl Drop for TempDir {
	fn drop(&mut self) {
		let _ = std::fs::remove_dir_all(&self.0);
	}
}

fn seed_store(path: &std::path::Path) {
	let mut store = LocalStore::open(path).unwrap();
	store
		.save_app_preferences(&AppPreferences::default())
		.unwrap();
	store.save_appearance(Appearance::Dark).unwrap();
	store.save_theme_variant(Some("midnight")).unwrap();
	store.save_minimize_to_tray(true).unwrap();
	store.save_game_activity_enabled(false).unwrap();
	store
		.save_reading_preferences(ReadingPreferences::default())
		.unwrap();
	for id in 1..=3 {
		store
			.save_account(&SavedAccount {
				id: Id(id),
				name: format!("synthetic_{id}"),
				display: Some(format!("Synthetic User {id}")),
				avatar: None,
				discriminator: 0,
				has_token: true,
			})
			.unwrap();
		store
			.save_account_presence(
				Id(id),
				&OwnPresence {
					status: PresenceStatus::Online,
					custom_status: format!("Status {id}"),
					emoji: None,
					expires_at_ms: None,
				},
			)
			.unwrap();
	}
}

fn read_startup_settings(store: &LocalStore) {
	let _ = store.appearance().unwrap();
	let _ = store.theme_variant().unwrap();
	let _ = store.account_presences().unwrap();
	let _ = store.minimize_to_tray().unwrap();
	let _ = store.game_activity_enabled().unwrap();
	let _ = store.reading_preferences().unwrap();
}

#[test]
#[ignore = "release component benchmark; one warmup and five measured database opens"]
fn reopen_existing_store() {
	let dir = TempDir::new("reopen");
	let path = dir.0.join("client.sqlite3");
	seed_store(&path);

	for run in 0..6 {
		let start = Instant::now();
		let store = LocalStore::open(&path).unwrap();
		let _ = store.app_preferences().unwrap();
		read_startup_settings(&store);
		drop(store);
		let elapsed = start.elapsed();
		if run > 0 {
			println!(
				"single_open_startup sample {run}: {:.3} ms",
				elapsed.as_secs_f64() * 1000.0
			);
		}
	}

	for run in 0..6 {
		let start = Instant::now();
		let first = LocalStore::open(&path).unwrap();
		let _ = first.app_preferences().unwrap();
		drop(first);
		let second = LocalStore::open(&path).unwrap();
		read_startup_settings(&second);
		drop(second);
		let elapsed = start.elapsed();
		if run > 0 {
			println!(
				"double_open_startup sample {run}: {:.3} ms",
				elapsed.as_secs_f64() * 1000.0
			);
		}
	}
}

#[test]
#[ignore = "release component benchmark; cold CacheBudget::maintain over 5,000 synthetic cached files"]
fn cold_cache_budget_maintain() {
	let dir = TempDir::new("budget");
	let path = dir.0.join("client.sqlite3");
	seed_store(&path);
	let artwork = dir.0.join("avatars/1/artwork");
	let media = dir.0.join("avatars/1");
	std::fs::create_dir_all(&artwork).unwrap();
	let payload = [0_u8; 64];
	for i in 0..2500_u32 {
		std::fs::write(artwork.join(format!("a{i:04}.img")), payload).unwrap();
		std::fs::write(media.join(format!("m{i:04}.img")), payload).unwrap();
	}

	for run in 0..6 {
		let start = Instant::now();
		let budget = CacheBudget::for_root(&dir.0);
		let usage = budget.maintain(|_, _| Ok(())).unwrap();
		assert!(usage.artwork > 0 && usage.media > 0);
		drop(budget);
		let elapsed = start.elapsed();
		if run > 0 {
			println!(
				"cold_budget_maintain_5000 sample {run}: {:.3} ms",
				elapsed.as_secs_f64() * 1000.0
			);
		}
	}
}
