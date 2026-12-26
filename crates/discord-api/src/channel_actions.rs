//! Documented channel administration routes and isolated unofficial user settings writes.
use crate::{DiscordApi, Failure};
use client_core::channel_actions::{
	Action, Edit, ForumEdit, Mute, Outcome, PostDetails, REQUIRE_TAG,
};
use model::{Id, permissions};
use reqwest::Method;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_CHANNEL_BYTES: usize = 64 * 1024;
fn write_failure(failure: Failure) -> Failure {
	if matches!(failure, Failure::Capacity | Failure::Protocol) {
		Failure::Ambiguous
	} else {
		failure
	}
}
fn channel_value(bytes: &[u8], guild: Id, channel: Option<Id>) -> Result<Value, Failure> {
	let value: Value = discord_protocol::decode(bytes).map_err(|_| Failure::Protocol)?;
	let dto: discord_protocol::ChannelDto =
		discord_protocol::decode(bytes).map_err(|_| Failure::Protocol)?;
	if dto.id.0 == 0
		|| dto.guild_id != Some(guild)
		|| channel.is_some_and(|id| dto.id != id)
		|| !matches!(dto.kind, 0 | 2 | 4 | 5 | 13 | 15 | 16)
		|| dto.is_obfuscated()
		|| !dto
			.name
			.as_deref()
			.is_some_and(client_core::channel_actions::valid_name)
		|| dto.parent_id.is_some_and(|id| id.0 == 0)
		|| !dto.recipients.is_empty()
	{
		return Err(Failure::Protocol);
	}
	Ok(value)
}
fn channel_result(bytes: &[u8], guild: Id, channel: Option<Id>) -> Result<Outcome, Failure> {
	let value = channel_value(bytes, guild, channel)?;
	let dto: discord_protocol::ChannelDto =
		discord_protocol::decode(bytes).map_err(|_| Failure::Protocol)?;
	let overwrites = overwrites_from_value(&value)?;
	let metadata = overwrites.map(|overwrites| permissions::Channel {
		id: dto.id,
		guild,
		overwrites: Some(overwrites),
	});
	Ok(Outcome::Channel {
		channel: Box::new(dto.into_model()),
		permissions: metadata,
	})
}
fn thread_reference_result(bytes: &[u8], guild: Id, channel: Id) -> Result<Outcome, Failure> {
	let dto: discord_protocol::ChannelDto =
		discord_protocol::decode(bytes).map_err(|_| Failure::Protocol)?;
	if dto.id != channel
		|| dto.guild_id != Some(guild)
		|| dto.is_obfuscated()
		|| !dto
			.name
			.as_deref()
			.is_some_and(client_core::channel_actions::valid_name)
	{
		return Err(Failure::Protocol);
	}
	let channel =
		discord_protocol::threads::into_thread(dto, guild).map_err(|_| Failure::Protocol)?;
	Ok(Outcome::Channel {
		channel: Box::new(channel),
		permissions: None,
	})
}
fn created_thread_result(bytes: &[u8], guild: Id, parent: Id) -> Result<Outcome, Failure> {
	let dto: discord_protocol::ChannelDto =
		discord_protocol::decode(bytes).map_err(|_| Failure::Protocol)?;
	if dto.parent_id != Some(parent)
		|| dto.id == parent
		|| dto.is_obfuscated()
		|| !dto
			.name
			.as_deref()
			.is_some_and(client_core::channel_actions::valid_name)
	{
		return Err(Failure::Protocol);
	}
	let channel =
		discord_protocol::threads::into_thread(dto, guild).map_err(|_| Failure::Protocol)?;
	Ok(Outcome::Channel {
		channel: Box::new(channel),
		permissions: None,
	})
}
// GET channel includes the current user's member object for joined threads.
fn post_result(bytes: &[u8], guild: Id, channel: Id) -> Result<Outcome, Failure> {
	let Outcome::Channel {
		channel: target, ..
	} = thread_reference_result(bytes, guild, channel)?
	else {
		unreachable!()
	};
	if !matches!(target.kind, 10..=12) {
		return Err(Failure::Protocol);
	}
	let value: Value = discord_protocol::decode(bytes).map_err(|_| Failure::Protocol)?;
	let owner = match value.get("owner_id") {
		None | Some(Value::Null) => None,
		Some(value) => {
			Some(serde_json::from_value::<Id>(value.clone()).map_err(|_| Failure::Protocol)?)
		}
	};
	if owner.is_some_and(|id| id.0 == 0) {
		return Err(Failure::Protocol);
	}
	let flags = value
		.get("flags")
		.map_or(Some(0), Value::as_u64)
		.ok_or(Failure::Protocol)?;
	let member = match value.get("member") {
		None | Some(Value::Null) => None,
		Some(member) if member.is_object() => Some(member),
		_ => return Err(Failure::Protocol),
	};
	if let Some(member) = member
		&& let Some(id) = member.get("id")
	{
		let id: Id = serde_json::from_value(id.clone()).map_err(|_| Failure::Protocol)?;
		if id != channel {
			return Err(Failure::Protocol);
		}
	}
	let member_flags = member
		.map_or(Some(0), |m| m["flags"].as_u64())
		.ok_or(Failure::Protocol)?;
	let level = match member_flags & 14 {
		0 => 3,
		2 => 0,
		4 => 1,
		8 => 2,
		_ => return Err(Failure::Protocol),
	};
	let muted = member
		.and_then(|m| m.get("muted"))
		.map_or(Some(false), Value::as_bool)
		.ok_or(Failure::Protocol)?;
	let mute_until = member
		.and_then(|m| m.get("mute_config"))
		.filter(|v| !v.is_null())
		.map(|v| {
			serde_json::from_value::<discord_protocol::notifications::MuteConfig>(v.clone())
				.map_err(|_| Failure::Protocol)
		})
		.transpose()?
		.and_then(|m| m.until());
	Ok(Outcome::Post {
		channel: target,
		details: PostDetails {
			owner,
			archived: value["thread_metadata"]["archived"]
				.as_bool()
				.ok_or(Failure::Protocol)?,
			locked: value["thread_metadata"]["locked"]
				.as_bool()
				.ok_or(Failure::Protocol)?,
			pinned: flags & 2 != 0,
			followed: member.is_some(),
			invitable: value["thread_metadata"]
				.get("invitable")
				.and_then(Value::as_bool)
				.unwrap_or(false),
			muted,
			level,
			mute_until,
		},
	})
}
fn overwrites_from_value(value: &Value) -> Result<Option<Vec<permissions::Overwrite>>, Failure> {
	value
		.get("permission_overwrites")
		.map(|rows| {
			let rows = rows
				.as_array()
				.filter(|r| r.len() <= permissions::MAX_OVERWRITES)
				.ok_or(Failure::Protocol)?;
			let mut result = Vec::with_capacity(rows.len());
			for row in rows {
				let id: Id =
					serde_json::from_value(row["id"].clone()).map_err(|_| Failure::Protocol)?;
				let kind = row["type"]
					.as_u64()
					.filter(|n| *n <= 1)
					.ok_or(Failure::Protocol)? as u8;
				let bits = |field: &str| {
					row[field]
						.as_str()
						.filter(|s| {
							!s.is_empty() && s.len() <= 39 && s.bytes().all(|b| b.is_ascii_digit())
						})
						.and_then(|s| s.parse::<u128>().ok())
						.ok_or(Failure::Protocol)
				};
				if id.0 == 0 || result.iter().any(|o: &permissions::Overwrite| o.id == id) {
					return Err(Failure::Protocol);
				}
				result.push(permissions::Overwrite {
					id,
					kind,
					allow: bits("allow")?,
					deny: bits("deny")?,
				});
			}
			Ok(result)
		})
		.transpose()
}
fn optional_id(value: &Value) -> Result<Option<Id>, Failure> {
	match value {
		Value::Null => Ok(None),
		Value::String(id) => id
			.parse()
			.map(|id| Some(Id(id)))
			.map_err(|_| Failure::Protocol),
		_ => Err(Failure::Protocol),
	}
}
fn optional_name(value: &Value) -> Result<Option<String>, Failure> {
	match value {
		Value::Null => Ok(None),
		Value::String(name) if name.is_empty() => Ok(None),
		Value::String(name) if name.len() <= 128 => Ok(Some(name.clone())),
		_ => Err(Failure::Protocol),
	}
}
/// Forum settings from a channel object; unknown or missing defaults read as Discord's.
fn forum_from_value(value: &Value) -> Result<ForumEdit, Failure> {
	let flags = value
		.get("flags")
		.map_or(Some(0), Value::as_u64)
		.ok_or(Failure::Protocol)?;
	let mut tags = Vec::new();
	for tag in value
		.get("available_tags")
		.and_then(Value::as_array)
		.map_or(&[][..], Vec::as_slice)
	{
		let id = optional_id(&tag["id"])?.ok_or(Failure::Protocol)?;
		tags.push(model::forum::Tag {
			id,
			name: tag["name"].as_str().ok_or(Failure::Protocol)?.to_owned(),
			moderated: tag["moderated"].as_bool().unwrap_or(false),
			emoji_id: optional_id(&tag["emoji_id"])?,
			emoji_name: optional_name(&tag["emoji_name"])?,
		});
	}
	let reaction = match value.get("default_reaction_emoji") {
		None | Some(Value::Null) => None,
		Some(emoji) => Some(model::ReactionEmoji {
			id: optional_id(&emoji["emoji_id"])?,
			name: optional_name(&emoji["emoji_name"])?,
		})
		.filter(model::ReactionEmoji::valid),
	};
	Ok(ForumEdit {
		tags,
		require_tag: flags & REQUIRE_TAG != 0,
		reaction,
		message_slowmode: value
			.get("default_thread_rate_limit_per_user")
			.map_or(Some(0), |n| if n.is_null() { Some(0) } else { n.as_u64() })
			.filter(|n| *n <= 21600)
			.ok_or(Failure::Protocol)? as u32,
		layout: if value["default_forum_layout"].as_u64() == Some(2) {
			model::forum::Layout::Gallery
		} else {
			model::forum::Layout::List
		},
		sort: if value["default_sort_order"].as_u64() == Some(1) {
			model::forum::Sort::Created
		} else {
			model::forum::Sort::Activity
		},
		match_all: value["default_tag_setting"].as_str() == Some("match_all"),
		hide_after: value["default_auto_archive_duration"]
			.as_u64()
			.map(|n| n as u32)
			.filter(|n| client_core::channel_actions::HIDE_AFTER.contains(n))
			.unwrap_or(4320),
		flags: flags & !REQUIRE_TAG,
	})
}
fn emoji_value(id: Option<Id>, name: Option<&str>) -> Value {
	json!({"emoji_id": id.map(|id| id.to_string()), "emoji_name": name})
}
/// The changed forum fields of one edit, as a documented channel PATCH body.
fn forum_body(body: &mut Value, before: &ForumEdit, after: &ForumEdit) {
	if before.tags != after.tags {
		body["available_tags"] = Value::Array(
			after
				.tags
				.iter()
				.map(|tag| {
					let mut row = json!({
						"name": tag.name.trim(),
						"moderated": tag.moderated,
						"emoji_id": tag.emoji_id.map(|id| id.to_string()),
						"emoji_name": tag.emoji_name,
					});
					// A tag without an identifier is created; an omitted one is deleted.
					if tag.id.0 != 0 {
						row["id"] = tag.id.to_string().into();
					}
					row
				})
				.collect(),
		);
	}
	if before.require_tag != after.require_tag || before.flags != after.flags {
		body["flags"] = (after.flags | if after.require_tag { REQUIRE_TAG } else { 0 }).into();
	}
	if before.reaction != after.reaction {
		body["default_reaction_emoji"] = after.reaction.as_ref().map_or(Value::Null, |emoji| {
			emoji_value(emoji.id, emoji.name.as_deref())
		});
	}
	if before.message_slowmode != after.message_slowmode {
		body["default_thread_rate_limit_per_user"] = after.message_slowmode.into();
	}
	if before.layout != after.layout {
		body["default_forum_layout"] = match after.layout {
			model::forum::Layout::List => 1,
			model::forum::Layout::Gallery => 2,
		}
		.into();
	}
	if before.sort != after.sort {
		body["default_sort_order"] = match after.sort {
			model::forum::Sort::Activity => 0,
			model::forum::Sort::Created => 1,
		}
		.into();
	}
	if before.match_all != after.match_all {
		// Unofficial field used by Discord's own client.
		body["default_tag_setting"] = if after.match_all {
			"match_all"
		} else {
			"match_some"
		}
		.into();
	}
	if before.hide_after != after.hide_after {
		body["default_auto_archive_duration"] = after.hide_after.into();
	}
}
fn voice_from_value(value: &Value) -> Result<client_core::channel_actions::VoiceEdit, Failure> {
	use client_core::channel_actions::VoiceEdit;
	let bitrate = value["bitrate"]
		.as_u64()
		.and_then(|v| u32::try_from(v).ok())
		.ok_or(Failure::Protocol)?;
	let user_limit = value
		.get("user_limit")
		.map_or(Some(0), Value::as_u64)
		.and_then(|v| u32::try_from(v).ok())
		.ok_or(Failure::Protocol)?;
	let region = match value.get("rtc_region") {
		None | Some(Value::Null) => None,
		Some(Value::String(s)) => Some(s.clone()),
		_ => return Err(Failure::Protocol),
	};
	let video_quality = value
		.get("video_quality_mode")
		.map_or(Some(1), Value::as_u64)
		.and_then(|v| u8::try_from(v).ok())
		.ok_or(Failure::Protocol)?;
	let voice = VoiceEdit {
		bitrate,
		user_limit,
		region,
		video_quality,
		regions: vec![],
	};
	if !voice.valid() {
		return Err(Failure::Protocol);
	}
	Ok(voice)
}
fn edit_from_value(value: &Value) -> Result<Edit, Failure> {
	let channel_kind = value["type"].as_u64();
	let edit = Edit {
		voice: if matches!(channel_kind, Some(2 | 13)) {
			Some(Box::new(voice_from_value(value)?))
		} else {
			None
		},
		forum: if matches!(channel_kind, Some(15 | 16)) {
			Some(Box::new(forum_from_value(value)?))
		} else {
			None
		},
		auto_archive_duration: if matches!(channel_kind, Some(0 | 5)) {
			Some(
				value
					.get("default_auto_archive_duration")
					.and_then(Value::as_u64)
					.map(|n| n as u32)
					.filter(|n| client_core::channel_actions::HIDE_AFTER.contains(n))
					.unwrap_or(4320),
			)
		} else {
			None
		},
		kind: match channel_kind {
			Some(0) => Some(0),
			Some(5) => Some(5),
			_ => None,
		},
		overwrites: overwrites_from_value(value)?.ok_or(Failure::Protocol)?,
		name: value["name"].as_str().ok_or(Failure::Protocol)?.to_owned(),
		topic: match value.get("topic") {
			None | Some(Value::Null) => String::new(),
			Some(Value::String(s)) => s.clone(),
			_ => return Err(Failure::Protocol),
		},
		slowmode: value
			.get("rate_limit_per_user")
			.map_or(Some(0), Value::as_u64)
			.filter(|n| *n <= 21600)
			.ok_or(Failure::Protocol)? as u32,
		nsfw: value
			.get("nsfw")
			.map_or(Some(false), Value::as_bool)
			.ok_or(Failure::Protocol)?,
	};
	if !edit.valid() {
		return Err(Failure::Protocol);
	}
	Ok(edit)
}
fn duplicate_body(value: &Value, name: &str) -> Result<Value, Failure> {
	// Copy all documented create-channel settings, including every member/role overwrite.
	// Never infer a private channel's permissions from a truncated navigation model.
	if !value["permission_overwrites"].is_array() {
		return Err(Failure::Protocol);
	}
	let mut body = json!({"name":name});
	for field in [
		"type",
		"topic",
		"bitrate",
		"user_limit",
		"rate_limit_per_user",
		"position",
		"permission_overwrites",
		"parent_id",
		"nsfw",
		"rtc_region",
		"video_quality_mode",
		"default_auto_archive_duration",
		"default_reaction_emoji",
		"available_tags",
		"default_sort_order",
		"default_forum_layout",
		"default_thread_rate_limit_per_user",
		"flags",
	] {
		if let Some(value) = value.get(field) {
			body[field] = value.clone();
		}
	}
	// Existing forum tag identifiers belong to the source channel; new tags get new IDs.
	if let Some(tags) = body.get_mut("available_tags").and_then(Value::as_array_mut) {
		for tag in tags {
			if let Some(tag) = tag.as_object_mut() {
				tag.remove("id");
			}
		}
	}
	Ok(body)
}
impl DiscordApi {
	pub(super) async fn channel_action(
		&self,
		guild: Id,
		channel: Id,
		action: &Action,
	) -> Result<Outcome, Failure> {
		let guild_level_create = channel == Id(0)
			&& matches!(
				action,
				Action::CreateCategory { .. }
					| Action::Create {
						parent: model::Patch::Null,
						..
					}
			);
		if guild.0 == 0 || (channel.0 == 0 && !guild_level_create) || !action.valid() {
			return Err(Failure::Protocol);
		}
		if let Action::FollowAnnouncement(destination) = action {
			let bytes = self
				.request_limited(
					Method::POST,
					&format!("/channels/{channel}/followers"),
					Some(json!({"webhook_channel_id":destination.to_string()})),
					1024,
				)
				.await
				.map_err(write_failure)?;
			#[derive(serde::Deserialize)]
			struct Followed {
				channel_id: Id,
				webhook_id: Id,
			}
			let followed: Followed =
				discord_protocol::decode(&bytes).map_err(|_| Failure::Ambiguous)?;
			return if followed.channel_id == channel && followed.webhook_id.0 != 0 {
				Ok(Outcome::AnnouncementFollowed {
					destination: *destination,
					webhook: followed.webhook_id,
				})
			} else {
				Err(Failure::Ambiguous)
			};
		}
		if let Action::Publish(message) = action {
			let bytes = self
				.request_limited(
					Method::POST,
					&format!("/channels/{channel}/messages/{message}/crosspost"),
					None,
					64 * 1024,
				)
				.await
				.map_err(write_failure)?;
			#[derive(serde::Deserialize)]
			struct Published {
				id: Id,
				channel_id: Id,
				flags: u64,
			}
			let result: Published =
				discord_protocol::decode(&bytes).map_err(|_| Failure::Ambiguous)?;
			return if result.id == *message && result.channel_id == channel && result.flags & 1 != 0
			{
				Ok(Outcome::Published(*message))
			} else {
				Err(Failure::Ambiguous)
			};
		}
		if matches!(action, Action::Description) {
			let bytes = self
				.request_limited(
					Method::GET,
					&format!("/channels/{channel}"),
					None,
					256 * 1024,
				)
				.await?;
			#[derive(serde::Deserialize)]
			struct Description {
				id: Id,
				guild_id: Id,
				topic: Option<String>,
			}
			let row: Description =
				discord_protocol::decode(&bytes).map_err(|_| Failure::Protocol)?;
			if row.id != channel || row.guild_id != guild {
				return Err(Failure::Protocol);
			}
			let excerpt: String = row.topic.unwrap_or_default().chars().take(512).collect();
			return Ok(Outcome::Description(excerpt.into_boxed_str()));
		}
		if matches!(
			action,
			Action::Mute(_) | Action::Notifications(_) | Action::HideMuted(_) | Action::Personal(_)
		) {
			return self
				.channel_notification_action(guild, channel, action)
				.await;
		}
		if let Action::Move {
			parent,
			position,
			lock_permissions,
			shifts,
		} = action
		{
			let mut entries = Vec::with_capacity(1 + shifts.len());
			let mut main_entry = json!({
				"id": channel.to_string(),
				"position": position,
			});
			if let Some(parent) = parent {
				main_entry["parent_id"] = parent.to_string().into();
				main_entry["lock_permissions"] = (*lock_permissions).into();
			} else {
				main_entry["parent_id"] = Value::Null;
			}
			entries.push(main_entry);
			for (shift_id, shift_pos) in shifts {
				entries.push(json!({
					"id": shift_id.to_string(),
					"position": shift_pos,
				}));
			}
			let bytes = self
				.request_limited(
					Method::PATCH,
					&format!("/guilds/{guild}/channels"),
					Some(Value::Array(entries)),
					64,
				)
				.await
				.map_err(write_failure)?;
			return if bytes.is_empty() {
				Ok(Outcome::Moved)
			} else {
				Err(Failure::Ambiguous)
			};
		}
		let path = format!("/channels/{channel}");
		let (source, bytes) = if guild_level_create {
			(Value::Null, Vec::new())
		} else {
			let bytes = self
				.request_limited(Method::GET, &path, None, MAX_CHANNEL_BYTES)
				.await?;
			if *action == Action::Reference {
				return thread_reference_result(&bytes, guild, channel);
			}
			if matches!(
				action,
				Action::PostLoad
					| Action::PostFollow(_)
					| Action::PostArchive(_)
					| Action::PostLock(_)
					| Action::PostRename(_)
					| Action::PostTags(_)
					| Action::PostAddMember(_)
					| Action::PostRemoveMember(_)
					| Action::PostPin(_)
					| Action::PostMute(_)
					| Action::PostNotifications(_)
			) || (matches!(action, Action::Delete)
				&& serde_json::from_slice::<Value>(&bytes)
					.ok()
					.is_some_and(|v| matches!(v["type"].as_u64(), Some(10..=12))))
			{
				return self.post_action(guild, channel, action, &bytes).await;
			}
			let source = channel_value(&bytes, guild, Some(channel))?;
			// Validate full overwrite metadata before copying it to a creation request.
			channel_result(&bytes, guild, Some(channel))?;
			(source, bytes)
		};
		if let Action::CreateThread {
			name,
			message,
			auto_archive_duration,
			starter_message,
		} = action
		{
			if !matches!(source["type"].as_u64(), Some(0 | 5)) {
				return Err(Failure::Protocol);
			}
			// Documented thread creation: from one message, or standalone in the channel.
			let path = match message {
				Some(message) => format!("/channels/{channel}/messages/{message}/threads"),
				None => format!("/channels/{channel}/threads"),
			};
			let mut body = json!({"name": name, "auto_archive_duration": auto_archive_duration});
			if message.is_none() {
				body["type"] = json!(if source["type"].as_u64() == Some(5) {
					10
				} else {
					11
				});
			}
			let bytes = self
				.request_limited(Method::POST, &path, Some(body), MAX_CHANNEL_BYTES)
				.await
				.map_err(write_failure)?;
			let outcome = created_thread_result(&bytes, guild, channel).map_err(write_failure)?;
			if let (
				None,
				Some(starter),
				Outcome::Channel {
					channel: created, ..
				},
			) = (message, starter_message.as_deref(), &outcome)
			{
				let _ = self
					.request_limited(
						Method::POST,
						&format!("/channels/{}/messages", created.id),
						Some(json!({"content": starter})),
						MAX_CHANNEL_BYTES,
					)
					.await;
			}
			return Ok(outcome);
		}
		if let Action::CreatePrivateThread {
			name,
			invitable,
			auto_archive_duration,
			starter_message,
		} = action
		{
			if source["type"].as_u64() != Some(0) {
				return Err(Failure::Protocol);
			}
			let bytes = self
				.request_limited(
					Method::POST,
					&format!("/channels/{channel}/threads"),
					Some(
						json!({"name":name,"type":12,"invitable":invitable,"auto_archive_duration":auto_archive_duration}),
					),
					MAX_CHANNEL_BYTES,
				)
				.await
				.map_err(write_failure)?;
			let outcome = created_thread_result(&bytes, guild, channel).map_err(write_failure)?;
			let Outcome::Channel {
				channel: created, ..
			} = &outcome
			else {
				return Err(Failure::Ambiguous);
			};
			if created.kind != 12 {
				return Err(Failure::Ambiguous);
			}
			if let Some(starter) = starter_message.as_deref() {
				let _ = self
					.request_limited(
						Method::POST,
						&format!("/channels/{}/messages", created.id),
						Some(json!({"content": starter})),
						MAX_CHANNEL_BYTES,
					)
					.await;
			}
			return Ok(outcome);
		}
		let (method, path, body) = match action {
			Action::Reference => unreachable!("handled before channel settings validation"),
			Action::Load => {
				let mut edit = edit_from_value(&source)?;
				if let Some(voice) = &mut edit.voice {
					match self
						.request_limited(Method::GET, "/voice/regions", None, 64 * 1024)
						.await
					{
						Ok(bytes) => {
							let rows: Value =
								serde_json::from_slice(&bytes).map_err(|_| Failure::Protocol)?;
							let rows = rows
								.as_array()
								.filter(|r| r.len() <= 100)
								.ok_or(Failure::Protocol)?;
							for row in rows {
								let id = row["id"]
									.as_str()
									.filter(|s| s.len() <= 64)
									.ok_or(Failure::Protocol)?
									.to_owned();
								let name = row["name"]
									.as_str()
									.filter(|s| s.len() <= 256)
									.ok_or(Failure::Protocol)?
									.to_owned();
								voice
									.regions
									.push(client_core::channel_actions::VoiceRegion {
										id,
										name,
										deprecated: row["deprecated"].as_bool().unwrap_or(false),
									});
							}
							if !voice.valid() {
								return Err(Failure::Protocol);
							}
						}
						Err(failure) if failure.ends_session() => return Err(failure),
						Err(_) => {}
					}
				}
				return Ok(Outcome::Details(edit));
			}
			Action::SyncCategoryPermissions => {
				let parent_id: Id = serde_json::from_value(source["parent_id"].clone())
					.map_err(|_| Failure::Protocol)?;
				let parent_bytes = self
					.request_limited(
						Method::GET,
						&format!("/channels/{parent_id}"),
						None,
						MAX_CHANNEL_BYTES,
					)
					.await?;
				channel_result(&parent_bytes, guild, Some(parent_id))?;
				let category = channel_value(&parent_bytes, guild, Some(parent_id))?;
				if category["type"] != 4 || !category["permission_overwrites"].is_array() {
					return Err(Failure::Protocol);
				}
				(
					Method::PATCH,
					path,
					Some(json!({ "permission_overwrites": category["permission_overwrites"] })),
				)
			}
			Action::Edit { before, after } => {
				let current = edit_from_value(&source)?;
				let mut body = json!({});
				let kind = source["type"].as_u64();
				let forum = matches!(kind, Some(15 | 16));
				// Forum post guidelines allow 4096 characters; a text channel topic 1024.
				if before.topic != after.topic
					&& after.topic.chars().count() > if forum { 4096 } else { 1024 }
				{
					return Err(Failure::Protocol);
				}
				if before.topic != after.topic && !matches!(kind, Some(0 | 5 | 15 | 16)) {
					return Err(Failure::Protocol);
				}
				if (before.slowmode != after.slowmode || before.nsfw != after.nsfw)
					&& !matches!(kind, Some(0 | 2 | 5 | 13 | 15 | 16))
				{
					return Err(Failure::Protocol);
				}
				if before.auto_archive_duration != after.auto_archive_duration
					&& (!matches!(kind, Some(0 | 5)) || after.auto_archive_duration.is_none())
				{
					return Err(Failure::Protocol);
				}
				if before.kind != after.kind
					&& (!matches!(kind, Some(0 | 5)) || !matches!(after.kind, Some(0 | 5)))
				{
					return Err(Failure::Protocol);
				}
				// An edit without forum settings (an extension's, say) leaves them untouched.
				let voice_changed = before
					.voice
					.as_ref()
					.zip(after.voice.as_ref())
					.is_some_and(|(b, a)| !b.settings_eq(a));
				if voice_changed && !matches!(source["type"].as_u64(), Some(2 | 13)) {
					return Err(Failure::Protocol);
				}
				if voice_changed && let Some(voice) = &after.voice {
					let stage = source["type"] == 13;
					if (stage && voice.bitrate > 64000) || (!stage && voice.user_limit > 99) {
						return Err(Failure::Protocol);
					}
				}
				let forum_changed =
					before.forum.is_some() && after.forum.is_some() && before.forum != after.forum;
				if forum_changed && !forum {
					return Err(Failure::Protocol);
				}
				if (before.overwrites != after.overwrites
					&& current.overwrites != before.overwrites)
					|| (before.name != after.name && current.name != before.name)
					|| (before.topic != after.topic && current.topic != before.topic)
					|| (before.slowmode != after.slowmode && current.slowmode != before.slowmode)
					|| (before.nsfw != after.nsfw && current.nsfw != before.nsfw)
					|| (before.auto_archive_duration != after.auto_archive_duration
						&& current.auto_archive_duration != before.auto_archive_duration)
					|| (before.kind != after.kind && current.kind != before.kind)
					|| (forum_changed && current.forum != before.forum)
					|| (voice_changed
						&& current
							.voice
							.as_ref()
							.zip(before.voice.as_ref().zip(after.voice.as_ref()))
							.is_none_or(|(current, (before, after))| {
								client_core::channel_actions::VoiceEdit::conflicts(
									before, after, current,
								)
							})) {
					return Err(Failure::ProtocolAt(
						"Channel settings changed; reopen the editor before saving",
					));
				}
				if before.overwrites != after.overwrites {
					body["permission_overwrites"] = Value::Array(after.overwrites.iter().map(|row| {
						json!({"id":row.id.to_string(),"type":row.kind,"allow":row.allow.to_string(),"deny":row.deny.to_string()})
					}).collect());
				}
				if voice_changed && let (Some(before), Some(after)) = (&before.voice, &after.voice)
				{
					if before.bitrate != after.bitrate {
						body["bitrate"] = after.bitrate.into();
					}
					if before.user_limit != after.user_limit {
						body["user_limit"] = after.user_limit.into();
					}
					if before.region != after.region {
						body["rtc_region"] = json!(after.region);
					}
					if before.video_quality != after.video_quality {
						body["video_quality_mode"] = after.video_quality.into();
					}
				}
				if before.name != after.name {
					body["name"] = after.name.clone().into();
				}
				if before.topic != after.topic {
					body["topic"] = after.topic.clone().into();
				}
				if before.slowmode != after.slowmode {
					body["rate_limit_per_user"] = after.slowmode.into();
				}
				if before.nsfw != after.nsfw {
					body["nsfw"] = after.nsfw.into();
				}
				if before.auto_archive_duration != after.auto_archive_duration
					&& let Some(minutes) = after.auto_archive_duration
				{
					body["default_auto_archive_duration"] = minutes.into();
				}
				if before.kind != after.kind
					&& let Some(new_kind) = after.kind
				{
					body["type"] = new_kind.into();
				}
				if let (Some(before), Some(after)) = (&before.forum, &after.forum)
					&& forum_changed
				{
					forum_body(&mut body, before, after);
				}
				if body.as_object().is_some_and(|o| o.is_empty()) {
					return channel_result(&bytes, guild, Some(channel));
				}
				(Method::PATCH, path, Some(body))
			}
			Action::Delete => (Method::DELETE, path, None),
			Action::Duplicate { name } => (
				Method::POST,
				format!("/guilds/{guild}/channels"),
				Some(duplicate_body(&source, name)?),
			),
			Action::Create {
				name,
				kind,
				parent,
				overwrites,
			} => {
				let parent = match parent {
					model::Patch::Value(id) => json!(id.to_string()),
					model::Patch::Null => Value::Null,
					model::Patch::Absent => {
						if source["type"] == 4 {
							json!(channel.to_string())
						} else {
							source["parent_id"].clone()
						}
					}
				};
				let mut body = json!({"name":name,"type":kind.wire_kind(),"parent_id":parent});
				if !overwrites.is_empty() {
					body["permission_overwrites"] = Value::Array(overwrites.iter().map(|row| {
						json!({"id":row.id.to_string(),"type":row.kind,"allow":row.allow.to_string(),"deny":row.deny.to_string()})
					}).collect());
				} else if !parent.is_null() {
					let parent_id: Id =
						serde_json::from_value(parent).map_err(|_| Failure::Protocol)?;
					let category = if parent_id == channel {
						source.clone()
					} else {
						let bytes = self
							.request_limited(
								Method::GET,
								&format!("/channels/{parent_id}"),
								None,
								MAX_CHANNEL_BYTES,
							)
							.await?;
						channel_result(&bytes, guild, Some(parent_id))?;
						channel_value(&bytes, guild, Some(parent_id))?
					};
					if category["type"] != 4 || !category["permission_overwrites"].is_array() {
						return Err(Failure::Protocol);
					}
					body["permission_overwrites"] = category["permission_overwrites"].clone();
				}
				(
					Method::POST,
					format!("/guilds/{guild}/channels"),
					Some(body),
				)
			}
			Action::CreateCategory { name } => (
				Method::POST,
				format!("/guilds/{guild}/channels"),
				Some(json!({"name":name,"type":4})),
			),
			_ => return Err(Failure::Protocol),
		};
		let bytes = self
			.request_limited(method, &path, body, MAX_CHANNEL_BYTES)
			.await
			.map_err(write_failure)?;
		if matches!(action, Action::Delete) {
			channel_value(&bytes, guild, Some(channel)).map_err(write_failure)?;
			return Ok(Outcome::Deleted);
		}
		if let Action::Edit { before, after } = action
			&& let (Some(before), Some(after)) = (&before.voice, &after.voice)
			&& !before.settings_eq(after)
		{
			let response: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Ambiguous)?;
			let actual = voice_from_value(&response).map_err(|_| Failure::Ambiguous)?;
			if !client_core::channel_actions::VoiceEdit::confirms(before, after, &actual) {
				return Err(Failure::Ambiguous);
			}
		}
		let expected = matches!(
			action,
			Action::Edit { .. } | Action::SyncCategoryPermissions
		)
		.then_some(channel);
		let outcome = channel_result(&bytes, guild, expected).map_err(write_failure)?;
		if let Action::Edit { before, after } = action
			&& before.overwrites != after.overwrites
		{
			let confirmed = match &outcome {
				Outcome::Channel { permissions, .. } => permissions
					.as_ref()
					.and_then(|p| p.overwrites.as_ref())
					.is_some_and(|rows| {
						rows.len() == after.overwrites.len()
							&& after.overwrites.iter().all(|row| rows.contains(row))
					}),
				_ => false,
			};
			if !confirmed {
				return Err(Failure::Ambiguous);
			}
		}
		if let Outcome::Channel {
			channel: created, ..
		} = &outcome
		{
			if expected.is_none() && created.id == channel {
				return Err(Failure::Ambiguous);
			}
			if let Action::Create { kind, .. } = action
				&& created.kind != kind.wire_kind()
			{
				return Err(Failure::Ambiguous);
			}
			if matches!(action, Action::CreateCategory { .. }) && created.kind != 4 {
				return Err(Failure::Ambiguous);
			}
			if matches!(action, Action::Duplicate { .. })
				&& Some(u64::from(created.kind)) != source["type"].as_u64()
			{
				return Err(Failure::Ambiguous);
			}
		}
		Ok(outcome)
	}
	async fn post_action(
		&self,
		guild: Id,
		channel: Id,
		action: &Action,
		bytes: &[u8],
	) -> Result<Outcome, Failure> {
		let initial = post_result(bytes, guild, channel)?;
		let Outcome::Post {
			channel: target,
			details,
		} = &initial
		else {
			unreachable!()
		};
		let parent = target.parent_id.ok_or(Failure::Protocol)?;
		let parent_bytes = self
			.request_limited(
				Method::GET,
				&format!("/channels/{parent}"),
				None,
				MAX_CHANNEL_BYTES,
			)
			.await?;
		let parent_value = channel_value(&parent_bytes, guild, Some(parent))?;
		if !matches!(parent_value["type"].as_u64(), Some(0 | 5 | 15 | 16)) {
			return Err(Failure::Protocol);
		}
		if matches!(action, Action::PostLoad) {
			return Ok(initial);
		}
		let source: Value = discord_protocol::decode(bytes).map_err(|_| Failure::Protocol)?;
		let path = format!("/channels/{channel}");
		let (method, write_path, body) = match action {
			Action::PostFollow(follow) => {
				if details.archived {
					return Err(Failure::ProtocolAt(
						"Reopen the post before changing follow settings",
					));
				}
				(
					if *follow { Method::PUT } else { Method::DELETE },
					format!("{path}/thread-members/@me"),
					None,
				)
			}
			Action::PostArchive(archived) => (
				Method::PATCH,
				path.clone(),
				Some(json!({"archived":archived})),
			),
			Action::PostLock(locked) => {
				(Method::PATCH, path.clone(), Some(json!({"locked":locked})))
			}
			Action::PostRename(name) => (Method::PATCH, path.clone(), Some(json!({"name":name}))),
			Action::PostTags(tags) => {
				if details.archived || !matches!(parent_value["type"].as_u64(), Some(15 | 16)) {
					return Err(Failure::Protocol);
				}
				let forum = forum_from_value(&parent_value)?;
				if (forum.require_tag && tags.is_empty())
					|| tags
						.iter()
						.any(|tag| !forum.tags.iter().any(|known| known.id == *tag))
				{
					return Err(Failure::Protocol);
				}
				(
					Method::PATCH,
					path.clone(),
					Some(
						json!({"applied_tags":tags.iter().map(ToString::to_string).collect::<Vec<_>>()}),
					),
				)
			}
			Action::PostAddMember(user) | Action::PostRemoveMember(user) => {
				if details.archived {
					return Err(Failure::Protocol);
				}
				(
					if matches!(action, Action::PostAddMember(_)) {
						Method::PUT
					} else {
						Method::DELETE
					},
					format!("{path}/thread-members/{user}"),
					None,
				)
			}
			Action::PostPin(pinned) => {
				let flags = source
					.get("flags")
					.map_or(Some(0), Value::as_u64)
					.ok_or(Failure::Protocol)?;
				(
					Method::PATCH,
					path.clone(),
					Some(json!({"flags":if *pinned { flags | 2 } else { flags & !2 }})),
				)
			}
			Action::Delete => (Method::DELETE, path.clone(), None),
			Action::PostMute(_) | Action::PostNotifications(_) => {
				if !details.followed {
					return Err(Failure::ProtocolAt(
						"Follow the post before changing its notifications",
					));
				}
				// Unofficial normal-user route: https://docs.discord.food/resources/channel#modify-thread-settings
				let body = match action {
					Action::PostNotifications(level) => {
						let flags = source["member"]["flags"]
							.as_u64()
							.ok_or(Failure::Protocol)?;
						json!({"flags": (flags & !14) | match level {0 => 2, 1 => 4, 2 => 8, _ => 0}})
					}
					Action::PostMute(mute) => {
						let seconds = if let Mute::For(seconds) = mute {
							Some(*seconds)
						} else {
							None
						};
						let end = seconds
							.map(|seconds| {
								let until = SystemTime::now()
									.duration_since(UNIX_EPOCH)
									.unwrap_or_default()
									.as_secs() + u64::from(seconds);
								discord_protocol::pins::format_cursor(
									i128::from(until) * 1_000_000_000,
								)
							})
							.transpose()
							.map_err(|_| Failure::Protocol)?;
						json!({"muted": *mute != Mute::Unmute, "mute_config":{"end_time":end,"selected_time_window":seconds.map_or(-1,i64::from)}})
					}
					_ => unreachable!(),
				};
				(
					Method::PATCH,
					format!("{path}/thread-members/@me/settings"),
					Some(body),
				)
			}
			_ => return Err(Failure::Protocol),
		};
		let requested_until = body
			.as_ref()
			.and_then(|body| body.get("mute_config"))
			.map(|config| {
				serde_json::from_value::<discord_protocol::notifications::MuteConfig>(
					config.clone(),
				)
				.map_err(|_| Failure::Protocol)
			})
			.transpose()?
			.and_then(|config| config.until());
		let response = self
			.request_limited(method, &write_path, body, MAX_CHANNEL_BYTES)
			.await
			.map_err(write_failure)?;
		if matches!(
			action,
			Action::PostAddMember(_) | Action::PostRemoveMember(_) | Action::PostFollow(_)
		) && !response.is_empty()
		{
			return Err(Failure::Ambiguous);
		}
		if matches!(action, Action::Delete) {
			thread_reference_result(&response, guild, channel).map_err(write_failure)?;
			return Ok(Outcome::Deleted);
		}
		let refreshed = self
			.request_limited(Method::GET, &path, None, MAX_CHANNEL_BYTES)
			.await
			.map_err(write_failure)?;
		let outcome = post_result(&refreshed, guild, channel).map_err(write_failure)?;
		if let (Action::PostMute(mute), Outcome::Post { details, .. }) = (action, &outcome)
			&& *mute != Mute::Unmute
			&& details.mute_until != requested_until
		{
			return Err(Failure::Ambiguous);
		}
		Ok(outcome)
	}
	async fn channel_notification_action(
		&self,
		guild: Id,
		channel: Id,
		action: &Action,
	) -> Result<Outcome, Failure> {
		if let Action::Personal(change) = action {
			if !change.valid() {
				return Err(Failure::Protocol);
			}
			let mut body = serde_json::Map::new();
			if let Some((_, after)) = change.guild_flags {
				body.insert("flags".into(), json!(after));
			}
			let mut overrides = serde_json::Map::new();
			for row in &change.channels {
				let mut value = serde_json::Map::new();
				if let Some((_, after)) = row.flags {
					value.insert("flags".into(), json!(after));
				}
				if let Some((_, after)) = row.collapsed {
					value.insert("collapsed".into(), json!(after));
				}
				overrides.insert(row.channel.to_string(), Value::Object(value));
			}
			if !overrides.is_empty() {
				body.insert("channel_overrides".into(), Value::Object(overrides));
			}
			let bytes = self
				.request_limited(
					Method::PATCH,
					&format!("/users/@me/guilds/{guild}/settings"),
					Some(Value::Object(body)),
					512 * 1024,
				)
				.await
				.map_err(write_failure)?;
			let setting: discord_protocol::notifications::Setting =
				discord_protocol::decode(&bytes).map_err(|_| Failure::Ambiguous)?;
			if setting.guild_id != Some(guild)
				|| change
					.guild_flags
					.is_some_and(|(_, after)| setting.flags != Some(after))
			{
				return Err(Failure::Ambiguous);
			}
			let rows = setting
				.channel_overrides
				.map_or_else(Vec::new, |rows| rows.0);
			for wanted in &change.channels {
				let mut matches = rows.iter().filter(|row| row.channel_id == wanted.channel);
				let row = matches.next().ok_or(Failure::Ambiguous)?;
				if matches.next().is_some()
					|| wanted
						.flags
						.is_some_and(|(_, after)| row.flags != Some(after))
					|| wanted
						.collapsed
						.is_some_and(|(_, after)| row.collapsed != Some(after))
				{
					return Err(Failure::Ambiguous);
				}
			}
			return Ok(Outcome::Personal(change.clone()));
		}
		if let Action::HideMuted(hide) = action {
			let bytes = self
				.request_limited(
					Method::PATCH,
					&format!("/users/@me/guilds/{guild}/settings"),
					Some(json!({"hide_muted_channels": hide})),
					512 * 1024,
				)
				.await
				.map_err(write_failure)?;
			let setting: discord_protocol::notifications::Setting =
				discord_protocol::decode(&bytes).map_err(|_| Failure::Ambiguous)?;
			if setting.guild_id != Some(guild) || setting.hide_muted_channels != Some(*hide) {
				return Err(Failure::Ambiguous);
			}
			return Ok(Outcome::HideMuted(*hide));
		}
		let mut requested_until = None;
		let override_body = match action {
			Action::Notifications(level) => json!({"message_notifications":level}),
			Action::Mute(mute) => {
				let seconds = if let Mute::For(seconds) = mute {
					Some(*seconds)
				} else {
					None
				};
				requested_until = seconds.map(|seconds| {
					SystemTime::now()
						.duration_since(UNIX_EPOCH)
						.unwrap_or_default()
						.as_secs() as i64 + i64::from(seconds)
				});
				let end = requested_until
					.map(|until| {
						discord_protocol::pins::format_cursor(i128::from(until) * 1_000_000_000)
					})
					.transpose()
					.map_err(|_| Failure::Protocol)?;
				json!({"muted": *mute != Mute::Unmute, "mute_config":{"end_time":end,"selected_time_window":seconds.map_or(-1,i64::from)}})
			}
			_ => return Err(Failure::Protocol),
		};
		let bytes = self
			.request_limited(
				Method::PATCH,
				&format!("/users/@me/guilds/{guild}/settings"),
				Some(json!({"channel_overrides":{channel.to_string():override_body}})),
				512 * 1024,
			)
			.await
			.map_err(write_failure)?;
		let setting: discord_protocol::notifications::Setting =
			discord_protocol::decode(&bytes).map_err(|_| Failure::Ambiguous)?;
		if setting.guild_id != Some(guild) {
			return Err(Failure::Ambiguous);
		}
		let overrides = setting.channel_overrides.ok_or(Failure::Ambiguous)?.0;
		let mut matching = overrides.iter().filter(|o| o.channel_id == channel);
		let row = matching.next().ok_or(Failure::Ambiguous)?;
		if matching.next().is_some() || row.message_notifications.is_some_and(|l| l > 3) {
			return Err(Failure::Ambiguous);
		}
		if match action {
			Action::Mute(mute) => row.muted != Some(*mute != Mute::Unmute),
			Action::Notifications(level) => row.message_notifications != Some(*level),
			_ => true,
		} {
			return Err(Failure::Ambiguous);
		}
		if let Action::Mute(mute) = action
			&& *mute != Mute::Unmute
			&& row.mute_config.as_ref().and_then(|m| m.until()) != requested_until
		{
			return Err(Failure::Ambiguous);
		}
		Ok(Outcome::Preferences {
			muted: row.muted,
			level: row.message_notifications,
			mute_until: row.mute_config.as_ref().and_then(|m| m.until()),
		})
	}
}
#[cfg(test)]
pub(crate) mod tests {
	use super::*;
	use client_core::auth::SessionSecret;
	use client_core::channel_actions::CreateKind;
	use std::sync::Arc;
	use tokio::{
		io::{AsyncReadExt, AsyncWriteExt},
		net::TcpListener,
	};
	fn source() -> Value {
		json!({"id":"3","guild_id":"2","name":"private","type":0,"parent_id":"4","topic":"Keep topic","nsfw":true,"rate_limit_per_user":30,"flags":0,"permission_overwrites":[{"id":"2","type":0,"allow":"0","deny":"1024"},{"id":"8","type":1,"allow":"1024","deny":"0"}]})
	}
	pub(crate) async fn reply(
		listener: &TcpListener,
		path: &str,
		status: u16,
		body: Value,
	) -> Value {
		let (mut socket, _) = listener.accept().await.unwrap();
		let mut bytes = Vec::new();
		let payload;
		loop {
			let mut chunk = [0; 2048];
			let n = socket.read(&mut chunk).await.unwrap();
			assert!(n > 0);
			bytes.extend_from_slice(&chunk[..n]);
			assert!(bytes.len() < 64 * 1024);
			if let Some(end) = bytes.windows(4).position(|b| b == b"\r\n\r\n") {
				let headers = std::str::from_utf8(&bytes[..end]).unwrap();
				let length: usize = headers
					.lines()
					.find_map(|line| {
						line.to_ascii_lowercase()
							.strip_prefix("content-length: ")
							.map(str::to_owned)
					})
					.map_or(0, |s| s.parse().unwrap());
				if bytes.len() < end + 4 + length {
					continue;
				}
				assert!(headers.starts_with(path), "{headers}");
				payload = if length == 0 {
					Value::Null
				} else {
					serde_json::from_slice(&bytes[end + 4..]).unwrap()
				};
				break;
			}
		}
		let body = if status == 204 {
			String::new()
		} else {
			body.to_string()
		};
		socket
			.write_all(
				format!(
					"HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
					body.len()
				)
				.as_bytes(),
			)
			.await
			.unwrap();
		payload
	}
	#[test]
	fn post_details_validate_thread_scope_and_member_flags() {
		let mut value = json!({"id":"4","guild_id":"2","parent_id":"3","type":11,"name":"Post","owner_id":"7","flags":2,"thread_metadata":{"archived":false,"locked":true},"member":{"id":"4","flags":5,"muted":true}});
		let result = post_result(&serde_json::to_vec(&value).unwrap(), Id(2), Id(4)).unwrap();
		assert!(matches!(
			result,
			Outcome::Post {
				details: PostDetails {
					owner: Some(Id(7)),
					followed: true,
					pinned: true,
					locked: true,
					muted: true,
					level: 1,
					..
				},
				..
			}
		));
		value["member"]["flags"] = 6.into();
		assert!(post_result(&serde_json::to_vec(&value).unwrap(), Id(2), Id(4)).is_err());
		value.as_object_mut().unwrap().remove("member");
		assert!(matches!(
			post_result(&serde_json::to_vec(&value).unwrap(), Id(2), Id(4)),
			Ok(Outcome::Post {
				details: PostDetails {
					followed: false,
					level: 3,
					..
				},
				..
			})
		));
		assert!(post_result(&serde_json::to_vec(&value).unwrap(), Id(9), Id(4)).is_err());
	}
	#[tokio::test]
	async fn post_notifications_preserve_has_interacted_and_other_member_flags() {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let mut api = DiscordApi::new(Arc::new(
			SessionSecret::from_owner_input("SYNTHETIC_POST_NOTIFICATIONS_TOKEN".into()).unwrap(),
		))
		.unwrap();
		api.base = format!("http://{}", listener.local_addr().unwrap());
		let initial = json!({"id":"4","guild_id":"2","parent_id":"3","type":11,"name":"Post","owner_id":"7","flags":0,"thread_metadata":{"archived":false,"locked":false},"member":{"id":"4","flags":1 | 4 | 32,"muted":false}});
		for (level, expected_flags) in [(2u8, 1u64 | 8 | 32), (3u8, 1u64 | 32)] {
			let mut updated = initial.clone();
			updated["member"]["flags"] = expected_flags.into();
			let initial_clone = initial.clone();
			let server = async {
				reply(&listener, "GET /channels/4 HTTP/1.1", 200, initial_clone).await;
				reply(&listener, "GET /channels/3 HTTP/1.1", 200, source()).await;
				let body = reply(
					&listener,
					"PATCH /channels/4/thread-members/@me/settings HTTP/1.1",
					200,
					json!({"flags": expected_flags}),
				)
				.await;
				reply(&listener, "GET /channels/4 HTTP/1.1", 200, updated).await;
				body
			};
			let action = Action::PostNotifications(level);
			let (result, body) = tokio::join!(api.channel_action(Id(2), Id(4), &action), server);
			assert_eq!(body, json!({"flags": expected_flags}));
			assert!(matches!(
				result,
				Ok(Outcome::Post {
					details: PostDetails { level: actual, .. },
					..
				}) if actual == level
			));
		}
	}
	#[tokio::test]
	async fn announcement_routes_validate_confirmation_and_never_retry_uncertain_publications() {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let mut api = DiscordApi::new(Arc::new(
			SessionSecret::from_owner_input("SYNTHETIC_ANNOUNCEMENT_TOKEN".into()).unwrap(),
		))
		.unwrap();
		api.base = format!("http://{}", listener.local_addr().unwrap());
		for (action, path, response, confirmed) in [
			(
				Action::Publish(Id(50)),
				"POST /channels/3/messages/50/crosspost HTTP/1.1",
				json!({"id":"50","channel_id":"3","flags":1}),
				true,
			),
			(
				Action::Publish(Id(50)),
				"POST /channels/3/messages/50/crosspost HTTP/1.1",
				json!({"id":"51","channel_id":"3","flags":1}),
				false,
			),
			(
				Action::Publish(Id(50)),
				"POST /channels/3/messages/50/crosspost HTTP/1.1",
				json!({"id":"50","channel_id":"3","flags":0}),
				false,
			),
			(
				Action::FollowAnnouncement(Id(4)),
				"POST /channels/3/followers HTTP/1.1",
				json!({"channel_id":"3","webhook_id":"60"}),
				true,
			),
			(
				Action::FollowAnnouncement(Id(4)),
				"POST /channels/3/followers HTTP/1.1",
				json!({"channel_id":"99","webhook_id":"60"}),
				false,
			),
		] {
			let server = async { reply(&listener, path, 200, response).await };
			let (result, body) = tokio::join!(api.channel_action(Id(2), Id(3), &action), server);
			assert_eq!(result.is_ok(), confirmed);
			if matches!(action, Action::FollowAnnouncement(_)) {
				assert_eq!(body, json!({"webhook_channel_id":"4"}));
			}
			if !confirmed {
				assert!(matches!(result, Err(Failure::Ambiguous)));
			}
		}
		assert!(
			tokio::time::timeout(std::time::Duration::from_millis(10), listener.accept())
				.await
				.is_err()
		);
	}
	#[tokio::test]
	async fn private_thread_creation_tag_changes_and_member_writes_use_bounded_documented_routes() {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let mut api = DiscordApi::new(Arc::new(
			SessionSecret::from_owner_input("SYNTHETIC_THREAD_TOKEN".into()).unwrap(),
		))
		.unwrap();
		api.base = format!("http://{}", listener.local_addr().unwrap());
		let private = json!({"id":"4","guild_id":"2","parent_id":"3","type":12,"name":"Private","owner_id":"7","thread_metadata":{"archived":false,"locked":false,"invitable":true},"member":{"id":"4","flags":0}});
		let server = async {
			reply(&listener, "GET /channels/3 HTTP/1.1", 200, source()).await;
			reply(
				&listener,
				"POST /channels/3/threads HTTP/1.1",
				200,
				private.clone(),
			)
			.await
		};
		let action = Action::CreatePrivateThread {
			name: "Private".into(),
			invitable: true,
			auto_archive_duration: 4320,
			starter_message: None,
		};
		let (result, body) = tokio::join!(api.channel_action(Id(2), Id(3), &action), server);
		assert!(matches!(result, Ok(Outcome::Channel { channel, .. }) if channel.kind == 12));
		assert_eq!(
			body,
			json!({"name":"Private","type":12,"invitable":true,"auto_archive_duration":4320})
		);
		let server = async {
			reply(&listener, "GET /channels/4 HTTP/1.1", 200, private.clone()).await;
			reply(&listener, "GET /channels/3 HTTP/1.1", 200, source()).await;
			reply(
				&listener,
				"PUT /channels/4/thread-members/8 HTTP/1.1",
				204,
				Value::Null,
			)
			.await;
			reply(&listener, "GET /channels/4 HTTP/1.1", 200, private.clone()).await;
		};
		let (result, ()) = tokio::join!(
			api.channel_action(Id(2), Id(4), &Action::PostAddMember(Id(8))),
			server
		);
		assert!(result.is_ok());
		let mut forum = source();
		forum["type"] = 15.into();
		forum["available_tags"] = json!([{"id":"100","name":"Help","moderated":false}]);
		let mut post = private.clone();
		post["type"] = 11.into();
		post["applied_tags"] = json!([]);
		let mut tagged = post.clone();
		tagged["applied_tags"] = json!(["100"]);
		let server = async {
			reply(&listener, "GET /channels/4 HTTP/1.1", 200, post).await;
			reply(&listener, "GET /channels/3 HTTP/1.1", 200, forum).await;
			let body = reply(&listener, "PATCH /channels/4 HTTP/1.1", 200, tagged.clone()).await;
			reply(&listener, "GET /channels/4 HTTP/1.1", 200, tagged).await;
			body
		};
		let action = Action::PostTags(vec![Id(100)]);
		let (result, body) = tokio::join!(api.channel_action(Id(2), Id(4), &action), server);
		assert!(
			matches!(result, Ok(Outcome::Post { channel, .. }) if channel.tags.as_ref().is_some_and(|tags| tags.applied == [Id(100)]))
		);
		assert_eq!(body, json!({"applied_tags":["100"]}));
	}
	#[test]
	fn thread_references_require_the_requested_guild_id_and_parent() {
		let valid =
			br#"{"id":"4","guild_id":"2","parent_id":"3","type":11,"name":"Synthetic thread"}"#;
		let Outcome::Channel {
			channel,
			permissions,
		} = thread_reference_result(valid, Id(2), Id(4)).unwrap()
		else {
			panic!()
		};
		assert_eq!(channel.name, "Synthetic thread");
		assert_eq!(channel.parent_id, Some(Id(3)));
		assert!(permissions.is_none());
		for invalid in [
			br#"{"id":"4","guild_id":"9","parent_id":"3","type":11,"name":"Foreign"}"#.as_slice(),
			br#"{"id":"4","guild_id":"2","type":11,"name":"No parent"}"#.as_slice(),
			br#"{"id":"4","guild_id":"2","parent_id":"3","type":0,"name":"Not a thread"}"#
				.as_slice(),
		] {
			assert!(thread_reference_result(invalid, Id(2), Id(4)).is_err());
		}
	}

