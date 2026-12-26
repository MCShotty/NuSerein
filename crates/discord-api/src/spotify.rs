//! Linked-account Spotify polling. No playback control, credential extraction or persisted token.
//! Discord's token route is unofficial (discord.py-self HTTPClient.get_connection_token).
//! /v1/me/player requires user-read-playback-state; linked-token scope support is live-unverified.
use crate::{DiscordApi, Failure};
use discord_protocol::spotify::{Activity, MAX_PLAYBACK_BYTES, decode_playback};
use model::Id;
use reqwest::{
	Client, Method, StatusCode,
	header::{AUTHORIZATION, HeaderValue},
};
use serde::Deserialize;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

const MAX_CONNECTION_BYTES: usize = 64 * 1024;
const MAX_TOKEN_BYTES: usize = 16 * 1024;

pub struct Playback {
	client: Client,
	account: Option<(Id, String)>,
	token: Option<Zeroizing<String>>,
	token_until: Instant,
	retry_at: Option<Instant>,
}

impl Playback {
	/// Invisible drops credentials without resetting the service's Retry-After deadline.
	pub fn clear_token(&mut self) {
		self.token = None;
	}

	/// True when the last successful connections check found a Spotify account sharing activity.
	pub fn has_linked_connection(&self) -> bool {
		self.account.is_some()
	}

	pub fn new() -> Result<Self, Failure> {
		Ok(Self {
			client: Client::builder()
				.https_only(true)
				.no_proxy()
				.redirect(reqwest::redirect::Policy::none())
				.retry(reqwest::retry::never())
				.timeout(Duration::from_secs(10))
				.connect_timeout(Duration::from_secs(5))
				.build()
				.map_err(|_| Failure::Network)?,
			account: None,
			token: None,
			token_until: Instant::now(),
			retry_at: Some(Instant::now()),
		})
	}

	/// Caller polls every 15 seconds and clears published activity on any error.
	/// The connection preference is re-read each time so disabling sharing stops publication.
	pub async fn poll(&mut self, api: &DiscordApi, user: Id) -> Result<Option<Activity>, Failure> {
		if api.stopped() || user.0 == 0 {
			self.token = None;
			return Err(Failure::Expired);
		}
		if self
			.account
			.as_ref()
			.is_some_and(|(owner, _)| *owner == user)
			&& self.retry_at.is_none_or(|at| Instant::now() < at)
		{
			return Err(Failure::RateLimited);
		}
		let bytes = Zeroizing::new(
			api.request_limited(
				Method::GET,
				"/users/@me/connections",
				None,
				MAX_CONNECTION_BYTES,
			)
			.await?,
		);
		let connection = sharing_connection(&bytes)?;
		let Some(connection) = connection else {
			self.token = None;
			self.account = None;
			return Ok(None);
		};
		if self
			.account
			.as_ref()
			.is_none_or(|(owner, id)| *owner != user || id != &connection)
		{
			self.token = None;
			self.account = Some((user, connection));
		}
		if self.retry_at.is_none_or(|at| Instant::now() < at) {
			return Err(Failure::RateLimited);
		}
		if Instant::now() >= self.token_until {
			self.token = None;
		}
		if self.token.is_none() {
			let path = access_token_path(&self.account.as_ref().ok_or(Failure::Protocol)?.1)?;
			let bytes = Zeroizing::new(
				api.request_limited(Method::GET, &path, None, MAX_TOKEN_BYTES)
					.await?,
			);
			#[derive(Deserialize)]
			struct Token<'a> {
				access_token: &'a str,
			}
			let token: Token<'_> = serde_json::from_slice(&bytes).map_err(|_| Failure::Protocol)?;
			if token.access_token.is_empty()
				|| token.access_token.len() > 8192
				|| !token.access_token.bytes().all(|b| b.is_ascii_graphic())
			{
				return Err(Failure::Protocol);
			}
			self.token = Some(Zeroizing::new(token.access_token.to_owned()));
			self.token_until = Instant::now() + Duration::from_secs(50 * 60);
		}
		let bearer = Zeroizing::new(format!(
			"Bearer {}",
			self.token.as_ref().ok_or(Failure::Protocol)?.as_str()
		));
		let mut authorization = HeaderValue::from_str(&bearer).map_err(|_| Failure::Protocol)?;
		authorization.set_sensitive(true);
		let mut response = self
			.client
			.get("https://api.spotify.com/v1/me/player")
			.header(AUTHORIZATION, authorization)
			.send()
			.await
			.map_err(|_| Failure::Network)?;
		match response.status() {
			StatusCode::NO_CONTENT => return Ok(None),
			StatusCode::UNAUTHORIZED => {
				self.token = None;
				return Err(Failure::ProtocolAt(
					"Spotify access expired; retrying shortly",
				));
			}
			StatusCode::FORBIDDEN => {
				self.token = None;
				self.retry_at = Some(Instant::now() + Duration::from_secs(300));
				return Err(Failure::ProtocolAt(
					"Spotify playback access is unavailable for this connection",
				));
			}
			StatusCode::TOO_MANY_REQUESTS => {
				// Invalid or unrepresentable Retry-After halts this poller instead of retrying early.
				self.retry_at = parse_retry_after(
					response
						.headers()
						.get("retry-after")
						.and_then(|v| v.to_str().ok()),
					Instant::now(),
				);
				return Err(Failure::RateLimited);
			}
			StatusCode::OK => {}
			_ => return Err(Failure::Network),
		}
		if response
			.content_length()
			.is_some_and(|n| n > MAX_PLAYBACK_BYTES as u64)
		{
			return Err(Failure::Capacity);
		}
		let mut bytes = Vec::new();
		while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Network)? {
			if bytes.len() + chunk.len() > MAX_PLAYBACK_BYTES {
				return Err(Failure::Capacity);
			}
			bytes.extend_from_slice(&chunk);
		}
		let now_ms = SystemTime::now()
			.duration_since(UNIX_EPOCH)
			.map_err(|_| Failure::Protocol)?
			.as_millis();
		decode_playback(
			&bytes,
			user,
			u64::try_from(now_ms).map_err(|_| Failure::Protocol)?,
		)
		.map_err(|_| Failure::ProtocolAt("Spotify playback response is unsupported"))
	}
}

