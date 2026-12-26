//! Unofficial user-gateway thread-member snapshots, bounded to the first 100 members.
use crate::{DecodeError, MemberDto, MemberItem, PresenceDto};
use model::{Freshness, Id, MemberList, MemberSlot};
use serde::{
	Deserialize, Deserializer,
	de::{IgnoredAny, SeqAccess, Visitor},
};
use std::collections::BTreeSet;

pub const MAX_WIRE: usize = 512 * 1024;
const MAX_BYTES: usize = 128 * 1024;

fn lenient_member<'de, D: Deserializer<'de>>(d: D) -> Result<MemberDto, D::Error> {
	let raw = Box::<serde_json::value::RawValue>::deserialize(d)?;
	crate::decode_member(raw.get().as_bytes())
		.ok_or_else(|| serde::de::Error::custom("invalid thread member"))
}

#[derive(Deserialize)]
struct ThreadMember {
	user_id: Id,
	#[serde(deserialize_with = "lenient_member")]
	member: MemberDto,
	#[serde(default, deserialize_with = "crate::lenient_presence")]
	presence: model::Patch<PresenceDto>,
}

struct Snapshot {
	guild_id: Id,
	thread_id: Id,
	members: Rows,
}

struct Rows {
	slots: Vec<Option<MemberSlot>>,
	missing_identity: Vec<model::MissingMemberFields>,
	total: u64,
}

struct RowsSeed(Id);

impl<'de> serde::de::DeserializeSeed<'de> for RowsSeed {
	type Value = Rows;
	fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
		struct Bounded(Id);
		impl<'de> Visitor<'de> for Bounded {
			type Value = Rows;
			fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
				f.write_str("a thread member list")
			}
			fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Rows, A::Error> {
				let mut slots = Vec::with_capacity(100);
				let mut missing_identity = Vec::new();
				let mut seen = BTreeSet::new();
				let mut retained = slots.capacity() * size_of::<Option<MemberSlot>>();
				while slots.len() < 100 {
					let Some(entry) = seq.next_element::<ThreadMember>()? else {
						break;
					};
					if entry.user_id != entry.member.user.id || !seen.insert(entry.user_id) {
						return Err(serde::de::Error::custom("Invalid thread member identity"));
					}
					let fields = model::MissingMemberFields {
						user: entry.user_id,
						global_name: model::GlobalNameUpdate::from_patch(
							&entry.member.user.global_name,
						),
						nick: matches!(entry.member.nick, model::Patch::Absent),
						roles: matches!(entry.member.roles, model::Patch::Absent),
					};
					if fields.needs_metadata() {
						missing_identity.push(fields);
					}
					let slot = MemberItem::Member {
						presence: entry.presence,
						member: Box::new(entry.member),
					}
					.into_guild_slot(self.0)
					.ok_or_else(|| serde::de::Error::custom("Invalid thread member"))?;
					let MemberSlot::Person(member) = slot else {
						return Err(serde::de::Error::custom("Invalid thread member"));
					};
					retained += member.bytes() - size_of::<model::Member>();
					if !member.valid() || retained > MAX_BYTES {
						return Err(serde::de::Error::custom("Thread member capacity exceeded"));
					}
					slots.push(Some(MemberSlot::Person(member)));
				}
				let mut total = slots.len() as u64;
				while seq.next_element::<IgnoredAny>()?.is_some() {
					total += 1;
				}
				Ok(Rows {
					slots,
					missing_identity,
					total,
				})
			}
		}
		d.deserialize_seq(Bounded(self.0))
	}
}

struct SnapshotSeed(Id);

