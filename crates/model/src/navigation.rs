//! Server/channel navigation records and sparse patches.
use super::{
	CustomEmoji, Embed, Id, Patch, Sticker, User, custom_emoji_bytes, forum, sticker_bytes,
	valid_avatar_hash,
};

/// Untrusted presentation hints, never evidence of current membership or permissions.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExpressionCatalog {
	pub guild: Id,
	pub emojis: Option<Vec<CustomEmoji>>,
	pub stickers: Option<Vec<Sticker>>,
}
impl ExpressionCatalog {
	pub fn bytes(&self) -> usize {
		self.emojis.as_ref().map_or(0, custom_emoji_bytes)
			+ self.stickers.as_ref().map_or(0, sticker_bytes)
			+ size_of::<Self>()
	}
	pub fn valid(&self) -> bool {
		self.guild.0 != 0
			&& self.emojis.as_ref().is_none_or(|emojis| {
				crate::valid_custom_emojis(emojis)
					&& emojis
						.iter()
						.all(|emoji| !emoji.available && !emoji.managed && emoji.roles.is_none())
			}) && self.stickers.as_ref().is_none_or(|stickers| {
			crate::valid_stickers(stickers, crate::MAX_GUILD_STICKERS)
				&& stickers
					.iter()
					.all(|sticker| sticker.guild_id == Some(self.guild) && !sticker.available)
		}) && self.bytes() <= 768 * 1024
	}
}

#[derive(Clone)]
pub struct InvitePreview {
	pub guild: Id,
	pub embed: Embed,
}

impl InvitePreview {
	pub fn bytes(&self) -> usize {
		size_of::<Self>() - size_of::<Embed>() + self.embed.bytes()
	}
}

#[derive(Clone, PartialEq, Eq)]
pub struct Guild {
	/// Service default: 0 = all messages, 1 = mentions; absent/invalid stays unknown.
	pub default_message_notifications: Option<u8>,
	pub stickers: Option<Vec<Sticker>>,
	pub emojis: Option<Vec<CustomEmoji>>,
	pub id: Id,
	pub name: String,
	pub icon: Option<String>,
}

impl Guild {
	pub fn bytes(&self) -> usize {
		std::mem::size_of::<Self>()
			+ self.name.capacity()
			+ self.icon.as_ref().map_or(0, String::capacity)
			+ self.emojis.as_ref().map_or(0, custom_emoji_bytes)
			+ self.stickers.as_ref().map_or(0, sticker_bytes)
	}
	pub fn icon_key(&self) -> Option<String> {
		self.icon
			.as_deref()
			.filter(|hash| valid_avatar_hash(hash))
			.map(|hash| format!("guild-{}-{hash}", self.id))
	}
}

/// Compact bitflags projected from a guild's `features` array on READY/GUILD_UPDATE.
pub const GUILD_FEATURE_COMMUNITY: u32 = 1 << 0;
pub const GUILD_FEATURE_NEWS: u32 = 1 << 1;
pub const GUILD_FEATURE_VIP_REGIONS: u32 = 1 << 2;
pub const GUILD_FEATURE_BANNER: u32 = 1 << 3;
pub const GUILD_FEATURE_ANIMATED_BANNER: u32 = 1 << 4;
pub const GUILD_FEATURE_INVITE_SPLASH: u32 = 1 << 5;
pub const GUILD_FEATURE_VANITY_URL: u32 = 1 << 6;
pub const GUILD_FEATURE_SERVER_GUIDE: u32 = 1 << 7;
pub const GUILD_FEATURE_PREMIUM_TIER_3_OVERRIDE: u32 = 1 << 8;

/// Project a Discord `features` string slice into compact [`GUILD_FEATURE_*`] bits.
pub fn guild_features_mask<'a>(features: impl IntoIterator<Item = &'a str>) -> u32 {
	let mut mask = 0u32;
	for feature in features {
		mask |= match feature {
			"COMMUNITY" => GUILD_FEATURE_COMMUNITY,
			"NEWS" => GUILD_FEATURE_NEWS,
			"VIP_REGIONS" => GUILD_FEATURE_VIP_REGIONS,
			"BANNER" => GUILD_FEATURE_BANNER,
			"ANIMATED_BANNER" => GUILD_FEATURE_ANIMATED_BANNER,
			"INVITE_SPLASH" => GUILD_FEATURE_INVITE_SPLASH,
			"VANITY_URL" => GUILD_FEATURE_VANITY_URL,
			"GUILD_SERVER_GUIDE" => GUILD_FEATURE_SERVER_GUIDE,
			"PREMIUM_TIER_3_OVERRIDE" => GUILD_FEATURE_PREMIUM_TIER_3_OVERRIDE,
			_ => 0,
		};
	}
	mask
}

