//! Message records, sparse patches and retained-byte accounting.
use super::{
	Attachment, Component, Deserialize, Embed, ExtraContent, ExtraContentPatch, Id,
	MAX_MENTION_ROLES, Patch, Reaction, ReplyPreview, Serialize, Sticker, SystemMessage, User,
	attachment_bytes, component_bytes, embed_bytes, mention_bytes, polls, reaction_bytes,
	sticker_bytes, system_messages,
};

/// The command invocation that produced an application response message.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interaction {
	pub user: User,
	/// Bounded command name without the leading slash; empty when the service omitted it.
	#[serde(default)]
	pub command: String,
}

impl Interaction {
	pub fn heap_bytes(&self) -> usize {
		size_of::<Self>() + self.user.heap_bytes() + self.command.capacity()
	}
}

/// Origin metadata carried by a forwarded message snapshot (`message_reference` + snapshot).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ForwardOrigin {
	pub guild_id: Option<Id>,
	pub channel_id: Option<Id>,
	pub message_id: Option<Id>,
	pub timestamp: Option<i128>,
	pub edited_at: Option<i128>,
}

/// Maximum participants retained on a call history (`kind: 3`) message.
pub const MAX_CALL_PARTICIPANTS: usize = 64;

/// Call metadata carried by a Discord `CALL` (`kind: 3`) system message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallInfo {
	pub participants: Vec<Id>,
	/// Timestamp when the call ended, in nanoseconds since the Unix epoch; `None` while active.
	pub ended_at: Option<i128>,
}

impl CallInfo {
	pub fn bytes(&self) -> usize {
		size_of::<Self>() + self.participants.capacity() * size_of::<Id>()
	}

	/// Elapsed seconds between the call-start message snowflake and `ended_at`.
	pub fn duration_seconds(&self, started_message_id: Id) -> Option<u64> {
		let ended = self.ended_at?;
		let started_ms = (started_message_id.0 >> 22).saturating_add(1_420_070_400_000);
		let started_ns = i128::from(started_ms) * 1_000_000;
		let delta_ns = ended.saturating_sub(started_ns).max(0);
		Some((delta_ns / 1_000_000_000) as u64)
	}

	/// True when the call ended without the local user joining (and the local user did not start it).
	pub fn is_missed(&self, author: Id, me: Option<Id>) -> bool {
		if self.ended_at.is_none() {
			return false;
		}
		match me {
			Some(me) if me != author => !self.participants.contains(&me),
			_ => self.participants.len() <= 1,
		}
	}
}

#[derive(Clone, PartialEq, Eq)]
pub struct Message {
	pub poll: Option<Box<polls::Poll>>,
	pub sticker_items: Vec<Sticker>,
	/// Original outer message flags, retained for interaction submissions.
	pub flags: u64,
	pub ephemeral: bool,
	pub components: Vec<Component>,
	pub application_id: Option<Id>,
	/// Last known counts. None means they have not been loaded yet.
	pub reactions: Option<Vec<Reaction>>,
	pub id: Id,
	pub channel: Id,
	pub author: User,
	/// Role membership supplied with this message.
	pub author_roles: Vec<Id>,
	/// Guild nickname supplied with this message.
	pub author_nick: Option<String>,
	pub content: String,
	pub mentions: Vec<User>,
	/// Session-only service notification metadata; never inferred from message text.
	pub mention_roles: Vec<Id>,
	pub mention_everyone: bool,
	pub suppress_notifications: bool,
	/// Documented Discord message `tts` flag for text-to-speech playback scope.
	pub tts: bool,
	pub edited: bool,
	pub edited_at: Option<i128>,
	pub revision: u64,
	pub nonce: Option<String>,
	/// The replied-to message, or the closed poll of a poll result (type 46).
	pub reply_to: Option<Id>,
	/// Bounded original-message summary supplied by the service; never persisted.
	pub reply_preview: Option<Box<ReplyPreview>>,
	/// Discord message type; 255 denotes an unknown legacy cached type.
	pub kind: u8,
	/// The service explicitly returned a null referenced message, not an unresolved preview.
	pub reply_deleted: bool,
	/// Body is the immutable snapshot attached to a forwarded message.
	pub forwarded: bool,
	/// Session-only forwarded snapshot origin metadata; absent for non-forwarded or cached rows.
	pub forward_origin: Option<Box<ForwardOrigin>>,
	/// Session-only call history metadata for `kind: 3` (`CALL`) messages.
	pub call: Option<Box<CallInfo>>,
	/// The application command invocation this message answers.
	pub interaction: Option<Box<Interaction>>,
	pub unsupported: bool,
	pub extra_content: ExtraContent,
	pub embeds: Vec<Embed>,
	pub embeds_suppressed: bool,
	pub attachments: Vec<Attachment>,
}