impl<'de> serde::de::DeserializeSeed<'de> for SnapshotSeed {
	type Value = Snapshot;
	fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
		struct MapVisitor(Id);
		impl<'de> Visitor<'de> for MapVisitor {
			type Value = Snapshot;
			fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
				f.write_str("a thread member snapshot")
			}
			fn visit_map<A: serde::de::MapAccess<'de>>(
				self,
				mut map: A,
			) -> Result<Snapshot, A::Error> {
				let mut guild_id = None;
				let mut thread_id = None;
				let mut members = None;
				while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
					match key.as_ref() {
						"guild_id" => guild_id = Some(map.next_value()?),
						"thread_id" => thread_id = Some(map.next_value()?),
						"members" => members = Some(map.next_value_seed(RowsSeed(self.0))?),
						_ => {
							let _ = map.next_value::<IgnoredAny>()?;
						}
					}
				}
				Ok(Snapshot {
					guild_id: guild_id
						.ok_or_else(|| serde::de::Error::missing_field("guild_id"))?,
					thread_id: thread_id
						.ok_or_else(|| serde::de::Error::missing_field("thread_id"))?,
					members: members.ok_or_else(|| serde::de::Error::missing_field("members"))?,
				})
			}
		}
		d.deserialize_map(MapVisitor(self.0))
	}
}