	#[tokio::test]
	async fn channel_routes_preserve_permissions_scope_partial_edits_and_never_retry() {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let mut api = DiscordApi::new(Arc::new(
			SessionSecret::from_owner_input("SYNTHETIC_CHANNEL_TOKEN".into()).unwrap(),
		))
		.unwrap();
		api.base = format!("http://{}", listener.local_addr().unwrap());
		let mut created = source();
		created["id"] = "9".into();
		let server = async {
			reply(&listener, "GET /channels/3 HTTP/1.1", 200, source()).await;
			let body = reply(
				&listener,
				"POST /guilds/2/channels HTTP/1.1",
				200,
				created.clone(),
			)
			.await;
			assert_eq!(
				body["permission_overwrites"],
				source()["permission_overwrites"]
			);
			assert_eq!(body["topic"], "Keep topic");
			assert_eq!(body["nsfw"], true);
			assert_eq!(body["rate_limit_per_user"], 30);
			assert_eq!(body["parent_id"], "4");
		};
		let duplicate = Action::Duplicate {
			name: "copy".into(),
		};
		let (result, ()) = tokio::join!(api.channel_action(Id(2), Id(3), &duplicate), server);
		assert!(matches!(result, Ok(Outcome::Channel { .. })));
		for kind in [
			CreateKind::Text,
			CreateKind::Voice,
			CreateKind::Stage,
			CreateKind::Forum,
			CreateKind::Media,
		] {
			for direct_category in [false, true] {
				for response_kind in [kind.wire_kind(), 4] {
					let server = async {
						let mut category = source();
						category["id"] = "4".into();
						category["type"] = 4.into();
						category["permission_overwrites"][0]["allow"] =
							(1_u128 << 100).to_string().into();
						if !direct_category {
							reply(&listener, "GET /channels/3 HTTP/1.1", 200, source()).await;
						}
						reply(&listener, "GET /channels/4 HTTP/1.1", 200, category.clone()).await;
						let mut response = created.clone();
						response["type"] = response_kind.into();
						let body =
							reply(&listener, "POST /guilds/2/channels HTTP/1.1", 200, response)
								.await;
						assert_eq!(
							body,
							json!({"name":"new","type":kind.wire_kind(),"parent_id":"4","permission_overwrites":category["permission_overwrites"]})
						);
					};
					let create = Action::Create {
						name: "new".into(),
						kind,
						parent: model::Patch::Absent,
						overwrites: vec![],
					};
					let anchor = if direct_category { Id(4) } else { Id(3) };
					let (result, ()) =
						tokio::join!(api.channel_action(Id(2), anchor, &create), server);
					if response_kind == kind.wire_kind() {
						assert!(
							matches!(result, Ok(Outcome::Channel { channel, .. }) if channel.kind == kind.wire_kind())
						);
					} else {
						assert!(matches!(result, Err(Failure::Ambiguous)));
					}
				}
			}
		}
		let server = async {
			reply(&listener, "GET /channels/3 HTTP/1.1", 200, source()).await;
			let mut category = source();
			category["id"] = "10".into();
			category["name"] = "Projects".into();
			category["type"] = 4.into();
			let body = reply(&listener, "POST /guilds/2/channels HTTP/1.1", 200, category).await;
			assert_eq!(body, json!({"name":"Projects","type":4}));
		};
		let create = Action::CreateCategory {
			name: "Projects".into(),
		};
		let (result, ()) = tokio::join!(api.channel_action(Id(2), Id(3), &create), server);
		assert!(matches!(result, Ok(Outcome::Channel { channel, .. }) if channel.kind == 4));
		let server = async {
			reply(&listener, "GET /channels/3 HTTP/1.1", 200, source()).await;
			let body = reply(&listener, "PATCH /channels/3 HTTP/1.1", 500, json!({})).await;
			assert_eq!(body, json!({"name":"rename"}));
		};
		let edit = Action::Edit {
			before: Edit {
				name: "private".into(),
				topic: "stale topic".into(),
				slowmode: 30,
				nsfw: true,
				auto_archive_duration: None,
				kind: None,
				overwrites: edit_from_value(&source()).unwrap().overwrites,
				forum: None,
				voice: None,
			},
			after: Edit {
				name: "rename".into(),
				topic: "stale topic".into(),
				slowmode: 30,
				nsfw: true,
				auto_archive_duration: None,
				kind: None,
				overwrites: edit_from_value(&source()).unwrap().overwrites,
				forum: None,
				voice: None,
			},
		};
		let (result, ()) = tokio::join!(api.channel_action(Id(2), Id(3), &edit), server);
		assert!(matches!(result, Err(Failure::Ambiguous)));
		let mut category = source();
		category["type"] = 4.into();
		category["permission_overwrites"][0]["allow"] = (1_u128 << 100).to_string().into();
		let before = edit_from_value(&category).unwrap();
		let mut after = before.clone();
		after.overwrites[0].deny |= permissions::SEND_MESSAGES;
		let edit = Action::Edit {
			before: before.clone(),
			after: after.clone(),
		};
		let server = async {
			reply(&listener, "GET /channels/3 HTTP/1.1", 200, category.clone()).await;
			let mut saved = category.clone();
			saved["permission_overwrites"][0]["deny"] = after.overwrites[0].deny.to_string().into();
			saved["permission_overwrites"]
				.as_array_mut()
				.unwrap()
				.reverse();
			let body = reply(&listener, "PATCH /channels/3 HTTP/1.1", 200, saved).await;
			assert_eq!(body.as_object().unwrap().len(), 1);
			assert_eq!(
				body["permission_overwrites"][0]["allow"],
				(1_u128 << 100).to_string()
			);
			assert_eq!(
				body["permission_overwrites"][1],
				category["permission_overwrites"][1]
			);
		};
		let (result, ()) = tokio::join!(api.channel_action(Id(2), Id(3), &edit), server);
		assert!(result.is_ok());
		for missing in [false, true] {
			let server = async {
				reply(&listener, "GET /channels/3 HTTP/1.1", 200, category.clone()).await;
				let mut response = category.clone();
				if missing {
					response
						.as_object_mut()
						.unwrap()
						.remove("permission_overwrites");
				}
				reply(&listener, "PATCH /channels/3 HTTP/1.1", 200, response).await;
			};
			let (result, ()) = tokio::join!(api.channel_action(Id(2), Id(3), &edit), server);
			assert!(matches!(result, Err(Failure::Ambiguous)));
		}
		let server = async {
			let mut changed = category.clone();
			changed["permission_overwrites"][1]["deny"] = "64".into();
			reply(&listener, "GET /channels/3 HTTP/1.1", 200, changed).await;
		};
		let (result, ()) = tokio::join!(api.channel_action(Id(2), Id(3), &edit), server);
		assert!(matches!(result, Err(Failure::ProtocolAt(_))));
		let server = async {
			let mut wrong = source();
			wrong["guild_id"] = "99".into();
			reply(&listener, "GET /channels/3 HTTP/1.1", 200, wrong).await;
		};
		let (result, ()) = tokio::join!(api.channel_action(Id(2), Id(3), &Action::Delete), server);
		assert!(matches!(result, Err(Failure::Protocol)));
		let server = async {
			let body = reply(&listener,"PATCH /users/@me/guilds/2/settings HTTP/1.1",200,json!({"guild_id":"2","channel_overrides":[{"channel_id":"3","muted":false,"message_notifications":2}]})).await;
			assert_eq!(
				body,
				json!({"channel_overrides":{"3":{"message_notifications":2}}})
			);
		};
		let (result, ()) = tokio::join!(
			api.channel_action(Id(2), Id(3), &Action::Notifications(2)),
			server
		);
		assert!(matches!(
			result,
			Ok(Outcome::Preferences { level: Some(2), .. })
		));
		assert!(
			tokio::time::timeout(std::time::Duration::from_millis(10), listener.accept())
				.await
				.is_err()
		);
	}
	#[tokio::test]
	async fn channel_move_uses_the_guild_position_route() {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let mut api = DiscordApi::new(Arc::new(
			SessionSecret::from_owner_input("SYNTHETIC_CHANNEL_TOKEN".into()).unwrap(),
		))
		.unwrap();
		api.base = format!("http://{}", listener.local_addr().unwrap());
		let server = async {
			let body = reply(
				&listener,
				"PATCH /guilds/2/channels HTTP/1.1",
				204,
				Value::Null,
			)
			.await;
			assert_eq!(
				body,
				json!([
					{"id":"3","position":2,"parent_id":"4","lock_permissions":true},
					{"id":"5","position":1}
				])
			);
		};
		let action = Action::Move {
			parent: Some(Id(4)),
			position: 2,
			lock_permissions: true,
			shifts: vec![(Id(5), 1)],
		};
		let (result, ()) = tokio::join!(api.channel_action(Id(2), Id(3), &action), server);
		assert!(matches!(result, Ok(Outcome::Moved)));
	}
	#[test]
	fn duplication_keeps_voice_and_forum_fields_and_rejects_missing_overwrites() {
		let value = json!({"type":15,"permission_overwrites":[],"available_tags":[{"id":"7","name":"Help","moderated":true}],"default_reaction_emoji":{"emoji_name":"ok"},"default_forum_layout":2,"default_thread_rate_limit_per_user":12,"default_sort_order":1,"flags":16,"bitrate":96000,"rtc_region":null,"video_quality_mode":2,"user_limit":5});
		let body = duplicate_body(&value, "copy").unwrap();
		assert!(body["available_tags"][0].get("id").is_none());
		for field in [
			"default_reaction_emoji",
			"default_forum_layout",
			"default_thread_rate_limit_per_user",
			"default_sort_order",
			"flags",
			"bitrate",
			"rtc_region",
			"video_quality_mode",
			"user_limit",
		] {
			assert_eq!(body[field], value[field]);
		}
		assert!(duplicate_body(&json!({"type":0}), "copy").is_err());
		assert!(channel_result(&serde_json::to_vec(&json!({"id":"3","guild_id":"2","type":0,"name":"private","permission_overwrites":[{"id":"2","type":0,"allow":"oops","deny":"0"}]})).unwrap(),Id(2),Some(Id(3))).is_err());
	}

