//! Private own-account metadata. Session RAM only; never exported to extensions.
use crate::User;

pub const MAX_CONNECTIONS: usize = 64;
pub const MAX_CONNECTION_BYTES: usize = 64 * 1024;

#[derive(Clone)]
pub struct Overview {
	pub user: User,
	pub username: String,
	pub email: Option<String>,
	pub phone: Option<String>,
	pub verified: Option<bool>,
	pub mfa_enabled: Option<bool>,
	pub premium_type: Option<u8>,
}
impl Overview {
	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ self.user.heap_bytes()
			+ self.username.capacity()
			+ self.email.as_ref().map_or(0, String::capacity)
			+ self.phone.as_ref().map_or(0, String::capacity)
	}
	pub fn valid(&self) -> bool {
		self.user.id.0 != 0
			&& self.bytes() <= 4096
			&& text(&self.username, 128)
			&& !self.username.is_empty()
			&& self.email.as_deref().is_none_or(|value| text(value, 320))
			&& self.phone.as_deref().is_none_or(|value| text(value, 64))
	}
}

#[derive(Clone, PartialEq, Eq)]
pub struct ConnectionKey {
	pub kind: String,
	pub id: String,
}
impl ConnectionKey {
	pub fn valid(&self) -> bool {
		!self.kind.is_empty()
			&& self.kind.len() <= 32
			&& self.kind.bytes().all(|byte| {
				byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
			}) && !self.id.is_empty()
			&& !matches!(self.id.as_str(), "." | "..")
			&& text(&self.id, 128)
	}
	pub fn bytes(&self) -> usize {
		size_of::<Self>() + self.kind.capacity() + self.id.capacity()
	}
}
#[derive(Clone)]
pub struct Connection {
	pub key: ConnectionKey,
	pub name: String,
	pub verified: bool,
	pub revoked: bool,
	pub visibility: Option<u32>,
	pub metadata_visibility: Option<u32>,
	pub show_activity: Option<bool>,
	pub friend_sync: Option<bool>,
}
impl Connection {
	pub fn bytes(&self) -> usize {
		size_of::<Self>() + self.key.bytes() + self.name.capacity()
	}
	pub fn valid(&self) -> bool {
		self.key.valid() && text(&self.name, 256) && self.bytes() <= 4096
	}
}
#[derive(Clone, Default)]
pub struct Connections {
	pub items: Vec<Connection>,
}
impl Connections {
	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ self.items.capacity() * size_of::<Connection>()
			+ self.items.iter().map(Connection::bytes).sum::<usize>()
	}
	pub fn valid(&self) -> bool {
		self.items.capacity() <= MAX_CONNECTIONS
			&& self.bytes() <= MAX_CONNECTION_BYTES
			&& self.items.iter().enumerate().all(|(index, item)| {
				item.valid()
					&& !self.items[..index]
						.iter()
						.any(|before| before.key == item.key)
			})
	}
	pub fn find(&self, key: &ConnectionKey) -> Option<&Connection> {
		self.items.iter().find(|item| item.key == *key)
	}
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionSetting {
	DisplayOnProfile(bool),
	DisplayMetadata(bool),
	DisplayActivity(bool),
	SyncFriends(bool),
	Remove,
}
#[derive(Clone, PartialEq, Eq)]
pub struct ConnectionChange {
	pub key: ConnectionKey,
	pub setting: ConnectionSetting,
}
impl ConnectionChange {
	pub fn valid(&self) -> bool {
		self.key.valid()
	}
	pub fn supported(&self, connection: &Connection) -> bool {
		connection.key == self.key
			&& (!connection.revoked || self.setting == ConnectionSetting::Remove)
			&& match self.setting {
				ConnectionSetting::DisplayOnProfile(_) => {
					matches!(connection.visibility, Some(0 | 1))
				}
				ConnectionSetting::DisplayMetadata(_) => {
					matches!(connection.metadata_visibility, Some(0 | 1))
				}
				ConnectionSetting::DisplayActivity(_) => connection.show_activity.is_some(),
				ConnectionSetting::SyncFriends(_) => connection.friend_sync.is_some(),
				ConnectionSetting::Remove => true,
			}
	}
	pub fn matches(&self, saved: &Connections) -> bool {
		let Some(connection) = saved.find(&self.key) else {
			return self.setting == ConnectionSetting::Remove;
		};
		match self.setting {
			ConnectionSetting::DisplayOnProfile(value) => {
				connection.visibility == Some(u32::from(value))
			}
			ConnectionSetting::DisplayMetadata(value) => {
				connection.metadata_visibility == Some(u32::from(value))
			}
			ConnectionSetting::DisplayActivity(value) => connection.show_activity == Some(value),
			ConnectionSetting::SyncFriends(value) => connection.friend_sync == Some(value),
			ConnectionSetting::Remove => false,
		}
	}
	pub fn bytes(&self) -> usize {
		size_of::<Self>() + self.key.bytes()
	}
}