impl Message {
	/// A plain-text description, separate from the original service content.
	pub fn system_summary(&self) -> Option<String> {
		self.system_message().map(|system| system.summary())
	}

	/// Styled runs describing a service-generated message, or `None` for user content.
	pub fn system_message(&self) -> Option<SystemMessage> {
		system_messages::describe(self)
	}

	/// Whether the service, not a user, generated this message.
	pub fn is_system(&self) -> bool {
		system_messages::is_system(self.kind)
	}

	pub fn display_text(&self) -> std::borrow::Cow<'_, str> {
		match self.system_message() {
			Some(system) if system.content_shown || self.content.is_empty() => {
				system.summary().into()
			}
			Some(system) => format!("{}\n{}", system.summary(), self.content).into(),
			None => self.content.as_str().into(),
		}
	}

	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ self.poll.as_ref().map_or(0, |poll| poll.bytes())
			+ self
				.reply_preview
				.as_ref()
				.map_or(0, |preview| preview.bytes())
			+ self
				.forward_origin
				.as_ref()
				.map_or(0, |_| size_of::<ForwardOrigin>())
			+ self.call.as_ref().map_or(0, |call| call.bytes())
			+ self.reactions.as_ref().map_or(0, |r| {
				reaction_bytes(r) + r.capacity().saturating_sub(r.len()) * size_of::<Reaction>()
			}) + self.content.capacity()
			+ self.author.heap_bytes()
			+ self.interaction.as_ref().map_or(0, |i| i.heap_bytes())
			+ self.author_nick.as_ref().map_or(0, String::capacity)
			+ self.author_roles.capacity() * size_of::<Id>()
			+ mention_bytes(&self.mentions)
			+ self.mention_roles.capacity() * size_of::<Id>()
			+ self.nonce.as_ref().map_or(0, String::capacity)
			+ attachment_bytes(&self.attachments)
			+ self
				.attachments
				.capacity()
				.saturating_sub(self.attachments.len())
				* size_of::<Attachment>()
			+ sticker_bytes(&self.sticker_items)
			+ component_bytes(&self.components)
			+ embed_bytes(&self.embeds)
			+ self.embeds.capacity().saturating_sub(self.embeds.len()) * size_of::<Embed>()
	}
}

pub fn valid_mention_roles(roles: &Vec<Id>) -> bool {
	roles.len() <= MAX_MENTION_ROLES
		&& roles.capacity() <= MAX_MENTION_ROLES
		&& roles
			.iter()
			.enumerate()
			.all(|(index, id)| id.0 != 0 && !roles[..index].contains(id))
}

#[derive(Clone)]
pub struct MessagePatch {
	pub poll: Patch<Option<Box<polls::Poll>>>,
	pub sticker_items: Patch<Vec<Sticker>>,
	pub flags: Patch<u64>,
	pub components: Patch<Vec<Component>>,
	pub application_id: Patch<Id>,
	pub extra_content: ExtraContentPatch,
	pub reactions: Patch<Vec<Reaction>>,
	pub id: Id,
	pub channel: Id,
	pub content: Patch<String>,
	pub mentions: Patch<Vec<User>>,
	pub edited: Patch<i128>,
	pub call: Patch<Box<CallInfo>>,
	pub embeds: Patch<Vec<Embed>>,
	pub embeds_suppressed: Patch<bool>,
	pub attachments: Patch<Vec<Attachment>>,
}

impl MessagePatch {
	/// True when a partial `MESSAGE_UPDATE` changes only embed or flag state (such as a link
	/// unfurl or `SUPPRESS_EMBEDS`), leaving message text, mentions, attachments, and structure
	/// untouched.
	pub fn is_embed_only(&self) -> bool {
		matches!(self.content, Patch::Absent)
			&& matches!(self.mentions, Patch::Absent)
			&& matches!(self.attachments, Patch::Absent)
			&& matches!(self.poll, Patch::Absent)
			&& matches!(self.sticker_items, Patch::Absent)
			&& matches!(self.components, Patch::Absent)
			&& matches!(self.application_id, Patch::Absent)
			&& matches!(self.reactions, Patch::Absent)
			&& matches!(self.call, Patch::Absent)
			&& !matches!(self.edited, Patch::Value(_))
			&& (!matches!(self.embeds, Patch::Absent)
				|| !matches!(self.embeds_suppressed, Patch::Absent)
				|| !matches!(self.flags, Patch::Absent))
	}
}