	#[tokio::test]
	async fn guild_level_create_skips_channel_prefetch_and_rejects_other_id_zero_actions() {
		let category_resp = json!({
			"id": "100",
			"guild_id": "2",
			"type": 4,
			"name": "Projects",
			"permission_overwrites": []
		});
		let channel_resp = json!({
			"id": "101",
			"guild_id": "2",
			"type": 0,
			"name": "lobby",
			"parent_id": null,
			"permission_overwrites": []
		});
		let (api, captured, server) = crate::community_admin::tests::fixture(vec![
			("200 OK", category_resp.to_string()),
			("200 OK", channel_resp.to_string()),
		])
		.await;

		let created_category = api
			.channel_action(
				Id(2),
				Id(0),
				&Action::CreateCategory {
					name: "Projects".into(),
				},
			)
			.await
			.unwrap();
		assert!(matches!(
			created_category,
			Outcome::Channel { channel, .. } if channel.id == Id(100) && channel.kind == 4
		));

		let created_channel = api
			.channel_action(
				Id(2),
				Id(0),
				&Action::Create {
					name: "lobby".into(),
					kind: client_core::channel_actions::CreateKind::Text,
					parent: model::Patch::Null,
					overwrites: vec![],
				},
			)
			.await
			.unwrap();
		assert!(matches!(
			created_channel,
			Outcome::Channel { channel, .. } if channel.id == Id(101) && channel.kind == 0
		));

		// Non-guild-level actions with channel == Id(0) must be rejected before any HTTP call.
		for rejected in [
			Action::Delete,
			Action::Load,
			Action::Create {
				name: "bad".into(),
				kind: client_core::channel_actions::CreateKind::Text,
				parent: model::Patch::Absent,
				overwrites: vec![],
			},
			Action::Create {
				name: "bad".into(),
				kind: client_core::channel_actions::CreateKind::Text,
				parent: model::Patch::Value(Id(50)),
				overwrites: vec![],
			},
		] {
			assert!(matches!(
				api.channel_action(Id(2), Id(0), &rejected).await,
				Err(Failure::Protocol)
			));
		}

		server.await.unwrap();
		let requests = captured.lock().unwrap();
		assert_eq!(requests.len(), 2);
		assert!(requests[0].0.starts_with("POST /guilds/2/channels "));
		assert_eq!(requests[0].1, json!({"name": "Projects", "type": 4}));
		assert!(requests[1].0.starts_with("POST /guilds/2/channels "));
		assert_eq!(
			requests[1].1,
			json!({"name": "lobby", "type": 0, "parent_id": null})
		);
	}
}

