//! One explicitly joined DM or guild voice channel; bounded ephemeral participant state.
use crate::{
	State as ClientState,
	auth::{AuthState, Failure},
	screen,
};
pub use model::community::StageParticipation;
use model::{Id, Member};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
pub const MAX_PARTICIPANTS: usize = 64;
pub const MAX_DM_CALLS: usize = 64;
pub const MAX_DM_CALL_BYTES: usize = MAX_DM_CALLS * size_of::<Id>();
pub const MAX_ROSTER: usize = 4096;
pub const MAX_ROSTER_BYTES: usize = 1024 * 1024;
pub const MAX_CHANNEL_STATUSES: usize = 512;
pub const MAX_CHANNEL_STATUS_BYTES: usize = 1024 * 1024;
pub const MAX_CHANNEL_STATUS_CHARS: usize = 500;
/// Why joined media dropped when the voice server closed it. Discord also closes it (4014)
/// when it replaces the server or ends the Gateway session, so only the Gateway can say the
/// account was removed.
pub const CONNECTION_CLOSED: &str = "Discord voice connection closed; rejoin the call";
use std::fmt;
use zeroize::Zeroizing;

pub struct Secret(Zeroizing<String>);
impl Secret {
	pub fn new(value: String) -> Result<Self, Failure> {
		let value = Zeroizing::new(value);
		if value.is_empty() || value.len() > 2048 || !value.bytes().all(|b| b.is_ascii_graphic()) {
			return Err(Failure::Protocol);
		}
		Ok(Self(value))
	}
	pub fn expose(&self) -> &str {
		&self.0
	}
	pub(crate) fn bytes(&self) -> usize {
		self.0.capacity()
	}
}
impl fmt::Debug for Secret {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("VoiceSecret([REDACTED])")
	}
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MediaMode {
	#[default]
	Dave,
	Stage,
}
impl MediaMode {
	pub fn participant_limit(self) -> usize {
		if self == Self::Stage {
			MAX_ROSTER
		} else {
			MAX_PARTICIPANTS
		}
	}
}
pub struct VoiceConnection {
	pub mode: MediaMode,
	pub channel: Id,
	pub guild: Option<Id>,
	pub user: Id,
	/// Expected peer for a one-to-one DM; groups use the authenticated voice roster.
	pub peer: Option<Id>,
	pub session: Secret,
	pub token: Secret,
	pub endpoint: String,
	pub request: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
	Connecting,
	ConnectingTransport,
	Discovering,
	OpeningAudio,
	Ringing,
	Securing,
	Connected,
	Waiting,
	Failed,
}
impl Phase {
	pub fn label(self) -> &'static str {
		match self {
			Self::ConnectingTransport => "Connecting to voice server...",
			Self::Discovering => "Checking voice network...",
			Self::OpeningAudio => "Opening audio devices...",
			Self::Connecting => "Connecting call…",
			Self::Ringing => "Ringing…",
			Self::Securing => "Securing audio…",
			Self::Waiting => "Connected · waiting for others",
			Self::Connected => "Voice connected",
			Self::Failed => "Call failed",
		}
	}
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Participant {
	pub user: Id,
	pub muted: bool,
	pub deafened: bool,
	pub server_muted: bool,
	pub server_deafened: bool,
	pub stage: StageParticipation,
	/// Camera on (`self_video`); frames arrive on the call transport.
	pub video: bool,
	/// Go Live screen share announced (`self_stream`); viewing needs an explicit watch.
	pub streaming: bool,
}
#[derive(Clone)]
pub struct RosterEntry {
	pub guild: Id,
	pub channel: Id,
	pub participant: Participant,
	pub member: Option<Member>,
}
impl RosterEntry {
	pub fn bytes(&self) -> usize {
		// The member is stored inline, so only its heap counts beyond `Self`.
		size_of::<Self>()
			+ self
				.member
				.as_ref()
				.map_or(0, |m| m.bytes() - size_of::<Member>())
	}
}

pub struct StreamPreview {
	pub guild: Id,
	pub channel: Id,
	pub user: Id,
	pub request: u64,
	pub loading: bool,
	pub url: Option<String>,
	pub error: Option<&'static str>,
}
/// Automatic rejoins after joined media drops before the call fails.
pub const MAX_REJOIN_ATTEMPTS: u8 = 3;
/// Bounded simultaneous incoming DM / Group DM calls tracked independently.
pub const MAX_INCOMING_CALLS: usize = 8;
/// Bounded Go Live viewers retained per stream.
pub const MAX_STREAM_VIEWERS: usize = 128;
/// Bounded simultaneous Go Live streams watched concurrently in a single call.
pub const MAX_WATCHED_STREAMS: usize = 4;

/// State of one Go Live screen share this device explicitly chose to watch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchedStream {
	pub streamer: Id,
	/// Viewers currently watching this Go Live stream (`STREAM_UPDATE`).
	pub viewers: Vec<Id>,
	/// Service-reported pause state of this Go Live stream (`STREAM_UPDATE`).
	pub paused: bool,
}
impl WatchedStream {
	pub fn new(streamer: Id) -> Self {
		Self {
			streamer,
			viewers: Vec::new(),
			paused: false,
		}
	}
}