pub fn members(
	bytes: &[u8],
	guild: Id,
	channel: Id,
	request: u64,
) -> Result<MemberList, DecodeError> {
	if bytes.len() > MAX_WIRE || guild.0 == 0 || channel.0 == 0 {
		return Err(DecodeError);
	}
	let mut de = serde_json::Deserializer::from_slice(bytes);
	let snapshot = serde::de::DeserializeSeed::deserialize(SnapshotSeed(guild), &mut de)
		.map_err(|_| DecodeError)?;
	de.end().map_err(|_| DecodeError)?;
	if snapshot.guild_id != guild || snapshot.thread_id != channel {
		return Err(DecodeError);
	}
	Ok(MemberList {
		server_member_count: None,
		missing_identity: snapshot.members.missing_identity,
		guild: Some(guild),
		channel,
		request,
		start: 0,
		total: snapshot.members.total,
		slots: snapshot.members.slots,
		lazy: false,
		freshness: Freshness::Fresh,
		groups: vec![],
		ranges: vec![],
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;

	#[test]
	fn explicit_null_presence_clears_nested_member_presence() {
		let mut entry = json!({
			"user_id":"3",
			"member":{
				"user":{"id":"3","username":"Synthetic"},
				"presence":{"status":"online","activities":[{"type":0,"name":"Old game"}]}
			},
			"presence":null
		});
		let parse = |entry| {
			let snapshot = json!({"guild_id":"1","thread_id":"2","members":[entry]});
			members(&serde_json::to_vec(&snapshot).unwrap(), Id(1), Id(2), 7).unwrap()
		};
		let list = parse(entry.clone());
		let model::MemberSlot::Person(member) = list.slots[0].as_ref().unwrap() else {
			panic!("expected person slot");
		};
		assert_eq!(member.status, None);
		assert!(member.activities.is_empty());
		entry.as_object_mut().unwrap().remove("presence");
		let list = parse(entry);
		let model::MemberSlot::Person(member) = list.slots[0].as_ref().unwrap() else {
			panic!("expected person slot");
		};
		assert_eq!(member.status.as_deref(), Some("online"));
		assert_eq!(member.activities[0].name, "Old game");
	}

	#[test]
	fn thread_snapshots_retain_global_name_presence() {
		for (global_name, expected) in [
			(None, model::GlobalNameUpdate::Unchanged),
			(Some(json!(null)), model::GlobalNameUpdate::Cleared),
			(Some(json!("Display")), model::GlobalNameUpdate::Set),
		] {
			let mut user = json!({"id":"3","username":"account"});
			if let Some(value) = global_name {
				user["global_name"] = value;
			}
			let snapshot = json!({
				"guild_id":"1", "thread_id":"2",
				"members":[{"user_id":"3","member":{"user":user,"nick":null,"roles":[]}}]
			});
			let list = members(&serde_json::to_vec(&snapshot).unwrap(), Id(1), Id(2), 7).unwrap();
			assert_eq!(
				list.missing_identity.len(),
				usize::from(expected != model::GlobalNameUpdate::Set)
			);
			if let Some(fields) = list.missing_identity.first() {
				assert_eq!(fields.global_name, expected);
			}
		}
	}

	#[test]
	fn thread_members_validate_identity_scope_and_bounds() {
		let entry = json!({"user_id":"3","member":{"user":{"id":"3","username":"Synthetic"},"nick":"Thread participant","roles":["9","8"]},"presence":{"status":"online"}});
		let snapshot = |value| json!({"guild_id":"1","thread_id":"2","members":value});
		let parse = |value| members(&serde_json::to_vec(&value).unwrap(), Id(1), Id(2), 7);
		let list = parse(snapshot(json!([entry]))).unwrap();
		assert_eq!(
			(list.guild, list.channel, list.request, list.total),
			(Some(Id(1)), Id(2), 7, 1)
		);
		let model::MemberSlot::Person(member) = list.slots[0].as_ref().unwrap() else {
			panic!("expected person slot");
		};
		assert_eq!(member.roles, vec![Id(8), Id(9)]);
		assert_eq!(member.nick.as_deref(), Some("Thread participant"));
		assert_eq!(member.status.as_deref(), Some("online"));
		let mut unusual = entry.clone();
		unusual["presence"] = json!({"status":"idle","activities":[{"type":0,"name":"Game","timestamps":{"start":1.5}}]});
		let list = parse(snapshot(json!([unusual]))).unwrap();
		let model::MemberSlot::Person(member) = list.slots[0].as_ref().unwrap() else {
			panic!("an unusual activity keeps the participant");
		};
		assert_eq!(member.status.as_deref(), Some("idle"));
		assert!(member.activities.is_empty());
		assert!(parse(snapshot(json!([]))).unwrap().slots.is_empty());
		for field in ["guild_id", "thread_id"] {
			let mut invalid = snapshot(json!([entry]));
			invalid[field] = json!("4");
			assert!(parse(invalid).is_err());
		}
		for (field, value) in [("user_id", json!("4")), ("member", json!(null))] {
			let mut invalid = entry.clone();
			invalid[field] = value;
			assert!(parse(snapshot(json!([invalid]))).is_err());
		}
		assert!(parse(snapshot(json!([entry, entry]))).is_err());
		assert!(
			parse(snapshot(
				json!([{"user_id":"0","member":{"user":{"id":"0","username":"Invalid"}}}])
			))
			.is_err()
		);
		let full: Vec<_> = (1..=101).map(|id| json!({"user_id":id.to_string(),"member":{"user":{"id":id.to_string(),"username":"Synthetic"}}})).collect();
		let list = parse(snapshot(json!(full))).unwrap();
		assert_eq!((list.slots.len(), list.total), (100, 101));
		assert!(members(&vec![b' '; MAX_WIRE + 1], Id(1), Id(2), 7).is_err());
		assert!(members(b"{}", Id(0), Id(2), 7).is_err());
		let large: Vec<_> = (1..=100).map(|id| json!({"user_id":id.to_string(),"member":{"user":{"id":id.to_string(),"username":"Synthetic"},"roles":(1..=200).map(|role| role.to_string()).collect::<Vec<_>>()}})).collect();
		let bytes = serde_json::to_vec(&snapshot(json!(large))).unwrap();
		assert!(bytes.len() < MAX_WIRE);
		assert!(
			members(&bytes, Id(1), Id(2), 7).is_err(),
			"retained role vectors exceed the byte cap"
		);

		let hash = "a".repeat(32);
		let with_avatar_and_embedded_presence = json!({
			"user_id": "3",
			"member": {
				"user": {"id": "3", "username": "Synthetic"},
				"avatar": hash,
				"presence": {"status": "dnd", "activities": [{"type": 0, "name": "Game", "timestamps": {"start": 1.5}}]}
			}
		});
		let list = parse(snapshot(json!([with_avatar_and_embedded_presence]))).unwrap();
		let model::MemberSlot::Person(member) = list.slots[0].as_ref().unwrap() else {
			panic!("expected person slot");
		};
		assert_eq!(
			member
				.user
				.member_avatar
				.as_deref()
				.and_then(|a| a.hash.as_deref()),
			Some(hash.as_str())
		);
		assert_eq!(member.status.as_deref(), Some("dnd"));
	}
}