#[cfg(test)]
mod voice_edit_tests {
	use super::*;
	use std::time::Duration;
	fn source() -> Value {
		json!({"id":"3","guild_id":"2","name":"Voice","type":2,"bitrate":64000,"user_limit":2,"rtc_region":"us-east","video_quality_mode":1,"permission_overwrites":[]})
	}
	#[tokio::test]
	async fn voice_and_stage_message_controls_write_sparsely_without_admitting_topics() {
		tokio::time::timeout(Duration::from_secs(15), async {
			for kind in [2, 13] {
				let mut original = source();
				original["type"] = json!(kind);
				let before = edit_from_value(&original).unwrap();
				let mut after = before.clone();
				after.nsfw = true;
				after.slowmode = 10;
				let mut fresh = original.clone();
				fresh["rtc_region"] = json!("rotterdam");
				let mut response = fresh.clone();
				response["nsfw"] = json!(true);
				response["rate_limit_per_user"] = json!(10);
				let (api, captured, server) = crate::community_admin::tests::fixture(vec![
					("200 OK", fresh.to_string()),
					("200 OK", response.to_string()),
					("200 OK", original.to_string()),
				])
				.await;
				assert!(
					api.channel_action(
						Id(2),
						Id(3),
						&Action::Edit {
							before: before.clone(),
							after: after.clone(),
						}
					)
					.await
					.is_ok()
				);
				after.topic = "Text channel topic".into();
				assert!(matches!(
					api.channel_action(Id(2), Id(3), &Action::Edit { before, after })
						.await,
					Err(Failure::Protocol)
				));
				server.await.unwrap();
				let requests = captured.lock().unwrap();
				assert_eq!(requests.len(), 3);
				assert!(requests[1].0.starts_with("PATCH /channels/3 "));
				assert_eq!(requests[1].1, json!({"nsfw":true,"rate_limit_per_user":10}));
				assert!(requests[2].0.starts_with("GET /channels/3 "));
			}
		})
		.await
		.unwrap();
	}
	#[tokio::test]
	async fn voice_sparse_edit_preserves_an_unrelated_concurrent_region_override() {
		tokio::time::timeout(Duration::from_secs(15), async {
			let before = edit_from_value(&source()).unwrap();
			let mut after = before.clone();
			after.voice.as_mut().unwrap().bitrate = 96000;
			let mut fresh = source();
			fresh["rtc_region"] = json!("rotterdam");
			let mut response = fresh.clone();
			response["bitrate"] = json!(96000);
			let (api, captured, server) = crate::community_admin::tests::fixture(vec![
				("200 OK", fresh.to_string()),
				("200 OK", response.to_string()),
			])
			.await;
			assert!(
				api.channel_action(Id(2), Id(3), &Action::Edit { before, after })
					.await
					.is_ok()
			);
			server.await.unwrap();
			let requests = captured.lock().unwrap();
			assert_eq!(requests.len(), 2);
			assert!(requests[1].0.starts_with("PATCH /channels/3 "));
			assert_eq!(requests[1].1, json!({"bitrate":96000}));
		})
		.await
		.unwrap();
	}
	#[tokio::test]
	async fn voice_conflicts_never_write_and_unconfirmed_success_is_unknown() {
		tokio::time::timeout(Duration::from_secs(15), async {
			let before = edit_from_value(&source()).unwrap();
			let mut after = before.clone();
			after.voice.as_mut().unwrap().bitrate = 96000;
			let mut fresh = source();
			fresh["bitrate"] = json!(80000);
			let (api, captured, server) = crate::community_admin::tests::fixture(vec![
				("200 OK", fresh.to_string()),
				("200 OK", source().to_string()),
				("200 OK", source().to_string()),
			])
			.await;
			let action = Action::Edit { before, after };
			assert!(matches!(
				api.channel_action(Id(2), Id(3), &action).await,
				Err(Failure::ProtocolAt(_))
			));
			assert!(matches!(
				api.channel_action(Id(2), Id(3), &action).await,
				Err(Failure::Ambiguous)
			));
			server.await.unwrap();
			assert_eq!(captured.lock().unwrap().len(), 3);
		})
		.await
		.unwrap();
	}
}

