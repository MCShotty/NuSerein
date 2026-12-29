//! Session-only, bounded soundboard catalog for the joined server voice channel.
//! Sound audio never enters this state; the desktop fetches and plays it.
use crate::{
	Command, State,
	auth::{AuthState, Failure},
	voice::Phase,
};
use model::{Id, permissions as p, soundboard::Sound};
use std::time::{Duration, Instant};
#[path = "soundboard_settings.rs"]
mod settings;
pub use settings::{
	MAX_SYNCED_FAVORITES, Settings, SettingsAction, SettingsResult, SettingsScope, SettingsWork,
};
pub const MAX_PLAYBACK_LATENESS: Duration = Duration::from_secs(3);
/// Largest accepted catalog response.
pub const MAX_WIRE_BYTES: usize = 256 * 1024;
/// Bounded number of concurrent visual voice-channel effect badges.
pub const MAX_ACTIVE_EFFECTS: usize = 16;
/// How long an incoming soundboard or emoji voice effect badge stays visible.
pub const EFFECT_DURATION: Duration = Duration::from_secs(4);
pub use model::soundboard::MAX_FAVORITES;
pub enum Request {
	Settings(SettingsWork),
	Default {
		request: u64,
	},
	Guild {
		guild: Id,
		request: u64,
	},
	ExternalGuild {
		guild: Id,
		request: u64,
	},
	Send {
		request: u64,
		call: u64,
		channel: Id,
		sound: Id,
		/// Required by the service only for a sound owned by another server.
		source_guild: Option<Id>,
	},
	/// Automatic entrance sound sent once on initial join into a server voice channel.
	SendEntrance {
		request: u64,
		call: u64,
		channel: Id,
		sound: Id,
		source_guild: Option<Id>,
	},
	/// Explicit emoji-only voice channel reaction (`POST /channels/{id}/voice-channel-effects`).
	SendEmojiEffect {
		request: u64,
		call: u64,
		channel: Id,
		emoji_id: Option<Id>,
		emoji_name: String,
		animation_type: u8,
		animation_id: u8,
	},
}
pub enum Event {
	Settings {
		work: SettingsWork,
		result: Result<SettingsResult, Failure>,
	},
	Default {
		request: u64,
		result: Result<Vec<Sound>, Failure>,
	},
	Guild {
		request: u64,
		guild: Id,
		result: Result<Vec<Sound>, Failure>,
	},
	Sent {
		request: u64,
		channel: Id,
		sound: Id,
		result: Result<(), Failure>,
	},
	EmojiSent {
		request: u64,
		channel: Id,
		result: Result<(), Failure>,
	},
	/// Another participant (or this account) played a sound or emoji reaction in voice.
	Effect {
		channel: Id,
		user: Id,
		sound: Option<Id>,
		volume: f32,
		emoji_id: Option<Id>,
		emoji_name: Option<String>,
		animation_type: Option<u8>,
		animation_id: Option<u8>,
	},
	/// A server's sounds changed; its catalog is reloaded when next shown.
	Changed(Id),
}
impl Event {
	pub fn bytes(&self) -> usize {
		match self {
			Self::Settings {
				result: Ok(result), ..
			} => result.bytes(),
			Self::Default {
				result: Ok(sounds), ..
			}
			| Self::Guild {
				result: Ok(sounds), ..
			} => model::soundboard::sound_bytes(sounds),
			Self::Effect { emoji_name, .. } => emoji_name.as_ref().map_or(0, String::capacity),
			_ => 0,
		}
	}
}
#[derive(Default)]
pub struct Catalog {
	pub request: u64,
	pub sounds: Vec<Sound>,
	pub loading: bool,
	pub loaded: bool,
	/// The sounds changed while a read was outstanding; its response is shown but reloaded.
	pub stale: bool,
	pub error: Option<&'static str>,
}
impl Catalog {
	/// A failed load waits for an explicit retry instead of repeating every frame.
	fn begin(&mut self) -> bool {
		if self.loading || self.loaded || self.error.is_some() {
			return false;
		}
		self.loading = true;
		self.stale = false;
		self.error = None;
		true
	}
	fn finish(&mut self, request: u64, result: Result<Vec<Sound>, Failure>, guild: Option<Id>) {
		if !self.loading || self.request != request {
			return;
		}
		self.loading = false;
		match result {
			Ok(sounds)
				if model::soundboard::valid_sounds(&sounds)
					&& sounds.iter().all(|sound| sound.guild == guild) =>
			{
				self.sounds = sounds;
				self.loaded = !std::mem::take(&mut self.stale);
				self.error = None;
			}
			Ok(_) => self.error = Some(Failure::Capacity.label()),
			Err(error) => self.error = Some(error.label()),
		}
	}
	fn interrupt(&mut self) {
		if self.loading {
			self.loading = false;
			self.error = Some("Soundboard loading interrupted; try again");
		}
	}
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Pending {
	request: u64,
	channel: Id,
	sound: Id,
	call: u64,
	requested: Instant,
	source_guild: Option<Id>,
	entrance: bool,
}
struct ExternalCatalog {
	guild: Id,
	channel: Id,
	call: u64,
	catalog: Catalog,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveEffect {
	pub channel: Id,
	pub user: Id,
	pub sound: Option<Id>,
	pub emoji_id: Option<Id>,
	pub emoji_name: Option<String>,
	pub expires_at: Instant,
}
#[derive(Default)]
pub struct Soundboard {
	pub settings: Settings,
	/// Monotonic within the account generation, including interrupted requests.
	pub sequence: u64,
	pub default: Catalog,
	/// Sounds of the one server whose voice channel was last shown.
	pub guild: Option<(Id, Catalog)>,
	/// Bounded cache of soundboard catalogs received from Force Sync for other servers.
	synced_sounds: std::collections::BTreeMap<Id, Vec<Sound>>,
	synced_sounds_bytes: usize,
	// An explicitly chosen source for this call only. No catalog fan-out.
	external: Option<ExternalCatalog>,
	// Per-account identities only. Restoring a favorite never admits audio playback.
	favorites: Vec<model::soundboard::Favorite>,
	pub favorites_changed: bool,
	/// None until local storage resolves; false when changes are session-only.
	pub favorites_storage: Option<bool>,
	/// One unanswered play request; another waits for its outcome.
	pub sending: Option<Pending>,
	/// One unanswered emoji-only voice effect request.
	emoji_sending: Option<(u64, u64, Id)>,
	/// Call request IDs that already triggered entrance load/send once (never repeated on reconnect).
	entrance_load_requested_call: Option<u64>,
	entrance_triggered_call: Option<u64>,
	/// Last locally played own sound, used to avoid double-playing echoed VOICE_CHANNEL_EFFECT_SEND.
	recent_local_send: Option<(Id, Id, Instant)>,
	/// Bounded recent visual sound/emoji effects for participant badges.
	active_effects: Vec<ActiveEffect>,
	pub error: Option<&'static str>,
}
const MAX_SYNCED_SOUND_GUILDS: usize = 16;
const MAX_SYNCED_SOUND_BYTES: usize = 1024 * 1024;
impl Soundboard {
	fn next_request(&mut self) -> u64 {
		self.sequence = self.sequence.wrapping_add(1).max(1);
		self.sequence
	}
	pub(crate) fn store_synced_guild_sounds(&mut self, guild: Id, sounds: Vec<Sound>) {
		let bytes = model::soundboard::sound_bytes(&sounds);
		if bytes > MAX_SYNCED_SOUND_BYTES {
			return;
		}
		if let Some(old) = self.synced_sounds.remove(&guild) {
			self.synced_sounds_bytes = self
				.synced_sounds_bytes
				.saturating_sub(model::soundboard::sound_bytes(&old));
		}
		while self.synced_sounds.len() >= MAX_SYNCED_SOUND_GUILDS
			|| self.synced_sounds_bytes.saturating_add(bytes) > MAX_SYNCED_SOUND_BYTES
		{
			let Some((_, evicted)) = self.synced_sounds.pop_first() else {
				break;
			};
			self.synced_sounds_bytes = self
				.synced_sounds_bytes
				.saturating_sub(model::soundboard::sound_bytes(&evicted));
		}
		self.synced_sounds_bytes = self.synced_sounds_bytes.saturating_add(bytes);
		self.synced_sounds.insert(guild, sounds);
	}
	pub(crate) fn remove_synced_guild_sounds(&mut self, guild: Id) {
		if let Some(old) = self.synced_sounds.remove(&guild) {
			self.synced_sounds_bytes = self
				.synced_sounds_bytes
				.saturating_sub(model::soundboard::sound_bytes(&old));
		}
	}
	pub(crate) fn clear_synced_guild_sounds(&mut self) {
		self.synced_sounds.clear();
		self.synced_sounds_bytes = 0;
	}
	pub fn synced_guild_sounds(&self, guild: Id) -> Option<&[Sound]> {
		if let Some((current, catalog)) = &self.guild
			&& *current == guild
			&& catalog.loaded
		{
			return Some(&catalog.sounds);
		}
		self.synced_sounds.get(&guild).map(Vec::as_slice)
	}
	pub fn is_favorite(&self, sound: &Sound) -> bool {
		self.favorites.contains(&(sound.guild, sound.id))
	}
	pub fn favorites(&self) -> &[model::soundboard::Favorite] {
		&self.favorites
	}

