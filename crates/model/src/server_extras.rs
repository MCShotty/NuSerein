//! Bounded, session-only vanity URL, server widget, and server template administration models.
//! Documented Discord routes:
//! - Vanity URL: `GET /guilds/{id}/vanity-url`, `PATCH /guilds/{id}/vanity-url`
//! - Widget: `GET /guilds/{id}/widget`, `PATCH /guilds/{id}/widget`
//! - Templates: `GET/POST /guilds/{id}/templates`, `PUT/DELETE /guilds/{id}/templates/{code}`
use crate::Id;

pub const MAX_TEMPLATES: usize = 10;
pub const MAX_TEMPLATE_NAME_CHARS: usize = 100;
pub const MAX_TEMPLATE_DESC_CHARS: usize = 120;
pub const MAX_TEMPLATES_BYTES: usize = 32 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VanityUrl {
	pub guild: Id,
	pub code: Option<String>,
	pub uses: u64,
}

impl VanityUrl {
	pub fn heap_bytes(&self) -> usize {
		self.code.as_ref().map_or(0, String::capacity)
	}
	pub fn valid(&self) -> bool {
		self.guild.0 != 0
			&& self.code.as_deref().is_none_or(valid_read_vanity_code)
			&& self.code.as_deref().is_none_or(|c| c.len() <= 128)
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WidgetSettings {
	pub guild: Id,
	pub enabled: bool,
	pub channel_id: Option<Id>,
}

impl WidgetSettings {
	pub fn valid(&self) -> bool {
		self.guild.0 != 0 && self.channel_id.is_none_or(|id| id.0 != 0)
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerTemplate {
	pub code: String,
	pub name: String,
	pub description: Option<String>,
	pub usage_count: u64,
	pub creator_id: Option<Id>,
	pub updated_at: Option<String>,
	pub is_dirty: Option<bool>,
}

impl ServerTemplate {
	pub fn heap_bytes(&self) -> usize {
		self.code.capacity()
			+ self.name.capacity()
			+ self.description.as_ref().map_or(0, String::capacity)
			+ self.updated_at.as_ref().map_or(0, String::capacity)
	}
	pub fn valid(&self) -> bool {
		valid_template_code(&self.code)
			&& valid_template_name(&self.name)
			&& self
				.description
				.as_deref()
				.is_none_or(valid_template_description)
			&& self.creator_id.is_none_or(|id| id.0 != 0)
			&& self.updated_at.as_ref().is_none_or(|s| s.len() <= 64)
			&& self.heap_bytes() <= 2048
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplatesSnapshot {
	pub guild: Id,
	pub items: Vec<ServerTemplate>,
}

impl TemplatesSnapshot {
	pub fn heap_bytes(&self) -> usize {
		self.items.capacity() * size_of::<ServerTemplate>()
			+ self
				.items
				.iter()
				.map(ServerTemplate::heap_bytes)
				.sum::<usize>()
	}
	pub fn valid(&self) -> bool {
		self.guild.0 != 0
			&& self.items.len() <= MAX_TEMPLATES
			&& self.heap_bytes() <= MAX_TEMPLATES_BYTES
			&& self.items.iter().enumerate().all(|(idx, item)| {
				item.valid()
					&& !self.items[..idx]
						.iter()
						.any(|other| other.code == item.code)
			})
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
	LoadVanity,
	SaveVanity {
		code: Option<String>,
	},
	LoadWidget,
	SaveWidget {
		enabled: bool,
		channel_id: Option<Id>,
	},
	LoadTemplates,
	CreateTemplate {
		name: String,
		description: String,
	},
	SyncTemplate {
		code: String,
	},
	DeleteTemplate {
		code: String,
	},
}

impl Action {
	pub fn write(&self) -> bool {
		!matches!(
			self,
			Self::LoadVanity | Self::LoadWidget | Self::LoadTemplates
		)
	}
	pub fn heap_bytes(&self) -> usize {
		match self {
			Self::SaveVanity { code } => code.as_ref().map_or(0, String::capacity),
			Self::CreateTemplate { name, description } => name.capacity() + description.capacity(),
			Self::SyncTemplate { code } | Self::DeleteTemplate { code } => code.capacity(),
			Self::LoadVanity | Self::LoadWidget | Self::SaveWidget { .. } | Self::LoadTemplates => {
				0
			}
		}
	}
	pub fn normalize(&mut self) {
		match self {
			Self::SaveVanity { code } => {
				if let Some(value) = code {
					let trimmed = value.trim().to_ascii_lowercase();
					if trimmed.is_empty() {
						*code = None;
					} else {
						*value = trimmed;
						value.shrink_to_fit();
					}
				}
			}
			Self::CreateTemplate { name, description } => {
				*name = name.trim().to_owned();
				*description = description.trim().to_owned();
				name.shrink_to_fit();
				description.shrink_to_fit();
			}
			Self::SyncTemplate { code } | Self::DeleteTemplate { code } => {
				*code = code.trim().to_owned();
				code.shrink_to_fit();
			}
			_ => {}
		}
	}
	pub fn valid(&self) -> bool {
		match self {
			Self::LoadVanity | Self::LoadWidget | Self::LoadTemplates => true,
			Self::SaveVanity { code } => code
				.as_deref()
				.is_none_or(|c| c.capacity_ok(64) && valid_vanity_code(c)),
			Self::SaveWidget { channel_id, .. } => channel_id.is_none_or(|id| id.0 != 0),
			Self::CreateTemplate { name, description } => {
				name.capacity() <= 400
					&& description.capacity() <= 512
					&& valid_template_name(name)
					&& valid_template_description(description)
			}
			Self::SyncTemplate { code } | Self::DeleteTemplate { code } => {
				code.capacity() <= 64 && valid_template_code(code)
			}
		}
	}
}

trait StrCap {
	fn capacity_ok(&self, max: usize) -> bool;
}
impl StrCap for str {
	fn capacity_ok(&self, max: usize) -> bool {
		self.len() <= max
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Result {
	Vanity(VanityUrl),
	Widget(WidgetSettings),
	Templates(TemplatesSnapshot),
}

impl Result {
	pub fn bytes(&self) -> usize {
		match self {
			Self::Vanity(v) => v.heap_bytes(),
			Self::Widget(_) => 0,
			Self::Templates(t) => t.heap_bytes(),
		}
	}
}

/// Unofficial/unverified live readback may include mixed-case, 1-char, >32-char, or legacy slugs.
pub fn valid_read_vanity_code(code: &str) -> bool {
	(1..=64).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_graphic())
}

pub fn valid_vanity_code(code: &str) -> bool {
	(2..=32).contains(&code.len())
		&& code
			.bytes()
			.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
		&& !code.starts_with('-')
		&& !code.ends_with('-')
}

pub fn valid_template_code(code: &str) -> bool {
	(4..=32).contains(&code.len())
		&& code
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub fn valid_template_name(name: &str) -> bool {
	let trimmed = name.trim();
	!trimmed.is_empty()
		&& trimmed.chars().count() <= MAX_TEMPLATE_NAME_CHARS
		&& !trimmed.chars().any(char::is_control)
}

pub fn valid_template_description(description: &str) -> bool {
	description.chars().count() <= MAX_TEMPLATE_DESC_CHARS
		&& !description
			.chars()
			.any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn vanity_and_template_validation_enforce_bounds() {
		assert!(valid_vanity_code("my-server-42"));
		assert!(!valid_vanity_code("-bad"));
		assert!(!valid_vanity_code("BadUpper"));
		assert!(!valid_vanity_code("a"));
		assert!(valid_read_vanity_code("MyServer"));
		assert!(valid_read_vanity_code("a"));
		assert!(valid_read_vanity_code("legacy_slug"));
		assert!(!valid_read_vanity_code(""));
		assert!(!valid_read_vanity_code("has space"));
		assert!(!valid_read_vanity_code("bad\nctrl"));
		assert!(!valid_read_vanity_code(&"x".repeat(65)));
		let mut over_allocated = String::with_capacity(256);
		over_allocated.push_str("MyServer");
		assert!(
			VanityUrl {
				guild: Id(10),
				code: Some(over_allocated),
				uses: 1,
			}
			.valid()
		);
		assert!(valid_template_code("2TffvPucqHkN"));
		assert!(!valid_template_code("bad/code"));
		let mut action = Action::SaveVanity {
			code: Some("  My-Slug  ".into()),
		};
		action.normalize();
		assert_eq!(
			action,
			Action::SaveVanity {
				code: Some("my-slug".into())
			}
		);
		assert!(action.valid());
	}
}
