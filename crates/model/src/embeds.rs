//! Bounded UI-neutral service embeds; URLs are metadata, never permission to fetch.
use serde::{Deserialize, Serialize};

pub const MAX_EMBEDS: usize = 10;
pub const MAX_EMBED_BYTES: usize = 64 * 1024;

/// A public YouTube video identity, not an arbitrary URL or authenticated browser session.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct YouTubeVideo {
	id: String,
	start_seconds: u32,
}
impl YouTubeVideo {
	pub fn new(id: &str, start_seconds: u32) -> Option<Self> {
		(id.len() == 11
			&& id
				.bytes()
				.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')))
		.then(|| Self {
			id: id.into(),
			start_seconds,
		})
	}
	pub fn embed_url(&self) -> String {
		format!(
			"https://www.youtube-nocookie.com/embed/{}?autoplay=1&playsinline=1&rel=0&start={}",
			self.id, self.start_seconds
		)
	}
	pub fn id(&self) -> &str {
		&self.id
	}
	pub fn start_seconds(&self) -> u32 {
		self.start_seconds
	}
}
fn is_zero_u32(value: &u32) -> bool {
	*value == 0
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbedMedia {
	pub url: Option<String>,
	pub proxy_url: Option<String>,
	pub width: u32,
	pub height: u32,
	/// Discord's decoded ThumbHash (`placeholder_version` 1); painted until real pixels arrive.
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub placeholder: Vec<u8>,
	/// Documented/unofficial MIME hint when Discord includes it on embed media.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub content_type: Option<String>,
	/// Unofficial Discord embed media flags (`1 << 0` = animated).
	#[serde(skip_serializing_if = "is_zero_u32")]
	pub flags: u32,
}
/// ThumbHash payloads are 5 header bytes plus AC coefficients; Discord's never exceed ~30.
pub const MAX_PLACEHOLDER_BYTES: usize = 64;
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbedAuthor {
	pub name: String,
	pub url: Option<String>,
	pub icon: Option<EmbedMedia>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbedFooter {
	pub text: String,
	pub icon: Option<EmbedMedia>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbedField {
	pub name: String,
	pub value: String,
	pub inline: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Embed {
	pub kind: String,
	pub title: Option<String>,
	pub description: Option<String>,
	pub url: Option<String>,
	pub color: Option<u32>,
	pub timestamp: Option<String>,
	pub author: Option<EmbedAuthor>,
	pub provider: Option<EmbedAuthor>,
	pub footer: Option<EmbedFooter>,
	#[serde(deserialize_with = "deserialize_embed_fields")]
	pub fields: Vec<EmbedField>,
	pub image: Option<EmbedMedia>,
	pub thumbnail: Option<EmbedMedia>,
	pub video: Option<EmbedMedia>,
	/// Unofficial Discord embed flags.
	#[serde(skip_serializing_if = "is_zero_u32")]
	pub flags: u32,
	pub limited: bool,
}
fn string_bytes(value: &Option<String>) -> usize {
	value.as_ref().map_or(0, String::capacity)
}
fn string_len(value: &Option<String>) -> usize {
	value.as_ref().map_or(0, String::len)
}
fn shrink_opt(value: &mut Option<String>) {
	if let Some(text) = value {
		text.shrink_to_fit();
	}
}
impl EmbedMedia {
	pub fn is_animated(&self) -> bool {
		(self.flags & 1 != 0)
			|| self.content_type.as_deref().is_some_and(|mime| {
				mime.split(';')
					.next()
					.is_some_and(|head| head.trim().eq_ignore_ascii_case("image/gif"))
			})
	}
	pub fn shrink(&mut self) {
		shrink_opt(&mut self.url);
		shrink_opt(&mut self.proxy_url);
		shrink_opt(&mut self.content_type);
		self.placeholder.shrink_to_fit();
	}
	pub fn bytes(&self) -> usize {
		string_bytes(&self.url)
			+ string_bytes(&self.proxy_url)
			+ string_bytes(&self.content_type)
			+ self.placeholder.capacity()
	}
	fn logical_bytes(&self) -> usize {
		string_len(&self.url)
			+ string_len(&self.proxy_url)
			+ string_len(&self.content_type)
			+ self.placeholder.len()
	}
	pub fn valid(&self) -> bool {
		[&self.url, &self.proxy_url]
			.into_iter()
			.all(|s| s.as_ref().is_none_or(|s| s.len() <= 2048))
			&& self.content_type.as_ref().is_none_or(|s| s.len() <= 128)
			&& self.placeholder.len() <= MAX_PLACEHOLDER_BYTES
	}
}
impl EmbedAuthor {
	fn shrink(&mut self) {
		self.name.shrink_to_fit();
		shrink_opt(&mut self.url);
		if let Some(icon) = &mut self.icon {
			icon.shrink();
		}
	}
	fn bytes(&self) -> usize {
		self.name.capacity()
			+ string_bytes(&self.url)
			+ self.icon.as_ref().map_or(0, EmbedMedia::bytes)
	}
	fn logical_bytes(&self) -> usize {
		self.name.len()
			+ string_len(&self.url)
			+ self.icon.as_ref().map_or(0, EmbedMedia::logical_bytes)
	}
	fn valid(&self) -> bool {
		self.name.len() <= 1024
			&& self.url.as_ref().is_none_or(|s| s.len() <= 2048)
			&& self.icon.as_ref().is_none_or(EmbedMedia::valid)
	}
}
impl Embed {
	pub fn shrink(&mut self) {
		self.kind.shrink_to_fit();
		shrink_opt(&mut self.title);
		shrink_opt(&mut self.description);
		shrink_opt(&mut self.url);
		shrink_opt(&mut self.timestamp);
		if let Some(author) = &mut self.author {
			author.shrink();
		}
		if let Some(provider) = &mut self.provider {
			provider.shrink();
		}
		if let Some(footer) = &mut self.footer {
			footer.text.shrink_to_fit();
			if let Some(icon) = &mut footer.icon {
				icon.shrink();
			}
		}
		for field in &mut self.fields {
			field.name.shrink_to_fit();
			field.value.shrink_to_fit();
		}
		self.fields.shrink_to_fit();
		if let Some(image) = &mut self.image {
			image.shrink();
		}
		if let Some(thumbnail) = &mut self.thumbnail {
			thumbnail.shrink();
		}
		if let Some(video) = &mut self.video {
			video.shrink();
		}
	}
	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ self.kind.capacity()
			+ [&self.title, &self.description, &self.url, &self.timestamp]
				.into_iter()
				.map(string_bytes)
				.sum::<usize>()
			+ [&self.author, &self.provider]
				.into_iter()
				.flatten()
				.map(EmbedAuthor::bytes)
				.sum::<usize>()
			+ self.footer.as_ref().map_or(0, |f| {
				f.text.capacity() + f.icon.as_ref().map_or(0, EmbedMedia::bytes)
			}) + self.fields.capacity() * size_of::<EmbedField>()
			+ self
				.fields
				.iter()
				.map(|f| f.name.capacity() + f.value.capacity())
				.sum::<usize>()
			+ [&self.image, &self.thumbnail, &self.video]
				.into_iter()
				.flatten()
				.map(EmbedMedia::bytes)
				.sum::<usize>()
	}
	fn logical_bytes(&self) -> usize {
		size_of::<Self>()
			+ self.kind.len()
			+ [&self.title, &self.description, &self.url, &self.timestamp]
				.into_iter()
				.map(string_len)
				.sum::<usize>()
			+ [&self.author, &self.provider]
				.into_iter()
				.flatten()
				.map(EmbedAuthor::logical_bytes)
				.sum::<usize>()
			+ self.footer.as_ref().map_or(0, |f| {
				f.text.len() + f.icon.as_ref().map_or(0, EmbedMedia::logical_bytes)
			}) + self.fields.len() * size_of::<EmbedField>()
			+ self
				.fields
				.iter()
				.map(|f| f.name.len() + f.value.len())
				.sum::<usize>()
			+ [&self.image, &self.thumbnail, &self.video]
				.into_iter()
				.flatten()
				.map(EmbedMedia::logical_bytes)
				.sum::<usize>()
	}
	fn valid(&self) -> bool {
		// Up to 48 UTF-8 chars (accommodating 36-char Discord types like
		// `age_verification_system_notification` plus multibyte text).
		self.kind.len() <= 192
			&& self.title.as_ref().is_none_or(|s| s.len() <= 1024)
			&& self.description.as_ref().is_none_or(|s| s.len() <= 16_384)
			&& self.url.as_ref().is_none_or(|s| s.len() <= 2048)
			&& self.timestamp.as_ref().is_none_or(|s| s.len() <= 64)
			&& self.fields.len() <= 25
			&& self
				.fields
				.iter()
				.all(|f| f.name.len() <= 1024 && f.value.len() <= 4096)
			&& [&self.author, &self.provider]
				.into_iter()
				.flatten()
				.all(EmbedAuthor::valid)
			&& self.footer.as_ref().is_none_or(|f| {
				f.text.len() <= 8192 && f.icon.as_ref().is_none_or(EmbedMedia::valid)
			}) && [&self.image, &self.thumbnail, &self.video]
			.into_iter()
			.flatten()
			.all(EmbedMedia::valid)
	}
}
impl Embed {
	/// The value of a named field, as used by `poll_result` embeds.
	pub fn field(&self, name: &str) -> Option<&str> {
		self.fields
			.iter()
			.find(|field| field.name == name)
			.map(|field| field.value.as_str())
	}
}
pub fn embed_bytes(embeds: &[Embed]) -> usize {
	embeds.iter().map(Embed::bytes).sum()
}
pub fn valid_embeds(embeds: &[Embed]) -> bool {
	embeds.len() <= MAX_EMBEDS
		&& embeds.iter().map(Embed::logical_bytes).sum::<usize>() <= MAX_EMBED_BYTES
		&& embeds.iter().all(Embed::valid)
}

/// Enforce the field count during deserialization, before allocating a malicious array.
pub fn deserialize_embed_fields<'de, D: serde::Deserializer<'de>>(
	deserializer: D,
) -> Result<Vec<EmbedField>, D::Error> {
	struct Visitor;
	impl<'de> serde::de::Visitor<'de> for Visitor {
		type Value = Vec<EmbedField>;
		fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
			f.write_str("at most 25 embed fields")
		}
		fn visit_seq<A: serde::de::SeqAccess<'de>>(
			self,
			mut sequence: A,
		) -> Result<Self::Value, A::Error> {
			let mut fields = Vec::new();
			for _ in 0..25 {
				match sequence.next_element()? {
					Some(field) => fields.push(field),
					None => {
						fields.shrink_to_fit();
						return Ok(fields);
					}
				}
			}
			if sequence.next_element::<serde::de::IgnoredAny>()?.is_some() {
				return Err(serde::de::Error::custom("embed field limit"));
			}
			fields.shrink_to_fit();
			Ok(fields)
		}
	}
	deserializer.deserialize_seq(Visitor)
}
