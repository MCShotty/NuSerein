//! Bounded wire decoders for Server Discovery categories, listings, search, and guild previews.
//! `/guilds/{id}/preview` is documented; `/discovery-categories`, `/discoverable-guilds`,
//! and `/guild-discovery/search` are unofficial and live-unverified for normal accounts.
use model::{
	Id,
	discovery::{
		Category, DiscoverGuild, DiscoveryPage, MAX_CATEGORIES, MAX_KEYWORDS, MAX_PAGE_GUILDS,
		MAX_WIRE_BYTES, valid_categories,
	},
};
use serde::Deserialize;

#[derive(Deserialize)]
struct CategoryName {
	default: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CategoryNameWire {
	Plain(String),
	Localized(CategoryName),
}

#[derive(Deserialize)]
struct CategoryDto {
	id: u32,
	name: CategoryNameWire,
	#[serde(default)]
	is_primary: bool,
}

pub fn categories(bytes: &[u8]) -> Result<Vec<Category>, crate::DecodeError> {
	if bytes.len() > MAX_WIRE_BYTES {
		return Err(crate::DecodeError);
	}
	let raw: Vec<CategoryDto> = crate::decode(bytes)?;
	let mut out = Vec::with_capacity(raw.len().min(MAX_CATEGORIES));
	for dto in raw.into_iter().take(MAX_CATEGORIES) {
		let name = match dto.name {
			CategoryNameWire::Plain(text) => text,
			CategoryNameWire::Localized(loc) => loc.default.unwrap_or_default(),
		};
		let name = name.trim().to_owned();
		let category = Category {
			id: dto.id,
			name,
			is_primary: dto.is_primary,
		};
		if category.valid() && !out.iter().any(|c: &Category| c.id == category.id) {
			out.push(category);
		}
	}
	valid_categories(&out)
		.then_some(out)
		.ok_or(crate::DecodeError)
}

#[derive(Deserialize)]
struct DiscoverGuildDto {
	id: Id,
	name: String,
	#[serde(default)]
	description: Option<String>,
	#[serde(default)]
	icon: Option<String>,
	#[serde(default)]
	splash: Option<String>,
	#[serde(default)]
	banner: Option<String>,
	#[serde(default)]
	approximate_member_count: u32,
	#[serde(default)]
	approximate_presence_count: u32,
	#[serde(default)]
	vanity_url_code: Option<String>,
	#[serde(default)]
	primary_category_id: Option<u32>,
	#[serde(default)]
	keywords: Vec<String>,
	#[serde(default)]
	features: Vec<String>,
}

impl DiscoverGuildDto {
	fn into_model(self) -> Option<DiscoverGuild> {
		let verified = self.features.iter().any(|f| f == "VERIFIED");
		let partnered = self.features.iter().any(|f| f == "PARTNERED");
		let description = self
			.description
			.map(|d| d.trim().to_owned())
			.filter(|d| !d.is_empty())
			.map(|d| d.chars().take(300).collect());
		let icon = self.icon.filter(|h| model::valid_avatar_hash(h));
		let splash = self.splash.filter(|h| model::valid_avatar_hash(h));
		let banner = self.banner.filter(|h| model::valid_avatar_hash(h));
		let vanity_url_code = self.vanity_url_code.filter(|code| {
			!code.is_empty()
				&& code.len() <= 64
				&& code
					.bytes()
					.all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
		});
		let keywords: Vec<String> = self
			.keywords
			.into_iter()
			.map(|kw| kw.trim().to_owned())
			.filter(|kw| !kw.is_empty() && kw.len() <= 48 && !kw.chars().any(char::is_control))
			.take(MAX_KEYWORDS)
			.collect();
		let guild = DiscoverGuild {
			id: self.id,
			name: self.name.trim().to_owned(),
			description,
			icon,
			splash,
			banner,
			member_count: self.approximate_member_count,
			online_count: self.approximate_presence_count,
			vanity_url_code,
			primary_category_id: self.primary_category_id,
			keywords,
			verified,
			partnered,
		};
		guild.valid().then_some(guild)
	}
}

#[derive(Deserialize)]
struct GuildPageDto {
	#[serde(default)]
	guilds: Vec<DiscoverGuildDto>,
	#[serde(default)]
	total: Option<u32>,
	#[serde(default)]
	offset: Option<u32>,
	#[serde(default)]
	limit: Option<u16>,
}

pub fn guilds_page(
	bytes: &[u8],
	requested_offset: u32,
	requested_limit: u16,
) -> Result<DiscoveryPage, crate::DecodeError> {
	if bytes.len() > MAX_WIRE_BYTES {
		return Err(crate::DecodeError);
	}
	let dto: GuildPageDto = crate::decode(bytes)?;
	let mut guilds = Vec::with_capacity(dto.guilds.len().min(MAX_PAGE_GUILDS));
	for entry in dto.guilds.into_iter().take(MAX_PAGE_GUILDS) {
		if let Some(guild) = entry.into_model()
			&& !guilds
				.iter()
				.any(|existing: &DiscoverGuild| existing.id == guild.id)
		{
			guilds.push(guild);
		}
	}
	let total = dto.total.unwrap_or(guilds.len() as u32);
	let page = DiscoveryPage {
		guilds,
		total,
		offset: dto.offset.unwrap_or(requested_offset),
		limit: dto
			.limit
			.unwrap_or(requested_limit)
			.min(MAX_PAGE_GUILDS as u16),
	};
	page.valid().then_some(page).ok_or(crate::DecodeError)
}

pub fn guild_preview(bytes: &[u8], expected: Id) -> Result<DiscoverGuild, crate::DecodeError> {
	if bytes.len() > MAX_WIRE_BYTES || expected.0 == 0 {
		return Err(crate::DecodeError);
	}
	let dto: DiscoverGuildDto = crate::decode(bytes)?;
	if dto.id != expected {
		return Err(crate::DecodeError);
	}
	dto.into_model().ok_or(crate::DecodeError)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn decodes_categories_pages_and_previews_within_bounds() {
		let cats = categories(
			br#"[
				{"id":1,"name":{"default":"Gaming"},"is_primary":true},
				{"id":2,"name":"Music","is_primary":true},
				{"id":1,"name":"Duplicate","is_primary":false}
			]"#,
		)
		.unwrap();
		assert_eq!(cats.len(), 2);
		assert_eq!(cats[0].name, "Gaming");
		assert_eq!(cats[1].name, "Music");

		let page = guilds_page(
			br#"{
				"guilds":[
					{
						"id":"555",
						"name":"Rust Lounge",
						"description":"Native systems chat",
						"approximate_member_count":1200,
						"approximate_presence_count":180,
						"vanity_url_code":"rust-lounge",
						"primary_category_id":5,
						"keywords":["rust","native"],
						"features":["VERIFIED","DISCOVERABLE"]
					}
				],
				"total":100,
				"offset":0,
				"limit":24
			}"#,
			0,
			24,
		)
		.unwrap();
		assert_eq!(page.guilds.len(), 1);
		assert_eq!(page.total, 100);
		assert!(page.guilds[0].verified);
		assert!(!page.guilds[0].partnered);
		assert_eq!(
			page.guilds[0].vanity_url_code.as_deref(),
			Some("rust-lounge")
		);

		let preview = guild_preview(
			br#"{"id":"555","name":"Rust Lounge","approximate_member_count":1200,"approximate_presence_count":180,"features":["PARTNERED"]}"#,
			Id(555),
		)
		.unwrap();
		assert!(preview.partnered);
		assert!(guild_preview(br#"{"id":"556","name":"Wrong"}"#, Id(555)).is_err());
	}
}