	pub fn restore_favorites(&mut self, favorites: Vec<model::soundboard::Favorite>) -> bool {
		if self.favorites_changed || !model::soundboard::valid_favorites(&favorites) {
			return false;
		}
		self.favorites = favorites;
		true
	}

	pub fn favorites_full(&self) -> bool {
		self.favorites.len() == MAX_FAVORITES
	}
	pub fn sound(&self, id: Id) -> Option<&Sound> {
		self.default
			.sounds
			.iter()
			.chain(self.guild.iter().flat_map(|(_, catalog)| &catalog.sounds))
			.find(|sound| sound.id == id)
	}
}
impl State {
	pub(crate) fn clear_voice_emoji_sending(&mut self) {
		self.soundboard.emoji_sending = None;
	}
	pub(crate) fn interrupt_soundboard(&mut self) {
		self.soundboard.settings.interrupt();
		self.soundboard.external = None;
		self.soundboard.default.interrupt();
		if let Some((_, catalog)) = &mut self.soundboard.guild {
			catalog.interrupt();
		}
		if self.soundboard.sending.take().is_some() {
			self.soundboard.error = Some("Soundboard request interrupted; try again");
		}
		self.soundboard.emoji_sending = None;
		self.soundboard.recent_local_send = None;
		self.soundboard.active_effects.clear();
	}
	/// The connected voice call channel and optional guild (supports both guild and DM / Group DM calls).
	pub fn soundboard_call_channel(&self) -> Option<(Id, Option<Id>)> {
		let call = self.voice.active.as_ref()?;
		if !matches!(call.phase, Phase::Connected | Phase::Waiting) {
			return None;
		}
		if call.guild.is_some() {
			Some((call.channel, call.guild))
		} else if self
			.channel(call.channel)
			.is_some_and(|c| c.guild.is_none() && matches!(c.kind, 1 | 3))
		{
			Some((call.channel, None))
		} else {
			None
		}
	}
	/// The connected server voice channel and its guild, when in a guild voice channel.
	pub fn soundboard_channel(&self) -> Option<(Id, Id)> {
		let (channel, guild) = self.soundboard_call_channel()?;
		Some((channel, guild?))
	}
	/// Why playing is unavailable, as a fixed label; `None` when a sound may be sent.
	pub fn soundboard_unavailable(&self) -> Option<&'static str> {
		let (Some((channel, guild)), Some(call)) =
			(self.soundboard_call_channel(), &self.voice.active)
		else {
			return Some("Join a voice call to use the soundboard");
		};
		// The offline preview has no session; its play requests are answered locally.
		if !self.demo && (self.auth != AuthState::Authenticated || !self.gateway_connected) {
			Some("Soundboard is unavailable while offline")
		} else if guild.is_some()
			&& self.permission(channel, p::SPEAK | p::USE_SOUNDBOARD) != Some(true)
		{
			Some("You do not have permission to use the soundboard in this channel")
		} else if call.server_muted || call.server_deafened {
			Some("Soundboard is unavailable while server muted or deafened")
		} else if call.deafened {
			Some("Undeafen to use the soundboard")
		} else if call.reconnecting.is_some() {
			Some("Soundboard is unavailable while the call reconnects")
		} else {
			None
		}
	}
	/// The service-reported full Nitro tier and (for guilds) destination permission are needed.
	pub fn external_soundboard_unavailable(&self) -> Option<&'static str> {
		self.soundboard_unavailable().or_else(|| {
			let (channel, guild) = self.soundboard_call_channel()?;
			if guild.is_some() && self.permission(channel, p::USE_EXTERNAL_SOUNDS) != Some(true) {
				Some("voice-soundboard-external-permission")
			} else if self.premium_type != 2 {
				Some("voice-soundboard-external-tier")
			} else {
				None
			}
		})
	}
	fn external_soundboard_scope(&self, source: Id) -> Option<(Id, u64)> {
		let (channel, destination) = self.soundboard_call_channel()?;
		(destination != Some(source)
			&& self.external_soundboard_unavailable().is_none()
			&& self.guild(source).is_some())
		.then_some((channel, self.voice.active.as_ref()?.request))
	}
	pub fn external_soundboard(&self) -> Option<(Id, &Catalog)> {
		let entry = self.soundboard.external.as_ref()?;
		(self.external_soundboard_scope(entry.guild) == Some((entry.channel, entry.call)))
			.then_some((entry.guild, &entry.catalog))
	}
	/// Called by an explicit source selection or retry, never by opening the picker.
	pub fn choose_soundboard_source(&mut self, source: Option<Id>) -> Option<Command> {
		let Some(guild) = source else {
			self.soundboard.external = None;
			return None;
		};
		let (channel, call) = self.external_soundboard_scope(guild)?;
		if self.external_soundboard().map(|(id, _)| id) != Some(guild) {
			self.soundboard.external = Some(ExternalCatalog {
				guild,
				channel,
				call,
				catalog: Catalog::default(),
			});
		}
		let catalog = &mut self.soundboard.external.as_mut()?.catalog;
		catalog.error = None;
		if !catalog.begin() {
			return None;
		}
		let request = self.soundboard.next_request();
		self.soundboard.external.as_mut()?.catalog.request = request;
		Some(Command::Soundboard(Request::ExternalGuild {
			guild,
			request,
		}))
	}
	pub(crate) fn retire_external_soundboard(&mut self) {
		if self.external_soundboard().is_none() {
			self.soundboard.external = None;
		}
	}
	fn external_sound(&self, guild: Id, sound: Id) -> Option<&Sound> {
		let (source, catalog) = self.external_soundboard()?;
		if source != guild || !catalog.loaded {
			return None;
		}
		catalog
			.sounds
			.iter()
			.find(|entry| entry.id == sound && entry.available)
	}
	/// Removing a saved key needs no catalog or playback permission. The key is account-local.
	pub fn remove_device_soundboard_favorite(&mut self, key: (Option<Id>, Id)) -> bool {
		let Some(index) = self
			.soundboard
			.favorites
			.iter()
			.position(|item| *item == key)
		else {
			return false;
		};
		self.soundboard.favorites.remove(index);
		self.soundboard.favorites_changed = true;
		true
	}