fn text(value: &str, chars: usize) -> bool {
	value.len() <= chars * 4
		&& value.chars().count() <= chars
		&& !value.chars().any(char::is_control)
}

fn multiline_text(value: &str, chars: usize) -> bool {
	value.len() <= chars * 4
		&& value.chars().count() <= chars
		&& value
			.chars()
			.all(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
}

pub const MAX_AUTHORIZED_APPS: usize = 64;
pub const MAX_AUTHORIZED_APP_BYTES: usize = 128 * 1024;
pub const MAX_OAUTH_SCOPES: usize = 32;

/// One authorized third-party OAuth2 application token projection (`GET /oauth2/tokens`, `[unofficial]`).
/// Holds only the authorization record ID and display metadata — never OAuth access/refresh tokens.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthorizedApp {
	pub id: crate::Id,
	pub application_id: crate::Id,
	pub name: String,
	pub icon: Option<String>,
	pub description: String,
	pub scopes: Vec<String>,
}

impl AuthorizedApp {
	pub fn icon_key(&self) -> Option<String> {
		self.icon
			.as_deref()
			.filter(|hash| crate::valid_avatar_hash(hash))
			.map(|hash| format!("application-icon-{}-{hash}", self.application_id))
	}

	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ self.name.capacity()
			+ self.icon.as_ref().map_or(0, String::capacity)
			+ self.description.capacity()
			+ self.scopes.capacity() * size_of::<String>()
			+ self.scopes.iter().map(String::capacity).sum::<usize>()
	}

	pub fn valid(&self) -> bool {
		self.id.0 != 0
			&& self.application_id.0 != 0
			&& !self.name.is_empty()
			&& text(&self.name, 128)
			&& self.icon.as_deref().is_none_or(crate::valid_avatar_hash)
			&& multiline_text(&self.description, 512)
			&& self.scopes.len() <= MAX_OAUTH_SCOPES
			&& self.scopes.iter().all(|scope| {
				!scope.is_empty()
					&& scope.len() <= 64
					&& scope.bytes().all(|b| {
						b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':')
					})
			}) && self.bytes() <= 8192
	}
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct AuthorizedApps {
	pub items: Vec<AuthorizedApp>,
}

impl AuthorizedApps {
	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ self.items.capacity() * size_of::<AuthorizedApp>()
			+ self.items.iter().map(AuthorizedApp::bytes).sum::<usize>()
	}

	pub fn valid(&self) -> bool {
		self.items.capacity() <= MAX_AUTHORIZED_APPS
			&& self.bytes() <= MAX_AUTHORIZED_APP_BYTES
			&& self.items.iter().enumerate().all(|(index, item)| {
				item.valid()
					&& !self.items[..index]
						.iter()
						.any(|before| before.id == item.id)
			})
	}

	pub fn find(&self, id: crate::Id) -> Option<&AuthorizedApp> {
		self.items.iter().find(|item| item.id == id)
	}
}

pub const MAX_AUTH_SESSIONS: usize = 64;
pub const MAX_AUTH_SESSION_BYTES: usize = 64 * 1024;
pub const MAX_SESSION_HASH_LEN: usize = 128;