fn parse_retry_after(header: Option<&str>, now: Instant) -> Option<Instant> {
	let seconds = header?
		.trim()
		.parse::<f64>()
		.ok()
		.filter(|seconds| seconds.is_finite() && (0.0..=86_400.0).contains(seconds))?;
	let delay = Duration::try_from_secs_f64(seconds.max(15.0)).ok()?;
	now.checked_add(delay)
}

fn valid_connection_id(id: &str) -> bool {
	model::account_settings::ConnectionKey {
		kind: "spotify".into(),
		id: id.to_owned(),
	}
	.valid()
}

fn access_token_path(id: &str) -> Result<String, Failure> {
	if !valid_connection_id(id) {
		return Err(Failure::Protocol);
	}
	let mut path = String::from("/users/@me/connections/spotify/");
	for byte in id.bytes() {
		if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'~') {
			path.push(char::from(byte));
		} else {
			path.push('%');
			path.push(char::from(b"0123456789ABCDEF"[(byte >> 4) as usize]));
			path.push(char::from(b"0123456789ABCDEF"[(byte & 15) as usize]));
		}
	}
	path.push_str("/access-token");
	Ok(path)
}

fn sharing_connection(bytes: &[u8]) -> Result<Option<String>, Failure> {
	#[derive(Deserialize)]
	struct Connection {
		id: String,
		#[serde(rename = "type")]
		kind: String,
		show_activity: Option<bool>,
		revoked: Option<bool>,
	}
	let connections: Vec<Connection> =
		serde_json::from_slice(bytes).map_err(|_| Failure::Protocol)?;
	if connections.len() > 64 {
		return Err(Failure::Capacity);
	}
	let Some(connection) = connections
		.into_iter()
		.find(|c| c.kind == "spotify" && c.show_activity == Some(true) && c.revoked != Some(true))
	else {
		return Ok(None);
	};
	if !valid_connection_id(&connection.id) {
		return Err(Failure::Protocol);
	}
	Ok(Some(connection.id))
}