pub struct Call {
	pub channel: Id,
	pub guild: Option<Id>,
	pub connected_at: Option<Instant>,
	/// Changes even if audience/speaker transitions coalesce before a media poll.
	pub stage_revision: u64,
	pub media_mode: MediaMode,
	/// Only an explicit accept/become-speaker action may authorize a microphone in a Stage.
	pub stage_consent: bool,
	pub channel_started_at: Option<Instant>,
	pub server_muted: bool,
	pub server_deafened: bool,
	pub stage: StageParticipation,
	/// First join request in this logical call; unlike `request`, unchanged by media recovery.
	pub initial_request: u64,
	pub request: u64,
	pub phase: Phase,
	pub muted: bool,
	pub deafened: bool,
	pub participants: Vec<Participant>,
	pub camera: bool,
	/// Participants whose screen shares this device explicitly chose to watch (bounded to `MAX_WATCHED_STREAMS`).
	pub watched_streams: Vec<WatchedStream>,
	/// Viewers currently watching this user's outgoing Go Live stream (`STREAM_UPDATE`).
	pub stream_viewers: Vec<Id>,
	pub error: Option<&'static str>,
	/// Automatic rejoin after joined media dropped: the attempt (1-based) and why it dropped.
	/// Cleared once the replacement session connects.
	pub reconnecting: Option<(u8, &'static str)>,
}
impl Call {
	pub fn is_watching(&self, streamer: Id) -> bool {
		self.watched_streams.iter().any(|w| w.streamer == streamer)
	}
	pub fn watched_stream(&self, streamer: Id) -> Option<&WatchedStream> {
		self.watched_streams.iter().find(|w| w.streamer == streamer)
	}
	pub fn watched_stream_mut(&mut self, streamer: Id) -> Option<&mut WatchedStream> {
		self.watched_streams
			.iter_mut()
			.find(|w| w.streamer == streamer)
	}
	pub fn primary_watched_stream(&self) -> Option<Id> {
		self.watched_streams.first().map(|w| w.streamer)
	}
	pub fn stage_role(&self) -> StageParticipation {
		if self.stage == StageParticipation::Speaker && !self.stage_consent {
			StageParticipation::Invited
		} else {
			self.stage
		}
	}
	/// Discord's microphone indicator: deafening always reads (and is sent) as muted.
	pub fn self_muted(&self) -> bool {
		self.muted || self.deafened
	}
}
/// Applies one local mute (`deafen == false`) or deafen toggle to the latest `(muted, deafened)`.
///
/// `muted` is the microphone choice kept underneath a deafen, so undeafening restores it.
/// Unmuting while deafened clears both, as in Discord. Callers must pass the newest state,
/// never a snapshot taken before an earlier toggle in the same burst.
pub fn toggle_self_voice(muted: bool, deafened: bool, deafen: bool) -> (bool, bool) {
	match (deafen, deafened) {
		(true, _) => (muted, !deafened),
		(false, true) => (false, false),
		(false, false) => (!muted, false),
	}
}
#[derive(Default)]
pub struct State {
	pub active: Option<Call>,
	/// Last released local request: service departure or local-only abandonment.
	pub departed: Option<(Id, u64)>,
	/// Primary incoming call (always mirrors `incoming_calls.first().copied()`).
	pub incoming: Option<Id>,
	/// All simultaneous active incoming DM / Group DM calls (bounded to `MAX_INCOMING_CALLS`).
	pub incoming_calls: Vec<Id>,
	/// Incoming calls locally ignored without sending `stop-ringing` (bounded to `MAX_INCOMING_CALLS`).
	ignored_incoming: Vec<Id>,
	/// One explicit outgoing attempt, confirmed only by service ringing recipients.
	outgoing: Option<(Id, u64, bool)>,
	/// Known service calls, independent of ringing and this device's media session.
	pub(crate) dm_calls: Vec<Id>,
	/// Last reported members of each known DM call, so answering or joining shows them at once.
	pub(crate) dm_participants: Vec<(Id, Vec<Participant>)>,
	/// Service-confirmed ringing, at most 64 calls with 64 recipient IDs each.
	pub(crate) dm_ringing: Vec<(Id, Vec<Id>)>,
	/// Last reported or overridden DM / Group DM call voice regions, bounded to `MAX_DM_CALLS`.
	pub(crate) dm_call_regions: Vec<(Id, String)>,
	pub ring_error: Option<(Id, u64, &'static str)>,
	pub roster: Vec<RosterEntry>,
	/// Ephemeral server-provided channel text; independent of this device's joined call.
	pub channel_statuses: std::collections::BTreeMap<Id, String>,
	pub(crate) status_requested: Option<Id>,
	pub(crate) status_retry: Option<Instant>,
	pub(crate) status_edit_pending: Option<(Id, u64)>,
	pub(crate) status_edit_error: Option<(Id, Failure)>,
	pub preview: Option<StreamPreview>,
	sequence: u64,
}
impl State {
	pub(crate) fn sync_incoming(&mut self) {
		self.incoming = self.incoming_calls.first().copied();
	}
	pub(crate) fn clear_incoming(&mut self) {
		self.incoming_calls.clear();
		self.ignored_incoming.clear();
		self.sync_incoming();
	}
	pub(crate) fn clear_outgoing(&mut self) {
		self.outgoing = None;
	}
	pub fn dm_call_region(&self, channel: Id) -> Option<&str> {
		self.dm_call_regions
			.iter()
			.find(|(id, _)| *id == channel)
			.map(|(_, region)| region.as_str())
	}
	/// Bounded, retained private-call membership across conversations.
	pub fn dm_call_participants(&self) -> impl Iterator<Item = (Id, &[Participant])> {
		self.dm_participants
			.iter()
			.map(|(channel, participants)| (*channel, participants.as_slice()))
	}
	/// Known private-call membership, including calls this device has not joined.
	pub fn dm_participants(&self, channel: Id) -> &[Participant] {
		self.dm_participants
			.iter()
			.find(|(id, _)| *id == channel)
			.map_or_else(
				|| {
					self.active
						.as_ref()
						.filter(|call| call.channel == channel && call.guild.is_none())
						.map_or(&[][..], |call| call.participants.as_slice())
				},
				|(_, participants)| participants.as_slice(),
			)
	}
	pub fn has_dm_call(&self, channel: Id) -> bool {
		self.dm_calls.contains(&channel)
	}
	pub fn ringing(&self, channel: Id) -> &[Id] {
		self.dm_ringing
			.iter()
			.find(|(id, _)| *id == channel)
			.map_or(&[], |(_, recipients)| recipients)
	}
}
#[derive(Clone, Copy, Debug)]
pub enum Command {
	ChannelInfo {
		guild: Id,
	},
	/// Retire an unconfirmed local negotiation without changing service voice state.
	AbandonSession {
		channel: Id,
		request: u64,
	},
	/// Local transport accepted this Gateway negotiation candidate; never sent on the wire.
	ConfirmSession {
		channel: Id,
		request: u64,
		revision: u64,
	},
	Sync {
		channel: Id,
	},
	Ring {
		channel: Id,
		request: u64,
	},
	RingRecipient {
		channel: Id,
		request: u64,
		recipient: Id,
		stop: bool,
	},
	Join {
		channel: Id,
		request: u64,
		ring: bool,
		mute: bool,
		deaf: bool,
	},
	Leave {
		channel: Id,
		request: u64,
	},
	SetMute {
		channel: Id,
		request: u64,
		mute: bool,
		deaf: bool,
	},
	StartStream {
		channel: Id,
		request: u64,
		stream_request: u64,
	},
	StopStream {
		channel: Id,
		request: u64,
		stream_request: u64,
	},
	SetCamera {
		channel: Id,
		request: u64,
		enabled: bool,
	},
	WatchStream {
		channel: Id,
		request: u64,
		stream_request: u64,
		streamer: Id,
	},
	StopWatching {
		channel: Id,
		request: u64,
		stream_request: u64,
		streamer: Id,
	},
	Decline {
		channel: Id,
	},
}
pub enum Event {
	/// Gateway accepted the current local transport candidate, scoped to its attempt.
	SessionConfirmed {
		channel: Id,
		request: u64,
		revision: u64,
	},
	/// Local confirmation admission failed; only the exact unconfirmed candidate may consume it.
	SessionConfirmationFailed {
		channel: Id,
		request: u64,
		revision: u64,
		message: &'static str,
	},
	/// The confirmed local voice session was replaced. No service hangup is needed.
	TakenOver {
		channel: Id,
		request: u64,
		moved: bool,
	},
	Departed {
		channel: Id,
		request: u64,
	},
	/// Discord moved this device's own session to another voice channel of the same server.
	/// The call follows it; no join is sent.
	Moved {
		channel: Id,
		request: u64,
	},
	Snapshot {
		partial: bool,
		guild: Option<Id>,
		participants: Vec<RosterEntry>,
	},
	Call {
		channel: Id,
		ringing: Option<Vec<Id>>,
		participants: Option<Vec<Participant>>,
		region: Option<String>,
		unavailable: bool,
	},
	Deleted {
		channel: Id,
	},
	ChannelStarted {
		guild: Id,
		channel: Id,
		unix_seconds: Option<u64>,
	},
	ChannelStatus {
		guild: Id,
		channel: Id,
		status: Option<String>,
	},
	ChannelStatuses {
		guild: Id,
		statuses: Vec<(Id, Option<String>)>,
	},
	ChannelInfoUnavailable {
		guild: Id,
	},
	State {
		guild: Option<Id>,
		member: Option<Box<Member>>,
		server_muted: bool,
		server_deafened: bool,
		stage: StageParticipation,
		request: Option<u64>,
		channel: Option<Id>,
		user: Id,
		session: Option<Secret>,
		/// Bounded Gateway candidate identity; not a Discord session identifier.
		negotiation_revision: Option<u64>,
		muted: bool,
		deafened: bool,
		video: bool,
		streaming: bool,
	},
	Server {
		request: u64,
		channel: Id,
		negotiation_revision: Option<u64>,
		token: Option<Secret>,
		endpoint: Option<String>,
	},
	Progress {
		channel: Id,
		request: u64,
		phase: Phase,
	},
	Failed {
		channel: Id,
		request: u64,
		message: &'static str,
	},
	/// A recipient action failed; the joined call and its media remain active.
	RingFailed {
		channel: Id,
		request: u64,
		message: &'static str,
	},
	Stream {
		channel: Id,
		request: u64,
		stream_request: u64,
		event: screen::Event,
	},
	/// Negotiation for watching another participant's screen share.
	Watch {
		channel: Id,
		request: u64,
		stream_request: u64,
		streamer: Id,
		event: screen::Event,
	},
}
impl Event {
	pub fn bytes(&self) -> usize {
		match self {
			Self::ChannelStatuses { statuses, .. } => {
				statuses.capacity() * size_of::<(Id, Option<String>)>()
					+ statuses
						.iter()
						.map(|(_, status)| status.as_ref().map_or(0, String::capacity))
						.sum::<usize>()
			}
			Self::ChannelStatus { status, .. } => status.as_ref().map_or(0, String::capacity),
			Self::Snapshot { participants, .. } => {
				participants.capacity() * size_of::<RosterEntry>()
					+ participants.iter().map(RosterEntry::bytes).sum::<usize>()
			}
			Self::Call {
				ringing,
				participants,
				region,
				..
			} => {
				ringing
					.as_ref()
					.map_or(0, |v| v.capacity() * size_of::<Id>())
					+ participants
						.as_ref()
						.map_or(0, |v| v.capacity() * size_of::<Participant>())
					+ region.as_ref().map_or(0, String::capacity)
			}
			Self::State {
				session, member, ..
			} => {
				session.as_ref().map_or(0, Secret::bytes)
					+ member.as_deref().map_or(0, Member::bytes)
			}
			Self::Server {
				token, endpoint, ..
			} => {
				token.as_ref().map_or(0, Secret::bytes)
					+ endpoint.as_ref().map_or(0, String::capacity)
			}
			Self::Stream { event, .. } | Self::Watch { event, .. } => event.bytes(),
			_ => 0,
		}
	}
}
impl ClientState {
	pub(crate) fn retry_voice_channel_statuses(&mut self, guild: Id) {
		if self.voice.status_requested == Some(guild) {
			self.voice.status_requested = None;
			self.voice.status_retry = Some(Instant::now() + Duration::from_secs(1));
		}
	}
	pub fn voice_status_retry_delay(&self) -> Option<Duration> {
		let now = Instant::now();
		self.voice
			.status_retry
			.filter(|time| *time > now)
			.map(|time| time.duration_since(now))
	}
	pub fn voice_channel_status(&self, channel: Id) -> Option<&str> {
		((self.demo || (self.auth == AuthState::Authenticated && self.gateway_connected))
			&& self.can_view(channel)
			&& self.channel(channel).is_some_and(|value| value.kind == 2))
		.then(|| {
			self.voice
				.channel_statuses
				.get(&channel)
				.map(String::as_str)
		})
		.flatten()
	}
	pub fn can_set_voice_channel_status(&self, channel: Id) -> bool {
		let connected =
			self.demo || (self.auth == AuthState::Authenticated && self.gateway_connected);
		connected
			&& self.can_view(channel)
			&& self
				.channel(channel)
				.is_some_and(|value| value.kind == 2 && value.guild.is_some())
			&& (self.demo
				|| self.permission(channel, model::permissions::SET_VOICE_CHANNEL_STATUS)
					== Some(true)
				|| self.permission(channel, model::permissions::MANAGE_CHANNELS) == Some(true))
	}
	pub fn voice_status_edit_pending(&self, channel: Id) -> bool {
		self.voice
			.status_edit_pending
			.is_some_and(|(ch, _)| ch == channel)
	}
	pub fn voice_status_edit_error(&self, channel: Id) -> Option<Failure> {
		self.voice
			.status_edit_error
			.filter(|(ch, _)| *ch == channel)
			.map(|(_, err)| err)
	}
	pub fn clear_voice_status_edit_error(&mut self, channel: Id) {
		if self
			.voice
			.status_edit_error
			.is_some_and(|(ch, _)| ch == channel)
		{
			self.voice.status_edit_error = None;
		}
	}
	pub fn set_voice_channel_status(&mut self, channel: Id, raw: &str) -> Option<crate::Command> {
		if !self.can_set_voice_channel_status(channel) || self.voice.status_edit_pending.is_some() {
			return None;
		}
		let cleaned: String = raw
			.chars()
			.filter(|ch| !ch.is_control())
			.take(MAX_CHANNEL_STATUS_CHARS)
			.collect();
		let status = cleaned.trim().to_owned();
		if status.len() > MAX_CHANNEL_STATUS_CHARS * 4 {
			return None;
		}
		self.voice.sequence = self.voice.sequence.wrapping_add(1);
		let request = self.voice.sequence;
		self.voice.status_edit_pending = Some((channel, request));
		self.voice.status_edit_error = None;
		Some(crate::Command::SetVoiceStatus {
			channel,
			status,
			request,
		})
	}
	pub(crate) fn apply_voice_status_set(
		&mut self,
		channel: Id,
		status: String,
		request: u64,
		result: Result<(), Failure>,
	) {
		if self.voice.status_edit_pending != Some((channel, request)) {
			return;
		}
		self.voice.status_edit_pending = None;
		match result {
			Ok(()) => {
				self.voice.status_edit_error = None;
				if status.is_empty() {
					self.voice.channel_statuses.remove(&channel);
				} else if self.can_view(channel)
					&& self.channel(channel).is_some_and(|c| c.kind == 2)
				{
					let previous = self
						.voice
						.channel_statuses
						.get(&channel)
						.map_or(0, String::len);
					let current_bytes: usize =
						self.voice.channel_statuses.values().map(String::len).sum();
					if (previous > 0 || self.voice.channel_statuses.len() < MAX_CHANNEL_STATUSES)
						&& current_bytes
							.saturating_sub(previous)
							.saturating_add(status.len())
							<= MAX_CHANNEL_STATUS_BYTES
					{
						self.voice.channel_statuses.insert(channel, status);
					}
				}
				self.revision += 1;
			}
			Err(failure) if failure.ends_session() => {
				self.fail(failure);
			}
			Err(failure) => {
				self.voice.status_edit_error = Some((channel, failure));
			}
		}
	}
	pub(crate) fn reject_voice_status_set(&mut self, channel: Id, request: u64) {
		if self.voice.status_edit_pending == Some((channel, request)) {
			self.voice.status_edit_pending = None;
			self.voice.status_edit_error = Some((channel, Failure::Capacity));
		}
	}
	/// Initial ephemeral metadata is independent of member-list support and joining a call.
	pub fn request_voice_channel_statuses(&mut self) -> Option<crate::Command> {
		if self.demo || self.auth != AuthState::Authenticated || !self.gateway_connected {
			return None;
		}
		let Some(guild) = self
			.selected
			.and_then(|id| self.channel(id))
			.and_then(|c| c.guild)
		else {
			self.voice.status_requested = None;
			return None;
		};
		if self.voice.status_requested == Some(guild)
			|| self
				.voice
				.status_retry
				.is_some_and(|time| Instant::now() < time)
			|| !self
				.channels
				.iter()
				.any(|c| c.guild == Some(guild) && c.kind == 2 && self.can_view(c.id))
		{
			return None;
		}
		self.voice.status_requested = Some(guild);
		self.voice.status_retry = None;
		let active = self.voice.active.as_ref().map(|call| call.channel);
		let retained: std::collections::BTreeSet<_> = self
			.channels
			.iter()
			.filter(|channel| channel.guild == Some(guild) && channel.kind == 2)
			.map(|channel| channel.id)
			.chain(active)
			.collect();
		self.voice
			.channel_statuses
			.retain(|channel, _| retained.contains(channel));
		Some(crate::Command::Voice(Command::ChannelInfo { guild }))
	}
	pub fn request_stream_preview(
		&mut self,
		guild: Id,
		channel: Id,
		user: Id,
	) -> Option<crate::Command> {
		self.voice.sequence = self.voice.sequence.wrapping_add(1);
		let request = self.voice.sequence;
		let allowed = !self.demo
			&& self.auth == AuthState::Authenticated
			&& self.gateway_connected
			&& self.has_voice_access(channel)
			&& self.voice.roster.iter().any(|entry| {
				entry.guild == guild
					&& entry.channel == channel
					&& entry.participant.user == user
					&& entry.participant.streaming
			});
		self.voice.preview = Some(StreamPreview {
			guild,
			channel,
			user,
			request,
			loading: allowed,
			url: None,
			error: (!allowed).then_some("Stream preview unavailable while disconnected"),
		});
		allowed.then_some(crate::Command::StreamPreview {
			guild,
			channel,
			user,
			request,
		})
	}

	pub(crate) fn apply_stream_preview(
		&mut self,
		guild: Id,
		channel: Id,
		user: Id,
		request: u64,
		result: Result<String, Failure>,
	) {
		if let Err(failure) = &result
			&& failure.ends_session()
			&& *failure != Failure::Capacity
		{
			self.fail(*failure);
			return;
		}
		if !self.can_call(channel) {
			if self
				.voice
				.preview
				.as_ref()
				.is_some_and(|preview| preview.channel == channel)
			{
				self.voice.preview = None;
			}
			return;
		}
		let Some(preview) = self.voice.preview.as_mut().filter(|preview| {
			preview.guild == guild
				&& preview.channel == channel
				&& preview.user == user
				&& preview.request == request
		}) else {
			return;
		};
		preview.loading = false;
		match result {
			Ok(url) if url.len() <= 2048 => preview.url = Some(url),
			Ok(_) => preview.error = Some("Stream preview response was too large"),
			Err(_) => preview.error = Some("Stream preview hidden or unavailable"),
		}
	}

