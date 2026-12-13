use crate::Id;

pub const SEARCH_PAGE_SIZE: usize = 25;
/// Maximum offset accepted by the unofficial normal-client search route.
pub const MAX_SEARCH_OFFSET: u32 = 9_975;
pub const MAX_SEARCH_BYTES: usize = 1024 * 1024;
pub fn valid_search_query(query: &str) -> bool {
	!query.trim().is_empty()
		&& query.len() <= 1024
		&& query.chars().count() <= 256
		&& !query.chars().any(char::is_control)
}
/// Bounded query tokens shared by the UI, offline demo and HTTP adapter.
pub type SearchTerms = (String, Vec<(&'static str, String)>);

pub fn search_terms(query: &str) -> Result<SearchTerms, &'static str> {
	if !valid_search_query(query) {
		return Err("Enter a search of at most 256 characters.");
	}
	let mut content = Vec::new();
	let mut filters = Vec::new();
	for token in query.split_whitespace() {
		let Some((key, value)) = token.split_once(':') else {
			content.push(token);
			continue;
		};
		let parameter = match key {
			"from" | "mentions" | "in" | "before_id" | "after_id" => {
				if value.parse::<u64>().ok().is_none_or(|id| id == 0) {
					return Err(if key == "in" {
						"Choose a channel from the suggestions."
					} else {
						"Choose a user or enter a valid numeric ID."
					});
				}
				match key {
					"from" => "author_id",
					"mentions" => "mentions",
					"in" => "channel_id",
					"before_id" => "max_id",
					_ => "min_id",
				}
			}
			"has" => {
				if !matches!(
					value,
					"link"
						| "embed" | "file" | "image"
						| "video" | "sound"
						| "poll" | "sticker"
						| "forward"
				) {
					return Err(
						"Choose image, video, link, file, embed, sound, poll, sticker or forward.",
					);
				}
				"has"
			}
			"author_type" => {
				if !matches!(value, "user" | "bot" | "webhook") {
					return Err("Choose user, bot or webhook.");
				}
				"author_type"
			}
			"pinned" => {
				if !matches!(value, "true" | "false") {
					return Err("Choose true or false for Pinned.");
				}
				"pinned"
			}
			_ => {
				content.push(token);
				continue;
			}
		};
		if filters.len() >= 16 {
			return Err("Use at most 16 search filters.");
		}
		// Unofficial: Discord's search names forwarded messages `snapshot`.
		let value = if (parameter, value) == ("has", "forward") {
			"snapshot"
		} else {
			value
		};
		filters.push((parameter, value.to_owned()));
	}
	let content = if filters.is_empty() {
		query.to_owned()
	} else {
		content.join(" ")
	};
	Ok((content, filters))
}
/// Sort order for conversation and server searches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchSort {
	#[default]
	Newest,
	Oldest,
	/// Unofficial normal-client relevance sort (`sort_by=relevance&sort_order=desc`).
	Relevant,
}

pub struct SearchHit {
	pub id: Id,
	pub channel: Id,
	pub author: crate::User,
	pub mentions: Vec<crate::User>,
	pub excerpt: String,
	/// Media shown under the excerpt, bounded like message attachments.
	pub attachments: Vec<crate::Attachment>,
	pub embeds: Vec<crate::Embed>,
	pub embeds_suppressed: bool,
	pub forwarded: bool,
	pub reactions: Vec<crate::Reaction>,
	pub sticker_items: Vec<crate::Sticker>,
	pub reply_to: Option<Id>,
	pub reply_deleted: bool,
	pub reply_preview: Option<Box<crate::ReplyPreview>>,
}
pub struct SearchPage {
	pub hits: Vec<SearchHit>,
	pub total: u64,
	pub partial: bool,
	/// Oldest pin timestamp in nanoseconds, only when more pins are available.
	pub pin_cursor: Option<i128>,
}
impl SearchPage {
	pub fn bytes(&self) -> usize {
		self.hits.capacity() * size_of::<SearchHit>()
			+ self
				.hits
				.iter()
				.map(|h| {
					h.author.heap_bytes()
						+ crate::mention_bytes(&h.mentions)
						+ h.excerpt.capacity()
						// Attachment::bytes and Embed::bytes already include size_of::<T>() for
						// live elements; add only unused vector capacity here to avoid double counting.
						+ h.attachments.capacity().saturating_sub(h.attachments.len())
							* size_of::<crate::Attachment>()
						+ h.attachments
							.iter()
							.map(crate::Attachment::bytes)
							.sum::<usize>()
						+ h.embeds.capacity().saturating_sub(h.embeds.len())
							* size_of::<crate::Embed>()
						+ h.embeds.iter().map(crate::Embed::bytes).sum::<usize>()
						+ h.reactions.capacity().saturating_sub(h.reactions.len())
							* size_of::<crate::Reaction>()
						+ crate::reaction_bytes(&h.reactions)
						+ crate::sticker_bytes(&h.sticker_items)
						+ h.reply_preview.as_ref().map_or(0, |p| p.bytes())
				})
				.sum::<usize>()
	}
	/// `channel` is `None` for a server-wide search, whose hits may come from any channel.
	/// Hits follow the requested order: newest first, oldest first, or relevance order.
	/// A `cursor` page continues past that message for timestamp-sorted searches.
	pub fn valid(&self, channel: Option<Id>, cursor: Option<Id>, sort: SearchSort) -> bool {
		self.valid_hits(channel)
			&& self.pin_cursor.is_none()
			&& match sort {
				SearchSort::Relevant => cursor.is_none(),
				SearchSort::Oldest => {
					self.hits.iter().all(|h| cursor.is_none_or(|c| h.id > c))
						&& self.hits.windows(2).all(|w| w[0].id < w[1].id)
				}
				SearchSort::Newest => {
					self.hits.iter().all(|h| cursor.is_none_or(|c| h.id < c))
						&& self.hits.windows(2).all(|w| w[0].id > w[1].id)
				}
			}
	}
	/// Pin order follows pin time, not message creation time.
	pub fn valid_pins(&self, channel: Id) -> bool {
		self.valid_hits(Some(channel))
	}
	fn valid_hits(&self, channel: Option<Id>) -> bool {
		self.hits.len() <= SEARCH_PAGE_SIZE
			&& self.bytes() <= MAX_SEARCH_BYTES
			&& self.hits.iter().all(|h| {
				h.id.0 > 0
					&& h.channel.0 > 0
					&& channel.is_none_or(|channel| h.channel == channel)
					&& h.author.name.len() <= 512
					&& crate::valid_mentions(&h.mentions)
					&& crate::valid_attachments(&h.attachments)
					&& crate::valid_embeds(&h.embeds)
					&& crate::valid_reactions(&h.reactions)
					&& crate::valid_stickers(&h.sticker_items, crate::MAX_MESSAGE_STICKERS)
					&& h.excerpt.len() <= 8192
			}) && self
			.hits
			.iter()
			.enumerate()
			.all(|(i, h)| self.hits[..i].iter().all(|other| other.id != h.id))
	}
}

#[cfg(test)]
mod tests {
	#[test]
	fn forwards_polls_and_stickers_are_message_types() {
		let (_, filters) = super::search_terms("has:forward has:poll has:sticker").unwrap();
		assert_eq!(
			filters,
			[
				("has", "snapshot".to_owned()),
				("has", "poll".to_owned()),
				("has", "sticker".to_owned())
			]
		);
		assert!(super::search_terms("has:nothing").is_err());
	}
}
