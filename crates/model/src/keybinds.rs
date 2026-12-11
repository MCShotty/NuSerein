//! Device-local keyboard bindings shared by the settings UI and native host.

const MAX_KEY_NAME_BYTES: usize = 24;

pub const PRIMARY: u8 = 1;
pub const SHIFT: u8 = 2;
pub const ALT: u8 = 4;
pub const CTRL: u8 = 8;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct KeyChord {
	/// An egui logical key name, for example `K`, `Slash`, or `ArrowUp`.
	pub key: String,
	/// A bounded bitset of [`PRIMARY`], [`SHIFT`], [`ALT`], and [`CTRL`].
	pub modifiers: u8,
}

impl Default for KeyChord {
	fn default() -> Self {
		Self {
			key: "V".into(),
			modifiers: 0,
		}
	}
}

impl KeyChord {
	pub fn new(key: &str, modifiers: u8) -> Self {
		Self {
			key: key.into(),
			modifiers,
		}
	}

	pub fn empty() -> Self {
		Self {
			key: String::new(),
			modifiers: 0,
		}
	}

	pub fn is_empty(&self) -> bool {
		self.key.is_empty()
	}

	pub fn is_valid(&self) -> bool {
		!self.key.is_empty()
			&& self.key.len() <= MAX_KEY_NAME_BYTES
			&& self.key.bytes().all(|byte| byte.is_ascii_alphanumeric())
			&& self.modifiers & !(PRIMARY | SHIFT | ALT | CTRL) == 0
	}
}