pub fn valid_session_hash(value: &str) -> bool {
	!value.is_empty()
		&& value.len() <= MAX_SESSION_HASH_LEN
		&& !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// One active authenticated device session (`GET /auth/sessions`, `[unofficial]`).
#[derive(Clone, PartialEq, Eq)]
pub struct AuthSession {
	pub id_hash: String,
	pub approx_last_used_time: Option<String>,
	pub os: String,
	pub platform: String,
	pub location: String,
	pub is_current: bool,
}

impl AuthSession {
	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ self.id_hash.capacity()
			+ self
				.approx_last_used_time
				.as_ref()
				.map_or(0, String::capacity)
			+ self.os.capacity()
			+ self.platform.capacity()
			+ self.location.capacity()
	}

	pub fn valid(&self) -> bool {
		valid_session_hash(&self.id_hash)
			&& self
				.approx_last_used_time
				.as_deref()
				.is_none_or(|ts| text(ts, 64))
			&& text(&self.os, 64)
			&& text(&self.platform, 64)
			&& text(&self.location, 128)
			&& self.bytes() <= 2048
	}
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct AuthSessions {
	pub items: Vec<AuthSession>,
}

impl AuthSessions {
	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ self.items.capacity() * size_of::<AuthSession>()
			+ self.items.iter().map(AuthSession::bytes).sum::<usize>()
	}

	pub fn valid(&self) -> bool {
		self.items.capacity() <= MAX_AUTH_SESSIONS
			&& self.bytes() <= MAX_AUTH_SESSION_BYTES
			&& self.items.iter().enumerate().all(|(index, item)| {
				item.valid()
					&& !self.items[..index]
						.iter()
						.any(|before| before.id_hash == item.id_hash)
			})
	}

	pub fn find(&self, id_hash: &str) -> Option<&AuthSession> {
		self.items.iter().find(|item| item.id_hash == id_hash)
	}

	pub fn mark_current(&mut self, current_hash: Option<&str>) {
		if let Some(current_hash) = current_hash.filter(|hash| valid_session_hash(hash)) {
			for item in &mut self.items {
				if item.id_hash == current_hash {
					item.is_current = true;
				}
			}
		}
	}
}

/// Bounded remote session logout request (`POST /auth/sessions/logout`, `[unofficial]`).
#[derive(Clone, PartialEq, Eq)]
pub struct SessionLogout {
	pub id_hashes: Vec<String>,
}

impl SessionLogout {
	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ self.id_hashes.capacity() * size_of::<String>()
			+ self.id_hashes.iter().map(String::capacity).sum::<usize>()
	}

	pub fn valid(&self) -> bool {
		!self.id_hashes.is_empty()
			&& self.id_hashes.len() <= MAX_AUTH_SESSIONS
			&& self.bytes() <= 16 * 1024
			&& self.id_hashes.iter().enumerate().all(|(index, hash)| {
				valid_session_hash(hash)
					&& !self.id_hashes[..index].iter().any(|before| before == hash)
			})
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn connection_keys_allow_external_ids_without_ever_becoming_paths() {
		let mut key = ConnectionKey {
			kind: "reddit".into(),
			id: "run&hide/../name?x=1".into(),
		};
		assert!(key.valid());
		key.kind = "../reddit".into();
		assert!(!key.valid());
		key.kind = "reddit".into();
		key.id = "x".repeat(513);
		assert!(!key.valid());
	}

	#[test]
	fn authorized_apps_and_auth_sessions_enforce_bounds_and_uniqueness() {
		let app = AuthorizedApp {
			id: crate::Id(10),
			application_id: crate::Id(20),
			name: "Synthetic Tool".into(),
			icon: None,
			description: "Line 1\nLine 2".into(),
			scopes: vec!["identify".into(), "guilds".into()],
		};
		assert!(app.valid());
		let mut apps = AuthorizedApps {
			items: vec![app.clone()],
		};
		assert!(apps.valid());
		apps.items.push(app);
		assert!(!apps.valid());

		let session = AuthSession {
			id_hash: "session_hash_1".into(),
			approx_last_used_time: Some("2026-12-11T10:00:00+00:00".into()),
			os: "Linux".into(),
			platform: "Serein".into(),
			location: "Synthetic City, US".into(),
			is_current: false,
		};
		assert!(session.valid());
		let mut sessions = AuthSessions {
			items: vec![session.clone()],
		};
		assert!(sessions.valid());
		sessions.mark_current(Some("session_hash_1"));
		assert!(sessions.items[0].is_current);
		let logout = SessionLogout {
			id_hashes: vec!["session_hash_2".into()],
		};
		assert!(logout.valid());
		assert!(
			!SessionLogout {
				id_hashes: Vec::new()
			}
			.valid()
		);
	}
}