#[cfg(test)]
mod personal_tests {
	use super::*;
	use client_core::auth::SessionSecret;
	use model::channel_visibility as p;
	use std::sync::Arc;
	use tokio::net::TcpListener;
	#[tokio::test]
	async fn personal_preferences_write_only_requested_fields_and_require_confirmation() {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let mut api = DiscordApi::new(Arc::new(
			SessionSecret::from_owner_input("SYNTHETIC_PERSONAL_CHANNEL_TOKEN".into()).unwrap(),
		))
		.unwrap();
		api.base = format!("http://{}", listener.local_addr().unwrap());
		let change = p::Change {
			guild_flags: Some((1 << 55, (1 << 55) | p::OPT_IN_CHANNELS_ON)),
			channels: vec![
				p::RowChange {
					channel: Id(3),
					flags: Some((1 << 54, (1 << 54) | p::FAVORITED)),
					collapsed: None,
				},
				p::RowChange {
					channel: Id(4),
					flags: None,
					collapsed: Some((false, true)),
				},
			],
		};
		let action = Action::Personal(Box::new(change.clone()));
		let server = async {
			let body=tests::reply(&listener,"PATCH /users/@me/guilds/2/settings HTTP/1.1",200,json!({"guild_id":"2","flags":(1u64<<55)|p::OPT_IN_CHANNELS_ON,"muted":true,"channel_overrides":[{"channel_id":"3","flags":(1u64<<54)|p::FAVORITED,"muted":true},{"channel_id":"4","collapsed":true}]})).await;
			assert_eq!(
				body,
				json!({"flags":(1u64<<55)|p::OPT_IN_CHANNELS_ON,"channel_overrides":{"3":{"flags":(1u64<<54)|p::FAVORITED},"4":{"collapsed":true}}})
			);
		};
		let (result, ()) = tokio::join!(api.channel_action(Id(2), Id(3), &action), server);
		assert!(matches!(result,Ok(Outcome::Personal(ref actual)) if actual.as_ref()==&change));
		let server = async {
			tests::reply(&listener,"PATCH /users/@me/guilds/2/settings HTTP/1.1",200,json!({"guild_id":"2","flags":(1u64<<55)|p::OPT_IN_CHANNELS_ON,"channel_overrides":[{"channel_id":"3","flags":(1u64<<54)|p::FAVORITED}]})).await;
		};
		let (result, ()) = tokio::join!(api.channel_action(Id(2), Id(3), &action), server);
		assert!(
			matches!(result, Err(Failure::Ambiguous)),
			"missing category acknowledgement is not success"
		);
	}
}