	pub fn outgoing_ring(&mut self) -> Option<Id> {
		let (channel, request, confirmed) = self.voice.outgoing?;
		if !self.can_call(channel)
			|| self.voice.active.as_ref().is_none_or(|call| {
				call.channel != channel
					|| call.request != request
					|| matches!(call.phase, Phase::Connected | Phase::Failed)
			}) {
			self.voice.outgoing = None;
			return None;
		}
		confirmed.then_some(channel)
	}
	pub fn can_call(&self, channel: Id) -> bool {
		!self.demo
			&& self.auth == AuthState::Authenticated
			&& self.gateway_connected
			&& !self.spam_direct(channel)
			&& self.has_voice_access(channel)
	}
	pub(crate) fn has_voice_access(&self, channel: Id) -> bool {
		self.permission(
			channel,
			model::permissions::VIEW_CHANNEL | model::permissions::CONNECT,
		) == Some(true)
			&& self
				.voice
				.active
				.as_ref()
				.filter(|c| c.channel == channel)
				.is_none_or(|call| {
					call.media_mode
						== if self.is_stage(channel) {
							MediaMode::Stage
						} else {
							MediaMode::Dave
						}
				}) && self.channels.iter().any(|c| {
			c.id == channel
				&& ((c.guild.is_some() && matches!(c.kind, 2 | 13))
					|| (c.guild.is_none()
						&& ((c.kind == 1 && c.recipients.len() == 1)
							|| (c.kind == 3 && c.recipients.len() < MAX_PARTICIPANTS))))
		})
	}
	fn dm_call_participant(&self, channel: Id, user: Id) -> bool {
		self.channel(channel).is_some_and(|c| {
			c.guild.is_none()
				&& matches!(c.kind, 1 | 3)
				&& (self.user.as_ref().is_some_and(|own| own.id == user)
					|| c.recipients.iter().any(|recipient| recipient.id == user))
		})
	}
	pub fn can_camera(&self, channel: Id) -> bool {
		self.can_call(channel)
			&& (!self.is_stage(channel) || self.can_speak(channel))
			&& self.permission(channel, model::permissions::STREAM) == Some(true)
	}
	pub fn start_call(&mut self, channel: Id, ring: bool) -> Option<crate::Command> {
		self.start_call_with_mute(channel, ring, false, false)
	}
	pub fn start_call_with_mute(
		&mut self,
		channel: Id,
		ring: bool,
		muted: bool,
		deafened: bool,
	) -> Option<crate::Command> {
		if !self.can_call(channel) || self.voice.active.is_some() {
			return None;
		}
		let guild = self.channel(channel)?.guild;
		let media_mode = if self.is_stage(channel) {
			MediaMode::Stage
		} else {
			MediaMode::Dave
		};
		let ring = ring && guild.is_none() && !self.voice.has_dm_call(channel);
		let participants: Vec<_> = if guild.is_some() {
			self.voice
				.roster
				.iter()
				.filter(|r| r.channel == channel)
				.map(|r| r.participant)
				.collect()
		} else {
			self.voice.dm_participants(channel).to_vec()
		};
		if participants.len() >= media_mode.participant_limit() {
			self.status = "Voice channel exceeds the bounded participant limit";
			return None;
		}
		let own = participants
			.iter()
			.find(|p| self.user.as_ref().is_some_and(|u| u.id == p.user));
		let server_muted = own.is_some_and(|p| {
			p.server_muted
				|| (media_mode == MediaMode::Dave
					&& matches!(p.stage, StageParticipation::Audience { .. }))
		});
		let server_deafened = own.is_some_and(|p| p.server_deafened);
		let stage = if self.is_stage(channel) {
			StageParticipation::Audience { requested: false }
		} else {
			StageParticipation::Unknown
		};
		let muted = muted || !self.can_speak(channel);
		self.voice.sequence = self.voice.sequence.wrapping_add(1);
		let request = self.voice.sequence;
		self.voice.outgoing = ring.then_some((channel, request, false));
		self.voice.ring_error = None;
		self.clear_voice_emoji_sending();
		self.voice.active = Some(Call {
			channel,
			guild,
			connected_at: None,
			stage_revision: 0,
			media_mode,
			stage_consent: false,
			channel_started_at: None,
			server_muted,
			server_deafened,
			stage,
			initial_request: request,
			request,
			phase: Phase::Connecting,
			muted,
			deafened,
			camera: false,
			watched_streams: Vec::new(),
			stream_viewers: Vec::new(),
			participants,
			error: None,
			reconnecting: None,
		});
		self.voice.incoming_calls.retain(|id| *id != channel);
		self.voice.ignored_incoming.retain(|id| *id != channel);
		self.voice.sync_incoming();
		Some(crate::Command::Voice(Command::Join {
			channel,
			request,
			ring,
			mute: muted || deafened,
			deaf: deafened,
		}))
	}
	/// Joined media for `request` dropped; keep the call (and Discord's voice state) while the
	/// desktop waits to rejoin. Media-dependent state ends with the old session.
	pub fn reconnect_call(&mut self, request: u64, attempt: u8, reason: &'static str) {
		if let Some(channel) = self
			.voice
			.active
			.as_ref()
			.filter(|c| c.request == request)
			.map(|c| c.channel)
		{
			self.retire_community_call(channel, request);
			self.clear_voice_emoji_sending();
		}
		let is_stage = self
			.voice
			.active
			.as_ref()
			.is_some_and(|call| self.is_stage(call.channel));
		if let Some(call) = &mut self.voice.active
			&& call.request == request
			&& call.phase != Phase::Failed
		{
			call.phase = Phase::Connecting;
			call.camera = false;
			call.watched_streams.clear();
			call.stream_viewers.clear();
			call.reconnecting = Some((attempt, reason));
			if is_stage {
				call.stage = StageParticipation::Unknown;
				call.stage_consent = false;
				call.stage_revision = call.stage_revision.wrapping_add(1);
				call.muted = true;
			}
		}
	}
	/// Rejoin the reconnecting call with a fresh Discord voice session, as Discord's client
	/// does after its media connection drops. Never rings and keeps the mute choice.
	pub fn rejoin_call(&mut self) -> Option<crate::Command> {
		let call = self.voice.active.as_ref()?;
		if call.reconnecting.is_none()
			|| call.phase == Phase::Failed
			|| !self.gateway_connected
			|| !self.can_call(call.channel)
		{
			return None;
		}
		let is_stage = self.is_stage(call.channel);
		let muted = call.muted || !self.can_speak(call.channel) || is_stage;
		self.voice.sequence = self.voice.sequence.wrapping_add(1);
		let request = self.voice.sequence;
		self.clear_voice_emoji_sending();
		let call = self.voice.active.as_mut()?;
		call.request = request;
		if is_stage {
			call.stage = StageParticipation::Unknown;
			call.stage_consent = false;
			call.stage_revision = call.stage_revision.wrapping_add(1);
		}
		call.muted = muted;
		Some(crate::Command::Voice(Command::Join {
			channel: call.channel,
			request,
			ring: false,
			mute: muted || call.deafened,
			deaf: call.deafened,
		}))
	}
	pub fn leave_call(&mut self) -> Option<crate::Command> {
		self.voice.outgoing = None;
		let call = self.voice.active.take()?;
		self.retire_community_call(call.channel, call.request);
		self.clear_voice_emoji_sending();
		self.voice.ring_error = None;
		self.voice.departed = None;
		Some(crate::Command::Voice(Command::Leave {
			channel: call.channel,
			request: call.request,
		}))
	}
	pub fn ring_recipient(
		&self,
		channel: Id,
		request: u64,
		recipient: Id,
		stop: bool,
	) -> Option<crate::Command> {
		let call = self.voice.active.as_ref()?;
		if call.channel != channel
			|| call.request != request
			|| call.guild.is_some()
			|| !matches!(call.phase, Phase::Connected | Phase::Waiting)
			|| !self.can_call(channel)
			|| self.user.as_ref().is_none_or(|own| own.id == recipient)
			|| !self.dm_call_participant(channel, recipient)
			|| (!stop && call.participants.iter().any(|p| p.user == recipient))
			|| !self.voice.dm_ringing.iter().any(|(id, _)| *id == channel)
			|| self.voice.ringing(channel).contains(&recipient) != stop
		{
			return None;
		}
		Some(crate::Command::Voice(Command::RingRecipient {
			channel,
			request,
			recipient,
			stop,
		}))
	}
	pub fn set_call_mute(&mut self, muted: bool, deafened: bool) -> Option<crate::Command> {
		let channel = self.voice.active.as_ref()?.channel;
		if !self.demo && !self.can_call(channel) {
			return None;
		}
		let muted = muted || (!self.demo && !self.can_speak(channel));
		let call = self.voice.active.as_mut()?;
		if call.phase == Phase::Failed {
			return None;
		}
		call.muted = muted;
		call.deafened = deafened;
		Some(crate::Command::Voice(Command::SetMute {
			channel: call.channel,
			request: call.request,
			mute: muted || deafened,
			deaf: deafened,
		}))
	}
	pub fn decline_call(&mut self) -> Option<crate::Command> {
		let channel = self.voice.incoming?;
		self.decline_incoming_call(channel)
	}
	/// Decline a specific incoming DM / Group DM call, sending `stop-ringing`.
	pub fn decline_incoming_call(&mut self, channel: Id) -> Option<crate::Command> {
		if !self.voice.incoming_calls.contains(&channel) && self.voice.incoming != Some(channel) {
			return None;
		}
		self.voice.incoming_calls.retain(|id| *id != channel);
		self.voice.ignored_incoming.retain(|id| *id != channel);
		self.voice.sync_incoming();
		Some(crate::Command::Voice(Command::Decline { channel }))
	}
	/// Silence an incoming DM / Group DM ring locally without sending `stop-ringing`.
	pub fn ignore_incoming_call(&mut self, channel: Id) -> bool {
		if !self.voice.incoming_calls.contains(&channel) && self.voice.incoming != Some(channel) {
			return false;
		}
		self.voice.incoming_calls.retain(|id| *id != channel);
		if !self.voice.ignored_incoming.contains(&channel) {
			if self.voice.ignored_incoming.len() >= MAX_INCOMING_CALLS {
				self.voice.ignored_incoming.remove(0);
			}
			self.voice.ignored_incoming.push(channel);
		}
		self.voice.sync_incoming();
		true
	}
	/// Override the voice region for an active DM / Group DM call (`PATCH /channels/{id}/call`).
	pub fn set_dm_call_region(
		&mut self,
		channel: Id,
		region: Option<String>,
	) -> Option<crate::Command> {
		let valid_dm = self
			.channel(channel)
			.is_some_and(|c| c.guild.is_none() && matches!(c.kind, 1 | 3));
		let in_call = self
			.voice
			.active
			.as_ref()
			.is_some_and(|call| call.channel == channel && call.guild.is_none());
		if !valid_dm || !in_call {
			return None;
		}
		if let Some(ref region) = region
			&& (region.is_empty()
				|| region.len() > 64
				|| !region
					.bytes()
					.all(|b| b.is_ascii_alphanumeric() || b == b'-'))
		{
			return None;
		}
		self.remember_dm_call_region(channel, region.clone());
		if self.demo {
			return None;
		}
		if self.auth != AuthState::Authenticated || !self.gateway_connected {
			return None;
		}
		Some(crate::Command::SetCallRegion { channel, region })
	}
	fn remember_dm_call_region(&mut self, channel: Id, region: Option<String>) {
		self.voice.dm_call_regions.retain(|(id, _)| *id != channel);
		if let Some(mut region) = region {
			region.shrink_to_fit();
			while self.voice.dm_call_regions.len() >= MAX_DM_CALLS {
				self.voice.dm_call_regions.remove(0);
			}
			self.voice.dm_call_regions.push((channel, region));
		}
	}
	pub fn set_call_camera(&mut self, enabled: bool) -> Option<crate::Command> {
		let call = self.voice.active.as_ref()?;
		if call.camera == enabled
			|| (enabled
				&& (!matches!(call.phase, Phase::Connected | Phase::Waiting)
					|| !self.can_camera(call.channel)))
		{
			return None;
		}
		let call = self.voice.active.as_mut()?;
		call.camera = enabled;
		Some(crate::Command::Voice(Command::SetCamera {
			channel: call.channel,
			request: call.request,
			enabled,
		}))
	}
	/// Choose a streaming participant of the connected call to watch (up to `MAX_WATCHED_STREAMS`
	/// simultaneously). Nothing connects until the desktop negotiates the stream; `None` when the
	/// choice is not possible or the concurrent limit is reached.
	pub fn watch_stream(&mut self, streamer: Id) -> Option<()> {
		let own = self.user.as_ref().map(|user| user.id);
		let call = self.voice.active.as_mut()?;
		if !matches!(call.phase, Phase::Connected | Phase::Waiting)
			|| call.is_watching(streamer)
			|| call.watched_streams.len() >= MAX_WATCHED_STREAMS
			|| own == Some(streamer)
			|| !call
				.participants
				.iter()
				.any(|p| p.user == streamer && p.streaming)
		{
			return None;
		}
		call.watched_streams.push(WatchedStream::new(streamer));
		Some(())
	}
	/// Stop watching one specific participant's Go Live stream.
	pub fn stop_watching_stream(&mut self, streamer: Id) {
		if let Some(call) = &mut self.voice.active {
			call.watched_streams.retain(|w| w.streamer != streamer);
		}
	}
	/// Stop watching all currently watched Go Live streams.
	pub fn stop_watching_all(&mut self) {
		if let Some(call) = &mut self.voice.active {
			call.watched_streams.clear();
		}
	}
	pub fn stop_watching(&mut self) {
		self.stop_watching_all();
	}
	pub fn apply_voice(&mut self, event: Event) {
		match event {
			Event::RingFailed {
				channel,
				request,
				message,
			} => {
				if self
					.voice
					.active
					.as_ref()
					.is_some_and(|call| call.channel == channel && call.request == request)
				{
					self.status = message;
					self.voice.ring_error = Some((channel, request, message));
				}
			}
			Event::TakenOver {
				channel, request, ..
			} => {
				if self
					.voice
					.active
					.as_ref()
					.is_some_and(|call| call.channel == channel && call.request == request)
				{
					self.voice.ring_error = None;
					self.voice.active = None;
					self.voice.outgoing = None;
					self.voice.departed = Some((channel, request));
					self.clear_voice_emoji_sending();
					self.status = "This device's call session was replaced";
				}
			}
			Event::Departed { channel, request } => {
				self.voice.departed = Some((channel, request));
			}
			Event::Moved { channel, request } => {
				let Some((guild, previous)) =
					self.voice
						.active
						.as_ref()
						.filter(|call| {
							call.request == request
								&& call.guild.is_some() && call.phase != Phase::Failed
						})
						.map(|call| (call.guild, call.channel))
				else {
					return;
				};
				let target_ok = self.auth == AuthState::Authenticated
					&& self.gateway_connected
					&& self
						.channel(channel)
						.is_some_and(|c| c.guild == guild && matches!(c.kind, 2 | 13))
					&& self.permission(
						channel,
						model::permissions::VIEW_CHANNEL | model::permissions::CONNECT,
					) == Some(true);
				if !target_ok {
					self.end_voice_channel(previous);
					self.status = "Moved to an unavailable voice channel";
					return;
				}
				let new_mode = if self.is_stage(channel) {
					MediaMode::Stage
				} else {
					MediaMode::Dave
				};
				if let Some(call) = &mut self.voice.active
					&& call.request == request
					&& call.channel == previous
					&& call.phase != Phase::Failed
				{
					call.channel = channel;
					call.channel_started_at = None;
					// Video and watched streams belong to the channel left behind.
					call.camera = false;
					call.watched_streams.clear();
					call.stream_viewers.clear();
					if call.media_mode != new_mode {
						call.media_mode = new_mode;
						call.stage_consent = false;
						call.stage_revision = call.stage_revision.wrapping_add(1);
					}
					self.voice.ring_error = None;
					self.clear_voice_emoji_sending();
					self.refresh_voice_participants();
					if previous != channel {
						self.invalidate_navigation();
					}
				}
			}
			Event::Snapshot {
				partial,
				guild,
				participants,
			} => {
				if !partial {
					self.voice
						.roster
						.retain(|r| Some(r.guild) != guild && guild.is_some());
				}
				for entry in participants {
					if guild.is_some_and(|guild| entry.guild != guild) {
						continue;
					}
					if !self.update_roster(entry) {
						break;
					}
				}
				if self.voice.preview.as_ref().is_some_and(|preview| {
					!self.voice.roster.iter().any(|entry| {
						entry.guild == preview.guild
							&& entry.channel == preview.channel
							&& entry.participant.user == preview.user
							&& entry.participant.streaming
					})
				}) {
					self.voice.preview = None;
				}
				self.refresh_voice_participants();
			}
			Event::Call {
				channel,
				ringing,
				participants,
				region,
				unavailable,
			} => {
				if self.auth != AuthState::Authenticated
					|| !self.has_voice_access(channel)
					|| self.channel(channel).is_none_or(|c| c.guild.is_some())
				{
					return;
				}
				if ringing.as_ref().is_some_and(|r| {
					r.len() > MAX_PARTICIPANTS
						|| r.iter().enumerate().any(|(index, user)| {
							!self.dm_call_participant(channel, *user) || r[..index].contains(user)
						})
				}) || participants.as_ref().is_some_and(|p| {
					p.len() > MAX_PARTICIPANTS
						|| p.iter().enumerate().any(|(index, participant)| {
							!self.dm_call_participant(channel, participant.user)
								|| p[..index]
									.iter()
									.any(|other| other.user == participant.user)
						})
				}) {
					return;
				}
				if unavailable {
					self.end_voice_channel(channel);
					return;
				}
				if !self.voice.has_dm_call(channel) {
					if self.voice.dm_calls.len() >= MAX_DM_CALLS
						|| (self.voice.dm_calls.len() + 1) * size_of::<Id>() > MAX_DM_CALL_BYTES
					{
						// ponytail: oldest call metadata is evicted; viewing that DM queries it again.
						let evicted = self.voice.dm_calls.remove(0);
						self.voice.dm_participants.retain(|(id, _)| *id != evicted);
						self.voice.dm_ringing.retain(|(id, _)| *id != evicted);
						self.voice.dm_call_regions.retain(|(id, _)| *id != evicted);
					}
					self.voice.dm_calls.push(channel);
				}
				if let Some(region) = region {
					self.remember_dm_call_region(channel, Some(region));
				}
				if let Some(ringing) = ringing {
					// Service call updates have no request ID; only a current explicit
					// outgoing attempt for this channel may consume their ringing state.
					if let Some((outgoing_channel, request, confirmed)) = self.voice.outgoing
						&& outgoing_channel == channel
						&& self
							.voice
							.active
							.as_ref()
							.is_some_and(|call| call.channel == channel && call.request == request)
					{
						let peer_ringing = self
							.user
							.as_ref()
							.is_some_and(|own| ringing.iter().any(|user| *user != own.id));
						// CALL_CREATE can be empty before the explicit REST ring is sent.
						self.voice.outgoing = if peer_ringing || !confirmed {
							Some((channel, request, peer_ringing))
						} else {
							None
						};
					}
					if self.user.as_ref().is_some_and(|u| ringing.contains(&u.id))
						&& self
							.voice
							.active
							.as_ref()
							.is_none_or(|c| c.channel != channel)
					{
						if !self.voice.ignored_incoming.contains(&channel)
							&& !self.voice.incoming_calls.contains(&channel)
							&& self.voice.incoming_calls.len() < MAX_INCOMING_CALLS
						{
							self.voice.incoming_calls.push(channel);
						}
					} else {
						self.voice.incoming_calls.retain(|id| *id != channel);
						self.voice.ignored_incoming.retain(|id| *id != channel);
					}
					self.voice.sync_incoming();
					self.voice.dm_ringing.retain(|(id, _)| *id != channel);
					let mut retained = Vec::with_capacity(MAX_PARTICIPANTS);
					retained.extend(ringing);
					self.voice.dm_ringing.push((channel, retained));
				}
				if let Some(mut participants) = participants {
					participants.shrink_to_fit();
					if let Some(call) = &mut self.voice.active
						&& call.channel == channel
					{
						if self.user.as_ref().is_some_and(|own| {
							participants
								.iter()
								.any(|participant| participant.user != own.id)
						}) {
							self.voice.outgoing = None;
						}
						call.participants = participants.clone();
						call.watched_streams.retain(|watched| {
							participants
								.iter()
								.any(|p| p.user == watched.streamer && p.streaming)
						});
					}
					self.remember_dm_participants(channel, participants);
				}
			}
			Event::Deleted { channel } => self.end_voice_channel(channel),
			Event::ChannelInfoUnavailable { guild } => self.retry_voice_channel_statuses(guild),
			Event::ChannelStatuses { guild, statuses } => {
				if statuses.len() > MAX_CHANNEL_STATUSES
					|| statuses
						.iter()
						.map(|(_, status)| status.as_ref().map_or(0, String::capacity))
						.sum::<usize>() > MAX_CHANNEL_STATUS_BYTES
				{
					return;
				}
				for (channel, status) in statuses {
					self.apply_voice(Event::ChannelStatus {
						guild,
						channel,
						status,
					});
				}
			}
			Event::ChannelStatus {
				guild,
				channel,
				status,
			} => {
				if self.auth != AuthState::Authenticated
					|| !self.gateway_connected
					|| self
						.channel(channel)
						.is_none_or(|c| c.guild != Some(guild) || c.kind != 2)
					|| !self.can_view(channel)
				{
					return;
				}
				if let Some(status) = status.filter(|value| !value.is_empty()) {
					if status.len() > MAX_CHANNEL_STATUS_CHARS * 4
						|| status.chars().count() > MAX_CHANNEL_STATUS_CHARS
						|| status.contains('\0')
					{
						return;
					}
					let previous = self
						.voice
						.channel_statuses
						.get(&channel)
						.map_or(0, String::capacity);
					let bytes: usize = self
						.voice
						.channel_statuses
						.values()
						.map(String::capacity)
						.sum();
					if (previous == 0 && self.voice.channel_statuses.len() >= MAX_CHANNEL_STATUSES)
						|| bytes
							.saturating_sub(previous)
							.saturating_add(status.capacity())
							> MAX_CHANNEL_STATUS_BYTES
					{
						return;
					}
					self.voice.channel_statuses.insert(channel, status);
				} else {
					self.voice.channel_statuses.remove(&channel);
				}
				self.revision += 1;
			}
			Event::ChannelStarted {
				guild,
				channel,
				unix_seconds,
			} => {
				if let Some(call) = &mut self.voice.active
					&& call.guild == Some(guild)
					&& call.channel == channel
				{
					call.channel_started_at = unix_seconds.and_then(|timestamp| {
						let age = SystemTime::now()
							.duration_since(UNIX_EPOCH)
							.ok()?
							.as_secs()
							.checked_sub(timestamp)?;
						Instant::now().checked_sub(Duration::from_secs(age))
					});
				}
			}
			Event::State {
				guild,
				member,
				server_muted,
				server_deafened,
				stage,
				request,
				channel,
				user,
				muted,
				deafened,
				video,
				streaming,
				..
			} => {
				// Stale own states cannot alter either capture authorization or its roster source.
				if self.user.as_ref().is_some_and(|u| u.id == user)
					&& self
						.voice
						.active
						.as_ref()
						.is_some_and(|call| request != Some(call.request))
				{
					return;
				}
				let participant = Participant {
					user,
					muted,
					deafened,
					server_muted,
					server_deafened,
					stage,
					video,
					streaming,
				};
				if let Some(guild) = guild {
					let previous = self
						.voice
						.roster
						.iter()
						.find(|r| r.guild == guild && r.participant.user == user)
						.and_then(|r| r.member.clone());
					self.voice
						.roster
						.retain(|r| r.guild != guild || r.participant.user != user);
					if let Some(channel) = channel {
						self.update_roster(RosterEntry {
							guild,
							channel,
							participant,
							member: member.map(|member| *member).or(previous),
						});
					}
				}
				if guild.is_none() {
					if channel.is_some_and(|channel| !self.dm_call_participant(channel, user)) {
						return;
					}
					// DM voice states arrive whether or not this device has joined; keep the
					// known call membership current so a later join shows everyone.
					for (id, participants) in &mut self.voice.dm_participants {
						participants.retain(|p| p.user != user);
						if channel == Some(*id) && participants.len() < MAX_PARTICIPANTS {
							participants.push(participant);
						}
					}
					if let Some(channel) = channel
						&& self.voice.has_dm_call(channel)
						&& !self
							.voice
							.dm_participants
							.iter()
							.any(|(id, _)| *id == channel)
					{
						self.remember_dm_participants(channel, vec![participant]);
					}
				}
				if self.voice.preview.as_ref().is_some_and(|preview| {
					preview.user == user
						&& (guild != Some(preview.guild)
							|| channel != Some(preview.channel)
							|| !streaming)
				}) {
					self.voice.preview = None;
				}
				let Some(call) = &mut self.voice.active else {
					return;
				};
				if self.user.as_ref().is_some_and(|u| u.id == user) {
					if request != Some(call.request) {
						return;
					}
					if channel != Some(call.channel) || guild != call.guild {
						self.voice.outgoing = None;
						if call.phase != Phase::Failed {
							self.voice.active = None;
						}
						self.clear_voice_emoji_sending();
						return;
					}
				}
				if guild != call.guild {
					return;
				}
				if self.user.as_ref().is_some_and(|u| u.id == user) {
					if call.media_mode == MediaMode::Stage
						&& (call.server_muted != server_muted
							|| call.server_deafened != server_deafened)
					{
						call.stage_revision = call.stage_revision.wrapping_add(1);
						if server_muted || server_deafened {
							call.stage_consent = false;
							call.muted = true;
							call.camera = false;
						}
					}
					call.server_muted = server_muted
						|| (call.media_mode == MediaMode::Dave
							&& matches!(stage, StageParticipation::Audience { .. }));
					call.server_deafened = server_deafened;
					if call.media_mode == MediaMode::Stage && call.stage != stage {
						call.stage_revision = call.stage_revision.wrapping_add(1);
						call.stage = stage;
						if stage != StageParticipation::Speaker {
							call.stage_consent = false;
							call.muted = true;
							call.camera = false;
						}
					}
				}
				call.participants.retain(|p| p.user != user);
				if channel == Some(call.channel) {
					if self.user.as_ref().is_some_and(|own| own.id != user) {
						self.voice.outgoing = None;
					}
					if call.participants.len() >= call.media_mode.participant_limit() {
						self.disconnect_voice(
							"Voice channel exceeds the bounded participant limit",
						);
						self.status = "Voice channel exceeds the bounded participant limit";
						return;
					}
					call.participants.push(participant);
				}
				if channel != Some(call.channel) || !streaming {
					call.watched_streams.retain(|w| w.streamer != user);
				}
			}
			Event::Progress {
				channel,
				request,
				phase,
			} => {
				if let Some(call) = &mut self.voice.active
					&& call.channel == channel
					&& call.request == request
					&& call.phase != Phase::Failed
				{
					call.phase = phase;
					if matches!(phase, Phase::Connected | Phase::Waiting) {
						call.reconnecting = None;
					}
					if matches!(phase, Phase::Connected | Phase::Failed) {
						self.voice.outgoing = None;
					}
					if matches!(phase, Phase::Connected | Phase::Waiting)
						&& call.connected_at.is_none()
					{
						call.connected_at = Some(Instant::now());
					}
				}
			}
			Event::Failed {
				channel,
				request,
				message,
			} => {
				if request == 0 || self.voice.active.is_none() {
					self.status = message;
				}
				if let Some(call) = &mut self.voice.active
					&& call.channel == channel
					&& call.request == request
				{
					self.voice.outgoing = None;
					call.phase = Phase::Failed;
					call.camera = false;
					call.watched_streams.clear();
					call.stream_viewers.clear();
					call.reconnecting = None;
					call.error.get_or_insert(message);
					call.participants.clear();
					self.clear_voice_emoji_sending();
				}
			}
			Event::Stream {
				channel,
				request,
				event,
				..
			} => {
				if let Some(call) = &mut self.voice.active
					&& call.channel == channel
					&& call.request == request
				{
					match event {
						screen::Event::Updated { mut viewers, .. } => {
							viewers.truncate(MAX_STREAM_VIEWERS);
							viewers.shrink_to_fit();
							call.stream_viewers = viewers;
						}
						screen::Event::Deleted { .. } | screen::Event::Failed(_) => {
							call.stream_viewers.clear();
						}
						_ => {}
					}
				}
			}
			Event::Watch {
				channel,
				request,
				streamer,
				event,
				..
			} => {
				if let Some(call) = &mut self.voice.active
					&& call.channel == channel
					&& call.request == request
					&& let Some(watched) = call.watched_stream_mut(streamer)
				{
					match event {
						screen::Event::Updated {
							paused,
							mut viewers,
						} => {
							viewers.truncate(MAX_STREAM_VIEWERS);
							viewers.shrink_to_fit();
							watched.viewers = viewers;
							if let Some(paused) = paused {
								watched.paused = paused;
							}
						}
						screen::Event::Deleted { .. } | screen::Event::Failed(_) => {
							watched.viewers.clear();
							watched.paused = false;
						}
						_ => {}
					}
				}
			}
			Event::SessionConfirmed { .. }
			| Event::SessionConfirmationFailed { .. }
			| Event::Server { .. } => {} // The desktop consumes negotiation material; core never retains it.
		}
	}
	fn update_roster(&mut self, mut entry: RosterEntry) -> bool {
		if !self.can_view(entry.channel)
			|| !self.channels.iter().any(|c| {
				c.id == entry.channel && c.guild == Some(entry.guild) && matches!(c.kind, 2 | 13)
			}) {
			return true;
		}
		self.voice
			.roster
			.retain(|r| r.guild != entry.guild || r.participant.user != entry.participant.user);
		let active_channel = self
			.voice
			.active
			.as_ref()
			.filter(|call| call.phase != Phase::Failed)
			.map(|call| call.channel);
		let selected_guild = self
			.selected
			.and_then(|id| self.channel(id))
			.and_then(|c| c.guild);
		let roster_bytes = |roster: &[RosterEntry]| -> usize {
			roster.iter().map(RosterEntry::bytes).sum::<usize>()
		};
		let over_limit = |roster: &[RosterEntry], item: &RosterEntry| {
			roster.len() >= MAX_ROSTER || roster_bytes(roster) + item.bytes() > MAX_ROSTER_BYTES
		};
		if over_limit(&self.voice.roster, &entry) {
			if active_channel.is_some_and(|ch| ch != entry.channel) {
				// Never disconnect an active call due to unrelated guild roster pressure.
				entry.member = None;
				if over_limit(&self.voice.roster, &entry) {
					for existing in &mut self.voice.roster {
						if Some(existing.channel) != active_channel {
							existing.member = None;
						}
					}
				}
				while over_limit(&self.voice.roster, &entry) {
					let victim = self
						.voice
						.roster
						.iter()
						.position(|r| {
							Some(r.channel) != active_channel && Some(r.guild) != selected_guild
						})
						.or_else(|| {
							self.voice
								.roster
								.iter()
								.position(|r| Some(r.channel) != active_channel)
						});
					let Some(index) = victim else {
						break;
					};
					self.voice.roster.remove(index);
				}
				if over_limit(&self.voice.roster, &entry) {
					self.status = "Voice roster exceeds safe capacity; reconnect to refresh";
					return true;
				}
			} else if active_channel == Some(entry.channel) {
				for existing in &mut self.voice.roster {
					if existing.channel != entry.channel {
						existing.member = None;
					}
				}
				while over_limit(&self.voice.roster, &entry) {
					let victim = self
						.voice
						.roster
						.iter()
						.position(|r| r.channel != entry.channel && Some(r.guild) != selected_guild)
						.or_else(|| {
							self.voice
								.roster
								.iter()
								.position(|r| r.channel != entry.channel)
						});
					let Some(index) = victim else {
						break;
					};
					self.voice.roster.remove(index);
				}
				if over_limit(&self.voice.roster, &entry) {
					self.disconnect_voice(
						"Voice roster exceeds safe capacity; reconnect to refresh",
					);
					self.status = "Voice roster exceeds safe capacity; reconnect to refresh";
					return false;
				}
			} else {
				self.disconnect_voice("Voice roster exceeds safe capacity; reconnect to refresh");
				self.status = "Voice roster exceeds safe capacity; reconnect to refresh";
				return false;
			}
		}
		self.voice.roster.push(entry);
		true
	}
	fn refresh_voice_participants(&mut self) {
		if let Some(call) = &mut self.voice.active
			&& call.guild.is_some()
		{
			call.participants = self
				.voice
				.roster
				.iter()
				.filter(|r| r.channel == call.channel)
				.map(|r| r.participant)
				.collect();
			if let Some(own) = call
				.participants
				.iter()
				.find(|p| self.user.as_ref().is_some_and(|u| u.id == p.user))
			{
				if call.media_mode == MediaMode::Stage
					&& (call.server_muted != own.server_muted
						|| call.server_deafened != own.server_deafened)
				{
					call.stage_revision = call.stage_revision.wrapping_add(1);
					if own.server_muted || own.server_deafened {
						call.stage_consent = false;
						call.muted = true;
						call.camera = false;
					}
				}
				call.server_muted = own.server_muted
					|| (call.media_mode == MediaMode::Dave
						&& matches!(own.stage, StageParticipation::Audience { .. }));
				call.server_deafened = own.server_deafened;
				if call.media_mode == MediaMode::Stage
					&& call.stage == StageParticipation::Speaker
					&& own.stage != StageParticipation::Speaker
				{
					call.stage = own.stage;
					call.stage_consent = false;
					call.stage_revision = call.stage_revision.wrapping_add(1);
					call.muted = true;
					call.camera = false;
				}
			}
			call.watched_streams.retain(|watched| {
				call.participants
					.iter()
					.any(|p| p.user == watched.streamer && p.streaming)
			});
			if call.participants.len() > call.media_mode.participant_limit() {
				self.disconnect_voice("Voice channel exceeds the bounded participant limit");
			}
		}
	}
	fn remember_dm_participants(&mut self, channel: Id, participants: Vec<Participant>) {
		if participants.len() > MAX_PARTICIPANTS || !self.voice.has_dm_call(channel) {
			return;
		}
		self.voice.dm_participants.retain(|(id, _)| *id != channel);
		while self.voice.dm_participants.len() >= MAX_DM_CALLS {
			self.voice.dm_participants.remove(0);
		}
		// Fixed capacity bounds every retained private-call roster by both items and bytes.
		let mut retained = Vec::with_capacity(MAX_PARTICIPANTS);
		retained.extend(participants);
		self.voice.dm_participants.push((channel, retained));
	}
	pub(crate) fn end_voice_channel(&mut self, channel: Id) {
		if self.voice.outgoing.is_some_and(|(id, _, _)| id == channel) {
			self.voice.outgoing = None;
		}
		self.voice.dm_calls.retain(|id| *id != channel);
		if self
			.voice
			.ring_error
			.is_some_and(|(id, _, _)| id == channel)
		{
			self.voice.ring_error = None;
		}
		self.voice.dm_participants.retain(|(id, _)| *id != channel);
		self.voice.dm_ringing.retain(|(id, _)| *id != channel);
		self.voice.dm_call_regions.retain(|(id, _)| *id != channel);
		self.voice.roster.retain(|r| r.channel != channel);
		if self
			.voice
			.preview
			.as_ref()
			.is_some_and(|preview| preview.channel == channel)
		{
			self.voice.preview = None;
		}
		self.voice.incoming_calls.retain(|id| *id != channel);
		self.voice.ignored_incoming.retain(|id| *id != channel);
		self.voice.sync_incoming();
		if self
			.voice
			.active
			.as_ref()
			.is_some_and(|c| c.channel == channel && c.phase != Phase::Failed)
		{
			self.voice.active = None;
			self.clear_voice_emoji_sending();
		}
	}
	/// A fresh Gateway session dropped every voice state this account had. A call this device
	/// joined stays and waits to be rejoined, as Discord's client does; anything else fails.
	pub fn reset_voice_session(&mut self, reason: &'static str) {
		let joined = self.voice.active.take_if(|call| {
			call.phase != Phase::Failed
				&& (call.connected_at.is_some() || call.reconnecting.is_some())
		});
		self.disconnect_voice(reason);
		if let Some(mut call) = joined {
			call.participants.clear();
			let request = call.request;
			let attempt = call.reconnecting.map_or(1, |(attempt, _)| attempt);
			self.voice.active = Some(call);
			self.reconnect_call(request, attempt, CONNECTION_CLOSED);
		}
	}
	pub fn disconnect_voice(&mut self, reason: &'static str) {
		let changed = !self.voice.roster.is_empty()
			|| self.voice.active.is_some()
			|| !self.voice.dm_calls.is_empty()
			|| !self.voice.dm_participants.is_empty()
			|| !self.voice.dm_ringing.is_empty();
		self.voice.outgoing = None;
		self.voice.dm_calls.clear();
		self.voice.dm_participants.clear();
		self.voice.dm_ringing.clear();
		self.voice.dm_call_regions.clear();
		self.voice.ring_error = None;
		self.voice.roster.clear();
		self.voice.preview = None;
		self.voice.incoming_calls.clear();
		self.voice.ignored_incoming.clear();
		self.voice.sync_incoming();
		if let Some(call) = &mut self.voice.active {
			call.phase = Phase::Failed;
			call.camera = false;
			call.watched_streams.clear();
			call.stream_viewers.clear();
			call.reconnecting = None;
			call.error.get_or_insert(reason);
			call.participants.clear();
		}
		self.clear_voice_emoji_sending();
		if changed {
			self.invalidate_navigation();
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{Envelope, Event as CoreEvent};
	use model::{Channel, User};
	fn stream_preview_state() -> ClientState {
		let mut state = ClientState {
			auth: AuthState::Authenticated,
			gateway_connected: true,
			user: Some(User {
				member_avatar: None,
				username: None,
				id: Id(1),
				name: "Owner".into(),
				avatar: None,
				webhook: false,
				kind: Default::default(),
				discriminator: 0,
				primary_guild: None,
				cosmetics: None,
			}),
			guilds: vec![model::Guild {
				default_message_notifications: None,
				id: Id(10),
				name: "Synthetic".into(),
				icon: None,
				emojis: None,
				stickers: None,
			}],
			channels: vec![Channel {
				nsfw: false,
				last_pin_timestamp: None,
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				id: Id(20),
				guild: Some(Id(10)),
				kind: 2,
				name: "Voice".into(),
				last_message: None,
				parent_id: None,
				position: 0,
				recipients: vec![],
				icon: None,
				member_list_id: None,
				tags: None,
				message_count: None,
			}],
			voice: State {
				roster: vec![RosterEntry {
					guild: Id(10),
					channel: Id(20),
					participant: Participant {
						user: Id(30),
						muted: false,
						deafened: false,
						server_muted: false,
						server_deafened: false,
						stage: Default::default(),
						video: false,
						streaming: true,
					},
					member: None,
				}],
				..Default::default()
			},
			..Default::default()
		};
		crate::tests::grant_permissions(&mut state);
		state
	}

	#[test]
	fn channel_status_reads_are_coalesced_and_do_not_join_a_call() {
		let mut state = stream_preview_state();
		state.selected = Some(Id(20));
		assert!(matches!(
			state.request_voice_channel_statuses(),
			Some(crate::Command::Voice(Command::ChannelInfo {
				guild: Id(10)
			}))
		));
		assert!(state.request_voice_channel_statuses().is_none());
		assert!(state.voice.active.is_none());
		state.apply_voice(Event::ChannelInfoUnavailable { guild: Id(10) });
		assert!(state.request_voice_channel_statuses().is_none());
		state.voice.status_retry = Some(Instant::now());
		assert!(state.request_voice_channel_statuses().is_some());
		state.apply_voice(Event::ChannelStatus {
			guild: Id(10),
			channel: Id(20),
			status: Some("Building together 👩🏽‍💻".into()),
		});
		assert_eq!(
			state.voice_channel_status(Id(20)),
			Some("Building together 👩🏽‍💻")
		);
		state.apply_voice(Event::ChannelStatus {
			guild: Id(99),
			channel: Id(20),
			status: None,
		});
		assert!(state.voice_channel_status(Id(20)).is_some());
		state.apply_voice(Event::ChannelStatus {
			guild: Id(10),
			channel: Id(20),
			status: Some("x".repeat(501)),
		});
		assert_eq!(
			state.voice_channel_status(Id(20)),
			Some("Building together 👩🏽‍💻")
		);
		state.apply_voice(Event::ChannelStatus {
			guild: Id(10),
			channel: Id(20),
			status: None,
		});
		assert!(state.voice_channel_status(Id(20)).is_none());
		state.apply_voice(Event::ChannelStatus {
			guild: Id(10),
			channel: Id(20),
			status: Some("Fresh".into()),
		});
		state.apply(Envelope {
			generation: state.generation,
			event: CoreEvent::Disconnected,
		});
		assert!(state.voice.channel_statuses.is_empty());
		assert!(state.voice.status_requested.is_none());
	}

	#[test]
	fn channel_statuses_respect_scope_permissions_items_and_bytes() {
		let mut state = stream_preview_state();
		let prototype = state.channels[0].clone();
		for id in 21..621 {
			let mut channel = prototype.clone();
			channel.id = Id(id);
			state.channels.push(channel);
		}
		crate::tests::grant_permissions(&mut state);
		for id in 20..621 {
			state.apply_voice(Event::ChannelStatus {
				guild: Id(10),
				channel: Id(id),
				status: Some("Hi".into()),
			});
		}
		assert_eq!(state.voice.channel_statuses.len(), MAX_CHANNEL_STATUSES);
		for id in 20..621 {
			state.apply_voice(Event::ChannelStatus {
				guild: Id(10),
				channel: Id(id),
				status: Some("👋".repeat(500)),
			});
		}
		assert!(
			state
				.voice
				.channel_statuses
				.values()
				.map(String::capacity)
				.sum::<usize>()
				<= MAX_CHANNEL_STATUS_BYTES
		);
		let previous = state.voice.channel_statuses.get(&Id(20)).cloned();
		let mut oversized = String::with_capacity(MAX_CHANNEL_STATUS_BYTES + 1);
		oversized.push_str("Hi");
		state.apply_voice(Event::ChannelStatus {
			guild: Id(10),
			channel: Id(20),
			status: Some(oversized),
		});
		assert_eq!(state.voice.channel_statuses.get(&Id(20)), previous.as_ref());
		state.channels[0].kind = 0;
		assert!(state.voice_channel_status(Id(20)).is_none());
		state.apply_voice(Event::ChannelStatus {
			guild: Id(10),
			channel: Id(20),
			status: Some("Wrong kind".into()),
		});
		assert_ne!(
			state
				.voice
				.channel_statuses
				.get(&Id(20))
				.map(String::as_str),
			Some("Wrong kind")
		);
		state.channels[0].kind = 2;
		state.permissions = Default::default();
		assert!(state.voice_channel_status(Id(20)).is_none());
	}

	#[test]
	fn deafen_implies_mute_and_undeafen_restores_the_previous_microphone() {
		use super::toggle_self_voice as toggle;
		// Deafen while live, undeafen: the microphone comes back live.
		assert_eq!(toggle(false, false, true), (false, true));
		assert_eq!(toggle(false, true, true), (false, false));
		// Deafen while muted, undeafen: still muted.
		assert_eq!(toggle(true, false, true), (true, true));
		assert_eq!(toggle(true, true, true), (true, false));
		// Unmuting while deafened clears both, like Discord's microphone button.
		assert_eq!(toggle(true, true, false), (false, false));
		assert_eq!(toggle(false, true, false), (false, false));
		// Rapid bursts are pure functions of the newest state: an even number of the same
		// toggle returns to the start, except that the first unmute also undeafens.
		for start in [(false, false), (true, false), (false, true), (true, true)] {
			for deafen in [false, true] {
				let mut state = start;
				for _ in 0..8 {
					state = toggle(state.0, state.1, deafen);
				}
				let expected = if deafen || !start.1 {
					start
				} else {
					(true, false)
				};
				assert_eq!(state, expected, "{start:?} deafen={deafen}");
			}
		}
	}
	#[test]
	fn takeover_clears_only_the_matching_call_and_allows_an_explicit_rejoin() {
		let mut state = stream_preview_state();
		state.start_call(Id(20), false).unwrap();
		let request = state.voice.active.as_ref().unwrap().request;
		state.apply_voice(Event::TakenOver {
			channel: Id(20),
			request: request + 1,
			moved: false,
		});
		assert!(state.voice.active.is_some());
		state.apply_voice(Event::TakenOver {
			channel: Id(21),
			request,
			moved: false,
		});
		assert!(state.voice.active.is_some());
		state.apply_voice(Event::TakenOver {
			channel: Id(20),
			request,
			moved: false,
		});
		assert!(state.voice.active.is_none());
		assert!(state.voice.outgoing.is_none());
		assert_eq!(state.voice.departed, Some((Id(20), request)));
		assert_eq!(state.status, "This device's call session was replaced");
		assert!(state.start_call(Id(20), false).is_some());
		let next = state.voice.active.as_ref().unwrap().request;
		assert_ne!(request, next);
		state.apply_voice(Event::TakenOver {
			channel: Id(20),
			request,
			moved: false,
		});
		assert_eq!(state.voice.active.as_ref().unwrap().request, next);
	}
	#[test]
	fn moved_keeps_active_guild_call_alive_and_refreshes_roster() {
		let mut state = stream_preview_state();
		let mut destination = state.channels[0].clone();
		destination.id = Id(21);
		destination.name = "Voice 2".into();
		state.channels.push(destination);
		state.permissions.channels.insert(
			Id(21),
			model::permissions::Channel {
				id: Id(21),
				guild: Id(10),
				overwrites: Some(vec![]),
			},
		);
		state.permissions.clear_cache();
		state.voice.roster.push(RosterEntry {
			guild: Id(10),
			channel: Id(21),
			participant: Participant {
				user: Id(44),
				muted: true,
				deafened: false,
				server_muted: false,
				server_deafened: false,
				stage: Default::default(),
				video: false,
				streaming: false,
			},
			member: None,
		});
		state.start_call(Id(20), false).unwrap();
		let request = state.voice.active.as_ref().unwrap().request;
		{
			let call = state.voice.active.as_mut().unwrap();
			call.phase = Phase::Connected;
			call.connected_at = Some(Instant::now());
			call.camera = true;
			state.voice.ring_error = Some((Id(20), request, "old ring error"));
		}

		// Mismatched request is ignored without disturbing the active call.
		state.apply_voice(Event::Moved {
			channel: Id(21),
			request: request + 1,
		});
		assert_eq!(state.voice.active.as_ref().unwrap().channel, Id(20));

		// Valid same-guild move keeps the call alive, clears ring_error/camera, and refreshes roster.
		state.apply_voice(Event::Moved {
			channel: Id(21),
			request,
		});
		let call = state
			.voice
			.active
			.as_ref()
			.expect("moved call stays active");
		assert_eq!(call.channel, Id(21));
		assert_eq!(call.request, request);
		assert_eq!(call.phase, Phase::Connected);
		assert!(!call.camera);
		assert!(state.voice.ring_error.is_none());
		assert_eq!(
			call.participants.iter().map(|p| p.user).collect::<Vec<_>>(),
			vec![Id(44)]
		);

		// Explicit TakenOver still ends the call.
		state.apply_voice(Event::TakenOver {
			channel: Id(21),
			request,
			moved: false,
		});
		assert!(state.voice.active.is_none());

		// Moving to an unpermitted / missing channel disconnects the call.
		state.start_call(Id(20), false).unwrap();
		let next = state.voice.active.as_ref().unwrap().request;
		state.apply_voice(Event::Moved {
			channel: Id(99),
			request: next,
		});
		assert!(state.voice.active.is_none());
	}
	#[test]
	fn stream_preview_is_scoped_to_the_current_streamer_request() {
		{
			let mut state = stream_preview_state();
			let Some(crate::Command::StreamPreview { request, .. }) =
				state.request_stream_preview(Id(10), Id(20), Id(30))
			else {
				panic!("stream preview was not requested");
			};
			state.apply_stream_preview(Id(10), Id(20), Id(30), request + 1, Ok("stale".into()));
			assert!(state.voice.preview.as_ref().unwrap().loading);
			state.apply_stream_preview(Id(10), Id(20), Id(30), request, Ok("preview".into()));
			let preview = state.voice.preview.as_ref().unwrap();
			assert!(!preview.loading);
			assert_eq!(preview.url.as_deref(), Some("preview"));
		}
		{
			let mut state = stream_preview_state();
			let command = state
				.request_stream_preview(Id(10), Id(20), Id(30))
				.unwrap();
			state.command_rejected(command);
			assert_eq!(state.auth, AuthState::Authenticated);
			assert!(state.gateway_connected);
			let preview = state.voice.preview.as_ref().unwrap();
			assert!(!preview.loading);
			assert!(preview.error.is_some());
			let request = preview.request;
			state.apply_stream_preview(Id(10), Id(20), Id(30), request, Err(Failure::Expired));
			assert_ne!(state.auth, AuthState::Authenticated);
			assert!(state.voice.preview.is_none());
		}
		{
			use model::permissions as p;
			for cached in [false, true] {
				let mut state = stream_preview_state();
				state
					.request_stream_preview(Id(10), Id(20), Id(30))
					.unwrap();
				let request = state.voice.preview.as_ref().unwrap().request;
				if cached {
					state.apply_stream_preview(
						Id(10),
						Id(20),
						Id(30),
						request,
						Ok("preview".into()),
					);
				}
				state.apply(Envelope {
					generation: state.generation,
					event: CoreEvent::Permissions(crate::permissions::Event::Guild(p::Guild {
						id: Id(10),
						owner: Some(Id(99)),
						roles: Some(vec![p::Role {
							icon: None,
							unicode_emoji: None,
							id: Id(10),
							name: String::new(),
							color: 0,
							secondary_color: None,
							tertiary_color: None,
							position: 0,
							hoist: false,
							bits: p::VIEW_CHANNEL,
						}]),
						member: Some(p::Member {
							roles: vec![],
							timeout_until: None,
						}),
					})),
				});
				assert!(state.can_view(Id(20)));
				assert!(!state.has_voice_access(Id(20)));
				assert_eq!(state.voice.roster.len(), 1);
				assert!(state.voice.preview.is_none());
				state.apply_stream_preview(Id(10), Id(20), Id(30), request, Ok("late".into()));
				assert!(state.voice.preview.is_none());
				assert!(
					state
						.request_stream_preview(Id(10), Id(20), Id(30))
						.is_none()
				);
				let denied = state.voice.preview.as_ref().unwrap().request;
				state.apply_stream_preview(Id(10), Id(20), Id(30), denied, Ok("denied".into()));
				assert!(state.voice.preview.is_none());
			}
		}
	}

	#[test]
	fn guild_roster_moves_mutes_limits_and_selection_never_join_implicitly() {
		{
			let mut state = ClientState {
				auth: AuthState::Authenticated,
				gateway_connected: true,
				user: Some(User {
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
					id: Id(10),
					name: "Synthetic".into(),
					icon: None,
					emojis: None,
				}],
				channels: [20, 21]
					.into_iter()
					.map(|id| Channel {
						nsfw: false,
						last_pin_timestamp: None,
						topic: None,
						rate_limit_per_user: 0,
						user_limit: 0,
						id: Id(id),
						guild: Some(Id(10)),
						kind: 2,
						name: "Room".into(),
						last_message: None,
						parent_id: None,
						position: 0,
						recipients: vec![],
						icon: None,
						member_list_id: None,
						tags: None,
						message_count: None,
					})
					.collect(),
				..ClientState::default()
			};
			crate::tests::grant_permissions(&mut state);
			let entry = |user, channel| RosterEntry {
				guild: Id(10),
				channel: Id(channel),
				participant: Participant {
					user: Id(user),
					muted: true,
					deafened: false,
					server_muted: true,
					server_deafened: false,
					stage: Default::default(),
					video: false,
					streaming: false,
				},
				member: None,
			};
			state.apply_voice(Event::Snapshot {
				guild: None,
				partial: false,
				participants: vec![entry(2, 20)],
			});
			assert!(state.voice.active.is_none());
			assert!(matches!(
				state.select(Id(20)),
				Some(crate::Command::History {
					channel: Id(20),
					..
				})
			));
			assert_eq!(state.selected, Some(Id(20)));
			assert!(state.history_pending);
			assert!(state.voice.active.is_none());
			state.apply_voice(Event::Snapshot {
				guild: None,
				partial: true,
				participants: vec![entry(3, 21)],
			});
			assert_eq!(state.voice.roster.len(), 2);
			assert!(matches!(
				state.start_call(Id(20), true),
				Some(crate::Command::Voice(Command::Join { ring: false, .. }))
			));
			let call = state.voice.active.as_ref().unwrap();
			let request = call.request;
			assert_eq!(call.guild, Some(Id(10)));
			assert!(call.connected_at.is_none());
			assert!(call.channel_started_at.is_none());
			assert_eq!(call.participants.len(), 1);
			let unix_seconds = SystemTime::now()
				.duration_since(UNIX_EPOCH)
				.unwrap()
				.as_secs() - 3663;
			state.apply_voice(Event::ChannelStarted {
				guild: Id(10),
				channel: Id(20),
				unix_seconds: Some(unix_seconds),
			});
			assert!(
				state
					.voice
					.active
					.as_ref()
					.unwrap()
					.channel_started_at
					.unwrap()
					.elapsed()
					.as_secs() >= 3663
			);
			state.apply_voice(Event::Progress {
				channel: Id(20),
				request,
				phase: Phase::Waiting,
			});
			let connected_at = state.voice.active.as_ref().unwrap().connected_at;
			assert!(connected_at.is_some());
			state.apply_voice(Event::Progress {
				channel: Id(20),
				request,
				phase: Phase::Connected,
			});
			assert_eq!(
				state.voice.active.as_ref().unwrap().connected_at,
				connected_at
			);
			state.apply_voice(Event::State {
				guild: Some(Id(10)),
				channel: Some(Id(21)),
				user: Id(2),
				request: None,
				session: None,
				negotiation_revision: None,
				member: None,
				muted: false,
				deafened: true,
				server_muted: false,
				server_deafened: true,
				stage: Default::default(),
				video: false,
				streaming: false,
			});
			assert!(state.voice.active.as_ref().unwrap().participants.is_empty());
			assert_eq!(
				state
					.voice
					.roster
					.iter()
					.find(|r| r.participant.user == Id(2))
					.unwrap()
					.channel,
				Id(21)
			);
			state.apply(Envelope {
				generation: state.generation,
				event: CoreEvent::Disconnected,
			});
			assert_eq!(state.voice.roster.len(), 2);
			assert_eq!(state.voice.active.as_ref().unwrap().phase, Phase::Connected);
			state.apply(Envelope {
				generation: state.generation,
				event: CoreEvent::PermissionsChanged,
			});
			assert!(state.voice.roster.is_empty());
			crate::tests::grant_permissions(&mut state);
			let mut oversized = entry(2, 20);
			oversized.member = Some(Member {
				roles: vec![],
				user: User {
					member_avatar: None,
					username: None,
					primary_guild: None,
					cosmetics: None,
					id: Id(2),
					name: "x".repeat(MAX_ROSTER_BYTES),
					avatar: None,
					webhook: false,
					kind: Default::default(),
					discriminator: 0,
				},
				nick: None,
				status: None,
				custom_status: None,
				custom_status_emoji: None,
				activities: vec![],
				clients: model::ClientPlatforms::default(),
			});
			state.apply_voice(Event::Snapshot {
				guild: None,
				partial: false,
				participants: vec![oversized],
			});
			assert!(state.voice.roster.is_empty());
			assert!(state.status.contains("capacity"));
			state.apply_voice(Event::Snapshot {
				guild: None,
				partial: false,
				participants: (1..=MAX_PARTICIPANTS as u64)
					.map(|user| entry(user, 20))
					.collect(),
			});
			state.leave_call();
			state.gateway_connected = true;
			assert!(state.start_call(Id(20), false).is_none());
			state.apply(Envelope {
				generation: state.generation,
				event: CoreEvent::Unavailable(Id(20)),
			});
			assert!(state.voice.roster.is_empty());

			use model::permissions as p;
			state
				.permissions
				.replace(p::Snapshot {
					guilds: vec![p::Guild {
						id: Id(10),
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
							id: Id(10),
							bits: p::VIEW_CHANNEL | p::CONNECT,
						}]),
						member: Some(p::Member {
							roles: vec![],
							timeout_until: None,
						}),
					}],
					channels: vec![p::Channel {
						id: Id(21),
						guild: Id(10),
						overwrites: Some(vec![]),
					}],
				})
				.unwrap();
			assert!(
				state.start_call(Id(21), false).is_some(),
				"CONNECT permits a listen-only call"
			);
			assert!(state.voice.active.as_ref().unwrap().muted);
			state.voice.active.as_mut().unwrap().phase = Phase::Connected;
			assert!(!state.can_camera(Id(21)));
			assert!(state.set_call_camera(true).is_none());
			assert!(matches!(
				state.set_call_mute(false, false),
				Some(crate::Command::Voice(Command::SetMute { mute: true, .. }))
			));
			state
				.permissions
				.guilds
				.get_mut(&Id(10))
				.unwrap()
				.roles
				.as_mut()
				.unwrap()[0]
				.bits |= p::SPEAK | p::STREAM;
			state.permissions.clear_cache();
			assert!(state.set_call_camera(true).is_some());
			assert!(matches!(
				state.set_call_mute(false, false),
				Some(crate::Command::Voice(Command::SetMute { mute: false, .. }))
			));
			state
				.permissions
				.guilds
				.get_mut(&Id(10))
				.unwrap()
				.roles
				.as_mut()
				.unwrap()[0]
				.bits &= !p::CONNECT;
			state.permissions.clear_cache();
			assert!(!state.can_call(Id(21)));
			assert!(state.set_call_camera(false).is_some());
			assert!(!state.voice.active.as_ref().unwrap().camera);
			assert!(state.set_call_mute(false, false).is_none());
			state.leave_call();
			assert!(state.start_call(Id(21), false).is_none());
		}
		{
			use model::permissions as p;
			let mut state = ClientState {
				auth: AuthState::Authenticated,
				gateway_connected: true,
				user: Some(User {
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
					id: Id(10),
					name: "Synthetic".into(),
					icon: None,
					emojis: None,
				}],
				channels: [20, 21]
					.into_iter()
					.map(|id| Channel {
						nsfw: false,
						last_pin_timestamp: None,
						topic: None,
						rate_limit_per_user: 0,
						user_limit: 0,
						id: Id(id),
						guild: Some(Id(10)),
						kind: 2,
						name: "Room".into(),
						last_message: None,
						parent_id: None,
						position: 0,
						recipients: vec![],
						icon: None,
						member_list_id: None,
						tags: None,
						message_count: None,
					})
					.collect(),
				..ClientState::default()
			};
			state
				.permissions
				.replace(p::Snapshot {
					guilds: vec![p::Guild {
						id: Id(10),
						owner: Some(Id(99)),
						roles: Some(vec![p::Role {
							icon: None,
							unicode_emoji: None,
							id: Id(10),
							bits: p::VIEW_CHANNEL | p::CONNECT,
							name: String::new(),
							color: 0,
							secondary_color: None,
							tertiary_color: None,
							position: 0,
							hoist: false,
						}]),
						member: Some(p::Member {
							roles: vec![],
							timeout_until: None,
						}),
					}],
					channels: [20, 21]
						.into_iter()
						.map(|id| p::Channel {
							id: Id(id),
							guild: Id(10),
							overwrites: Some(vec![]),
						})
						.collect(),
				})
				.unwrap();
			let entry = |channel| RosterEntry {
				guild: Id(10),
				channel: Id(channel),
				participant: Participant {
					user: Id(channel + 100),
					muted: false,
					deafened: false,
					server_muted: false,
					server_deafened: false,
					stage: Default::default(),
					video: false,
					streaming: false,
				},
				member: None,
			};
			state.apply_voice(Event::Snapshot {
				guild: None,
				partial: false,
				participants: vec![entry(20), entry(21)],
			});
			assert_eq!(state.voice.roster.len(), 2);
			assert!(state.voice.active.is_none());
			let access = |bits| {
				CoreEvent::Permissions(crate::permissions::Event::Channel {
					channel: Id(20),
					guild: Some(Id(10)),
					overwrites: model::Patch::Value(vec![p::Overwrite {
						id: Id(10),
						kind: 0,
						allow: 0,
						deny: bits,
					}]),
				})
			};
			// Losing CONNECT does not hide a roster that the account may still view.
			state.apply(Envelope {
				generation: state.generation,
				event: access(p::CONNECT),
			});
			assert_eq!(state.voice.roster.len(), 2);
			state.apply(Envelope {
				generation: state.generation,
				event: access(p::VIEW_CHANNEL),
			});
			assert!(!state.can_view(Id(20)));
			assert_eq!(state.voice.roster.len(), 1);
			assert_eq!(state.voice.roster[0].channel, Id(21));
			state.apply_voice(Event::Snapshot {
				guild: None,
				partial: true,
				participants: vec![entry(20)],
			});
			state.apply_voice(Event::State {
				guild: Some(Id(10)),
				channel: Some(Id(20)),
				user: Id(120),
				request: None,
				session: None,
				negotiation_revision: None,
				member: None,
				muted: false,
				deafened: false,
				server_muted: false,
				server_deafened: false,
				stage: Default::default(),
				video: false,
				streaming: false,
			});
			assert_eq!(state.voice.roster.len(), 1);
			state.apply(Envelope {
				generation: state.generation,
				event: access(0),
			});
			assert!(state.can_view(Id(20)));
			assert_eq!(
				state.voice.roster.len(),
				1,
				"Restoring access cannot restore discarded participants"
			);
			state.apply_voice(Event::Snapshot {
				guild: None,
				partial: true,
				participants: vec![entry(20)],
			});
			assert_eq!(state.voice.roster.len(), 2);
		}
	}

