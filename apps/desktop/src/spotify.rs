//! Linked-account playback, independent of local game detection or Spotify IPC.
use client_core::auth::Failure;
use discord_protocol::spotify::Activity;
use std::{sync::Arc, time::Duration};
use tokio::sync::watch;

pub async fn run(
	api: Arc<discord_api::DiscordApi>,
	user: model::Id,
	mut presence: watch::Receiver<model::OwnPresence>,
	activity: watch::Sender<Option<Activity>>,
	ctx: crate::connection::UiWake,
) {
	let Ok(mut playback) = discord_api::spotify::Playback::new() else {
		return;
	};
	let mut unlinked_misses: u32 = 0;
	loop {
		if api.stopped() {
			publish(&activity, None, &ctx);
			return;
		}
		if presence.borrow_and_update().status == model::PresenceStatus::Invisible {
			publish(&activity, None, &ctx);
			playback.clear_token();
			unlinked_misses = 0;
			if presence.changed().await.is_err() {
				return;
			}
			continue;
		}
		// Let the next track arrive before replacing the current activity.
		// A zero timeout at track end used to cancel the poll and clear presence.
		let deadline = poll_timeout(remaining(&activity));
		let result = tokio::select! {
			biased;
			changed = presence.changed() => {
				if changed.is_err() { publish(&activity, None, &ctx); return; }
				unlinked_misses = 0;
				continue;
			}
			result = tokio::time::timeout(deadline, playback.poll(&api, user)) => {
				result.unwrap_or(Err(Failure::Network))
			}
		};
		publish(&activity, result.ok().flatten(), &ctx);
		let delay = if playback.has_linked_connection() {
			unlinked_misses = 0;
			remaining(&activity).clamp(Duration::from_secs(1), Duration::from_secs(15))
		} else {
			let wait = unlinked_backoff(unlinked_misses);
			unlinked_misses = unlinked_misses.saturating_add(1);
			wait
		};
		tokio::select! {
			changed = presence.changed() => {
				if changed.is_err() { publish(&activity, None, &ctx); return; }
				unlinked_misses = 0;
			}
			_ = tokio::time::sleep(delay) => {}
		}
	}
}

fn unlinked_backoff(misses: u32) -> Duration {
	match misses {
		0 => Duration::from_secs(15),
		1 => Duration::from_secs(60),
		2 => Duration::from_secs(300),
		_ => Duration::from_secs(900),
	}
}

fn remaining(activity: &watch::Sender<Option<Activity>>) -> Duration {
	let now = std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.unwrap_or_default()
		.as_millis();
	activity
		.borrow()
		.as_ref()
		.and_then(|a| a.timestamps.end)
		.map_or(Duration::from_secs(30), |end| {
			Duration::from_millis(end.saturating_sub(now.min(u64::MAX as u128) as u64))
		})
}

fn publish(
	sender: &watch::Sender<Option<Activity>>,
	next: Option<Activity>,
	ctx: &crate::connection::UiWake,
) {
	if sender.send_if_modified(|current| {
		if *current == next {
			return false;
		}
		*current = next;
		true
	}) {
		ctx.request_repaint();
	}
}

fn poll_timeout(remaining: Duration) -> Duration {
	remaining.clamp(Duration::from_secs(10), Duration::from_secs(30))
}

#[cfg(all(debug_assertions, feature = "demo"))]
pub fn debug_check() {
	for remaining in [
		Duration::ZERO,
		Duration::from_millis(1),
		Duration::from_secs(5),
	] {
		assert_eq!(poll_timeout(remaining), Duration::from_secs(10));
	}
	assert_eq!(
		poll_timeout(Duration::from_secs(90)),
		Duration::from_secs(30)
	);
	assert_eq!(unlinked_backoff(0), Duration::from_secs(15));
	assert_eq!(unlinked_backoff(1), Duration::from_secs(60));
	assert_eq!(unlinked_backoff(2), Duration::from_secs(300));
	assert_eq!(unlinked_backoff(3), Duration::from_secs(900));
	assert_eq!(unlinked_backoff(99), Duration::from_secs(900));
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn unlinked_spotify_polling_backs_off_to_fifteen_minutes() {
		assert_eq!(unlinked_backoff(0), Duration::from_secs(15));
		assert_eq!(unlinked_backoff(1), Duration::from_secs(60));
		assert_eq!(unlinked_backoff(2), Duration::from_secs(300));
		assert_eq!(unlinked_backoff(3), Duration::from_secs(900));
		assert_eq!(unlinked_backoff(10), Duration::from_secs(900));
	}
}
