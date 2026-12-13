//! Bounded decoding for documented Vanity URL, Server Widget, and Server Templates routes.
use crate::DecodeError;
use model::{
	Id,
	server_extras::{MAX_TEMPLATES, ServerTemplate, TemplatesSnapshot, VanityUrl, WidgetSettings},
};
use serde::Deserialize;

pub const MAX_EXTRAS_WIRE: usize = 256 * 1024;

#[derive(Deserialize)]
struct VanityDto {
	#[serde(default)]
	code: Option<String>,
	#[serde(default)]
	uses: u64,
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
	let dto: VanityDto = crate::decode(bytes)?;
	let vanity = VanityUrl {
		guild,
		code: dto.code.filter(|c| !c.is_empty()),
		uses: dto.uses,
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
}