	fn dm_state() -> ClientState {
		ClientState {
			auth: AuthState::Authenticated,
			gateway_connected: true,
			user: Some(User {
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
			channels: vec![Channel {
				nsfw: false,
				last_pin_timestamp: None,
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				last_message: None,
				id: Id(2),
				name: "DM".into(),
				guild: None,
				parent_id: None,
				position: 0,
				kind: 1,
				recipients: vec![User {
					member_avatar: None,
					username: None,
					primary_guild: None,
					cosmetics: None,
					id: Id(3),
					name: "Peer".into(),
					avatar: None,
					webhook: false,
					kind: Default::default(),
					discriminator: 0,
				}],
				icon: None,
				member_list_id: None,
				tags: None,
				message_count: None,
			}],
			..ClientState::default()
		}
	}
	#[test]
	fn ringing_metadata_has_fixed_call_and_byte_budgets() {
		let mut state = dm_state();
		let template = state.channels[0].clone();
		for id in 100..100 + MAX_DM_CALLS as u64 + 1 {
			let mut channel = template.clone();
			channel.id = Id(id);
			state.channels.push(channel);
			state.apply_voice(Event::Call {
				channel: Id(id),
				ringing: Some(vec![Id(3)]),
				participants: None,
				region: None,
				unavailable: false,
			});
		}
		assert_eq!(state.voice.dm_ringing.len(), MAX_DM_CALLS);
		assert!(state.voice.ringing(Id(100)).is_empty());
		let bytes: usize = state
			.voice
			.dm_ringing
			.iter()
			.map(|(_, ids)| ids.capacity() * size_of::<Id>())
			.sum();
		assert_eq!(bytes, MAX_DM_CALLS * MAX_PARTICIPANTS * size_of::<Id>());
		state.disconnect_voice("Offline");
		assert!(state.voice.dm_ringing.is_empty());
	}
	#[test]
	fn targeted_ringing_is_scoped_and_service_confirmed_without_ending_media() {
		let mut state = dm_state();
		state.start_call(Id(2), false).unwrap();
		let call = state.voice.active.as_mut().unwrap();
		call.phase = Phase::Waiting;
		let request = call.request;
		assert!(state.ring_recipient(Id(2), request, Id(3), false).is_none());
		service_ring(&mut state, &[]);
		assert!(matches!(
			state.ring_recipient(Id(2), request, Id(3), false),
			Some(crate::Command::Voice(Command::RingRecipient {
				recipient: Id(3),
				stop: false,
				..
			}))
		));
		assert!(state.ring_recipient(Id(2), request, Id(3), true).is_none());
		for (channel, req, user) in [
			(Id(9), request, Id(3)),
			(Id(2), request + 1, Id(3)),
			(Id(2), request, Id(1)),
			(Id(2), request, Id(99)),
		] {
			assert!(state.ring_recipient(channel, req, user, false).is_none());
		}
		service_ring(&mut state, &[Id(3)]);
		assert_eq!(state.voice.ringing(Id(2)), &[Id(3)]);
		assert!(state.ring_recipient(Id(2), request, Id(3), false).is_none());
		let stop = state.ring_recipient(Id(2), request, Id(3), true).unwrap();
		state.command_rejected(stop);
		assert_eq!(state.voice.active.as_ref().unwrap().phase, Phase::Waiting);
		assert_eq!(state.voice.ringing(Id(2)), &[Id(3)]);
		state.apply_voice(Event::RingFailed {
			channel: Id(2),
			request,
			message: "Recipient write failed",
		});
		assert_eq!(state.status, "Recipient write failed");
		assert_eq!(state.voice.active.as_ref().unwrap().phase, Phase::Waiting);
		state.apply_voice(Event::RingFailed {
			channel: Id(2),
			request: request + 1,
			message: "Stale failure",
		});
		assert_eq!(state.status, "Recipient write failed");
		service_ring(&mut state, &[Id(3), Id(3)]);
		assert_eq!(
			state.voice.ringing(Id(2)),
			&[Id(3)],
			"duplicate event rejected"
		);
		service_ring(&mut state, &[]);
		assert!(state.ring_recipient(Id(2), request, Id(3), false).is_some());
		state
			.voice
			.active
			.as_mut()
			.unwrap()
			.participants
			.push(Participant {
				user: Id(3),
				muted: false,
				deafened: false,
				server_muted: false,
				server_deafened: false,
				stage: Default::default(),
				video: false,
				streaming: false,
			});
		assert!(state.ring_recipient(Id(2), request, Id(3), false).is_none());
		state.voice.active.as_mut().unwrap().guild = Some(Id(10));
		assert!(state.ring_recipient(Id(2), request, Id(3), true).is_none());
		state.end_voice_channel(Id(2));
		assert!(state.voice.ringing(Id(2)).is_empty());
	}

	#[test]
	fn dm_calls_require_gesture_and_reject_late_states() {
		{
			let mut state = dm_state();
			state.apply_voice(Event::Call {
				channel: Id(2),
				ringing: Some(vec![Id(1)]),
				participants: None,
				region: None,
				unavailable: false,
			});
			assert_eq!(state.voice.incoming, Some(Id(2)));
			assert!(state.voice.active.is_none()); // Incoming call never grants microphone access.
			assert!(state.start_call(Id(9), true).is_none());
			assert!(state.start_call(Id(2), false).is_some());
			assert!(!state.voice.active.as_ref().unwrap().camera);
			assert!(state.set_call_camera(true).is_none());
			let request = state.voice.active.as_ref().unwrap().request;
			assert_eq!(
				state.voice.active.as_ref().unwrap().phase,
				Phase::Connecting
			);
			assert!(state.start_call(Id(2), true).is_none());
			state.apply(Envelope {
				generation: state.generation + 1,
				event: CoreEvent::Voice(Event::Progress {
					channel: Id(2),
					request,
					phase: Phase::Connected,
				}),
			});
			state.apply_voice(Event::Progress {
				channel: Id(2),
				request: request + 1,
				phase: Phase::Connected,
			});
			assert_eq!(
				state.voice.active.as_ref().unwrap().phase,
				Phase::Connecting
			);
			state.apply_voice(Event::Progress {
				channel: Id(2),
				request,
				phase: Phase::Connected,
			});
			assert_eq!(state.voice.active.as_ref().unwrap().phase, Phase::Connected);
			assert!(matches!(
				state.set_call_camera(true),
				Some(crate::Command::Voice(Command::SetCamera {
					enabled: true,
					..
				}))
			));
			assert!(state.voice.active.as_ref().unwrap().camera);
			state.command_rejected(crate::Command::Voice(Command::SetCamera {
				channel: Id(2),
				request: request + 1,
				enabled: true,
			}));
			assert!(state.voice.active.as_ref().unwrap().camera);
			state.command_rejected(crate::Command::Voice(Command::SetCamera {
				channel: Id(2),
				request,
				enabled: true,
			}));
			assert!(!state.voice.active.as_ref().unwrap().camera);
			assert!(state.set_call_camera(true).is_some());
			assert!(matches!(
				state.set_call_mute(false, true),
				Some(crate::Command::Voice(Command::SetMute {
					mute: true,
					deaf: true,
					..
				}))
			));
			state.apply(Envelope {
				generation: state.generation,
				event: CoreEvent::Disconnected,
			});
			// The voice socket is independent of the gateway: a dropped gateway keeps the call.
			assert_eq!(state.voice.active.as_ref().unwrap().phase, Phase::Connected);
			assert!(state.voice.active.as_ref().unwrap().camera);
			state.apply_voice(Event::Progress {
				channel: Id(2),
				request,
				phase: Phase::Connected,
			});
			assert_eq!(state.voice.active.as_ref().unwrap().phase, Phase::Connected);
			assert!(state.leave_call().is_some());
			state.gateway_connected = true;
			state.channels[0].kind = 13;
			assert!(state.start_call(Id(2), true).is_none());
			let secret = Secret::new("SYNTHETIC_VOICE_SECRET".into()).unwrap();
			assert!(!format!("{secret:?}").contains("SYNTHETIC"));
			assert!(Secret::new("bad\nheader".into()).is_err());
			state.channels[0].kind = 1;
			let command = state.start_call(Id(2), true).unwrap();
			state.command_rejected(command);
			assert_eq!(state.voice.active.as_ref().unwrap().phase, Phase::Failed);
			assert!(
				state
					.voice
					.active
					.as_ref()
					.unwrap()
					.error
					.unwrap()
					.contains("queue")
			);
			state.leave_call();
			let command = state
				.start_call_with_mute(Id(2), false, true, true)
				.unwrap();
			assert!(matches!(
				command,
				crate::Command::Voice(Command::Join {
					ring: false,
					mute: true,
					deaf: true,
					..
				})
			));
			assert!(state.voice.active.as_ref().unwrap().muted);
			assert!(state.voice.active.as_ref().unwrap().deafened);
			// A rapid burst always applies to the latest state and ends where the UI does.
			let (mut muted, mut deafened) = (false, false);
			let mut last = None;
			for deafen in [false, true, true, false, true, false, false, true, true] {
				(muted, deafened) = super::toggle_self_voice(muted, deafened, deafen);
				last = state.set_call_mute(muted, deafened);
			}
			let call = state.voice.active.as_ref().unwrap();
			assert_eq!((call.muted, call.deafened), (muted, deafened));
			assert!(matches!(
				last,
				Some(crate::Command::Voice(Command::SetMute { mute, deaf, .. }))
					if mute == call.self_muted() && deaf == deafened
			));
			let mute = state.set_call_mute(true, false).unwrap();
			state.command_rejected(mute);
			assert!(state.voice.active.as_ref().unwrap().muted);
			assert_eq!(
				state.voice.active.as_ref().unwrap().phase,
				Phase::Connecting
			);
			state.logout();
			assert!(state.voice.active.is_none());
			assert!(state.voice.incoming.is_none());
		}
		{
			let mut state = ClientState {
				auth: AuthState::Authenticated,
				gateway_connected: true,
				user: Some(User {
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
				channels: vec![Channel {
					nsfw: false,
					last_pin_timestamp: None,
					topic: None,
					rate_limit_per_user: 0,
					user_limit: 0,
					last_message: None,
					id: Id(2),
					name: "DM".into(),
					guild: None,
					parent_id: None,
					position: 0,
					kind: 1,
					recipients: vec![User {
						member_avatar: None,
						username: None,
						primary_guild: None,
						cosmetics: None,
						id: Id(3),
						name: "Peer".into(),
						avatar: None,
						webhook: false,
						kind: Default::default(),
						discriminator: 0,
					}],
					icon: None,
					member_list_id: None,
					tags: None,
					message_count: None,
				}],
				..ClientState::default()
			};
			let peer = Participant {
				user: Id(3),
				muted: false,
				deafened: false,
				server_muted: false,
				server_deafened: false,
				stage: Default::default(),
				video: false,
				streaming: false,
			};
			// CALL_CREATE arrives before this device joins; the caller must not be forgotten.
			state.apply_voice(Event::Call {
				channel: Id(2),
				ringing: Some(vec![Id(1)]),
				participants: Some(vec![peer]),
				region: None,
				unavailable: false,
			});
			assert!(state.voice.active.is_none());
			assert!(state.start_call(Id(2), false).is_some());
			let call = state.voice.active.as_ref().unwrap();
			assert_eq!(call.participants, vec![peer]);
			let request = call.request;
			// The caller hanging up leaves this device alone in the call rather than ending it.
			state.apply_voice(Event::State {
				request: Some(request),
				guild: None,
				channel: None,
				user: Id(3),
				session: None,
				negotiation_revision: None,
				member: None,
				muted: false,
				deafened: false,
				server_muted: false,
				server_deafened: false,
				stage: Default::default(),
				video: false,
				streaming: false,
			});
			let call = state.voice.active.as_ref().unwrap();
			assert!(call.participants.is_empty());
			assert_ne!(call.phase, Phase::Failed);
			// Their state while this device is not in the call still updates the known membership.
			assert!(state.leave_call().is_some());
			state.apply_voice(Event::State {
				request: None,
				guild: None,
				channel: Some(Id(2)),
				user: Id(3),
				session: None,
				negotiation_revision: None,
				member: None,
				muted: true,
				deafened: false,
				server_muted: false,
				server_deafened: false,
				stage: Default::default(),
				video: false,
				streaming: false,
			});
			assert!(state.start_call(Id(2), false).is_some());
			let seeded = &state.voice.active.as_ref().unwrap().participants;
			assert_eq!(seeded.len(), 1);
			assert!(seeded[0].user == Id(3) && seeded[0].muted);
			state.apply_voice(Event::Deleted { channel: Id(2) });
			assert!(state.voice.dm_participants.is_empty());
		}
	}

	fn service_ring(state: &mut ClientState, ringing: &[Id]) {
		state.apply_voice(Event::Call {
			channel: Id(2),
			ringing: Some(ringing.to_vec()),
			participants: None,
			region: None,
			unavailable: false,
		});
	}

	#[test]
	fn outgoing_ring_requires_explicit_intent_and_service_confirmation() {
		{
			let mut state = dm_state();
			state.start_call(Id(2), true).unwrap();
			let first = state.voice.active.as_ref().unwrap().request;
			assert_eq!(state.outgoing_ring(), None);
			service_ring(&mut state, &[]); // Initial call creation can precede the ring request.
			state.apply_voice(Event::Progress {
				channel: Id(2),
				request: first,
				phase: Phase::Waiting,
			});
			assert_eq!(state.outgoing_ring(), None);
			service_ring(&mut state, &[Id(3)]);
			assert_eq!(state.outgoing_ring(), Some(Id(2)));
			service_ring(&mut state, &[]);
			assert_eq!(state.outgoing_ring(), None);
			service_ring(&mut state, &[Id(3)]);
			assert_eq!(
				state.outgoing_ring(),
				None,
				"ended ringing cannot restart itself"
			);
			state.leave_call();
			state.apply_voice(Event::Deleted { channel: Id(2) });
			state.start_call(Id(2), true).unwrap();
			service_ring(&mut state, &[Id(3)]);
			state.apply_voice(Event::Failed {
				channel: Id(2),
				request: first,
				message: "Old attempt failed",
			});
			assert_eq!(
				state.outgoing_ring(),
				Some(Id(2)),
				"stale failure cannot stop a new attempt"
			);
			for ring in [false, true] {
				state.leave_call();
				state.start_call(Id(2), ring).unwrap(); // An existing service call is a join.
				service_ring(&mut state, &[Id(3)]);
				let request = state.voice.active.as_ref().unwrap().request;
				state.apply_voice(Event::Progress {
					channel: Id(2),
					request,
					phase: Phase::Waiting,
				});
				assert_eq!(state.outgoing_ring(), None);
			}
		}
		{
			for end in [
				"leave",
				"deleted",
				"failed",
				"connected",
				"gateway",
				"disconnect",
				"logout",
				"peer-state",
				"peer-call",
				"owner-left",
				"stale-request",
			] {
				let mut state = dm_state();
				state.start_call(Id(2), true).unwrap();
				let request = state.voice.active.as_ref().unwrap().request;
				service_ring(&mut state, &[Id(3)]);
				assert_eq!(state.outgoing_ring(), Some(Id(2)));
				match end {
					"leave" => {
						state.leave_call();
					}
					"deleted" => state.apply_voice(Event::Deleted { channel: Id(2) }),
					"failed" => state.apply_voice(Event::Failed {
						channel: Id(2),
						request,
						message: "Synthetic failure",
					}),
					"connected" => state.apply_voice(Event::Progress {
						channel: Id(2),
						request,
						phase: Phase::Connected,
					}),
					"gateway" => state.gateway_connected = false,
					"disconnect" => state.disconnect_voice("Synthetic disconnect"),
					"logout" => state.logout(),
					"peer-state" | "owner-left" => state.apply_voice(Event::State {
						guild: None,
						member: None,
						server_muted: false,
						server_deafened: false,
						stage: Default::default(),
						request: Some(request),
						channel: (end == "peer-state").then_some(Id(2)),
						user: if end == "peer-state" { Id(3) } else { Id(1) },
						session: None,
						negotiation_revision: None,
						muted: false,
						deafened: false,
						video: false,
						streaming: false,
					}),
					"peer-call" => state.apply_voice(Event::Call {
						channel: Id(2),
						ringing: Some(vec![Id(3)]),
						participants: Some(vec![Participant {
							user: Id(3),
							muted: false,
							deafened: false,
							server_muted: false,
							server_deafened: false,
							stage: Default::default(),
							video: false,
							streaming: false,
						}]),
						region: None,
						unavailable: false,
					}),
					"stale-request" => state.voice.active.as_mut().unwrap().request += 1,
					_ => unreachable!(),
				}
				assert_eq!(state.outgoing_ring(), None, "{end}");
				state.gateway_connected = true;
				if let Some(call) = &mut state.voice.active {
					call.phase = Phase::Waiting;
					call.participants.clear();
				}
				service_ring(&mut state, &[Id(3)]);
				assert_eq!(state.outgoing_ring(), None, "{end} must consume the intent");
			}
		}
	}

	#[test]
	fn voice_channel_status_editing_gates_on_permission_and_waits_for_confirmation() {
		let mut state = stream_preview_state();
		let voice_channel = Id(20);
		let set_bits = |state: &mut ClientState, bits: u128| {
			state
				.permissions
				.replace(model::permissions::Snapshot {
					guilds: vec![model::permissions::Guild {
						id: Id(10),
						owner: Some(Id(999)),
						roles: Some(vec![model::permissions::Role {
							id: Id(10),
							bits,
							name: "@everyone".into(),
							icon: None,
							unicode_emoji: None,
							color: 0,
							secondary_color: None,
							tertiary_color: None,
							position: 0,
							hoist: false,
						}]),
						member: Some(model::permissions::Member {
							roles: vec![],
							timeout_until: None,
						}),
					}],
					channels: vec![model::permissions::Channel {
						id: voice_channel,
						guild: Id(10),
						overwrites: Some(vec![]),
					}],
				})
				.unwrap();
		};
		set_bits(&mut state, model::permissions::VIEW_CHANNEL);
		assert!(!state.can_set_voice_channel_status(voice_channel));
		assert!(
			state
				.set_voice_channel_status(voice_channel, "Chilling")
				.is_none()
		);

		set_bits(
			&mut state,
			model::permissions::VIEW_CHANNEL | model::permissions::SET_VOICE_CHANNEL_STATUS,
		);
		assert!(state.can_set_voice_channel_status(voice_channel));
		let Some(crate::Command::SetVoiceStatus {
			channel,
			status,
			request,
		}) = state.set_voice_channel_status(voice_channel, "  Raid\nNight\x07  ")
		else {
			panic!("status edit command")
		};
		assert_eq!(channel, voice_channel);
		assert_eq!(status, "RaidNight");
		// Does not update visible status until confirmed.
		assert!(state.voice_channel_status(voice_channel).is_none());
		assert!(state.voice_status_edit_pending(voice_channel));
		// Duplicate request while pending is rejected.
		assert!(
			state
				.set_voice_channel_status(voice_channel, "Other")
				.is_none()
		);
		state.apply_voice_status_set(voice_channel, status, request, Ok(()));
		assert_eq!(state.voice_channel_status(voice_channel), Some("RaidNight"));
		// Clear status with empty string.
		let Some(crate::Command::SetVoiceStatus {
			status: cleared,
			request: clear_req,
			..
		}) = state.set_voice_channel_status(voice_channel, "   ")
		else {
			panic!("clear status command")
		};
		assert!(cleared.is_empty());
		state.apply_voice_status_set(voice_channel, cleared, clear_req, Ok(()));
		assert!(state.voice_channel_status(voice_channel).is_none());
	}

	#[test]
	fn multi_incoming_calls_ignore_ring_and_dm_call_region() {
		let mut state = stream_preview_state();
		let mut dms = Vec::new();
		for i in 100u64..110 {
			state.channels.push(Channel {
				nsfw: false,
				last_pin_timestamp: None,
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				id: Id(i),
				guild: None,
				kind: 1,
				name: format!("DM {i}"),
				last_message: None,
				parent_id: None,
				position: i as i32,
				recipients: vec![User {
					member_avatar: None,
					username: None,
					id: Id(i + 1000),
					name: format!("peer{i}"),
					avatar: None,
					webhook: false,
					kind: Default::default(),
					discriminator: 0,
					primary_guild: None,
					cosmetics: None,
				}],
				icon: None,
				member_list_id: None,
				tags: None,
				message_count: None,
			});
			dms.push(Id(i));
		}
		// Up to MAX_INCOMING_CALLS simultaneous incoming calls are tracked.
		for &ch in &dms {
			state.apply_voice(Event::Call {
				channel: ch,
				ringing: Some(vec![Id(1)]),
				participants: Some(vec![]),
				unavailable: false,
				region: Some("us-east".into()),
			});
		}
		assert_eq!(state.voice.incoming_calls.len(), MAX_INCOMING_CALLS);
		assert_eq!(state.voice.incoming, Some(Id(100)));
		assert_eq!(state.voice.dm_call_region(Id(100)), Some("us-east"));

		// Ignoring a ring removes it locally WITHOUT sending stop-ringing, and re-ringing stays ignored.
		assert!(state.ignore_incoming_call(Id(100)));
		assert!(!state.voice.incoming_calls.contains(&Id(100)));
		assert_eq!(state.voice.incoming, Some(Id(101)));
		state.apply_voice(Event::Call {
			channel: Id(100),
			ringing: Some(vec![Id(1)]),
			participants: Some(vec![]),
			unavailable: false,
			region: None,
		});
		assert!(!state.voice.incoming_calls.contains(&Id(100)));

		// Declining another call emits Command::Decline.
		assert!(matches!(
			state.decline_incoming_call(Id(101)),
			Some(crate::Command::Voice(Command::Decline { channel: Id(101) }))
		));

		// DM call region override requires an active call on that channel.
		assert!(
			state
				.set_dm_call_region(Id(102), Some("rotterdam".into()))
				.is_none()
		);
		assert!(state.start_call(Id(102), false).is_some());
		let cmd = state.set_dm_call_region(Id(102), Some("rotterdam".into()));
		assert!(matches!(
			cmd,
			Some(crate::Command::SetCallRegion {
				channel: Id(102),
				region: Some(ref r),
			}) if r == "rotterdam"
		));
		assert_eq!(state.voice.dm_call_region(Id(102)), Some("rotterdam"));
	}

	#[test]
	fn stream_update_viewers_dm_soundboard_and_priority_speaker() {
		let mut state = stream_preview_state();
		let dm = Id(22);
		state.channels.push(Channel {
			nsfw: false,
			last_pin_timestamp: None,
			topic: None,
			rate_limit_per_user: 0,
			user_limit: 0,
			id: dm,
			guild: None,
			kind: 1,
			name: "DM".into(),
			last_message: None,
			parent_id: None,
			position: 0,
			recipients: vec![User {
				member_avatar: None,
				username: None,
				id: Id(2),
				name: "Peer".into(),
				avatar: None,
				webhook: false,
				kind: Default::default(),
				discriminator: 0,
				primary_guild: None,
				cosmetics: None,
			}],
			icon: None,
			member_list_id: None,
			tags: None,
			message_count: None,
		});
		assert!(state.start_call(dm, false).is_some());
		let request = state.voice.active.as_ref().unwrap().request;
		state.voice.active.as_mut().unwrap().phase = Phase::Connected;
		// Soundboard works in DM / Group DM calls (guild == None).
		assert_eq!(state.soundboard_call_channel(), Some((dm, None)));
		// DM calls allow Priority Speaker by default (no guild permission restriction).
		assert!(state.can_priority_speaker(dm));

		// STREAM_UPDATE updates local stream viewer_ids.
		state.apply_voice(Event::Stream {
			channel: dm,
			request,
			stream_request: 1,
			event: crate::screen::Event::Updated {
				paused: Some(false),
				viewers: vec![Id(2), Id(3)],
			},
		});
		assert_eq!(
			state.voice.active.as_ref().unwrap().stream_viewers,
			vec![Id(2), Id(3)]
		);

		// STREAM_UPDATE on watched stream updates per-streamer viewers and paused state.
		state
			.voice
			.active
			.as_mut()
			.unwrap()
			.watched_streams
			.push(WatchedStream::new(Id(2)));
		state.apply_voice(Event::Watch {
			channel: dm,
			request,
			stream_request: 2,
			streamer: Id(2),
			event: crate::screen::Event::Updated {
				paused: Some(true),
				viewers: vec![Id(1), Id(4)],
			},
		});
		let call = state.voice.active.as_ref().unwrap();
		let watched = call.watched_stream(Id(2)).unwrap();
		assert!(watched.paused);
		assert_eq!(watched.viewers, vec![Id(1), Id(4)]);
	}

	#[test]
	fn multi_stream_watching_bounds_concurrency_and_isolates_updates() {
		let mut state = stream_preview_state();
		let channel = Id(20);
		let cmd = state.start_call(channel, false).unwrap();
		let crate::Command::Voice(Command::Join { request, .. }) = cmd else {
			panic!("expected voice join");
		};
		let call = state.voice.active.as_mut().unwrap();
		call.phase = Phase::Connected;
		for uid in 2..=6 {
			call.participants.push(Participant {
				user: Id(uid),
				muted: false,
				deafened: false,
				server_muted: false,
				server_deafened: false,
				stage: StageParticipation::Unknown,
				video: false,
				streaming: true,
			});
		}
		// Up to MAX_WATCHED_STREAMS (4) concurrent streams succeed; duplicate and 5th are rejected.
		assert!(state.watch_stream(Id(2)).is_some());
		assert!(state.watch_stream(Id(2)).is_none());
		assert!(state.watch_stream(Id(3)).is_some());
		assert!(state.watch_stream(Id(4)).is_some());
		assert!(state.watch_stream(Id(5)).is_some());
		assert!(state.watch_stream(Id(6)).is_none());
		assert_eq!(
			state.voice.active.as_ref().unwrap().watched_streams.len(),
			MAX_WATCHED_STREAMS
		);
		// STREAM_UPDATE isolates viewers and pause state to the matching streamer.
		state.apply_voice(Event::Watch {
			channel,
			request,
			stream_request: 10,
			streamer: Id(3),
			event: crate::screen::Event::Updated {
				paused: Some(true),
				viewers: vec![Id(1), Id(7)],
			},
		});
		let call = state.voice.active.as_ref().unwrap();
		assert!(call.watched_stream(Id(3)).unwrap().paused);
		assert_eq!(
			call.watched_stream(Id(3)).unwrap().viewers,
			vec![Id(1), Id(7)]
		);
		assert!(!call.watched_stream(Id(2)).unwrap().paused);
		assert!(call.watched_stream(Id(2)).unwrap().viewers.is_empty());
		// Targeted stop removes only one streamer and frees a slot for a 5th.
		state.stop_watching_stream(Id(3));
		assert!(!state.voice.active.as_ref().unwrap().is_watching(Id(3)));
		assert!(state.voice.active.as_ref().unwrap().is_watching(Id(2)));
		assert!(state.watch_stream(Id(6)).is_some());
		// Streamer turning off self_stream removes only that streamer.
		state.apply_voice(Event::State {
			request: Some(request),
			guild: Some(Id(10)),
			channel: Some(channel),
			user: Id(4),
			negotiation_revision: None,
			session: None,
			member: None,
			muted: false,
			deafened: false,
			server_muted: false,
			server_deafened: false,
			stage: StageParticipation::Unknown,
			video: false,
			streaming: false,
		});
		let call = state.voice.active.as_ref().unwrap();
		assert!(!call.is_watching(Id(4)));
		assert_eq!(call.watched_streams.len(), 3);
		state.stop_watching_all();
		assert!(
			state
				.voice
				.active
				.as_ref()
				.unwrap()
				.watched_streams
				.is_empty()
		);
	}
}
