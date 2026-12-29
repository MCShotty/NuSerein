//! Display-only history projection. Mutation readbacks still require a strict MessageDto.
mod media;
use crate::{WireMessage, reactions::ReactionList, reply_preview_field};
pub use media::MediaIssue;
use model::Message;
use serde::{
	Deserializer,
	de::{Error as _, MapAccess, SeqAccess, Visitor, value::MapDeserializer},
};
use serde_json::value::RawValue;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageError {
	Limit,
	Page,
	Message,
	People,
	Media(MediaIssue),
	Features,
}

fn decode_message_raw(raw: &RawValue, error: &mut PageError) -> Result<Message, PageError> {
	match serde_json::from_str::<WireMessage<true>>(raw.get()) {
		Ok(dto) => Ok(dto.into_model()),
		Err(_) => {
			let mut why = PageError::Message;
			raw.deserialize_map(Recover(&mut why)).map_err(|_| {
				*error = why;
				why
			})
		}
	}
}

/// Resiliently decode a single display message (e.g. live `MESSAGE_CREATE`) using the same
/// bounds and optional-metadata recovery as [`page`]. Mutation readbacks still use `MessageDto`.
pub fn message(bytes: &[u8]) -> Result<Message, PageError> {
	if bytes.len() > crate::MAX_WIRE {
		return Err(PageError::Limit);
	}
	let mut error = PageError::Message;
	let mut json = serde_json::Deserializer::from_slice(bytes);
	let raw: &RawValue =
		serde::Deserialize::deserialize(&mut json).map_err(|_| PageError::Message)?;
	json.end().map_err(|_| PageError::Message)?;
	decode_message_raw(raw, &mut error)
}

/// Resiliently decode a single live `MESSAGE_UPDATE` patch, omitting individually malformed
/// optional presentation fields (leaving them `Patch::Absent`) while keeping core identity,
/// channel, flags, content, mentions, and timestamp strict.
pub fn patch(bytes: &[u8]) -> Result<model::MessagePatch, PageError> {
	if bytes.len() > crate::MAX_WIRE {
		return Err(PageError::Limit);
	}
	let mut json = serde_json::Deserializer::from_slice(bytes);
	let raw: &RawValue =
		serde::Deserialize::deserialize(&mut json).map_err(|_| PageError::Message)?;
	json.end().map_err(|_| PageError::Message)?;
	if let Ok(dto) = serde_json::from_str::<crate::PatchDto>(raw.get()) {
		return Ok(dto.into_model());
	}
	let mut error = PageError::Message;
	raw.deserialize_map(RecoverPatch(&mut error))
		.map_err(|_| error)
}

/// Keep element and byte ceilings independent. Do not return a partial page on error.
pub fn page(bytes: &[u8]) -> Result<Vec<Message>, PageError> {
	if bytes.len() > crate::MAX_WIRE {
		return Err(PageError::Limit);
	}
	struct Page<'a>(&'a mut PageError);
	impl<'de> Visitor<'de> for Page<'_> {
		type Value = Vec<Message>;
		fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
			f.write_str("a bounded history page")
		}
		fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
			let mut rows = Vec::new();
			while let Some(raw) = seq.next_element::<&RawValue>()? {
				if rows.len() == 50 {
					*self.0 = PageError::Limit;
					return Err(A::Error::custom("history page limit"));
				}
				let message = decode_message_raw(raw, self.0)
					.map_err(|_| A::Error::custom("invalid history message"))?;
				rows.push(message);
			}
			Ok(rows)
		}
	}
	let mut error = PageError::Page;
	let mut json = serde_json::Deserializer::from_slice(bytes);
	let rows = json.deserialize_seq(Page(&mut error)).map_err(|_| error)?;
	json.end().map_err(|_| PageError::Page)?;
	Ok(rows)
}

