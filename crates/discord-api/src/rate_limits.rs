//! Session-local REST penalties. Route limits never become account-wide by accident.
use super::{Failure, Instant, Method};
use std::{
	collections::BTreeMap,
	hash::{Hash, Hasher},
	sync::{
		Arc,
		atomic::{AtomicUsize, Ordering},
	},
	time::Duration,
};

const ENTRIES: usize = 256;
const BYTES: usize = 64 * 1024;
const RETAIN: Duration = Duration::from_secs(60);

pub(super) struct InFlightGuard(Arc<AtomicUsize>);
impl Drop for InFlightGuard {
	fn drop(&mut self) {
		self.0.fetch_sub(1, Ordering::AcqRel);
	}
}

pub(super) struct Route {
	key: String,
	major: String,
}
impl Route {
	pub fn new(method: &Method, path: &str) -> Self {
		let mut key = method.as_str().to_owned();
		let mut major = String::new();
		let mut previous = "";
		for (index, part) in path
			.split('?')
			.next()
			.unwrap_or("")
			.split('/')
			.skip(1)
			.enumerate()
		{
			key.push('/');
			if matches!(previous, "channels" | "guilds" | "webhooks")
				&& !part.is_empty()
				&& part.bytes().all(|b| b.is_ascii_digit())
			{
				major = format!("{previous}/{part}");
				key.push_str(part);
			} else if major.starts_with("webhooks/") && index == 2 {
				let mut hash = std::hash::DefaultHasher::new();
				part.hash(&mut hash);
				let fingerprint = format!(":token-{:016x}", hash.finish());
				major.push_str(&fingerprint);
				key.push_str(&fingerprint);
			} else if part.bytes().all(|b| b.is_ascii_digit()) || previous == "reactions" {
				key.push_str(":parameter");
			} else {
				key.extend(part.chars().take(64));
			}
			previous = part;
		}
		Self { key, major }
	}
}
struct Entry {
	bucket: Option<String>,
	deadline: Instant,
	expires: Instant,
	in_flight: Arc<AtomicUsize>,
	order: u64,
}
pub(super) struct Limits {
	pub global: Instant,
	routes: BTreeMap<String, Entry>,
	next_order: u64,
}
impl Default for Limits {
	fn default() -> Self {
		Self {
			global: Instant::now(),
			routes: BTreeMap::new(),
			next_order: 0,
		}
	}
}
impl Limits {
	fn bytes(&self) -> usize {
		self.routes
			.keys()
			.map(|key| {
				key.capacity()
					+ 256 // Reserve bucket identity space before a request is sent.
					+ size_of::<Entry>()
					+ size_of::<String>()
					+ 64
			})
			.sum()
	}
	fn entry_penalized(&self, entry: &Entry, now: Instant) -> bool {
		entry.deadline > now
			|| entry.bucket.as_ref().is_some_and(|bucket| {
				self.routes
					.values()
					.any(|other| other.deadline > now && other.bucket.as_ref() == Some(bucket))
			})
	}
	pub fn deadline(&mut self, route: &Route) -> Result<Instant, Failure> {
		let now = Instant::now();
		let penalized_buckets: Vec<String> = self
			.routes
			.values()
			.filter(|entry| entry.deadline > now)
			.filter_map(|entry| entry.bucket.clone())
			.collect();
		self.routes.retain(|_, entry| {
			entry.expires > now
				|| entry.deadline > now
				|| entry.in_flight.load(Ordering::Acquire) > 0
				|| entry
					.bucket
					.as_ref()
					.is_some_and(|bucket| penalized_buckets.contains(bucket))
		});
		if let Some(entry) = self.routes.get_mut(&route.key) {
			self.next_order = self.next_order.wrapping_add(1);
			entry.order = self.next_order;
		} else {
			while self.routes.len() >= ENTRIES || self.bytes() + route.key.len() + 512 > BYTES {
				let victim = self
					.routes
					.iter()
					.filter(|(_, entry)| {
						!self.entry_penalized(entry, now)
							&& entry.in_flight.load(Ordering::Acquire) == 0
					})
					.min_by_key(|(_, entry)| (entry.expires, entry.order))
					.map(|(key, _)| key.clone());
				let Some(victim) = victim else {
					return Err(Failure::Busy);
				};
				self.routes.remove(&victim);
			}
			self.next_order = self.next_order.wrapping_add(1);
			// A response can arrive after other requests have filled the table. Reserve
			// its route and maximum bucket space before transmission, so its debt fits.
			self.routes.insert(
				route.key.clone(),
				Entry {
					bucket: None,
					deadline: now,
					expires: now + RETAIN,
					in_flight: Arc::new(AtomicUsize::new(0)),
					order: self.next_order,
				},
			);
		}
		let current = self.routes.get(&route.key);
		let mut deadline = self.global.max(current.map_or(self.global, |e| e.deadline));
		if let Some(bucket) = current.and_then(|e| e.bucket.as_ref()) {
			for entry in self
				.routes
				.values()
				.filter(|e| e.bucket.as_ref() == Some(bucket))
			{
				deadline = deadline.max(entry.deadline);
			}
		}
		Ok(deadline)
	}
	pub fn reserve(&mut self, route: &Route) -> Result<(Instant, InFlightGuard), Failure> {
		let deadline = self.deadline(route)?;
		let counter = self
			.routes
			.get(&route.key)
			.ok_or(Failure::Busy)?
			.in_flight
			.clone();
		counter.fetch_add(1, Ordering::AcqRel);
		Ok((deadline, InFlightGuard(counter)))
	}
	pub fn observe(
		&mut self,
		route: &Route,
		bucket: Option<&str>,
		delay: Option<Duration>,
		global: bool,
	) -> Result<(), Failure> {
		let now = Instant::now();
		if global {
			self.global = self.global.max(now + delay.unwrap_or_default());
			return Ok(());
		}
		let bucket = bucket
			.filter(|v| !v.is_empty() && v.len() <= 128 && v.bytes().all(|b| b.is_ascii_graphic()))
			.map(|v| format!("{}/{v}", route.major));
		self.deadline(route)?;
		let entry = self.routes.get_mut(&route.key).ok_or(Failure::Busy)?;
		if bucket.is_some() {
			entry.bucket = bucket;
		}
		entry.deadline = entry.deadline.max(now + delay.unwrap_or_default());
		entry.expires = entry.deadline.max(now + RETAIN);
		let active_bucket = (entry.deadline > now)
			.then(|| entry.bucket.clone())
			.flatten();
		let extended_expires = entry.expires;
		if let Some(active_bucket) = active_bucket {
			for other in self.routes.values_mut() {
				if other.bucket.as_deref() == Some(active_bucket.as_str()) {
					other.expires = other.expires.max(extended_expires);
				}
			}
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn buckets_share_only_their_major_resource_and_global_limits_remain_global() {
		let mut limits = Limits::default();
		let a = Route::new(&Method::GET, "/channels/1/messages?limit=50");
		let b = Route::new(&Method::POST, "/channels/1/messages");
		let other = Route::new(&Method::GET, "/channels/2/messages");
		limits.observe(&a, Some("shared"), None, false).unwrap();
		limits
			.observe(&b, Some("shared"), Some(Duration::from_secs(30)), false)
			.unwrap();
		assert!(limits.deadline(&a).unwrap() > Instant::now() + Duration::from_secs(29));
		assert!(limits.deadline(&other).unwrap() <= Instant::now());
		// Guild IDs also scope nested normal-account and application routes.
		for path in [
			"/users/@me/guilds/1/settings",
			"/applications/5/guilds/1/commands/9/permissions",
		] {
			let nested = Route::new(&Method::GET, path);
			let independent = Route::new(&Method::GET, &path.replace("guilds/1/", "guilds/2/"));
			limits
				.observe(
					&nested,
					Some("nested"),
					Some(Duration::from_secs(30)),
					false,
				)
				.unwrap();
			assert!(limits.deadline(&nested).unwrap() > Instant::now() + Duration::from_secs(29));
			assert!(limits.deadline(&independent).unwrap() <= Instant::now());
		}
		limits
			.observe(&a, None, Some(Duration::from_secs(60)), true)
			.unwrap();
		assert!(limits.deadline(&other).unwrap() > Instant::now() + Duration::from_secs(59));
	}
	#[test]
	fn capacity_preserves_unexpired_penalties_and_route_keys_omit_tokens() {
		let mut limits = Limits::default();
		let protected = Route::new(&Method::GET, "/channels/1/messages");
		limits
			.observe(
				&protected,
				Some("shared"),
				Some(Duration::from_secs(60)),
				false,
			)
			.unwrap();
		for n in 2..1000 {
			let _ = limits.observe(
				&Route::new(&Method::GET, &format!("/channels/{n}/messages")),
				Some("bucket"),
				Some(Duration::from_secs(60)),
				false,
			);
		}
		assert!(limits.routes.len() <= ENTRIES && limits.bytes() <= BYTES);
		assert!(limits.deadline(&protected).unwrap() > Instant::now() + Duration::from_secs(59));
		assert!(
			!Route::new(
				&Method::GET,
				"/webhooks/1/SYNTHETIC_SECRET?token=SYNTHETIC_SECRET"
			)
			.key
			.contains("SYNTHETIC_SECRET")
		);
	}
	#[test]
	fn unpenalized_channel_routes_evict_cleanly_while_active_penalties_never_evict() {
		let started = Instant::now();
		let mut limits = Limits::default();
		let in_flight_route = Route::new(&Method::GET, "/channels/999999/messages");
		let (_, guard) = limits.reserve(&in_flight_route).unwrap();

		for channel in 1..=300 {
			let route = Route::new(&Method::GET, &format!("/channels/{channel}/messages"));
			let (_, req_guard) = limits
				.reserve(&route)
				.expect("unpenalized channel route must not starve rate-limit table");
			limits
				.observe(&route, Some("history"), None, false)
				.expect("observing unpenalized response must succeed");
			drop(req_guard);
		}
		assert!(started.elapsed() < Duration::from_secs(1));
		assert!(limits.routes.contains_key(&in_flight_route.key));
		assert!(limits.routes.len() <= ENTRIES && limits.bytes() <= BYTES);
		drop(guard);

		let mut penalized_busy = false;
		for channel in 1..=260 {
			let route = Route::new(&Method::POST, &format!("/channels/{channel}/messages"));
			match limits.observe(&route, Some("send"), Some(Duration::from_secs(60)), false) {
				Ok(()) => {}
				Err(Failure::Busy) => {
					penalized_busy = true;
				}
				Err(other) => panic!("unexpected failure {other:?}"),
			}
		}
		assert!(
			penalized_busy,
			"256+ actively penalized routes must return Failure::Busy instead of evicting penalties"
		);
		let first_penalized = Route::new(&Method::POST, "/channels/1/messages");
		assert!(
			limits.deadline(&first_penalized).unwrap() > Instant::now() + Duration::from_secs(55)
		);
	}
	#[test]
	fn sibling_route_in_penalized_bucket_survives_expiry_retention() {
		let mut limits = Limits::default();
		let route_a = Route::new(&Method::POST, "/channels/1/messages");
		let route_b = Route::new(&Method::GET, "/channels/1/messages");
		limits
			.observe(&route_a, Some("shared"), None, false)
			.unwrap();
		limits
			.observe(&route_b, Some("shared"), None, false)
			.unwrap();
		limits
			.observe(
				&route_a,
				Some("shared"),
				Some(Duration::from_secs(30)),
				false,
			)
			.unwrap();
		// Simulate route_b's own retention window elapsing while route_a's shared bucket
		// penalty is active; retain must preserve route_b so it cannot bypass the penalty.
		let past = Instant::now()
			.checked_sub(Duration::from_secs(5))
			.unwrap_or_else(Instant::now);
		limits.routes.get_mut(&route_b.key).unwrap().expires = past;
		assert!(
			limits.deadline(&route_b).unwrap() > Instant::now() + Duration::from_secs(25),
			"sibling route sharing an active penalized bucket must not bypass its penalty"
		);
	}
}