/// Mouse buttons a binding may use. Left and right click stay reserved for ordinary pointing.
pub fn is_mouse_button(name: &str) -> bool {
	matches!(name, "MouseMiddle" | "MouseExtra1" | "MouseExtra2")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeybindAction {
	ShowShortcuts,
	SwitchConversation,
	SearchConversation,
	NextChannel,
	PreviousChannel,
	NextServer,
	PreviousServer,
	NavigateBack,
	NavigateForward,
	NextUnreadConversation,
	PreviousUnreadConversation,
	NextUnreadMention,
	PreviousUnreadMention,
	JumpToUnread,
	MarkChannelRead,
	MarkServerRead,
	TogglePins,
	ToggleMembers,
	ToggleInbox,
	OpenSettings,
	CloseOverlay,
	SendMessage,
	InsertNewLine,
	EditLastMessage,
	Bold,
	Italic,
	Underline,
	Strikethrough,
	InlineCode,
	CodeBlock,
	Spoiler,
	PushToTalk,
	PushToTalkPriority,
	PushToMute,
	ToggleMute,
	ToggleDeafen,
	ReturnToVoice,
	ToggleCamera,
	ToggleScreenShare,
	DisconnectVoice,
	ToggleSoundboard,
	CopyIssueDiagnostics,
}

impl KeybindAction {
	pub const ALL: [Self; 42] = [
		Self::ShowShortcuts,
		Self::SwitchConversation,
		Self::SearchConversation,
		Self::NextChannel,
		Self::PreviousChannel,
		Self::NextServer,
		Self::PreviousServer,
		Self::NavigateBack,
		Self::NavigateForward,
		Self::NextUnreadConversation,
		Self::PreviousUnreadConversation,
		Self::NextUnreadMention,
		Self::PreviousUnreadMention,
		Self::JumpToUnread,
		Self::MarkChannelRead,
		Self::MarkServerRead,
		Self::TogglePins,
		Self::ToggleMembers,
		Self::ToggleInbox,
		Self::OpenSettings,
		Self::CloseOverlay,
		Self::SendMessage,
		Self::InsertNewLine,
		Self::EditLastMessage,
		Self::Bold,
		Self::Italic,
		Self::Underline,
		Self::Strikethrough,
		Self::InlineCode,
		Self::CodeBlock,
		Self::Spoiler,
		Self::PushToTalk,
		Self::PushToTalkPriority,
		Self::PushToMute,
		Self::ToggleMute,
		Self::ToggleDeafen,
		Self::ReturnToVoice,
		Self::ToggleCamera,
		Self::ToggleScreenShare,
		Self::DisconnectVoice,
		Self::ToggleSoundboard,
		Self::CopyIssueDiagnostics,
	];

	pub const fn label(self) -> &'static str {
		match self {
			Self::ShowShortcuts => "Show Keyboard Shortcuts List",
			Self::SwitchConversation => "Switch Conversation",
			Self::SearchConversation => "Search Current Conversation",
			Self::NextChannel => "Next Channel",
			Self::PreviousChannel => "Previous Channel",
			Self::NextServer => "Next Server",
			Self::PreviousServer => "Previous Server",
			Self::NavigateBack => "Navigate Back",
			Self::NavigateForward => "Navigate Forward",
			Self::NextUnreadConversation => "Next Unread Conversation",
			Self::PreviousUnreadConversation => "Previous Unread Conversation",
			Self::NextUnreadMention => "Next Unread Mention",
			Self::PreviousUnreadMention => "Previous Unread Mention",
			Self::JumpToUnread => "Jump to First Unread",
			Self::MarkChannelRead => "Mark Channel as Read",
			Self::MarkServerRead => "Mark Server as Read",
			Self::TogglePins => "Toggle Pinned Messages",
			Self::ToggleMembers => "Toggle Member List",
			Self::ToggleInbox => "Toggle Inbox",
			Self::OpenSettings => "Open User Settings",
			Self::CloseOverlay => "Close Settings or Dialog",
			Self::SendMessage => "Send Message",
			Self::InsertNewLine => "Insert New Line",
			Self::EditLastMessage => "Edit Last Editable Message",
			Self::Bold => "Bold",
			Self::Italic => "Italic",
			Self::Underline => "Underline",
			Self::Strikethrough => "Strikethrough",
			Self::InlineCode => "Inline Code",
			Self::CodeBlock => "Code Block",
			Self::Spoiler => "Spoiler",
			Self::PushToTalk => "Push to Talk",
			Self::PushToTalkPriority => "Push to Talk (Priority)",
			Self::PushToMute => "Push to Mute",
			Self::ToggleMute => "Toggle Mute",
			Self::ToggleDeafen => "Toggle Deafen",
			Self::ReturnToVoice => "Return to Active Voice Channel",
			Self::ToggleCamera => "Toggle Camera",
			Self::ToggleScreenShare => "Toggle Screen Share",
			Self::DisconnectVoice => "Disconnect from Voice",
			Self::ToggleSoundboard => "Toggle Soundboard",
			Self::CopyIssueDiagnostics => "Copy Issue Diagnostics",
		}
	}

	/// Actions that may stay unassigned (cleared to an empty key).
	/// Sending messages and closing overlays remain required to avoid UI lockout.
	pub const fn is_optional(self) -> bool {
		!matches!(self, Self::SendMessage | Self::CloseOverlay)
	}

	/// `CloseOverlay` and `MarkChannelRead` intentionally share `Escape`: `CloseOverlay` consumes
	/// `Escape` whenever any modal, popover, inline edit, or search overlay is open, while
	/// `MarkChannelRead` acts only as the fallback when nothing else consumes `Escape`.
	pub const fn allows_shared_chord(self, other: Self) -> bool {
		matches!(
			(self, other),
			(Self::CloseOverlay, Self::MarkChannelRead)
				| (Self::MarkChannelRead, Self::CloseOverlay)
		)
	}

	pub const fn is_global(self) -> bool {
		matches!(
			self,
			Self::PushToTalk
				| Self::PushToTalkPriority
				| Self::PushToMute
				| Self::ToggleMute
				| Self::ToggleDeafen
		)
	}
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Keybinds {
	pub global_enabled: bool,
	pub show_shortcuts: KeyChord,
	pub switch_conversation: KeyChord,
	pub search_conversation: KeyChord,
	pub next_channel: KeyChord,
	pub previous_channel: KeyChord,
	pub next_server: KeyChord,
	pub previous_server: KeyChord,
	pub navigate_back: KeyChord,
	pub navigate_forward: KeyChord,
	pub next_unread_conversation: KeyChord,
	pub previous_unread_conversation: KeyChord,
	pub next_unread_mention: KeyChord,
	pub previous_unread_mention: KeyChord,
	pub jump_to_unread: KeyChord,
	pub mark_channel_read: KeyChord,
	pub mark_server_read: KeyChord,
	pub toggle_pins: KeyChord,
	pub toggle_members: KeyChord,
	pub toggle_inbox: KeyChord,
	pub open_settings: KeyChord,
	pub close_overlay: KeyChord,
	pub send_message: KeyChord,
	pub insert_new_line: KeyChord,
	pub edit_last_message: KeyChord,
	pub bold: KeyChord,
	pub italic: KeyChord,
	pub underline: KeyChord,
	pub strikethrough: KeyChord,
	pub inline_code: KeyChord,
	pub code_block: KeyChord,
	pub spoiler: KeyChord,
	pub push_to_talk: KeyChord,
	/// Unassigned by default; transmits with Priority Speaker flag when permitted.
	pub push_to_talk_priority: KeyChord,
	/// Unassigned by default, like [`Self::copy_issue_diagnostics`].
	pub push_to_mute: KeyChord,
	pub toggle_mute: KeyChord,
	pub toggle_deafen: KeyChord,
	/// Unassigned by default; remappable in Settings -> Keybinds.
	pub return_to_voice: KeyChord,
	pub toggle_camera: KeyChord,
	pub toggle_screen_share: KeyChord,
	pub disconnect_voice: KeyChord,
	pub toggle_soundboard: KeyChord,
	/// Unassigned by default; the empty key is valid only for optional actions.
	pub copy_issue_diagnostics: KeyChord,
}

impl Default for Keybinds {
	fn default() -> Self {
		Self {
			global_enabled: true,
			show_shortcuts: KeyChord::new("Slash", PRIMARY),
			switch_conversation: KeyChord::new("K", PRIMARY),
			search_conversation: KeyChord::new("F", PRIMARY),
			next_channel: KeyChord::new("ArrowDown", ALT),
			previous_channel: KeyChord::new("ArrowUp", ALT),
			next_server: KeyChord::new("ArrowDown", PRIMARY | ALT),
			previous_server: KeyChord::new("ArrowUp", PRIMARY | ALT),
			navigate_back: KeyChord::new("ArrowLeft", ALT),
			navigate_forward: KeyChord::new("ArrowRight", ALT),
			next_unread_conversation: KeyChord::new("ArrowDown", ALT | SHIFT),
			previous_unread_conversation: KeyChord::new("ArrowUp", ALT | SHIFT),
			next_unread_mention: KeyChord::new("ArrowDown", PRIMARY | SHIFT | ALT),
			previous_unread_mention: KeyChord::new("ArrowUp", PRIMARY | SHIFT | ALT),
			jump_to_unread: KeyChord::new("U", PRIMARY | SHIFT),
			mark_channel_read: KeyChord::new("Escape", 0),
			mark_server_read: KeyChord::new("Escape", SHIFT),
			toggle_pins: KeyChord::new("P", PRIMARY),
			toggle_members: KeyChord::new("L", PRIMARY | SHIFT),
			toggle_inbox: KeyChord::new("I", PRIMARY | SHIFT),
			open_settings: KeyChord::new("Comma", PRIMARY),
			close_overlay: KeyChord::new("Escape", 0),
			send_message: KeyChord::new("Enter", 0),
			insert_new_line: KeyChord::new("Enter", SHIFT),
			edit_last_message: KeyChord::new("ArrowUp", 0),
			bold: KeyChord::new("B", PRIMARY),
			italic: KeyChord::new("I", PRIMARY),
			underline: KeyChord::new("U", PRIMARY),
			strikethrough: KeyChord::new("X", PRIMARY | SHIFT),
			inline_code: KeyChord::new("E", PRIMARY),
			code_block: KeyChord::new("C", PRIMARY | SHIFT),
			spoiler: KeyChord::new("P", PRIMARY | SHIFT),
			push_to_talk: KeyChord::new("V", 0),
			push_to_talk_priority: KeyChord::new("", 0),
			push_to_mute: KeyChord::new("", 0),
			toggle_mute: KeyChord::new("M", PRIMARY | SHIFT),
			toggle_deafen: KeyChord::new("D", PRIMARY | SHIFT),
			return_to_voice: KeyChord::new("", 0),
			toggle_camera: KeyChord::new("", 0),
			toggle_screen_share: KeyChord::new("", 0),
			disconnect_voice: KeyChord::new("", 0),
			toggle_soundboard: KeyChord::new("", 0),
			copy_issue_diagnostics: KeyChord::new("", 0),
		}
	}
}

impl Keybinds {
	pub fn chord(&self, action: KeybindAction) -> &KeyChord {
		match action {
			KeybindAction::ShowShortcuts => &self.show_shortcuts,
			KeybindAction::SwitchConversation => &self.switch_conversation,
			KeybindAction::SearchConversation => &self.search_conversation,
			KeybindAction::NextChannel => &self.next_channel,
			KeybindAction::PreviousChannel => &self.previous_channel,
			KeybindAction::NextServer => &self.next_server,
			KeybindAction::PreviousServer => &self.previous_server,
			KeybindAction::NavigateBack => &self.navigate_back,
			KeybindAction::NavigateForward => &self.navigate_forward,
			KeybindAction::NextUnreadConversation => &self.next_unread_conversation,
			KeybindAction::PreviousUnreadConversation => &self.previous_unread_conversation,
			KeybindAction::NextUnreadMention => &self.next_unread_mention,
			KeybindAction::PreviousUnreadMention => &self.previous_unread_mention,
			KeybindAction::JumpToUnread => &self.jump_to_unread,
			KeybindAction::MarkChannelRead => &self.mark_channel_read,
			KeybindAction::MarkServerRead => &self.mark_server_read,
			KeybindAction::TogglePins => &self.toggle_pins,
			KeybindAction::ToggleMembers => &self.toggle_members,
			KeybindAction::ToggleInbox => &self.toggle_inbox,
			KeybindAction::OpenSettings => &self.open_settings,
			KeybindAction::CloseOverlay => &self.close_overlay,
			KeybindAction::SendMessage => &self.send_message,
			KeybindAction::InsertNewLine => &self.insert_new_line,
			KeybindAction::EditLastMessage => &self.edit_last_message,
			KeybindAction::Bold => &self.bold,
			KeybindAction::Italic => &self.italic,
			KeybindAction::Underline => &self.underline,
			KeybindAction::Strikethrough => &self.strikethrough,
			KeybindAction::InlineCode => &self.inline_code,
			KeybindAction::CodeBlock => &self.code_block,
			KeybindAction::Spoiler => &self.spoiler,
			KeybindAction::PushToTalk => &self.push_to_talk,
			KeybindAction::PushToTalkPriority => &self.push_to_talk_priority,
			KeybindAction::PushToMute => &self.push_to_mute,
			KeybindAction::ToggleMute => &self.toggle_mute,
			KeybindAction::ToggleDeafen => &self.toggle_deafen,
			KeybindAction::ReturnToVoice => &self.return_to_voice,
			KeybindAction::ToggleCamera => &self.toggle_camera,
			KeybindAction::ToggleScreenShare => &self.toggle_screen_share,
			KeybindAction::DisconnectVoice => &self.disconnect_voice,
			KeybindAction::ToggleSoundboard => &self.toggle_soundboard,
			KeybindAction::CopyIssueDiagnostics => &self.copy_issue_diagnostics,
		}
	}

	pub fn chord_mut(&mut self, action: KeybindAction) -> &mut KeyChord {
		match action {
			KeybindAction::ShowShortcuts => &mut self.show_shortcuts,
			KeybindAction::SwitchConversation => &mut self.switch_conversation,
			KeybindAction::SearchConversation => &mut self.search_conversation,
			KeybindAction::NextChannel => &mut self.next_channel,
			KeybindAction::PreviousChannel => &mut self.previous_channel,
			KeybindAction::NextServer => &mut self.next_server,
			KeybindAction::PreviousServer => &mut self.previous_server,
			KeybindAction::NavigateBack => &mut self.navigate_back,
			KeybindAction::NavigateForward => &mut self.navigate_forward,
			KeybindAction::NextUnreadConversation => &mut self.next_unread_conversation,
			KeybindAction::PreviousUnreadConversation => &mut self.previous_unread_conversation,
			KeybindAction::NextUnreadMention => &mut self.next_unread_mention,
			KeybindAction::PreviousUnreadMention => &mut self.previous_unread_mention,
			KeybindAction::JumpToUnread => &mut self.jump_to_unread,
			KeybindAction::MarkChannelRead => &mut self.mark_channel_read,
			KeybindAction::MarkServerRead => &mut self.mark_server_read,
			KeybindAction::TogglePins => &mut self.toggle_pins,
			KeybindAction::ToggleMembers => &mut self.toggle_members,
			KeybindAction::ToggleInbox => &mut self.toggle_inbox,
			KeybindAction::OpenSettings => &mut self.open_settings,
			KeybindAction::CloseOverlay => &mut self.close_overlay,
			KeybindAction::SendMessage => &mut self.send_message,
			KeybindAction::InsertNewLine => &mut self.insert_new_line,
			KeybindAction::EditLastMessage => &mut self.edit_last_message,
			KeybindAction::Bold => &mut self.bold,
			KeybindAction::Italic => &mut self.italic,
			KeybindAction::Underline => &mut self.underline,
			KeybindAction::Strikethrough => &mut self.strikethrough,
			KeybindAction::InlineCode => &mut self.inline_code,
			KeybindAction::CodeBlock => &mut self.code_block,
			KeybindAction::Spoiler => &mut self.spoiler,
			KeybindAction::PushToTalk => &mut self.push_to_talk,
			KeybindAction::PushToTalkPriority => &mut self.push_to_talk_priority,
			KeybindAction::PushToMute => &mut self.push_to_mute,
			KeybindAction::ToggleMute => &mut self.toggle_mute,
			KeybindAction::ToggleDeafen => &mut self.toggle_deafen,
			KeybindAction::ReturnToVoice => &mut self.return_to_voice,
			KeybindAction::ToggleCamera => &mut self.toggle_camera,
			KeybindAction::ToggleScreenShare => &mut self.toggle_screen_share,
			KeybindAction::DisconnectVoice => &mut self.disconnect_voice,
			KeybindAction::ToggleSoundboard => &mut self.toggle_soundboard,
			KeybindAction::CopyIssueDiagnostics => &mut self.copy_issue_diagnostics,
		}
	}

	pub fn is_valid(&self) -> bool {
		KeybindAction::ALL.into_iter().all(|action| {
			let chord = self.chord(action);
			chord.is_valid()
				|| (action.is_optional() && chord.key.is_empty() && chord.modifiers == 0)
		})
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn diagnostics_is_optional_without_relaxing_other_binding_validation() {
		let mut bindings = Keybinds::default();
		assert!(bindings.is_valid());
		assert!(bindings.copy_issue_diagnostics.key.is_empty());
		assert!(!KeybindAction::CopyIssueDiagnostics.is_global());
		assert!(bindings.push_to_mute.key.is_empty());
		bindings.push_to_mute = KeyChord::new("MouseExtra1", 0);
		assert!(bindings.is_valid());
		bindings.copy_issue_diagnostics.modifiers = CTRL;
		assert!(!bindings.is_valid());
		bindings.copy_issue_diagnostics = KeyChord::new("D", CTRL | SHIFT);
		assert!(bindings.is_valid());
		// Optional bindings can be cleared cleanly; required actions cannot.
		bindings.toggle_pins = KeyChord::new("", 0);
		assert!(bindings.is_valid());
		bindings.send_message = KeyChord::new("", 0);
		assert!(!bindings.is_valid());
	}

	#[test]
	fn all_default_assigned_keybinds_are_unique() {
		let bindings = Keybinds::default();
		assert!(bindings.is_valid());
		let assigned: Vec<_> = KeybindAction::ALL
			.into_iter()
			.filter(|action| !bindings.chord(*action).key.is_empty())
			.collect();
		for (i, left) in assigned.iter().enumerate() {
			for right in &assigned[i + 1..] {
				if left.allows_shared_chord(*right) {
					continue;
				}
				assert_ne!(
					bindings.chord(*left),
					bindings.chord(*right),
					"default keybind conflict between {left:?} and {right:?}"
				);
			}
		}
	}
}
