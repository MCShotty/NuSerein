//! Documented embed attributes. Unknown types retain a bounded visible card.
use model::{Embed, EmbedAuthor, EmbedField, EmbedFooter, EmbedMedia};
use serde::Deserialize;

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct EmbedDto {
	#[serde(skip)]
	limited: bool,
	#[serde(rename = "type")]
	kind: Option<String>,
	title: Option<String>,
	description: Option<String>,
	url: Option<String>,
	color: Option<u32>,
	timestamp: Option<String>,
	author: Option<AuthorDto>,
	provider: Option<AuthorDto>,
	footer: Option<FooterDto>,
	fields: FieldsDto,
	image: Option<MediaDto>,
	thumbnail: Option<MediaDto>,
	video: Option<MediaDto>,
	#[serde(deserialize_with = "crate::lossy::null_default")]
	flags: u32,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct FieldDto {
	#[serde(deserialize_with = "crate::lossy::null_default")]
	name: String,
	#[serde(deserialize_with = "crate::lossy::null_default")]
	value: String,
	#[serde(deserialize_with = "crate::lossy::null_default")]
	inline: bool,
}
#[derive(Default)]
struct FieldsDto {
	items: Vec<FieldDto>,
	truncated: bool,
}
impl<'de> Deserialize<'de> for FieldsDto {
	fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		struct Visitor;
		impl<'de> serde::de::Visitor<'de> for Visitor {
			type Value = FieldsDto;
			fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
				f.write_str("embed fields array or null")
			}
			fn visit_unit<E>(self) -> Result<Self::Value, E> {
				Ok(FieldsDto::default())
			}
			fn visit_none<E>(self) -> Result<Self::Value, E> {
				Ok(FieldsDto::default())
			}
			fn visit_seq<A: serde::de::SeqAccess<'de>>(
				self,
				mut seq: A,
			) -> Result<Self::Value, A::Error> {
				let mut items = Vec::new();
				while items.len() < 25 {
					match seq.next_element::<FieldDto>()? {
						Some(field) => items.push(field),
						None => {
							items.shrink_to_fit();
							return Ok(FieldsDto {
								items,
								truncated: false,
							});
						}
					}
				}
				let mut truncated = false;
				while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
					truncated = true;
				}
				items.shrink_to_fit();
				Ok(FieldsDto { items, truncated })
			}
		}
		deserializer.deserialize_any(Visitor)
	}
}
fn lossy_dim<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
	struct Visitor;
	impl<'de> serde::de::Visitor<'de> for Visitor {
		type Value = Option<u32>;
		fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
			f.write_str("optional non-negative media dimension")
		}
		fn visit_unit<E>(self) -> Result<Self::Value, E> {
			Ok(None)
		}
		fn visit_none<E>(self) -> Result<Self::Value, E> {
			Ok(None)
		}
		fn visit_some<D2: serde::Deserializer<'de>>(
			self,
			deserializer: D2,
		) -> Result<Self::Value, D2::Error> {
			deserializer.deserialize_any(self)
		}
		fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
			Ok(u32::try_from(value).ok())
		}
		fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
			Ok((value >= 0).then(|| u32::try_from(value).ok()).flatten())
		}
		fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
			Ok(
				(value.is_finite() && value >= 0.0 && value <= f64::from(u32::MAX))
					.then_some(value.round() as u32),
			)
		}
	}
	deserializer.deserialize_option(Visitor)
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct MediaDto {
	url: Option<String>,
	proxy_url: Option<String>,
	#[serde(deserialize_with = "lossy_dim")]
	width: Option<u32>,
	#[serde(deserialize_with = "lossy_dim")]
	height: Option<u32>,
	placeholder: Option<String>,
	placeholder_version: Option<u32>,
	content_type: Option<String>,
	#[serde(deserialize_with = "crate::lossy::null_default")]
	flags: u32,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct AuthorDto {
	#[serde(deserialize_with = "crate::lossy::null_default")]
	name: String,
	url: Option<String>,
	icon_url: Option<String>,
	proxy_icon_url: Option<String>,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct FooterDto {
	#[serde(deserialize_with = "crate::lossy::null_default")]
	text: String,
	icon_url: Option<String>,
	proxy_icon_url: Option<String>,
}
fn text(value: String, chars: usize, limited: &mut bool) -> String {
	let end = value
		.char_indices()
		.nth(chars)
		.map_or(value.len(), |(i, _)| i);
	*limited |= end < value.len();
	// Copy the bounded slice so a small truncated string cannot retain a large capacity.
	value[..end].to_owned()
}
fn url(value: Option<String>, limited: &mut bool) -> Option<String> {
	value
		.filter(|s| {
			let valid = !s.is_empty() && s.len() <= 2048 && !s.chars().any(char::is_control);
			*limited |= !s.is_empty() && !valid;
			valid
		})
		.map(|mut s| {
			s.shrink_to_fit();
			s
		})
}
fn content_type(value: Option<String>) -> Option<String> {
	value
		.filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
		.map(|mut s| {
			s.shrink_to_fit();
			s
		})
}
fn media(value: Option<MediaDto>, limited: &mut bool) -> Option<EmbedMedia> {
	let m = value?;
	let source_url = url(m.url, limited);
	let proxy_url = url(m.proxy_url, limited);
	let placeholder = crate::attachments::placeholder(m.placeholder, m.placeholder_version);
	if source_url.is_none() && proxy_url.is_none() && placeholder.is_empty() {
		return None;
	}
	let mut item = EmbedMedia {
		url: source_url,
		proxy_url,
		width: m.width.unwrap_or_default(),
		height: m.height.unwrap_or_default(),
		placeholder,
		content_type: content_type(m.content_type),
		flags: m.flags,
	};
	item.shrink();
	Some(item)
}
fn icon(original: Option<String>, proxy: Option<String>, limited: &mut bool) -> Option<EmbedMedia> {
	if original.is_none() && proxy.is_none() {
		return None;
	}
	media(
		Some(MediaDto {
			url: original,
			proxy_url: proxy,
			width: None,
			height: None,
			..Default::default()
		}),
		limited,
	)
}
fn author(a: AuthorDto, limited: &mut bool) -> EmbedAuthor {
	EmbedAuthor {
		name: text(a.name, 256, limited),
		url: url(a.url, limited),
		icon: icon(a.icon_url, a.proxy_icon_url, limited),
	}
}
impl EmbedDto {
	fn into_model(self) -> Embed {
		let mut limited = self.limited || self.fields.truncated;
		let mut fields = self.fields.items;
		limited |= fields.len() > 25;
		fields.truncate(25);
		let mut embed = Embed {
			kind: text(self.kind.unwrap_or_else(|| "rich".into()), 48, &mut limited),
			title: self.title.map(|s| text(s, 256, &mut limited)),
			description: self.description.map(|s| text(s, 4096, &mut limited)),
			url: url(self.url, &mut limited),
			color: self.color.filter(|n| *n <= 0xff_ffff),
			timestamp: self
				.timestamp
				.filter(|s| s.len() <= 64)
				.and_then(|s| crate::Timestamp::try_from(s.clone()).ok().map(|_| s)),
			author: self.author.map(|a| author(a, &mut limited)),
			provider: self.provider.map(|a| author(a, &mut limited)),
			footer: self.footer.map(|f| EmbedFooter {
				text: text(f.text, 2048, &mut limited),
				icon: icon(f.icon_url, f.proxy_icon_url, &mut limited),
			}),
			fields: fields
				.into_iter()
				.map(|f| EmbedField {
					name: text(f.name, 256, &mut limited),
					value: text(f.value, 1024, &mut limited),
					inline: f.inline,
				})
				.collect(),
			image: media(self.image, &mut limited),
			thumbnail: media(self.thumbnail, &mut limited),
			video: media(self.video, &mut limited),
			flags: self.flags,
			limited,
		};
		embed.shrink();
		while embed.bytes() > model::MAX_EMBED_BYTES && !embed.fields.is_empty() {
			embed.fields.pop();
			embed.fields.shrink_to_fit();
			embed.limited = true;
		}
		embed
	}
}
pub fn bounded(values: Vec<EmbedDto>) -> Vec<Embed> {
	let too_many = values.len() > model::MAX_EMBEDS;
	let mut result = Vec::new();
	let mut bytes = 0;
	let mut limited = too_many;
	for dto in values.into_iter().take(model::MAX_EMBEDS) {
		let embed = dto.into_model();
		if bytes + embed.bytes() > model::MAX_EMBED_BYTES {
			limited = true;
			continue;
		}
		bytes += embed.bytes();
		result.push(embed);
	}
	if limited {
		if let Some(last) = result.last_mut() {
			last.limited = true;
		} else {
			result.push(Embed {
				kind: "rich".into(),
				limited: true,
				..Default::default()
			});
		}
	}
	result.shrink_to_fit();
	result
}
#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn unreadable_card_does_not_discard_the_history_page_or_expose_its_urls() {
		let bytes = br#"[{"id":"5","channel_id":"2","author":{"id":"3","username":"A"},"content":"retained","flags":4,"embeds":[{"title":"still valid","provider":{"name":null}},{"video":{"height":"unknown","url":"https://example.invalid/private"}}]},{"id":"4","channel_id":"2","author":{"id":"3","username":"A"}}]"#;
		let rows = crate::decode::<Vec<crate::MessageDto>>(bytes)
			.unwrap()
			.into_iter()
			.map(crate::MessageDto::into_model)
			.collect::<Vec<_>>();
		assert_eq!(rows.len(), 2);
		assert_eq!(rows[0].content, "retained");
		assert!(rows[0].embeds_suppressed);
		assert_eq!(rows[0].embeds[0].title.as_deref(), Some("still valid"));
		assert!(rows[0].embeds[1].limited && rows[0].embeds[1].video.is_none());
		assert!(model::valid_embeds(&rows[0].embeds));
		assert!(
			crate::decode::<crate::MessageDto>(
				br#"{"id":{},"channel_id":"2","author":{"id":"3","username":"A"},"embeds":[]}"#
			)
			.is_err()
		);
	}

	#[test]
	fn unknown_video_dimensions_keep_the_card_and_signed_source() {
		let message = crate::decode::<crate::MessageDto>(
			br#"{
			"id":"1","channel_id":"2","author":{"id":"3","username":"fixture"},"content":"",
			"embeds":[{"type":"video","title":"Clip","video":{
				"url":"https://v.redd.it/fixture/DASH_720.mp4?sig=one%2Ftwo",
				"width":null
			}}]
		}"#,
		)
		.unwrap()
		.into_model();
		let embed = &message.embeds[0];
		assert_eq!(embed.title.as_deref(), Some("Clip"));
		let video = embed.video.as_ref().unwrap();
		assert_eq!((video.width, video.height), (0, 0));
		assert_eq!(
			video.url.as_deref(),
			Some("https://v.redd.it/fixture/DASH_720.mp4?sig=one%2Ftwo")
		);
	}
	#[test]
	fn rich_embeds_partial_updates_and_limits() {
		let m:crate::MessageDto=crate::decode(br##"{"id":"1","channel_id":"2","author":{"id":"3","username":"Synthetic"},"content":"","embeds":[{"type":"rich","title":"A card","color":5793266,"author":{"name":"Writer","proxy_icon_url":"https://media.discordapp.net/attachments/1/2/a.png"},"description":"**Native** card","fields":[{"name":"Version","value":"1","inline":true}],"image":{"url":"https://example.com/a.png","proxy_url":"https://images-ext-1.discordapp.net/external/hash/https/example.com/a.png","width":400,"height":200}}]}"##).unwrap();
		let m = m.into_model();
		assert_eq!(m.embeds.len(), 1);
		assert!(!m.unsupported);
		assert!(model::valid_embeds(&m.embeds));
		assert_eq!(m.embeds[0].fields[0].value, "1");
		for (raw, cleared) in [
			(r#"{"id":"1","channel_id":"2"}"#, false),
			(r#"{"id":"1","channel_id":"2","embeds":[]}"#, true),
			(r#"{"id":"1","channel_id":"2","embeds":null}"#, true),
		] {
			let p: crate::PatchDto = crate::decode(raw.as_bytes()).unwrap();
			let p = p.into_model();
			assert_eq!(!matches!(p.embeds, model::Patch::Absent), cleared);
		}
		let values = (0..50)
			.map(|_| EmbedDto {
				title: Some("世".repeat(2000)),
				description: Some("文".repeat(10000)),
				fields: FieldsDto {
					items: (0..50)
						.map(|_| FieldDto {
							name: "n".repeat(2000),
							value: "v".repeat(10000),
							inline: true,
						})
						.collect(),
					truncated: false,
				},
				..Default::default()
			})
			.collect();
		let result = bounded(values);
		assert!(model::valid_embeds(&result));
		assert!(result.iter().any(|e| e.limited));
		assert!(result.len() <= 10);
		let p: crate::PatchDto =
			crate::decode(br#"{"id":"1","channel_id":"2","flags":4}"#).unwrap();
		assert_eq!(p.into_model().embeds_suppressed, model::Patch::Value(true));
	}

	#[test]
	fn null_overflow_fields_lossy_dims_long_kind_flags_and_empty_media_are_handled() {
		let fields: Vec<_> = (0..30)
			.map(|i| {
				if i == 0 {
					serde_json::json!({"name": null, "value": null, "inline": null})
				} else {
					serde_json::json!({"name": format!("f{i}"), "value": "v", "inline": true})
				}
			})
			.collect();
		let wire = serde_json::json!({
			"id": "10",
			"channel_id": "2",
			"author": {"id": "3", "username": "Bot"},
			"content": "",
			"embeds": [
				{
					"type": "age_verification_system_notification",
					"title": "Long type",
					"flags": 1,
					"fields": fields,
					"image": {"url": "https://cdn.discordapp.com/attachments/1/2/a.webp", "width": -1, "height": 720.0, "content_type": "image/webp", "flags": 1},
					"thumbnail": {"width": 100, "height": 100},
					"author": {"name": "Writer", "icon_url": "https://cdn.discordapp.com/emojis/123.png"}
				},
				{
					"type": "rich",
					"title": "Null fields",
					"fields": null
				}
			]
		});
		let msg = crate::decode::<crate::MessageDto>(&serde_json::to_vec(&wire).unwrap())
			.unwrap()
			.into_model();
		assert_eq!(msg.embeds.len(), 2);
		let e = &msg.embeds[0];
		assert_eq!(e.kind, "age_verification_system_notification");
		assert_eq!(e.flags, 1);
		assert!(e.limited, ">25 fields must truncate with limited=true");
		assert_eq!(e.fields.len(), 25);
		assert_eq!(e.fields[0].name, "");
		assert_eq!(e.fields[0].value, "");
		assert!(!e.fields[0].inline);
		let img = e.image.as_ref().unwrap();
		assert_eq!((img.width, img.height), (0, 720));
		assert_eq!(img.content_type.as_deref(), Some("image/webp"));
		assert!(img.is_animated());
		assert!(e.thumbnail.is_none(), "phantom URL-less media must be None");
		let icon = e.author.as_ref().unwrap().icon.as_ref().unwrap();
		assert_eq!((icon.width, icon.height), (0, 0));
		assert!(model::valid_embeds(&msg.embeds));
		assert_eq!(msg.embeds[1].title.as_deref(), Some("Null fields"));
		assert!(msg.embeds[1].fields.is_empty());
	}
}

#[derive(Default)]
pub struct EmbedList<const HISTORY: bool = false>(pub Vec<EmbedDto>);
impl<'de, const HISTORY: bool> Deserialize<'de> for EmbedList<HISTORY> {
	fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		// Only display history skips overflow cards. Exact readbacks still reject overflow.
		let slots = crate::lossy::Slots::<EmbedDto, { model::MAX_EMBEDS }, HISTORY>::deserialize(
			deserializer,
		)?;
		let mut cards: Vec<_> = slots
			.items
			.into_iter()
			.map(|card| {
				card.unwrap_or_else(|| EmbedDto {
					limited: true,
					..Default::default()
				})
			})
			.collect();
		if slots.truncated
			&& let Some(last) = cards.last_mut()
		{
			last.limited = true;
		}
		Ok(Self(cards))
	}
}