/// Offline assertions for the desktop debug command; never performs an HTTP request.
#[cfg(debug_assertions)]
pub fn debug_check() {
	for id in ["synthetic_123", "jane.doe", "user..name"] {
		let bytes =
			serde_json::json!([{"id":id,"type":"spotify","show_activity":true}]).to_string();
		assert_eq!(
			sharing_connection(bytes.as_bytes()).unwrap(),
			Some(id.into())
		);
	}
	assert_eq!(
		access_token_path("jane.doe").unwrap(),
		"/users/@me/connections/spotify/jane%2Edoe/access-token"
	);
	assert_eq!(
		access_token_path("a..b").unwrap(),
		"/users/@me/connections/spotify/a%2E%2Eb/access-token"
	);
	assert_eq!(
		access_token_path("../other?x=1#y").unwrap(),
		"/users/@me/connections/spotify/%2E%2E%2Fother%3Fx%3D1%23y/access-token"
	);
	for bytes in [
		br#"[{"id":"synthetic","type":"spotify","show_activity":true,"revoked":true}]"#.as_slice(),
		br#"[{"id":"synthetic","type":"spotify","show_activity":false}]"#.as_slice(),
		br#"[{"id":"synthetic","type":"spotify"}]"#.as_slice(),
		br#"[{"id":"synthetic","type":"twitch","show_activity":true}]"#.as_slice(),
	] {
		assert_eq!(sharing_connection(bytes).unwrap(), None);
	}
	let too_long = "x".repeat(129);
	for id in ["", ".", "..", "a\nb", "a\0b", too_long.as_str()] {
		let bytes =
			serde_json::json!([{"id":id,"type":"spotify","show_activity":true}]).to_string();
		assert!(sharing_connection(bytes.as_bytes()).is_err());
		assert!(access_token_path(id).is_err());
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use client_core::auth::SessionSecret;
	use std::sync::Arc;
	use tokio::{
		io::{AsyncReadExt, AsyncWriteExt},
		net::TcpListener,
	};

	#[test]
	fn dotted_and_legacy_spotify_connection_ids_are_validated_and_percent_encoded() {
		for (id, expected_segment) in [
			("synthetic_123", "synthetic_123"),
			("jane.doe", "jane%2Edoe"),
			("legacy..user.", "legacy%2E%2Euser%2E"),
			("a/b?c#d%20e", "a%2Fb%3Fc%23d%2520e"),
		] {
			let bytes =
				serde_json::json!([{"id":id,"type":"spotify","show_activity":true}]).to_string();
			assert_eq!(
				sharing_connection(bytes.as_bytes()).unwrap(),
				Some(id.into())
			);
			let path = access_token_path(id).unwrap();
			assert_eq!(
				path,
				format!("/users/@me/connections/spotify/{expected_segment}/access-token")
			);
			assert!(!path.contains(".."));
		}
		let too_long = "x".repeat(129);
		for invalid in ["", ".", "..", "a\nb", "a\rb", "a\0b", too_long.as_str()] {
			let bytes = serde_json::json!([{"id":invalid,"type":"spotify","show_activity":true}])
				.to_string();
			assert!(sharing_connection(bytes.as_bytes()).is_err());
			assert!(access_token_path(invalid).is_err());
		}
	}

	#[tokio::test]
	async fn dotted_spotify_connection_paths_pass_rest_path_guard() {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let mut api = DiscordApi::new(Arc::new(
			SessionSecret::from_owner_input("SYNTHETIC_SPOTIFY_TOKEN".into()).unwrap(),
		))
		.unwrap();
		api.base = format!("http://{}", listener.local_addr().unwrap());
		let cases = [
			(
				"jane.doe",
				"GET /users/@me/connections/spotify/jane%2Edoe/access-token HTTP/1.1\r\n",
			),
			(
				"user..name",
				"GET /users/@me/connections/spotify/user%2E%2Ename/access-token HTTP/1.1\r\n",
			),
		];
		let server = tokio::spawn(async move {
			for (_, expected_line) in cases {
				let (mut socket, _) = listener.accept().await.unwrap();
				let mut buffer = [0; 4096];
				let n = socket.read(&mut buffer).await.unwrap();
				assert!(
					std::str::from_utf8(&buffer[..n])
						.unwrap()
						.starts_with(expected_line)
				);
				let body = r#"{"access_token":"synthetic_spotify_access"}"#;
				socket
					.write_all(
						format!(
							"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
							body.len()
						)
						.as_bytes(),
					)
					.await
					.unwrap();
			}
		});
		for (id, _) in cases {
			let path = access_token_path(id).unwrap();
			let response = api
				.request_limited(Method::GET, &path, None, MAX_TOKEN_BYTES)
				.await
				.unwrap();
			assert!(response.ends_with(b"}"));
		}
		server.await.unwrap();
	}

	#[tokio::test]
	async fn cooldown_skips_discord_connections_and_parses_float_retry_after() {
		let now = Instant::now();
		let clamped = parse_retry_after(Some("2.5"), now).unwrap();
		assert!(clamped >= now + Duration::from_secs(15));
		let fractional = parse_retry_after(Some("17.5"), now).unwrap();
		assert!(fractional >= now + Duration::from_millis(17_500));
		assert!(parse_retry_after(Some("NaN"), now).is_none());
		assert!(parse_retry_after(None, now).is_none());

		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let mut api = DiscordApi::new(Arc::new(
			SessionSecret::from_owner_input("SYNTHETIC_SPOTIFY_COOLDOWN".into()).unwrap(),
		))
		.unwrap();
		api.base = format!("http://{}", listener.local_addr().unwrap());
		let mut playback = Playback::new().unwrap();
		playback.account = Some((Id(42), "synthetic_user".into()));
		playback.retry_at = Some(Instant::now() + Duration::from_secs(60));
		assert_eq!(
			playback.poll(&api, Id(42)).await.unwrap_err(),
			Failure::RateLimited
		);
		playback.retry_at = None;
		assert_eq!(
			playback.poll(&api, Id(42)).await.unwrap_err(),
			Failure::RateLimited
		);
		assert!(
			tokio::time::timeout(Duration::from_millis(30), listener.accept())
				.await
				.is_err(),
			"Discord /users/@me/connections must not be polled while Spotify is in cooldown or halted"
		);
	}
}
