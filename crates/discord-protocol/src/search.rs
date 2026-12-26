use crate::{MentionList, UserDto};
use model::{Id, SearchHit, SearchPage};
use serde::{
	Deserialize, Deserializer,
	de::{SeqAccess, Visitor},
};

pub const MAX_WIRE: usize = 1024 * 1024;
#[derive(Deserialize)]
pub struct Reply {
	#[serde(default)]
	pub code: Option<u32>,
	#[serde(default)]
	pub retry_after: Option<f64>,
	#[serde(default)]
	pub total_results: Option<u64>,
	#[serde(default, deserialize_with = "crate::lossy::null_default")]
	pub doing_deep_historical_index: bool,
	#[serde(default)]
	messages: Option<Groups>,
}
#[derive(Deserialize)]
struct Groups(#[serde(deserialize_with = "list::<_,_,25>")] Vec<Group>);
#[derive(Deserialize)]
struct Group(#[serde(deserialize_with = "list::<_,_,5>")] Vec<Hit>);
#[derive(Deserialize)]
pub(crate) struct Hit {
	id: Id,
	channel_id: Id,
	author: UserDto,
	#[serde(default)]
	mentions: MentionList,
	#[serde(default, deserialize_with = "crate::lossy::null_default")]
	content: String,
	#[serde(default)]
	attachments: crate::attachments::AttachmentList<true>,
	#[serde(default)]
	embeds: crate::embeds::EmbedList<true>,
	#[serde(default)]
	reactions: crate::reactions::ReactionList,
	#[serde(default)]
	sticker_items: model::Patch<crate::stickers::MessageStickers>,
	#[serde(default)]
	stickers: model::Patch<crate::stickers::MessageStickers>,
	#[serde(default, deserialize_with = "crate::lossy::null_default")]
	flags: u64,
	#[serde(
		rename = "type",
		default,
		deserialize_with = "crate::lossy::null_default"
	)]
	kind: u8,
	#[serde(default)]
	message_reference: Option<crate::Reference>,
	#[serde(default, deserialize_with = "crate::reply_preview_field")]
	referenced_message: model::Patch<crate::ReplyPreviewDto>,
	#[serde(default)]
	message_snapshots: crate::Snapshots<true>,
	#[serde(default)]
	hit: Option<bool>,
}
pub(crate) fn list<'de, D: Deserializer<'de>, T: Deserialize<'de>, const N: usize>(
	d: D,
) -> Result<Vec<T>, D::Error> {
	struct Bounded<T, const N: usize>(std::marker::PhantomData<T>);
	impl<'de, T: Deserialize<'de>, const N: usize> Visitor<'de> for Bounded<T, N> {
		type Value = Vec<T>;
		fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
			write!(f, "at most {N} entries")
		}
		fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
			let mut items = Vec::new();
			while let Some(item) = seq.next_element()? {
				if items.len() == N {
					return Err(serde::de::Error::custom("Search capacity exceeded"));
				}
				items.push(item);
			}
			Ok(items)
		}
	}
	d.deserialize_seq(Bounded::<T, N>(std::marker::PhantomData))
}
impl Reply {
	pub fn into_page(
		self,
		channel: Option<Id>,
		cursor: Option<Id>,
		sort: model::SearchSort,
	) -> Result<SearchPage, &'static str> {
		let total = self.total_results.ok_or("Search result unavailable")?;
		let mut hits = Vec::new();
		for Group(group) in self.messages.ok_or("Missing search messages")?.0 {
			let single = group.len() == 1;
			let mut matches = group
				.into_iter()
				.filter(|m| m.hit == Some(true) || (single && m.hit.is_none()));
			let hit = matches.next().ok_or("Missing search hit")?;
			if matches.next().is_some() {
				return Err("Ambiguous search hit");
			}
			hits.push(hit.into_hit());
		}
		// Keep the order Discord sorted the whole result set in: relevance preserves server order,
		// oldest-first puts the earliest match on top, newest-first puts the latest on top.
		match sort {
			model::SearchSort::Relevant => {}
			model::SearchSort::Oldest => hits.sort_unstable_by_key(|h| h.id),
			model::SearchSort::Newest => hits.sort_unstable_by_key(|h| std::cmp::Reverse(h.id)),
		}
		let page = SearchPage {
			hits,
			total,
			partial: self.doing_deep_historical_index,
			pin_cursor: None,
		};
		if !page.valid(channel, cursor, sort) {
			return Err("Invalid search results");
		}
		Ok(page)
	}
}