// Only on a failed row: omit malformed optional presentation, never an identity, flag,
// attachment, permission hint or reference target. Forward original raw values (not a JSON
// object map, which would silently resolve duplicate keys). No reconstructed wire body.
struct Recover<'a>(&'a mut PageError);
impl<'de> Visitor<'de> for Recover<'_> {
	type Value = Message;
	fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("a history message object")
	}
	fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Message, A::Error> {
		let mut fields = Vec::new();
		let (mut reactions, mut preview) = (None, None);
		let mut count = 0;
		while let Some(key) = map.next_key::<String>()? {
			count += 1;
			if count > 128 || key.len() > 128 {
				return Err(A::Error::custom("message field limit"));
			}
			let value: &'de RawValue = map.next_value()?;
			let (slot, valid) = match key.as_str() {
				"reactions" => (
					&mut reactions,
					serde_json::from_str::<ReactionList>(value.get()).is_ok(),
				),
				"referenced_message" => (&mut preview, reply_preview_field(value).is_ok()),
				_ => {
					fields.push((key, value));
					continue;
				}
			};
			if slot.replace(valid).is_some() {
				return Err(A::Error::custom("duplicate message field"));
			}
			if valid {
				fields.push((key, value));
			}
		}
		// Keep only two borrowed slices for the probe. Do not alter the recovery
		// deserializer (including how it treats duplicate and escaped keys).
		let field_wire = |name: &str| fields.iter().find(|(k, _)| k == name).map(|(_, v)| *v);
		let attachments = field_wire("attachments");
		let embeds = field_wire("embeds");
		let dto: WireMessage<true> = serde_path_to_error::deserialize(MapDeserializer::<
			_,
			serde_json::Error,
		>::new(fields.into_iter()))
		.map_err(|error| {
			// Never format the path, map keys, or raw error into an event or log.
			if let Some(serde_path_to_error::Segment::Map { key }) = error.path().iter().next() {
				*self.0 = match key.as_str() {
					"author" | "member" | "mentions" | "mention_roles" => PageError::People,
					"attachments" | "embeds" => PageError::Media(if key == "attachments" {
						attachments.map_or(MediaIssue::AttachmentContext, |raw| {
							media::Field::Attachments.rejected(raw)
						})
					} else {
						embeds.map_or(MediaIssue::EmbedContext, |raw| {
							media::Field::Embeds.rejected(raw)
						})
					}),
					"poll" | "sticker_items" | "stickers" | "components" | "message_snapshots" => {
						PageError::Features
					}
					_ => PageError::Message,
				};
			}
			A::Error::custom("invalid history message")
		})?;
		if reactions != Some(false) && preview != Some(false) {
			return Err(A::Error::custom("invalid history message"));
		}
		let mut row = dto.into_model();
		if reactions == Some(false) {
			row.reactions = None;
		} // unknown, never an authoritative empty list
		Ok(row) // omitted preview is Absent, never a deletion marker
	}
}