	pub fn can_add_device_soundboard_favorite(&self, sound: &Sound) -> bool {
		let Some((_, destination)) = self.soundboard_call_channel() else {
			return false;
		};
		if !sound.available || self.soundboard.favorites_full() {
			return false;
		}
		match sound.guild {
			None => {
				self.soundboard.default.loaded && self.soundboard.default.sounds.contains(sound)
			}
			Some(source) if destination == Some(source) => self
				.soundboard
				.guild
				.as_ref()
				.is_some_and(|(guild, catalog)| {
					*guild == source && catalog.loaded && catalog.sounds.contains(sound)
				}),
			Some(source) => self.external_sound(source, sound.id) == Some(sound),
		}
	}

	/// Favorite only a current catalog entry. This never sends a service command.
	pub fn toggle_soundboard_favorite(&mut self, sound: &Sound) -> bool {
		let key = (sound.guild, sound.id);
		if self.remove_device_soundboard_favorite(key) {
			return true;
		}
		if !self.can_add_device_soundboard_favorite(sound) {
			return false;
		}
		self.soundboard.favorites.push(key);
		self.soundboard.favorites_changed = true;
		true
	}
	/// Load the catalogs for the connected channel once; at most two bounded reads.
	pub fn request_soundboard(&mut self) -> [Option<Command>; 2] {
		self.retire_external_soundboard();
		let Some((_, guild)) = self.soundboard_call_channel() else {
			return [None, None];
		};
		if self.demo || self.auth != AuthState::Authenticated || !self.gateway_connected {
			return [None, None];
		}
		let default = if self.soundboard.default.begin() {
			let request = self.soundboard.next_request();
			self.soundboard.default.request = request;
			Some(Command::Soundboard(Request::Default { request }))
		} else {
			None
		};
		let guild_cmd = if let Some(guild) = guild {
			if self.soundboard.guild.as_ref().map(|(id, _)| *id) != Some(guild) {
				self.soundboard.guild = Some((guild, Catalog::default()));
			}
			if self
				.soundboard
				.guild
				.as_mut()
				.is_some_and(|(_, catalog)| catalog.begin())
			{
				let request = self.soundboard.next_request();
				self.soundboard.guild.as_mut().unwrap().1.request = request;
				Some(Command::Soundboard(Request::Guild { guild, request }))
			} else {
				None
			}
		} else {
			None
		};
		[default, guild_cmd]
	}
	/// Forget a failed load so the next `request_soundboard` tries again.
	pub fn retry_soundboard(&mut self) {
		self.soundboard.default.error = None;
		if let Some((_, catalog)) = &mut self.soundboard.guild {
			catalog.error = None;
		}
	}
	pub fn soundboard_sending(&self, sound: Id) -> bool {
		self.soundboard.sending.is_some_and(|pending| {
			pending.sound == sound
				&& self.voice.active.as_ref().is_some_and(|call| {
					call.channel == pending.channel && call.request == pending.call
				})
		})
	}
	pub fn can_play_sound(&self, sound: &Sound) -> bool {
		let Some((_, guild)) = self.soundboard_call_channel() else {
			return false;
		};
		sound.valid()
			&& sound.available
			&& self.soundboard.sending.is_none_or(|pending| {
				self.voice.active.as_ref().is_none_or(|call| {
					pending.call != call.request || pending.channel != call.channel
				})
			}) && self.soundboard_unavailable().is_none()
			&& (sound.guild.is_none()
				|| (guild.is_some() && sound.guild == guild)
				|| sound
					.guild
					.and_then(|source| self.external_sound(source, sound.id))
					== Some(sound))
	}
	pub fn play_sound(&mut self, sound: &Sound) -> Option<Command> {
		if !self.can_play_sound(sound) {
			return None;
		}
		let (channel, guild) = self.soundboard_call_channel()?;
		let call = self.voice.active.as_ref()?.request;
		let request = self.soundboard.next_request();
		let source_guild = sound.guild.filter(|owner| guild != Some(*owner));
		self.soundboard.sending = Some(Pending {
			channel,
			sound: sound.id,
			request,
			call,
			requested: Instant::now(),
			source_guild,
			entrance: false,
		});
		self.soundboard.error = None;
		Some(Command::Soundboard(Request::Send {
			request,
			call,
			channel,
			sound: sound.id,
			source_guild,
		}))
	}
	/// Automatically loads and fires the configured entrance sound at most once per initial join
	/// into a regular server voice channel (never on reconnect or rekey).
	pub fn poll_entrance_sound(&mut self) -> Option<Command> {
		if self.demo || self.auth != AuthState::Authenticated || !self.gateway_connected {
			return None;
		}
		let call = self.voice.active.as_ref()?;
		if !matches!(call.phase, Phase::Connected | Phase::Waiting)
			|| call.reconnecting.is_some()
			|| call.deafened
			|| call.server_deafened
			|| call.muted
			|| call.server_muted
		{
			return None;
		}
		let guild = call.guild?;
		let channel = call.channel;
		let call_request = call.request;
		let initial_request = call.initial_request;
		if self.soundboard.entrance_triggered_call == Some(initial_request) {
			return None;
		}
		// Regular guild voice channels only (not Stage channels, kind 13).
		if self.channel(channel).is_none_or(|c| c.kind != 2)
			|| self.permission(channel, p::SPEAK | p::USE_SOUNDBOARD) != Some(true)
		{
			self.soundboard.entrance_triggered_call = Some(initial_request);
			return None;
		}
		let Some(server_override) = self.soundboard.settings.entrance(guild) else {
			if self.entrance_sound_eligible()
				&& self.soundboard.entrance_load_requested_call != Some(initial_request)
				&& let Some(command) =
					self.request_soundboard_settings(SettingsAction::LoadEntrance)
			{
				self.soundboard.entrance_load_requested_call = Some(initial_request);
				return Some(command);
			}
			return None;
		};
		let Some((source_guild, sound_id)) =
			server_override.or_else(|| self.soundboard.settings.global_entrance().flatten())
		else {
			self.soundboard.entrance_triggered_call = Some(initial_request);
			return None;
		};
		if sound_id.0 == 0 {
			self.soundboard.entrance_triggered_call = Some(initial_request);
			return None;
		}
		let external = source_guild.filter(|owner| *owner != guild);
		if external.is_some() && self.external_soundboard_unavailable().is_some() {
			self.soundboard.entrance_triggered_call = Some(initial_request);
			return None;
		}
		if self.soundboard.sending.is_some() {
			return None;
		}
		self.soundboard.entrance_triggered_call = Some(initial_request);
		let request = self.soundboard.next_request();
		self.soundboard.sending = Some(Pending {
			channel,
			sound: sound_id,
			request,
			call: call_request,
			requested: Instant::now(),
			source_guild: external,
			entrance: true,
		});
		Some(Command::Soundboard(Request::SendEntrance {
			request,
			call: call_request,
			channel,
			sound: sound_id,
			source_guild: external,
		}))
	}
	pub fn can_send_voice_emoji_effect(&self) -> bool {
		let Some((channel, _)) = self.soundboard_call_channel() else {
			return false;
		};
		let Some(call) = self.voice.active.as_ref() else {
			return false;
		};
		(self.demo || (self.auth == AuthState::Authenticated && self.gateway_connected))
			&& !call.deafened
			&& !call.server_deafened
			&& call.reconnecting.is_none()
			&& self
				.channel(channel)
				.is_some_and(|c| c.kind == 2 || (c.guild.is_none() && matches!(c.kind, 1 | 3)))
			&& self
				.soundboard
				.emoji_sending
				.is_none_or(|(_, pending_call, pending_channel)| {
					pending_call != call.request || pending_channel != call.channel
				})
	}
	pub fn send_voice_emoji_effect(
		&mut self,
		emoji_name: String,
		emoji_id: Option<Id>,
	) -> Option<Command> {
		if !self.can_send_voice_emoji_effect()
			|| emoji_name.is_empty()
			|| emoji_name.len() > 64
			|| emoji_name.chars().any(char::is_control)
			|| emoji_id.is_some_and(|id| id.0 == 0)
		{
			return None;
		}
		let (channel, _) = self.soundboard_call_channel()?;
		let call = self.voice.active.as_ref()?.request;
		let request = self.soundboard.next_request();
		self.soundboard.emoji_sending = Some((request, call, channel));
		if let Some(me) = self.user.as_ref().map(|u| u.id) {
			self.record_voice_effect(
				channel,
				me,
				None,
				emoji_id,
				Some(emoji_name.clone()),
				Instant::now(),
			);
		}
		Some(Command::Soundboard(Request::SendEmojiEffect {
			request,
			call,
			channel,
			emoji_id,
			emoji_name,
			animation_type: 1,
			animation_id: 0,
		}))
	}
	fn record_voice_effect(
		&mut self,
		channel: Id,
		user: Id,
		sound: Option<Id>,
		emoji_id: Option<Id>,
		emoji_name: Option<String>,
		now: Instant,
	) {
		self.soundboard
			.active_effects
			.retain(|e| e.expires_at > now);
		self.soundboard
			.active_effects
			.retain(|e| !(e.channel == channel && e.user == user));
		if self.soundboard.active_effects.len() >= MAX_ACTIVE_EFFECTS {
			self.soundboard.active_effects.remove(0);
		}
		self.soundboard.active_effects.push(ActiveEffect {
			channel,
			user,
			sound,
			emoji_id,
			emoji_name,
			expires_at: now + EFFECT_DURATION,
		});
	}
	pub fn active_voice_effect(&self, channel: Id, user: Id) -> Option<&ActiveEffect> {
		let now = Instant::now();
		self.soundboard
			.active_effects
			.iter()
			.rev()
			.find(|e| e.channel == channel && e.user == user && e.expires_at > now)
	}
	pub fn prune_voice_effects(&mut self, now: Instant) -> Option<Duration> {
		self.soundboard
			.active_effects
			.retain(|e| e.expires_at > now);
		self.soundboard
			.active_effects
			.iter()
			.map(|e| e.expires_at.saturating_duration_since(now))
			.min()
	}
	pub fn is_recent_local_soundboard_send(&self, channel: Id, sound: Id) -> bool {
		self.soundboard.recent_local_send.is_some_and(|(c, s, at)| {
			c == channel && s == sound && at.elapsed() <= MAX_PLAYBACK_LATENESS
		})
	}
	/// Recheck queued requests against the active call and current permissions.
	pub fn soundboard_command_allowed(&self, action: &Request) -> bool {
		if !self.demo && (self.auth != AuthState::Authenticated || !self.gateway_connected) {
			return false;
		}
		match action {
			Request::Settings(work) => self.soundboard_settings_allowed(*work),
			Request::Default { request } => {
				*request != 0
					&& self.soundboard.default.loading
					&& self.soundboard.default.request == *request
			}
			Request::Guild { guild, request } => {
				*request != 0
					&& self
						.soundboard_channel()
						.is_some_and(|(_, current)| current == *guild)
					&& self.soundboard.guild.as_ref().is_some_and(|(id, catalog)| {
						id == guild && catalog.loading && catalog.request == *request
					})
			}
			Request::ExternalGuild { guild, request } => {
				*request != 0
					&& self.external_soundboard().is_some_and(|(id, catalog)| {
						id == *guild && catalog.loading && catalog.request == *request
					})
			}
			Request::Send {
				request,
				call,
				channel,
				sound,
				source_guild,
			} => {
				*request != 0
					&& self.soundboard_unavailable().is_none()
					&& self.soundboard.sending.is_some_and(|pending| {
						pending.request == *request
							&& pending.call == *call
							&& pending.channel == *channel
							&& pending.sound == *sound
							&& pending.source_guild == *source_guild
							&& !pending.entrance && self.voice.active.as_ref().is_some_and(|call| {
							call.channel == *channel && call.request == pending.call
						})
					}) && source_guild.is_none_or(|id| self.external_sound(id, *sound).is_some())
			}
			Request::SendEntrance {
				request,
				call,
				channel,
				sound,
				source_guild,
			} => {
				*request != 0
					&& self.soundboard_unavailable().is_none()
					&& self.soundboard.sending.is_some_and(|pending| {
						pending.request == *request
							&& pending.call == *call
							&& pending.channel == *channel
							&& pending.sound == *sound
							&& pending.source_guild == *source_guild
							&& pending.entrance && self.voice.active.as_ref().is_some_and(|active| {
							active.channel == *channel && active.request == pending.call
						})
					}) && source_guild.is_none_or(|_| self.external_soundboard_unavailable().is_none())
			}
			Request::SendEmojiEffect {
				request,
				call,
				channel,
				emoji_name,
				..
			} => {
				*request != 0
					&& !emoji_name.is_empty()
					&& emoji_name.len() <= 64
					&& self.soundboard.emoji_sending == Some((*request, *call, *channel))
					&& self
						.voice
						.active
						.as_ref()
						.is_some_and(|active| active.channel == *channel && active.request == *call)
			}
		}
	}
	pub fn sent_soundboard_volume(&self, sound: Id) -> f32 {
		self.soundboard
			.sending
			.and_then(|pending| pending.source_guild)
			.and_then(|source| self.external_sound(source, sound))
			.or_else(|| self.soundboard.sound(sound))
			.map_or(1.0, |sound| sound.volume)
	}
	/// Called before reducing an acknowledgement, so an old call cannot play into a new one.
	pub fn soundboard_playback_current(&self, event: &Event) -> bool {
		let Some(call) = self.voice.active.as_ref().filter(|call| {
			matches!(call.phase, Phase::Connected | Phase::Waiting)
				&& !call.deafened
				&& !call.server_deafened
				&& call.reconnecting.is_none()
		}) else {
			return false;
		};
		match event {
			Event::Effect {
				channel,
				sound: Some(_),
				..
			} => *channel == call.channel,
			Event::Sent {
				request,
				channel,
				sound,
				result: Ok(()),
			} => self.soundboard.sending.is_some_and(|pending| {
				pending.request == *request
					&& pending.channel == *channel
					&& pending.sound == *sound
					&& pending.call == call.request
					&& call.channel == *channel
					&& pending.requested.elapsed() <= MAX_PLAYBACK_LATENESS
					&& (pending.entrance
						|| pending
							.source_guild
							.is_none_or(|id| self.external_sound(id, *sound).is_some()))
			}),
			_ => false,
		}
	}
	pub(crate) fn soundboard_rejected(&mut self, request: &Request) {
		const MESSAGE: &str = "Soundboard request was not queued; try again";
		match request {
			Request::Settings(work) => self.soundboard_settings_rejected(*work),
			Request::Default { request } if self.soundboard.default.request == *request => {
				self.soundboard.default.loading = false;
				self.soundboard.default.error = Some(MESSAGE);
			}
			Request::ExternalGuild { guild, request } => {
				if let Some(entry) = &mut self.soundboard.external
					&& entry.guild == *guild
					&& entry.catalog.request == *request
				{
					entry.catalog.loading = false;
					entry.catalog.error = Some(MESSAGE);
				}
			}
			Request::Guild { guild, request } => {
				if let Some((id, catalog)) = &mut self.soundboard.guild
					&& id == guild && catalog.request == *request
				{
					catalog.loading = false;
					catalog.error = Some(MESSAGE);
				}
			}
			Request::Send {
				channel,
				sound,
				request,
				..
			}
			| Request::SendEntrance {
				channel,
				sound,
				request,
				..
			} if self.soundboard.sending.is_some_and(|pending| {
				pending.request == *request
					&& pending.channel == *channel
					&& pending.sound == *sound
			}) =>
			{
				self.soundboard.sending = None;
				self.soundboard.error = Some(MESSAGE);
			}
			Request::SendEmojiEffect {
				request, channel, ..
			} if self
				.soundboard
				.emoji_sending
				.is_some_and(|(req, _, ch)| req == *request && ch == *channel) =>
			{
				self.soundboard.emoji_sending = None;
			}
			_ => {}
		}
	}
	/// Mark the call panel's copy of a server's sounds for another read.
	pub(crate) fn call_sounds_changed(&mut self, guild: Id) {
		if let Some(entry) = &mut self.soundboard.external
			&& entry.guild == guild
		{
			entry.catalog.stale = entry.catalog.loading;
			entry.catalog.loaded = false;
		}
		if let Some((id, catalog)) = &mut self.soundboard.guild
			&& *id == guild
		{
			// A read already in flight may predate the change; it is repeated.
			catalog.stale = catalog.loading;
			catalog.loaded = false;
		}
	}
	pub(crate) fn apply_soundboard(&mut self, event: Event) {
		self.retire_external_soundboard();
		match event {
			Event::Settings { work, result } => self.apply_soundboard_settings(work, result),
			Event::Default { request, result } => {
				self.soundboard.default.finish(request, result, None)
			}
			Event::Guild {
				guild,
				request,
				result,
			} => {
				if let Some(entry) = &mut self.soundboard.external
					&& entry.guild == guild
					&& entry.catalog.request == request
				{
					entry.catalog.finish(request, result, Some(guild));
				} else if let Some((id, catalog)) = &mut self.soundboard.guild
					&& *id == guild
				{
					catalog.finish(request, result, Some(guild));
				}
			}
			Event::Sent {
				request,
				channel,
				sound,
				result,
			} => {
				if let Some(pending) = self.soundboard.sending.filter(|pending| {
					pending.request == request
						&& pending.channel == channel
						&& pending.sound == sound
				}) {
					self.soundboard.sending = None;
					if self
						.voice
						.active
						.as_ref()
						.is_some_and(|call| call.channel == channel && call.request == pending.call)
					{
						if result.is_ok() {
							let now = Instant::now();
							self.soundboard.recent_local_send = Some((channel, sound, now));
							if let Some(me) = self.user.as_ref().map(|u| u.id) {
								let info = self.soundboard.sound(sound).cloned();
								self.record_voice_effect(
									channel,
									me,
									Some(sound),
									info.as_ref().and_then(|s| s.emoji_id),
									info.and_then(|s| s.emoji_name),
									now,
								);
							}
						}
						self.soundboard.error = result.err().map(|error| match error {
							Failure::Forbidden => {
								"Discord did not allow this sound in this channel"
							}
							Failure::Ambiguous => "The sound may already have played",
							other => other.label(),
						});
					}
				}
			}
			Event::EmojiSent {
				request, channel, ..
			} => {
				if self
					.soundboard
					.emoji_sending
					.is_some_and(|(req, _, ch)| req == request && ch == channel)
				{
					self.soundboard.emoji_sending = None;
				}
			}
			Event::Changed(guild) => {
				self.soundboard.settings.catalog_changed(guild);
				self.call_sounds_changed(guild);
				// The open management page reloads too, once its current request settles. A
				// read in flight may predate the change, so its response keeps this marker.
				if self.server_admin.guild == Some(guild) {
					self.server_admin.sounds_stale = true;
				}
			}
			Event::Effect {
				channel,
				user,
				sound,
				emoji_id,
				emoji_name,
				..
			} => {
				if self
					.voice
					.active
					.as_ref()
					.is_some_and(|call| call.channel == channel)
					&& self.user_blocked(user) != Some(true)
				{
					self.record_voice_effect(
						channel,
						user,
						sound,
						emoji_id,
						emoji_name,
						Instant::now(),
					);
				}
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::voice::Call;
	fn sound(id: u64, guild: Option<u64>) -> Sound {
		Sound {
			id: Id(id),
			name: "Quack".into(),
			volume: 1.0,
			emoji_id: None,
			emoji_name: None,
			guild: guild.map(Id),
			available: true,
		}
	}
	fn role(bits: u128) -> p::Snapshot {
		p::Snapshot {
			guilds: vec![p::Guild {
				id: Id(9),
				owner: Some(Id(999)),
				roles: Some(vec![p::Role {
					icon: None,
					unicode_emoji: None,
					name: String::new(),
					color: 0,
					secondary_color: None,
					tertiary_color: None,
					position: 0,
					hoist: false,
					id: Id(9),
					bits,
				}]),
				member: Some(p::Member {
					roles: vec![],
					timeout_until: None,
				}),
			}],
			channels: vec![p::Channel {
				id: Id(2),
				guild: Id(9),
				overwrites: Some(vec![]),
			}],
		}
	}
	const ALLOWED: u128 = p::VIEW_CHANNEL | p::CONNECT | p::SPEAK | p::USE_SOUNDBOARD;
	fn connected(bits: u128) -> State {
		let mut state = State {
			user: Some(model::User {
				member_avatar: None,
				username: None,
				primary_guild: None,
				cosmetics: None,
				id: Id(1),
				name: "Owner".into(),
				avatar: None,
				webhook: false,
				kind: Default::default(),
				discriminator: 0,
			}),
			guilds: vec![model::Guild {
				default_message_notifications: None,
				stickers: None,
				id: Id(9),
				name: "Synthetic".into(),
				icon: None,
				emojis: None,
			}],
			channels: vec![model::Channel {
				nsfw: false,
				last_pin_timestamp: None,
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				id: Id(2),
				guild: Some(Id(9)),
				parent_id: None,
				kind: 2,
				name: "Voice".into(),
				position: 0,
				recipients: vec![],
				last_message: None,
				icon: None,
				member_list_id: None,
				tags: None,
				message_count: None,
			}],
			auth: AuthState::Authenticated,
			freshness: crate::Freshness::Fresh,
			gateway_connected: true,
			..State::default()
		};
		state.permissions.replace(role(bits)).unwrap();
		state.voice.active = Some(Call {
			reconnecting: None,
			channel: Id(2),
			guild: Some(Id(9)),
			connected_at: None,
			stage_revision: 0,
			media_mode: Default::default(),
			stage_consent: false,
			stage: Default::default(),
			channel_started_at: None,
			server_muted: false,
			server_deafened: false,
			initial_request: 1,
			request: 1,
			phase: Phase::Connected,
			muted: false,
			deafened: false,
			participants: vec![],
			camera: false,
			watched_streams: Vec::new(),
			stream_viewers: Vec::new(),
			error: None,
		});
		state
	}
	#[test]
	fn account_sound_settings_recheck_entitlement_and_never_enqueue_playback() {
		let mut state = connected(ALLOWED);
		assert!(
			state
				.request_soundboard_settings(SettingsAction::LoadEntrance)
				.is_none()
		);
		state.premium_type = 2;
		state.request_soundboard();
		state.apply_soundboard(Event::Default {
			request: state.soundboard.default.request,
			result: Ok(vec![sound(1, None)]),
		});
		let Some(Command::Soundboard(Request::Settings(load))) =
			state.request_soundboard_settings(SettingsAction::LoadEntrance)
		else {
			panic!("expected scoped entrance read");
		};
		state.apply_soundboard(Event::Settings {
			work: load,
			result: Ok(SettingsResult::Entrance(None, None)),
		});
		let action = SettingsAction::Entrance {
			before: None,
			after: Some((None, Id(1))),
		};
		let Some(Command::Soundboard(request @ Request::Settings(save))) =
			state.request_soundboard_settings(action)
		else {
			panic!("expected settings-only save");
		};
		assert!(state.soundboard_command_allowed(&request));
		state.premium_type = 0;
		assert!(!state.soundboard_command_allowed(&request));
		let result = Event::Settings {
			work: save,
			result: Ok(SettingsResult::Entrance(Some((None, Id(1))), None)),
		};
		assert!(!state.soundboard_playback_current(&result));
		state.apply_soundboard(result);
		assert_eq!(state.soundboard.settings.entrance(Id(9)), None);
		assert!(state.soundboard.sending.is_none());
	}

	#[test]
	fn global_entrance_settings_do_not_require_a_call_and_reject_stale_catalogs() {
		let mut state = connected(ALLOWED);
		state.voice.active = None;
		assert!(
			state
				.request_soundboard_settings(SettingsAction::LoadGlobalEntrance)
				.is_none()
		);
		state.premium_type = 2;
		let Some(Command::Soundboard(Request::Settings(load))) =
			state.request_soundboard_settings(SettingsAction::LoadGlobalEntrance)
		else {
			panic!("expected account read without a call")
		};
		assert_eq!(load.call_owner(), None);
		state.apply_soundboard(Event::Settings {
			work: load,
			result: Ok(SettingsResult::Entrance(None, None)),
		});
		let Some(Command::Soundboard(Request::Settings(stale))) =
			state.request_soundboard_settings(SettingsAction::EntranceCatalog(Some(Id(9))))
		else {
			panic!("expected guild catalog")
		};
		state.apply_soundboard(Event::Changed(Id(9)));
		state.apply_soundboard(Event::Settings {
			work: stale,
			result: Ok(SettingsResult::Catalog(vec![sound(2, Some(9))])),
		});
		assert!(state.soundboard.settings.catalog().is_none());
		let Some(Command::Soundboard(Request::Settings(catalog))) =
			state.request_soundboard_settings(SettingsAction::EntranceCatalog(None))
		else {
			panic!("expected default catalog")
		};
		state.apply_soundboard(Event::Settings {
			work: catalog,
			result: Ok(SettingsResult::Catalog(vec![sound(1, None)])),
		});
		assert!(
			state
				.request_soundboard_settings(SettingsAction::GlobalEntrance {
					before: None,
					after: Some((Some(Id(9)), Id(1)))
				})
				.is_none()
		);
		let Some(Command::Soundboard(request @ Request::Settings(write))) = state
			.request_soundboard_settings(SettingsAction::GlobalEntrance {
				before: None,
				after: Some((None, Id(1))),
			})
		else {
			panic!("expected settings write, never a send")
		};
		assert!(state.soundboard_command_allowed(&request));
		state.generation += 1;
		assert!(!state.soundboard_command_allowed(&request));
		let event = Event::Settings {
			work: write,
			result: Ok(SettingsResult::Entrance(Some((None, Id(1))), None)),
		};
		assert!(!state.soundboard_playback_current(&event));
		state.apply_soundboard(event);
		assert_ne!(
			state.soundboard.settings.global_entrance(),
			Some(Some((None, Id(1))))
		);
		assert!(state.soundboard.sending.is_none());
	}

	#[test]
	fn synced_favorites_ignore_a_stale_call_or_account() {
		let mut state = connected(ALLOWED);
		let Some(Command::Soundboard(Request::Settings(stale))) =
			state.request_soundboard_settings(SettingsAction::LoadFavorites)
		else {
			panic!("expected favorites read");
		};
		state.voice.active.as_mut().unwrap().request += 1;
		let Some(Command::Soundboard(Request::Settings(current))) =
			state.request_soundboard_settings(SettingsAction::LoadFavorites)
		else {
			panic!("expected replacement request");
		};
		state.apply_soundboard(Event::Settings {
			work: stale,
			result: Ok(SettingsResult::Favorites(vec![Id(9)])),
		});
		assert!(state.soundboard.settings.favorites().is_none());
		state.generation += 1;
		state.apply_soundboard(Event::Settings {
			work: current,
			result: Ok(SettingsResult::Favorites(vec![Id(10)])),
		});
		assert!(state.soundboard.settings.favorites().is_none());
		assert!(!state.soundboard.settings.pending());
	}

	#[test]
	fn soundboard_retries_reject_stale_catalogs_and_old_call_playbacks() {
		let mut state = connected(ALLOWED);
		state.request_soundboard();
		let old_default = state.soundboard.default.request;
		let old_guild = state.soundboard.guild.as_ref().unwrap().1.request;
		state.interrupt_soundboard();
		state.retry_soundboard();
		state.request_soundboard();
		state.apply_soundboard(Event::Default {
			request: old_default,
			result: Ok(vec![sound(1, None)]),
		});
		state.apply_soundboard(Event::Guild {
			guild: Id(9),
			request: old_guild,
			result: Ok(vec![sound(3, Some(9))]),
		});
		assert!(state.soundboard.default.loading && state.soundboard.default.sounds.is_empty());
		assert!(
			state.soundboard.guild.as_ref().unwrap().1.loading
				&& state.soundboard.guild.as_ref().unwrap().1.sounds.is_empty()
		);
		let request = state.soundboard.default.request;
		state.apply_soundboard(Event::Default {
			request,
			result: Ok(vec![sound(1, None)]),
		});
		assert!(state.soundboard.default.loaded);
		let Command::Soundboard(old) = state.play_sound(&sound(1, None)).unwrap() else {
			panic!()
		};
		let Request::Send {
			request: old_request,
			..
		} = old
		else {
			panic!()
		};
		let ack = |request| Event::Sent {
			request,
			channel: Id(2),
			sound: Id(1),
			result: Ok(()),
		};
		assert!(state.soundboard_command_allowed(&old));
		assert!(state.soundboard_playback_current(&ack(old_request)));
		state.voice.active.as_mut().unwrap().request += 1;
		assert!(!state.soundboard_command_allowed(&old));
		assert!(
			!state.soundboard_sending(Id(1)),
			"old-call requests do not leave a spinner in the new call"
		);
		assert!(!state.soundboard_playback_current(&ack(old_request)));
		let Command::Soundboard(new) = state.play_sound(&sound(1, None)).unwrap() else {
			panic!()
		};
		let Request::Send { request, .. } = new else {
			panic!()
		};
		assert_ne!(request, old_request);
		assert!(state.soundboard_sending(Id(1)));
		state.apply_soundboard(Event::Sent {
			request: old_request,
			channel: Id(2),
			sound: Id(1),
			result: Err(Failure::Forbidden),
		});
		assert!(state.soundboard.sending.is_some() && state.soundboard.error.is_none());
		assert!(state.soundboard_playback_current(&ack(request)));
		state.soundboard.sending.as_mut().unwrap().requested -= Duration::from_secs(4);
		assert!(
			!state.soundboard_playback_current(&ack(request)),
			"late acknowledgements never play an old sound"
		);
		state.apply_soundboard(ack(request));
		assert!(state.soundboard.sending.is_none());
		let Command::Soundboard(queued) = state.play_sound(&sound(1, None)).unwrap() else {
			panic!()
		};
		state
			.permissions
			.guilds
			.get_mut(&Id(9))
			.unwrap()
			.roles
			.as_mut()
			.unwrap()[0]
			.bits &= !p::USE_SOUNDBOARD;
		state.permissions.clear_cache();
		assert!(!state.soundboard_command_allowed(&queued));
		state.command_rejected(Command::Soundboard(queued));
		assert!(state.soundboard.sending.is_none());
	}
	#[test]
	fn catalogs_load_once_per_guild_and_reload_after_a_change_or_failure() {
		let mut state = connected(ALLOWED);
		let [default, guild] = state.request_soundboard();
		assert!(matches!(
			default,
			Some(Command::Soundboard(Request::Default { .. }))
		));
		assert!(matches!(
			guild,
			Some(Command::Soundboard(Request::Guild { guild: Id(9), .. }))
		));
		assert!(state.request_soundboard().iter().all(Option::is_none));

		state.apply_soundboard(Event::Default {
			request: state.soundboard.default.request,
			result: Err(Failure::Network),
		});
		assert!(state.soundboard.default.error.is_some());
		assert!(state.request_soundboard().iter().all(Option::is_none));
		state.retry_soundboard();
		assert!(state.request_soundboard()[0].is_some());
		state.apply_soundboard(Event::Default {
			request: state.soundboard.default.request,
			result: Ok(vec![sound(1, None)]),
		});
		// A catalog for another server, or naming a foreign owner, is never retained.
		state.apply_soundboard(Event::Guild {
			request: state.soundboard.guild.as_ref().unwrap().1.request,
			guild: Id(8),
			result: Ok(vec![sound(3, Some(8))]),
		});
		assert!(state.soundboard.guild.as_ref().unwrap().1.loading);
		state.apply_soundboard(Event::Guild {
			request: state.soundboard.guild.as_ref().unwrap().1.request,
			guild: Id(9),
			result: Ok(vec![sound(3, Some(8))]),
		});
		assert!(state.soundboard.guild.as_ref().unwrap().1.error.is_some());
		state.retry_soundboard();
		assert!(state.request_soundboard()[1].is_some());
		state.apply_soundboard(Event::Guild {
			request: state.soundboard.guild.as_ref().unwrap().1.request,
			guild: Id(9),
			result: Ok(vec![sound(3, Some(9))]),
		});
		assert!(state.soundboard.sound(Id(1)).is_some());
		assert!(state.soundboard.sound(Id(3)).is_some());
		assert!(state.request_soundboard().iter().all(Option::is_none));

		state.apply_soundboard(Event::Changed(Id(8)));
		assert!(state.request_soundboard().iter().all(Option::is_none));
		state.apply_soundboard(Event::Changed(Id(9)));
		assert!(matches!(
			state.request_soundboard(),
			[
				None,
				Some(Command::Soundboard(Request::Guild { guild: Id(9), .. }))
			]
		));
		// A change during that read keeps its response but schedules another read.
		state.apply_soundboard(Event::Changed(Id(9)));
		state.apply_soundboard(Event::Guild {
			request: state.soundboard.guild.as_ref().unwrap().1.request,
			guild: Id(9),
			result: Ok(vec![sound(4, Some(9))]),
		});
		assert!(state.soundboard.sound(Id(4)).is_some());
		assert!(matches!(
			state.request_soundboard(),
			[
				None,
				Some(Command::Soundboard(Request::Guild { guild: Id(9), .. }))
			]
		));
		state.apply_soundboard(Event::Guild {
			request: state.soundboard.guild.as_ref().unwrap().1.request,
			guild: Id(9),
			result: Ok(vec![sound(4, Some(9))]),
		});
		assert!(state.request_soundboard().iter().all(Option::is_none));

		state.voice.active.as_mut().unwrap().guild = None;
		state.channels.push(model::Channel {
			id: Id(20),
			guild: None,
			kind: 1,
			name: "DM".into(),
			topic: None,
			rate_limit_per_user: 0,
			user_limit: 0,
			nsfw: false,
			last_pin_timestamp: None,
			parent_id: None,
			position: 0,
			recipients: vec![],
			icon: None,
			last_message: None,
			member_list_id: None,
			message_count: None,
			tags: None,
		});
		state.voice.active.as_mut().unwrap().channel = Id(20);
		assert!(state.request_soundboard().iter().all(Option::is_none));
		assert!(state.soundboard_unavailable().is_none());
		state.voice.active = None;
		assert!(state.soundboard_unavailable().is_some());
	}
	#[test]
	fn late_favorites_restore_never_replaces_an_edit_or_admits_playback() {
		let mut board = Soundboard::default();
		let restored = vec![(Some(Id(17)), Id(40))];
		assert!(board.restore_favorites(restored.clone()));
		assert!(board.sound(Id(40)).is_none());
		assert!(board.sending.is_none());
		board.favorites_changed = true;
		assert!(!board.restore_favorites(vec![]));
		assert_eq!(board.favorites(), restored.as_slice());
	}

	#[test]
	fn an_orphaned_device_favorite_can_be_removed_without_a_call_or_catalog() {
		let mut state = State::default();
		let orphan = (Some(Id(17)), Id(40));
		let retained = (None, Id(41));
		assert!(state.soundboard.restore_favorites(vec![orphan, retained]));
		assert!(state.remove_device_soundboard_favorite(orphan));
		assert!(!state.remove_device_soundboard_favorite(orphan));
		assert_eq!(state.soundboard.favorites(), &[retained]);
		assert!(state.soundboard.favorites_changed);
		assert!(state.soundboard.sending.is_none());
	}

	#[test]
	fn favorites_are_bounded_and_do_not_queue_playback() {
		let mut state = connected(ALLOWED);
		let count = u64::try_from(MAX_FAVORITES).unwrap();
		state.soundboard.default.sounds = (1..=count + 1).map(|id| sound(id, None)).collect();
		state.soundboard.default.loaded = true;
		assert!(!state.toggle_soundboard_favorite(&sound(count + 2, None)));
		for id in 1..=count {
			assert!(state.toggle_soundboard_favorite(&sound(id, None)));
		}
		assert!(state.soundboard.favorites_full());
		assert!(!state.toggle_soundboard_favorite(&sound(count + 1, None)));
		assert!(state.toggle_soundboard_favorite(&sound(1, None)));
		assert!(state.toggle_soundboard_favorite(&sound(count + 1, None)));
		assert!(!state.soundboard.is_favorite(&sound(1, None)));
		assert!(state.soundboard.is_favorite(&sound(count + 1, None)));
		assert!(state.soundboard.sending.is_none());
	}
	#[test]
	fn external_sound_sources_require_membership_entitlement_and_a_fresh_catalog() {
		let mut state = connected(ALLOWED | p::USE_EXTERNAL_SOUNDS);
		let extend = |state: &mut State, id| {
			let mut source = state.guilds[0].clone();
			source.id = Id(id);
			state.guilds.push(source);
		};
		extend(&mut state, 8);
		extend(&mut state, 7);
		assert!(state.choose_soundboard_source(Some(Id(8))).is_none());
		state.premium_type = 2;
		assert!(state.choose_soundboard_source(Some(Id(6))).is_none());
		let Some(Command::Soundboard(first @ Request::ExternalGuild { request, .. })) =
			state.choose_soundboard_source(Some(Id(8)))
		else {
			panic!()
		};
		assert!(state.soundboard_command_allowed(&first));
		let Some(Command::Soundboard(
			second @ Request::ExternalGuild {
				request: second_id, ..
			},
		)) = state.choose_soundboard_source(Some(Id(7)))
		else {
			panic!()
		};
		assert!(!state.soundboard_command_allowed(&first));
		assert!(state.soundboard_command_allowed(&second));
		state.apply_soundboard(Event::Guild {
			guild: Id(8),
			request,
			result: Ok(vec![sound(4, Some(8))]),
		});
		assert!(state.play_sound(&sound(4, Some(8))).is_none());
		assert!(state.play_sound(&sound(5, Some(7))).is_none());
		state.apply_soundboard(Event::Guild {
			guild: Id(7),
			request: second_id,
			result: Ok(vec![sound(5, Some(7))]),
		});
		let Some(Command::Soundboard(
			send @ Request::Send {
				source_guild: Some(Id(7)),
				..
			},
		)) = state.play_sound(&sound(5, Some(7)))
		else {
			panic!()
		};
		assert!(state.soundboard_command_allowed(&send));
		assert!(state.play_sound(&sound(5, Some(7))).is_none());
		state.guilds.retain(|guild| guild.id != Id(7));
		assert!(!state.soundboard_command_allowed(&send));
		state.retire_external_soundboard();
		assert!(state.soundboard.external.is_none());
	}
	#[test]
	fn playing_requires_permission_an_undeafened_call_and_one_request_at_a_time() {
		let quack = sound(1, None);
		// Missing SPEAK or USE_SOUNDBOARD never authorizes a write.
		for bits in [ALLOWED & !p::USE_SOUNDBOARD, ALLOWED & !p::SPEAK] {
			let mut denied = connected(bits);
			assert!(denied.soundboard_unavailable().is_some());
			assert!(denied.play_sound(&quack).is_none());
		}
		for edit in [
			(|call: &mut Call| call.deafened = true) as fn(&mut Call),
			|call| call.server_muted = true,
			|call| call.server_deafened = true,
			|call| call.phase = Phase::Securing,
		] {
			let mut blocked = connected(ALLOWED);
			edit(blocked.voice.active.as_mut().unwrap());
			assert!(blocked.play_sound(&quack).is_none());
		}
		let mut state = connected(ALLOWED);
		let mut unavailable = quack.clone();
		unavailable.available = false;
		assert!(state.play_sound(&unavailable).is_none());
		// Another server's sound needs the external-sounds permission and names its source.
		assert!(state.play_sound(&sound(4, Some(8))).is_none());
		let mut external = connected(ALLOWED | p::USE_EXTERNAL_SOUNDS);
		assert!(external.play_sound(&sound(4, Some(8))).is_none());

		assert!(matches!(
			state.play_sound(&sound(3, Some(9))),
			Some(Command::Soundboard(Request::Send {
				channel: Id(2),
				sound: Id(3),
				source_guild: None,
				..
			}))
		));
		assert!(state.play_sound(&quack).is_none());
		// An outcome for another request leaves the pending one in place.
		state.apply_soundboard(Event::Sent {
			request: state.soundboard.sending.unwrap().request,
			channel: Id(2),
			sound: Id(1),
			result: Ok(()),
		});
		assert!(state.soundboard.sending.is_some());
		state.apply_soundboard(Event::Sent {
			request: state.soundboard.sending.unwrap().request,
			channel: Id(2),
			sound: Id(3),
			result: Err(Failure::Forbidden),
		});
		assert!(state.soundboard.sending.is_none());
		assert!(state.soundboard.error.is_some());
		assert!(state.play_sound(&quack).is_some());
		assert!(state.soundboard.error.is_none());
		state.interrupt_soundboard();
		assert!(state.soundboard.sending.is_none());
	}

	#[test]
	fn entrance_sound_fires_once_per_join_and_voice_emoji_effects_expire() {
		let mut state = connected(ALLOWED);
		state.set_premium_type(2);
		// Initial poll requests LoadEntrance once before firing the entrance sound.
		let Some(Command::Soundboard(Request::Settings(work))) = state.poll_entrance_sound() else {
			panic!("initial poll should load entrance sound settings")
		};
		assert!(state.poll_entrance_sound().is_none());
		state.apply_soundboard(Event::Settings {
			work,
			result: Ok(SettingsResult::Entrance(Some((Some(Id(9)), Id(333))), None)),
		});
		let Some(Command::Soundboard(Request::SendEntrance {
			request,
			channel,
			sound,
			source_guild,
			..
		})) = state.poll_entrance_sound()
		else {
			panic!("entrance sound should fire once on initial join")
		};
		assert_eq!((channel, sound, source_guild), (Id(2), Id(333), None));
		// Must not repeat on subsequent polls or after reconnect of the same call.
		state.apply_soundboard(Event::Sent {
			request,
			channel: Id(2),
			sound: Id(333),
			result: Ok(()),
		});
		assert!(state.poll_entrance_sound().is_none());
		assert!(state.is_recent_local_soundboard_send(Id(2), Id(333)));
		// Emoji reaction effect sends and records an active participant effect badge.
		assert!(state.can_send_voice_emoji_effect());
		let Some(Command::Soundboard(Request::SendEmojiEffect {
			request: emoji_req,
			channel: emoji_ch,
			emoji_name,
			..
		})) = state.send_voice_emoji_effect("🎉".into(), None)
		else {
			panic!("emoji effect send")
		};
		assert_eq!((emoji_ch, emoji_name.as_str()), (Id(2), "🎉"));
		state.apply_soundboard(Event::EmojiSent {
			request: emoji_req,
			channel: Id(2),
			result: Ok(()),
		});
		state.apply_soundboard(Event::Effect {
			channel: Id(2),
			user: Id(77),
			sound: None,
			volume: 1.0,
			emoji_id: None,
			emoji_name: Some("🎉".into()),
			animation_type: Some(1),
			animation_id: Some(0),
		});
		let badge = state
			.active_voice_effect(Id(2), Id(77))
			.expect("active badge");
		assert_eq!(badge.emoji_name.as_deref(), Some("🎉"));
		// After EFFECT_DURATION, pruning removes the expired effect.
		let _ = state.prune_voice_effects(Instant::now() + Duration::from_secs(10));
		assert!(state.active_voice_effect(Id(2), Id(77)).is_none());
	}
}