impl Hit {
	pub(crate) fn into_hit(mut self) -> SearchHit {
		let snapshot = self.message_snapshots.0.take().filter(|snapshot| {
			self.kind == 0
				&& self.message_reference.as_ref().is_some_and(|r| r.kind == 1)
				&& matches!(snapshot.message.kind, 0 | 19 | 20 | 21 | 23 | 46)
				&& snapshot.message.content.len() <= 64 * 1024
		});
		let forwarded = snapshot.is_some();
		let mut snapshot_flags = None;
		if let Some(crate::Snapshot { message }) = snapshot {
			self.content = message.content;
			self.mentions = message.mentions;
			self.attachments = message.attachments;
			self.embeds = message.embeds;
			self.sticker_items = message.sticker_items;
			self.stickers = message.stickers;
			snapshot_flags = Some(message.flags);
		}
		let reply_to = (!forwarded)
			.then(|| {
				self.message_reference
					.as_ref()
					.filter(|reference| {
						matches!(self.kind, 19 | 23)
							&& self.flags & (1 << 1) == 0
							&& reference.kind == 0
							&& reference.channel_id == Some(self.channel_id)
					})
					.and_then(|reference| reference.message_id)
					.filter(|id| id.0 > 0 && id.0 < self.id.0)
			})
			.flatten();
		let reply_deleted =
			reply_to.is_some() && matches!(self.referenced_message, model::Patch::Null);
		let reply_preview = match (reply_to, self.referenced_message) {
			(Some(target), model::Patch::Value(preview)) => {
				preview.into_model(self.channel_id, target)
			}
			_ => None,
		};
		let mut excerpt = if self.content.len() > 8192 {
			"Message exceeds preview limit - open message to read".into()
		} else {
			self.content
		};
		excerpt.shrink_to_fit();
		let mut mentions: Vec<_> = self
			.mentions
			.0
			.into_iter()
			.map(UserDto::into_model)
			.collect();
		mentions.shrink_to_fit();
		let mut attachments = self.attachments.0;
		attachments.shrink_to_fit();
		let embeds = crate::embeds::bounded(self.embeds.0);
		let mut reactions = self.reactions.0;
		reactions.shrink_to_fit();
		let mut sticker_items = match crate::stickers::preferred(self.sticker_items, self.stickers)
		{
			model::Patch::Value(items) => items.0,
			_ => Vec::new(),
		};
		sticker_items.shrink_to_fit();
		SearchHit {
			id: self.id,
			channel: self.channel_id,
			author: self.author.into_model(),
			mentions,
			excerpt,
			attachments,
			embeds,
			embeds_suppressed: (snapshot_flags.unwrap_or(0) | self.flags) & 4 != 0,
			forwarded,
			reactions,
			sticker_items,
			reply_to,
			reply_deleted,
			reply_preview,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;
	#[test]
	fn search_hits_are_scoped_bounded_and_preserve_rich_text() {
		let hit = |id: u64, channel: u64, content: &str| json!({"id":id.to_string(),"channel_id":channel.to_string(),"author":{"id":"7","username":"Synthetic"},"content":content});
		let decode =
			|value: serde_json::Value| crate::decode::<Reply>(&serde_json::to_vec(&value).unwrap());
		let mut context = hit(2, 1, "context");
		context["hit"] = json!(false);
		let mut matched = hit(3, 1, "hidden ||synthetic spoiler|| <@42>");
		matched["hit"] = json!(true);
		matched["mentions"] = json!([{"id":"42","username":"Mentioned"}]);
		let page = decode(
			json!({"total_results":8,"messages":[[context,matched]],"doing_deep_historical_index":true}),
		)
		.unwrap()
		.into_page(Some(Id(1)), Some(Id(4)), model::SearchSort::Newest)
		.unwrap();
		assert_eq!(page.hits.len(), 1);
		assert_eq!(page.hits[0].id, Id(3));
		assert!(page.partial);
		assert_eq!(page.hits[0].excerpt, "hidden ||synthetic spoiler|| <@42>");
		assert_eq!(page.hits[0].mentions[0].name, "Mentioned");
		for value in [
			json!({"total_results":1}),
			json!({"total_results":1,"messages":[[hit(3,2,"wrong channel")]]}),
			json!({"total_results":2,"messages":[[hit(3,1,"a")],[hit(3,1,"duplicate")]]}),
			json!({"total_results":1,"messages":[[hit(4,1,"outside cursor")]]}),
		] {
			assert!(
				decode(value)
					.unwrap()
					.into_page(Some(Id(1)), Some(Id(4)), model::SearchSort::Newest)
					.is_err()
			);
		}
		assert!(
			decode(json!({"total_results":26,"messages":vec![vec![hit(3,1,"a")];26]})).is_err()
		);
		assert!(decode(json!({"total_results":1,"messages":[vec![hit(3,1,"a");6]]})).is_err());
		let page = decode(json!({"total_results":1,"messages":[[hit(3,1,&"x".repeat(10000))]]}))
			.unwrap()
			.into_page(Some(Id(1)), None, model::SearchSort::Newest)
			.unwrap();
		assert!(page.hits[0].excerpt.contains("exceeds preview limit"));
		assert!(page.bytes() < model::MAX_SEARCH_BYTES);
		assert!(model::valid_search_query("synthetic & ? 日本語"));
		assert!(!model::valid_search_query("\n"));
		assert!(!model::valid_search_query(&"a".repeat(257)));
	}

	/// An oldest-first search keeps Discord's order; relevance preserves service ranking.
	#[test]
	fn oldest_first_newest_first_and_relevance_pages_preserve_expected_order() {
		let hit = |id: u64| json!({"id":id.to_string(),"channel_id":"1","author":{"id":"7","username":"Synthetic"},"content":"m"});
		let reply = || {
			crate::decode::<Reply>(
				&serde_json::to_vec(
					&json!({"total_results":3,"messages":[[hit(6)],[hit(9)],[hit(5)]]}),
				)
				.unwrap(),
			)
			.unwrap()
		};
		let ids = |page: model::SearchPage| page.hits.iter().map(|h| h.id.0).collect::<Vec<_>>();
		assert_eq!(
			ids(reply()
				.into_page(Some(Id(1)), None, model::SearchSort::Oldest)
				.unwrap()),
			[5, 6, 9]
		);
		assert_eq!(
			ids(reply()
				.into_page(Some(Id(1)), None, model::SearchSort::Newest)
				.unwrap()),
			[9, 6, 5]
		);
		assert_eq!(
			ids(reply()
				.into_page(Some(Id(1)), None, model::SearchSort::Relevant)
				.unwrap()),
			[6, 9, 5]
		);
	}

	#[test]
	fn search_hits_parse_suppressed_flags_forwarded_snapshots_and_large_embed_pages() {
		let suppressed = json!({
			"id": "10",
			"channel_id": "1",
			"author": {"id": "7", "username": "Synthetic"},
			"content": "https://example.com",
			"flags": 4,
			"embeds": [{"title": "Suppressed"}],
			"reactions": [{"emoji": {"name": "🔥"}, "count": 3, "me": true}],
			"sticker_items": [{"id": "55", "name": "Wave", "format_type": 1}]
		});
		let forwarded = json!({
			"id": "11",
			"channel_id": "1",
			"author": {"id": "7", "username": "Synthetic"},
			"type": 0,
			"content": "",
			"flags": 0,
			"message_reference": {"type": 1, "channel_id": "9", "message_id": "1"},
			"message_snapshots": [{
				"message": {
					"content": "Forwarded snapshot text",
					"embeds": [{"title": "Forwarded card"}],
					"flags": 4
				}
			}]
		});
		let page = crate::decode::<Reply>(
			&serde_json::to_vec(&json!({
				"total_results": 2,
				"messages": [[suppressed], [forwarded]]
			}))
			.unwrap(),
		)
		.unwrap()
		.into_page(Some(Id(1)), None, model::SearchSort::Oldest)
		.unwrap();
		assert_eq!(page.hits.len(), 2);
		assert!(page.hits[0].embeds_suppressed);
		assert!(!page.hits[0].forwarded);
		assert_eq!(page.hits[0].reactions.len(), 1);
		assert_eq!(page.hits[0].sticker_items.len(), 1);
		assert!(page.hits[1].forwarded);
		assert!(page.hits[1].embeds_suppressed);
		assert_eq!(page.hits[1].excerpt, "Forwarded snapshot text");
		assert_eq!(page.hits[1].embeds.len(), 1);
		assert_eq!(
			page.hits[1].embeds[0].title.as_deref(),
			Some("Forwarded card")
		);
		// 25 rich-embed hits must fit within MAX_SEARCH_BYTES without double-counting size_of.
		let rich_hits: Vec<_> = (1..=25u64)
			.map(|id| {
				vec![json!({
					"id": id.to_string(),
					"channel_id": "1",
					"author": {"id": "7", "username": "Bot"},
					"content": "Pinned announcement",
					"embeds": [{
						"title": "Announcement",
						"description": "a".repeat(3000),
						"fields": [{"name": "Detail", "value": "b".repeat(500), "inline": true}]
					}]
				})]
			})
			.collect();
		let rich_page = crate::decode::<Reply>(
			&serde_json::to_vec(&json!({"total_results": 25, "messages": rich_hits})).unwrap(),
		)
		.unwrap()
		.into_page(Some(Id(1)), None, model::SearchSort::Newest)
		.unwrap();
		assert_eq!(rich_page.hits.len(), 25);
		assert!(rich_page.bytes() <= model::MAX_SEARCH_BYTES);

		let forwarded_legacy = json!({
			"total_results": 1,
			"doing_deep_historical_index": null,
			"messages": [[{
				"id": "12",
				"channel_id": "1",
				"author": {"id": "7", "username": "Synthetic"},
				"type": null,
				"content": null,
				"flags": null,
				"message_reference": {"type": 1, "channel_id": "9", "message_id": "1"},
				"message_snapshots": [{
					"message": {
						"type": null,
						"content": null,
						"flags": null,
						"stickers": [{"id": "77", "name": "Legacy", "format_type": 1}]
					}
				}]
			}]]
		});
		let legacy_page = crate::decode::<Reply>(&serde_json::to_vec(&forwarded_legacy).unwrap())
			.unwrap()
			.into_page(Some(Id(1)), None, model::SearchSort::Newest)
			.unwrap();
		assert!(legacy_page.hits[0].forwarded);
		assert_eq!(legacy_page.hits[0].sticker_items.len(), 1);
		assert_eq!(legacy_page.hits[0].sticker_items[0].id, Id(77));
	}
}