struct RecoverPatch<'a>(&'a mut PageError);
impl<'de> Visitor<'de> for RecoverPatch<'_> {
	type Value = model::MessagePatch;
	fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("a message update object")
	}
	fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<model::MessagePatch, A::Error> {
		let mut fields = Vec::new();
		let mut recovered = false;
		let mut seen_optional = [false; 6];
		let mut count = 0;
		while let Some(key) = map.next_key::<String>()? {
			count += 1;
			if count > 128 || key.len() > 128 {
				return Err(A::Error::custom("message update field limit"));
			}
			let value: &'de RawValue = map.next_value()?;
			let (slot, valid) = match key.as_str() {
				"reactions" => (
					&mut seen_optional[0],
					serde_json::from_str::<model::Patch<ReactionList>>(value.get()).is_ok(),
				),
				"poll" => (
					&mut seen_optional[1],
					serde_json::from_str::<model::Patch<crate::polls::PollDto>>(value.get())
						.is_ok(),
				),
				"sticker_items" => (
					&mut seen_optional[2],
					serde_json::from_str::<model::Patch<crate::stickers::MessageStickers>>(
						value.get(),
					)
					.is_ok(),
				),
				"stickers" => (
					&mut seen_optional[3],
					serde_json::from_str::<model::Patch<crate::stickers::MessageStickers>>(
						value.get(),
					)
					.is_ok(),
				),
				"components" => (
					&mut seen_optional[4],
					serde_json::from_str::<model::Patch<model::ComponentList>>(value.get()).is_ok(),
				),
				"call" => (
					&mut seen_optional[5],
					serde_json::from_str::<model::Patch<crate::CallMessageDto>>(value.get())
						.is_ok(),
				),
				_ => {
					fields.push((key, value));
					continue;
				}
			};
			if *slot {
				return Err(A::Error::custom("duplicate message update field"));
			}
			*slot = true;
			if valid {
				fields.push((key, value));
			} else {
				recovered = true;
			}
		}
		if !recovered {
			return Err(A::Error::custom("invalid message update"));
		}
		let dto: crate::PatchDto = serde_path_to_error::deserialize(MapDeserializer::<
			_,
			serde_json::Error,
		>::new(fields.into_iter()))
		.map_err(|error| {
			if let Some(serde_path_to_error::Segment::Map { key }) = error.path().iter().next() {
				*self.0 = match key.as_str() {
					"mentions" => PageError::People,
					"attachments" => PageError::Media(MediaIssue::AttachmentContext),
					"embeds" => PageError::Media(MediaIssue::EmbedContext),
					"poll" | "sticker_items" | "stickers" | "components" => PageError::Features,
					_ => PageError::Message,
				};
			}
			A::Error::custom("invalid message update")
		})?;
		Ok(dto.into_model())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::MessageDto;
	use serde_json::json;
	fn reply() -> serde_json::Value {
		json!({"id":"11","type":19,"channel_id":"7","author":{"id":"2","username":"fixture"},"content":"body","message_reference":{"channel_id":"7","message_id":"8"}})
	}
	#[test]
	fn optional_metadata_does_not_poison_neighbors_or_invent_deletion() {
		let mut row = reply();
		row["reactions"] = json!([{"count":1,"emoji":{"name":"x"}}]); // missing `me`
		row["referenced_message"] = json!({"id":"8","author":{"id":"3"}}); // incomplete preview author
		row["embeds"] = json!([{"type":"rich","title":"kept"}]);
		let mut next = reply();
		next["id"] = json!("12");
		next["referenced_message"] = serde_json::Value::Null;
		let bytes = serde_json::to_vec(&[row.clone(), next]).unwrap();
		assert!(crate::decode::<Vec<MessageDto>>(&bytes).is_err());
		let rows = page(&bytes).unwrap();
		assert_eq!(rows.len(), 2);
		let r = &rows[0];
		assert_eq!(r.content, "body");
		assert_eq!(r.embeds[0].title.as_deref(), Some("kept"));
		assert_eq!(r.reply_to, Some(model::Id(8)));
		assert!(r.reactions.is_none() && r.reply_preview.is_none() && !r.reply_deleted);
		assert!(rows[1].reply_deleted && rows[1].reactions.as_ref().unwrap().is_empty());
		row["referenced_message"] = serde_json::Value::Null;
		assert!(page(&serde_json::to_vec(&[&row]).unwrap()).unwrap()[0].reply_deleted);
		for (field, value, why) in [
			("id", json!("0"), PageError::Message),
			("channel_id", json!(42), PageError::Message),
			("flags", json!("64"), PageError::Message),
			("author", json!({"username":"unknown"}), PageError::People),
			("member", json!({"roles":["0"]}), PageError::People),
			(
				"attachments",
				json!([{"id":0}]),
				PageError::Media(MediaIssue::AttachmentId),
			),
			("message_snapshots", json!(false), PageError::Features),
		] {
			let mut bad = row.clone();
			bad[field] = value;
			assert_eq!(
				page(&serde_json::to_vec(&[reply(), bad]).unwrap()).err(),
				Some(why)
			);
		}
	}
	#[test]
	fn unreadable_file_is_inert_with_good_siblings_in_history_and_forwards() {
		let good = json!({"id":"20","filename":"kept.png","width":null});
		let mut damaged = json!({"id":"21","filename":"secret.mp4","content_type":"video/mp4","url":"https://example.invalid/file","proxy_url":"https://example.invalid/proxy","placeholder":"AAECAwQ=","placeholder_version":1,"duration_secs":1,"waveform":"AQID"});
		for (field, value, hidden) in [
			("width", json!("unknown"), false),
			("width", json!(-1), false),
			("size", json!(null), false),
			("filename", json!(null), true),
			("description", json!({}), true),
		] {
			let mut bad = damaged.clone();
			bad[field] = value;
			let files = json!([good, bad, {"id":"22","filename":"kept.ogg"}]);
			for forward in [false, true] {
				let mut middle = reply();
				middle["id"] = json!("12");
				if forward {
					middle["type"] = json!(0);
					middle["message_reference"]["type"] = json!(1);
					middle["message_snapshots"] =
						json!([{"message":{"type":0,"content":"body","attachments":files}}]);
				} else {
					middle["attachments"] = files.clone();
				}
				let mut last = reply();
				last["id"] = json!("13");
				let bytes = serde_json::to_vec(&[reply(), middle, last]).unwrap();
				assert!(crate::decode::<Vec<MessageDto>>(&bytes).is_err());
				let rows = page(&bytes).unwrap();
				assert_eq!(
					rows.iter().map(|r| r.id.0).collect::<Vec<_>>(),
					[11, 12, 13]
				);
				let row = &rows[1];
				assert_eq!(row.forwarded, forward);
				assert_eq!(row.content, "body");
				let [left, slot, right] = &row.attachments[..] else {
					panic!("lost a file slot")
				};
				assert!(left.is_image() && right.is_audio());
				assert_eq!((slot.id.0, slot.spoiler), (21, hidden));
				assert_eq!(slot.media, model::EmbedMedia::default());
				assert_eq!(slot.filename, "Attachment");
				assert!(
					slot.content_type.is_none()
						&& slot.description.is_none()
						&& slot.waveform.is_empty()
						&& slot.duration_ms.is_none()
				);
				assert!(!slot.is_video() && !slot.is_image() && !slot.is_audio());
			}
		}
		damaged["width"] = json!(-1);
		for (key, value) in [
			("filename", json!("SPOILER_x.png")),
			("flags", json!(64)),
			("description", json!("||hidden||")),
		] {
			let mut file = damaged.clone();
			file[key] = value;
			let mut row = reply();
			row["attachments"] = json!([file]);
			row["reactions"] = json!(false);
			let rows = page(&serde_json::to_vec(&[row]).unwrap()).unwrap();
			assert!(rows[0].attachments[0].spoiler && rows[0].reactions.is_none());
		}
	}
	#[test]
	fn history_caps_embed_slots_without_losing_messages_or_relaxing_exact_reads() {
		let limit = model::MAX_EMBEDS;
		for count in [limit, limit + 1, limit * 10] {
			let cards: Vec<_> = (0..count).map(|i| json!({"title":i.to_string()})).collect();
			for forward in [false, true] {
				let mut middle =
					json!({"id":"12","channel_id":"7","author":{"id":"2","username":"fixture"}});
				let body = json!({"type":0,"flags":4,"content":"retained","embeds":cards});
				if forward {
					middle["message_reference"] =
						json!({"type":1,"channel_id":"7","message_id":"8"});
					middle["message_snapshots"] = json!([{"message":body}]);
				} else if let serde_json::Value::Object(fields) = body {
					middle.as_object_mut().unwrap().extend(fields);
				}
				let mut last = reply();
				last["id"] = json!("13");
				let bytes = serde_json::to_vec(&[reply(), middle.clone(), last]).unwrap();
				// MessageDto also caps >10 embeds cleanly instead of crashing the gateway or read.
				let decoded = crate::decode::<Vec<MessageDto>>(&bytes)
					.unwrap()
					.into_iter()
					.map(MessageDto::into_model)
					.collect::<Vec<_>>();
				assert_eq!(decoded[1].embeds.len(), limit);
				assert_eq!(decoded[1].embeds[limit - 1].limited, count > limit);
				let rows = page(&bytes).unwrap();
				assert_eq!(
					rows.iter().map(|r| r.id.0).collect::<Vec<_>>(),
					[11, 12, 13]
				);
				let row = &rows[1];
				assert_eq!(row.content, "retained");
				assert_eq!(row.forwarded, forward);
				assert!(row.embeds_suppressed && model::valid_embeds(&row.embeds));
				assert_eq!(row.embeds.len(), limit);
				for (i, card) in row.embeds.iter().enumerate() {
					assert_eq!(card.title.as_ref(), Some(&i.to_string()));
					assert_eq!(card.limited, count > limit && i + 1 == limit);
				}
				middle["channel_id"] = json!(0);
				assert_eq!(
					page(&serde_json::to_vec(&[reply(), middle]).unwrap()).err(),
					Some(PageError::Message)
				);
			}
		}
	}
	#[test]
	fn file_recovery_keeps_identity_visibility_and_list_limits_strict() {
		use MediaIssue::*;
		for (fields, reason) in [
			(r#""id":"0""#, AttachmentId),
			(r#""id":4"#, AttachmentId),
			(r#""name":null"#, AttachmentId),
			(r#""id":"4","flags":"private-value""#, AttachmentFlags),
			(r#""id":"4","id":"5""#, AttachmentDuplicate),
			(r#""id":"4","height":2,"height":3"#, AttachmentDuplicate),
			(
				r#""id":"4","private-field":0,"private-field":1"#,
				AttachmentDuplicate,
			),
		] {
			let wire = format!(
				r#"[{{"id":"1","channel_id":"7","author":{{"id":"2","username":"test"}},"attachments":[{{"width":-1,{fields}}},{{"id":"5"}}]}}]"#
			);
			assert_eq!(page(wire.as_bytes()).err(), Some(PageError::Media(reason)));
		}
		let mut many_fields = json!({"id":"8","width":-1});
		for i in 0..63 {
			many_fields[format!("key{i}")] = json!(0);
		}
		let mut long_field = json!({"id":"8","width":-1});
		long_field["z".repeat(129)] = json!(0);
		for (field, list, reason) in [
			("attachments", json!(null), AttachmentList),
			("attachments", json!({}), AttachmentList),
			("attachments", json!([5]), AttachmentObject),
			("attachments", json!([many_fields]), AttachmentFieldLimit),
			("attachments", json!([long_field]), AttachmentFieldLimit),
			(
				"attachments",
				json!(vec![json!({"id":"4","width":-1}); 12]),
				AttachmentCount,
			),
			("embeds", json!(false), EmbedList),
		] {
			let mut row = reply();
			row[field] = list;
			assert_eq!(
				page(&serde_json::to_vec(&[reply(), row]).unwrap()).err(),
				Some(PageError::Media(reason))
			);
		}
		// A re-read that cannot reproduce the original field failure must say so,
		// not invent a diagnosis or admit the rejected row.
		for (field, raw, reason) in [
			(
				media::Field::Attachments,
				r#"[{"id":"8"}]"#,
				AttachmentContext,
			),
			(media::Field::Embeds, "null", EmbedContext),
			(media::Field::Embeds, "[{}]", EmbedContext),
		] {
			assert_eq!(field.rejected(serde_json::from_str(raw).unwrap()), reason);
		}
	}
	#[test]
	fn recovery_preserves_wire_limits_duplicates_and_page_shape() {
		for bad in [b"{}".as_slice(), b"[] []", b"[{", b"null"] {
			assert_eq!(page(bad).err(), Some(PageError::Page));
		}
		assert_eq!(
			page(&serde_json::to_vec(&vec![reply(); 51]).unwrap()).err(),
			Some(PageError::Limit)
		);
		assert_eq!(
			page(&vec![b' '; crate::MAX_WIRE + 1]).err(),
			Some(PageError::Limit)
		);
		for pair in [
			r#""reactions":[],"reactions":null"#,
			r#""referenced_message":null,"referenced_message":false"#,
			r#""flags":0,"flags":64,"reactions":null"#,
		] {
			let body = format!(
				r#"[{{"id":"1","channel_id":"7","author":{{"id":"2","username":"test"}},{pair}}}]"#
			);
			assert_eq!(page(body.as_bytes()).err(), Some(PageError::Message));
		}
	}
	#[test]
	fn single_message_and_patch_recover_optional_metadata_with_same_bounds() {
		let mut row = reply();
		row["reactions"] = json!([{"count":1,"emoji":{"name":"x"}}]);
		row["referenced_message"] = json!({"id":"8","author":{"id":"3"}});
		let bytes = serde_json::to_vec(&row).unwrap();
		assert!(crate::decode::<MessageDto>(&bytes).is_err());
		let msg = message(&bytes).unwrap();
		assert_eq!(msg.id, model::Id(11));
		assert_eq!(msg.content, "body");
		assert!(msg.reactions.is_none() && msg.reply_preview.is_none() && !msg.reply_deleted);
		row["id"] = json!("0");
		assert_eq!(
			message(&serde_json::to_vec(&row).unwrap()).err(),
			Some(PageError::Message)
		);
		let mut trailing = serde_json::to_vec(&reply()).unwrap();
		trailing.extend_from_slice(b" {}");
		assert_eq!(message(&trailing).err(), Some(PageError::Message));
		assert_eq!(
			message(&vec![b' '; crate::MAX_WIRE + 1]).err(),
			Some(PageError::Limit)
		);

		let bad_patch = serde_json::to_vec(&json!({
			"id":"11",
			"channel_id":"7",
			"content":"updated",
			"reactions":[{"count":1,"emoji":{"name":"x"}}],
			"poll":"unsupported"
		}))
		.unwrap();
		assert!(crate::decode::<crate::PatchDto>(&bad_patch).is_err());
		let recovered = patch(&bad_patch).unwrap();
		assert_eq!(recovered.id, model::Id(11));
		assert_eq!(recovered.channel, model::Id(7));
		assert!(matches!(recovered.content, model::Patch::Value(ref s) if s == "updated"));
		assert!(matches!(recovered.reactions, model::Patch::Absent));
		assert!(matches!(recovered.poll, model::Patch::Absent));
		let core_bad = serde_json::to_vec(&json!({
			"id":"0",
			"channel_id":"7",
			"reactions":"bad"
		}))
		.unwrap();
		assert_eq!(patch(&core_bad).err(), Some(PageError::Message));
		assert_eq!(
			patch(br#"{"id":"11","channel_id":"7","reactions":[],"reactions":null}"#).err(),
			Some(PageError::Message)
		);
	}
}
