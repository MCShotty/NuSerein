//! Bounded decoding for documented Vanity URL, Server Widget, and Server Templates routes.
use crate::DecodeError;
use model::{
	Id,
	server_extras::{MAX_TEMPLATES, ServerTemplate, TemplatesSnapshot, VanityUrl, WidgetSettings},
};
use serde::Deserialize;

pub const MAX_EXTRAS_WIRE: usize = 256 * 1024;

/// Unofficial/unverified live responses may send `uses: null` or omit `uses`.
#[derive(Deserialize)]
struct VanityDto {
	#[serde(default)]
	code: Option<String>,
	#[serde(default)]
	uses: Option<u64>,
}

#[derive(Deserialize)]
struct WidgetDto {
	#[serde(default)]
	enabled: bool,
	#[serde(default)]
	channel_id: Option<Id>,
}

#[derive(Deserialize)]
struct TemplateDto {
	code: String,
	name: String,
	#[serde(default)]
	description: Option<String>,
	#[serde(default)]
	usage_count: u64,
	#[serde(default)]
	creator_id: Option<Id>,
	#[serde(default)]
	updated_at: Option<String>,
	#[serde(default)]
	is_dirty: Option<bool>,
}

impl TemplateDto {
	fn into_model(self) -> Result<ServerTemplate, DecodeError> {
		let item = ServerTemplate {
			code: self.code,
			name: self.name,
			description: self.description.filter(|d| !d.is_empty()),
			usage_count: self.usage_count,
			creator_id: self.creator_id.filter(|id| id.0 != 0),
			updated_at: self.updated_at.filter(|s| s.len() <= 64),
			is_dirty: self.is_dirty,
		};
		item.valid().then_some(item).ok_or(DecodeError)
	}
}

pub fn decode_vanity(guild: Id, bytes: &[u8]) -> Result<VanityUrl, DecodeError> {
	if bytes.len() > MAX_EXTRAS_WIRE {
		return Err(DecodeError);
	}
	// Defensive handling for empty 2xx/204 responses (unofficial/unverified live behavior).
	if bytes.iter().all(u8::is_ascii_whitespace) {
		let vanity = VanityUrl {
			guild,
			code: None,
			uses: 0,
		};
		return vanity.valid().then_some(vanity).ok_or(DecodeError);
	}
	let dto: VanityDto = crate::decode(bytes)?;
	let vanity = VanityUrl {
		guild,
		code: dto.code.filter(|c| !c.is_empty()),
		uses: dto.uses.unwrap_or(0),
	};
	vanity.valid().then_some(vanity).ok_or(DecodeError)
}

pub fn decode_widget(guild: Id, bytes: &[u8]) -> Result<WidgetSettings, DecodeError> {
	if bytes.len() > MAX_EXTRAS_WIRE {
		return Err(DecodeError);
	}
	let dto: WidgetDto = crate::decode(bytes)?;
	let widget = WidgetSettings {
		guild,
		enabled: dto.enabled,
		channel_id: dto.channel_id.filter(|id| id.0 != 0),
	};
	widget.valid().then_some(widget).ok_or(DecodeError)
}

pub fn decode_templates(guild: Id, bytes: &[u8]) -> Result<TemplatesSnapshot, DecodeError> {
	if bytes.len() > MAX_EXTRAS_WIRE {
		return Err(DecodeError);
	}
	let dtos: Vec<TemplateDto> = crate::decode(bytes)?;
	if dtos.len() > MAX_TEMPLATES {
		return Err(DecodeError);
	}
	let mut items = Vec::with_capacity(dtos.len());
	for dto in dtos {
		items.push(dto.into_model()?);
	}
	let snapshot = TemplatesSnapshot { guild, items };
	snapshot.valid().then_some(snapshot).ok_or(DecodeError)
}

pub fn decode_template(bytes: &[u8]) -> Result<ServerTemplate, DecodeError> {
	if bytes.len() > MAX_EXTRAS_WIRE {
		return Err(DecodeError);
	}
	crate::decode::<TemplateDto>(bytes)?.into_model()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn decodes_vanity_widget_and_templates_within_bounds() {
		let vanity = decode_vanity(Id(10), br#"{"code":"my-guild","uses":42}"#).unwrap();
		assert_eq!(vanity.code.as_deref(), Some("my-guild"));
		assert_eq!(vanity.uses, 42);

		let widget = decode_widget(Id(10), br#"{"enabled":true,"channel_id":"20"}"#).unwrap();
		assert!(widget.enabled);
		assert_eq!(widget.channel_id, Some(Id(20)));

		let templates = decode_templates(
			Id(10),
			br#"[{"code":"2TffvPucqHkN","name":"Gaming Hub","description":"Channels","usage_count":3,"creator_id":"5","updated_at":"2026-01-01T00:00:00+00:00","is_dirty":false}]"#,
		)
		.unwrap();
		assert_eq!(templates.items.len(), 1);
		assert_eq!(templates.items[0].code, "2TffvPucqHkN");
	}

	#[test]
	fn decodes_null_uses_omitted_uses_mixed_case_and_empty_vanity_bodies() {
		let null_both = decode_vanity(Id(10), br#"{"code":null,"uses":null}"#).unwrap();
		assert_eq!(null_both.code, None);
		assert_eq!(null_both.uses, 0);

		let omitted_uses = decode_vanity(Id(10), br#"{"code":null}"#).unwrap();
		assert_eq!(omitted_uses.code, None);
		assert_eq!(omitted_uses.uses, 0);

		let mixed_case = decode_vanity(Id(10), br#"{"code":"MyServer","uses":7}"#).unwrap();
		assert_eq!(mixed_case.code.as_deref(), Some("MyServer"));
		assert_eq!(mixed_case.uses, 7);

		let empty = decode_vanity(Id(10), b"").unwrap();
		assert_eq!(empty.code, None);
		assert_eq!(empty.uses, 0);

		let whitespace = decode_vanity(Id(10), b"  \r\n").unwrap();
		assert_eq!(whitespace.code, None);
		assert_eq!(whitespace.uses, 0);

		assert!(decode_vanity(Id(0), b"").is_err());
		assert!(decode_vanity(Id(10), br#"{"code":"bad slug","uses":0}"#).is_err());
	}
}
