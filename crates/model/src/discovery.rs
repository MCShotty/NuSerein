//! Bounded, session-only Server Discovery models.
use crate::{Id, valid_avatar_hash};

pub const MAX_CATEGORIES: usize = 32;
pub const MAX_PAGE_GUILDS: usize = 48;
pub const MAX_KEYWORDS: usize = 10;
pub const MAX_WIRE_BYTES: usize = 256 * 1024;
pub const MAX_QUERY_CHARS: usize = 100;
pub const PAGE_LIMIT: u16 = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Category {
	pub id: u32,
	pub name: String,
	pub is_primary: bool,
}

impl Category {
	pub fn valid(&self) -> bool {
		!self.name.trim().is_empty()
			&& self.name.len() <= 64
			&& !self.name.chars().any(char::is_control)
	}

	pub fn bytes(&self) -> usize {
		size_of::<Self>() + self.name.capacity()
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoverGuild {
	pub id: Id,
	pub name: String,
	pub description: Option<String>,
	pub icon: Option<String>,
	pub splash: Option<String>,
	pub banner: Option<String>,
	pub member_count: u32,
	pub online_count: u32,
	pub vanity_url_code: Option<String>,
	pub primary_category_id: Option<u32>,
	pub keywords: Vec<String>,
	pub verified: bool,
	pub partnered: bool,
}

impl DiscoverGuild {
	pub fn valid(&self) -> bool {
		self.id.0 != 0
			&& !self.name.trim().is_empty()
			&& self.name.len() <= 128
			&& !self.name.chars().any(char::is_control)
			&& self
				.description
				.as_ref()
				.is_none_or(|d| d.len() <= 600 && !d.contains('\0'))
			&& self.icon.as_deref().is_none_or(valid_avatar_hash)
			&& self.splash.as_deref().is_none_or(valid_avatar_hash)
			&& self.banner.as_deref().is_none_or(valid_avatar_hash)
			&& self.vanity_url_code.as_ref().is_none_or(|code| {
				!code.is_empty()
					&& code.len() <= 64
					&& code
						.bytes()
						.all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
			}) && self.keywords.len() <= MAX_KEYWORDS
			&& self.keywords.iter().all(|kw| {
				!kw.trim().is_empty() && kw.len() <= 48 && !kw.chars().any(char::is_control)
			})
	}

	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ self.name.capacity()
			+ self.description.as_ref().map_or(0, String::capacity)
			+ self.icon.as_ref().map_or(0, String::capacity)
			+ self.splash.as_ref().map_or(0, String::capacity)
			+ self.banner.as_ref().map_or(0, String::capacity)
			+ self.vanity_url_code.as_ref().map_or(0, String::capacity)
			+ self.keywords.capacity() * size_of::<String>()
			+ self.keywords.iter().map(String::capacity).sum::<usize>()
	}
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiscoveryPage {
	pub guilds: Vec<DiscoverGuild>,
	pub total: u32,
	pub offset: u32,
	pub limit: u16,
}

impl DiscoveryPage {
	pub fn valid(&self) -> bool {
		self.guilds.len() <= MAX_PAGE_GUILDS
			&& self.limit <= MAX_PAGE_GUILDS as u16
			&& self
				.guilds
				.iter()
				.enumerate()
				.all(|(i, g)| g.valid() && !self.guilds[..i].iter().any(|other| other.id == g.id))
	}

	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ self.guilds.capacity() * size_of::<DiscoverGuild>()
			+ self.guilds.iter().map(DiscoverGuild::bytes).sum::<usize>()
	}
}

pub fn valid_categories(categories: &[Category]) -> bool {
	categories.len() <= MAX_CATEGORIES
		&& categories
			.iter()
			.enumerate()
			.all(|(i, cat)| cat.valid() && !categories[..i].iter().any(|other| other.id == cat.id))
}

pub fn categories_bytes(categories: &[Category]) -> usize {
	size_of_val(categories) + categories.iter().map(|c| c.name.capacity()).sum::<usize>()
}