#[derive(Clone)]
pub struct GuildPatch {
	pub banner: Patch<String>,
	pub boost_count: Patch<u32>,
	pub boost_tier: Patch<u8>,
	pub boost_progress_visible: Patch<bool>,
	pub boost_tier_override: Patch<bool>,
	pub boost_game_servers: Patch<bool>,
	pub features_mask: Patch<u32>,
	pub default_message_notifications: Patch<u8>,
	pub id: Id,
	pub name: Patch<String>,
	pub icon: Patch<String>,
}

/// Maximum Unicode scalar values retained for a channel topic.
pub const MAX_CHANNEL_TOPIC_CHARS: usize = 1024;
/// Documented Discord maximum slowmode interval (6 hours).
pub const MAX_SLOWMODE_SECONDS: u32 = 21_600;
/// Documented Discord maximum voice/stage user limit (99 voice, 10,000 stage).
pub const MAX_USER_LIMIT: u32 = 10_000;

#[derive(Clone, PartialEq, Eq)]
pub struct Channel {
	/// Group DM icon hash; absent for groups using the default icon.
	pub icon: Option<String>,
	pub last_message: Option<Id>,
	pub id: Id,
	pub guild: Option<Id>,
	pub parent_id: Option<Id>,
	pub position: i32,
	pub name: String,
	/// Channel topic for text, announcement, forum, or media channels; bounded to 1024 chars.
	pub topic: Option<String>,
	/// Documented per-user slowmode cooldown in seconds (0 = disabled, max 21,600).
	pub rate_limit_per_user: u32,
	/// Documented voice/stage channel user limit (0 = unlimited, max 10,000).
	pub user_limit: u32,
	/// Documented age-restricted (NSFW) channel flag.
	pub nsfw: bool,
	/// Documented timestamp of the most recently pinned message in nanoseconds since Unix epoch.
	pub last_pin_timestamp: Option<i128>,
	pub kind: u8,
	pub recipients: Vec<User>,
	/// Unofficial service member-list identity; absent when permission metadata is missing.
	pub member_list_id: Option<String>,
	/// Thread reply count reported by the service; None for non-threads or unknown.
	pub message_count: Option<u32>,
	/// Forum tags offered by a forum or media channel, or applied to one of its posts.
	pub tags: Option<Box<forum::Tags>>,
}

/// Documented Discord channel flag: thread/forum post is pinned to the top of its parent forum.
pub const CHANNEL_FLAG_PINNED: u64 = 1 << 1;

impl Channel {
	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ self.name.capacity()
			+ self.topic.as_ref().map_or(0, String::capacity)
			+ self.tags.as_ref().map_or(0, |tags| tags.bytes())
			+ self.icon.as_ref().map_or(0, String::capacity)
			+ self.member_list_id.as_ref().map_or(0, String::capacity)
			+ self.recipients.capacity() * size_of::<User>()
			+ self.recipients.iter().map(User::heap_bytes).sum::<usize>()
	}
	pub fn supports_text(&self) -> bool {
		matches!(self.kind, 0..=3 | 5 | 10..=12)
	}
	pub fn is_pinned(&self) -> bool {
		self.tags.as_deref().is_some_and(|tags| tags.pinned)
	}
}

#[derive(Clone)]
pub struct ChannelPatch {
	pub icon: Patch<String>,
	pub last_message: Patch<Id>,
	pub id: Id,
	pub name: Patch<String>,
	pub topic: Patch<String>,
	pub rate_limit_per_user: Patch<u32>,
	pub user_limit: Patch<u32>,
	pub nsfw: Patch<bool>,
	pub last_pin_timestamp: Patch<i128>,
	pub parent_id: Patch<Id>,
	pub position: Patch<i32>,
	pub kind: Patch<u8>,
	pub message_count: Patch<u32>,
	/// Channel updates carry whole objects, so present tags replace the known ones.
	pub tags: Patch<Box<forum::Tags>>,
}
