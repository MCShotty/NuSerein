//! Start the account session and coordinate its existing independent workers.
use super::{
	AbortTask, AdminReads, Arc, AtomicU64, BTreeMap, COMMAND_SLOTS, Command, Connection,
	DiscordApi, Envelope, Event, Failure, Handle, InboxTasks, Instant, Mutex, Ordering,
	PresenceSync, ReadKey, ReadScopes, RecipientCalls, SessionSecret, TypingGate, UiWake,
	VoiceLifecycle, abandonment_blocks_join, admin_mutation_busy, admin_read_failure,
	apply_voice_lifecycle, egui, emit_event_at, join_taken_over, mfa_job_available, mpsc,
	private_call, queue_abandonment, queue_confirmation, queue_join, recipient_action,
	recipient_ids, recipient_write_allowed, reject_prefetch_at_capacity, release_taken_over,
	reliable_events, report_confirmation_failure, resolve_account_presence_from_remote,
	ring_action, run_activity_sharing, run_presence_sync, scope_history_failure, scoped_admin_read,
	scoped_soundboard_event, stream_preview_session_failure, wait_for_recipient_invalidation,
	wait_for_takeover, wait_for_voice_interruption, watch,
};

type StreamScope = (model::Id, u64, u64);

/// History and a text search may read concurrently in the same conversation.
/// Pins and archives, or reads belonging to a different conversation, are retired.
fn retain_search_for_history(
	search: &mut Option<AbortTask>,
	search_channel: &mut Option<model::Id>,
	history_channel: model::Id,
) {
	if *search_channel != Some(history_channel) {
		drop(search.take());
		*search_channel = None;
	}
}

/// A full write lane rejects only the unsent operation and preserves the session.
fn queue_write(
	sender: &mpsc::Sender<Command>,
	command: Command,
	emit: &impl Fn(Event) -> Result<(), Failure>,
) -> Result<(), Failure> {
	match sender.try_send(command) {
		Ok(()) => Ok(()),
		Err(mpsc::error::TrySendError::Full(command)) => {
			// A send needs only its nonce back, so its text and budget charge stay small.
			let event = match command {
				Command::Send { nonce, .. }
				| Command::VerifiedSend { nonce, .. }
				| Command::Forward { nonce, .. } => Event::SendResult {
					nonce,
					result: Err(client_core::SENDING_TOO_FAST),
				},
				command => Event::Rejected(Box::new(command)),
			};
			emit(event)
		}
		Err(mpsc::error::TrySendError::Closed(_)) => Err(Failure::Network),
	}
}

/// One share owns at most one remote deletion. Queue pressure must not drop it,
/// and repeated Stop clicks must not publish another delete while its ACK waits.
#[derive(Default)]
struct StreamStops {
	active: Option<StreamScope>,
	interruption: u64,
	requested: bool,
	pending: bool,
}

impl StreamStops {
	fn started(&mut self, scope: StreamScope, interruption: u64) {
		*self = Self {
			active: Some(scope),
			interruption,
			..Self::default()
		};
	}

	fn reconcile(
		&mut self,
		owner: Option<(model::Id, u64)>,
		online: bool,
		interruption: u64,
		taken_over: Option<(model::Id, u64)>,
	) {
		if let Some((channel, request, _)) = self.active {
			if owner != Some((channel, request)) || taken_over == Some((channel, request)) {
				*self = Self::default();
				return;
			}
			// RESUME preserves the same service call/stream but drains queued
			// controls. Retain its exact deletion once for the resumed socket.
			if self.requested && (!online || self.interruption != interruption) {
				self.pending = true;
			}
			self.interruption = interruption;
		}
	}

	fn acknowledge(&mut self, scope: Option<StreamScope>) {
		if scope.is_some() && self.active == scope {
			*self = Self::default();
		}
	}

	fn request(
		&mut self,
		sender: &mpsc::Sender<client_core::voice::Command>,
		scope: StreamScope,
		online: bool,
	) -> Result<bool, &'static str> {
		if self.active != Some(scope) {
			return Ok(false);
		}
		if self.requested {
			return Ok(true);
		}
		self.requested = true;
		if !online {
			self.pending = true;
			return Ok(true);
		}
		let control = Self::command(scope);
		match sender.try_send(control) {
			Ok(()) => {}
			Err(mpsc::error::TrySendError::Full(_)) => self.pending = true,
			Err(mpsc::error::TrySendError::Closed(_)) => {
				return Err("Screen-share stop could not be sent; voice signaling is disconnected");
			}
		}
		Ok(true)
	}

	fn take_pending(&mut self) -> Option<client_core::voice::Command> {
		if !std::mem::take(&mut self.pending) {
			return None;
		}
		self.active.map(Self::command)
	}

	fn command((channel, request, stream_request): StreamScope) -> client_core::voice::Command {
		client_core::voice::Command::StopStream {
			channel,
			request,
			stream_request,
		}
	}
}

/// A queued Leave supersedes a share deletion: the Gateway's ordered Leave
/// clears its stream before a new Join can establish another owner.
fn queue_leave(
	sender: &mpsc::Sender<client_core::voice::Command>,
	pending: &mut Option<client_core::voice::Command>,
	control: client_core::voice::Command,
	owner: Option<(model::Id, u64)>,
	online: bool,
) -> Result<(), Failure> {
	debug_assert!(matches!(control, client_core::voice::Command::Leave { .. }));
	if !matches!(control, client_core::voice::Command::Leave { channel, request } if owner == Some((channel, request)))
	{
		return Ok(());
	}
	if !online {
		if pending.is_none() {
			*pending = Some(control);
		}
		return Ok(());
	}
	match sender.try_send(control) {
		Ok(()) => Ok(()),
		Err(mpsc::error::TrySendError::Full(control)) => {
			if pending.is_none() {
				*pending = Some(control);
			}
			Ok(())
		}
		Err(mpsc::error::TrySendError::Closed(_)) => Err(Failure::Network),
	}
}

fn offline_voice_event(control: client_core::voice::Command) -> Event {
	use client_core::voice::{Command as V, Event as E};
	match control {
		V::Join {
			channel, request, ..
		}
		| V::Ring { channel, request } => Event::Voice(E::Failed {
			channel,
			request,
			message: "Voice is disconnected; no call was started",
		}),
		V::SetMute { .. } | V::SetCamera { .. } | V::Decline { .. } => {
			Event::CommandRejected(Box::new(Command::Voice(control)))
		}
		V::Leave { .. }
		| V::AbandonSession { .. }
		| V::ConfirmSession { .. }
		| V::ChannelInfo { .. }
		| V::RingRecipient { .. }
		| V::Sync { .. }
		| V::StartStream { .. }
		| V::StopStream { .. }
		| V::WatchStream { .. }
		| V::StopWatching { .. } => unreachable!("routed before offline voice check"),
	}
}

fn pre_bootstrap_gateway_event_ignored(event: &Event, owner_ready: bool) -> bool {
	!owner_ready && matches!(event, Event::Disconnected | Event::Resync)
}

#[derive(Default)]
struct ReactionUsersTasks {
	target: Option<(model::Id, model::Id, model::ReactionEmoji)>,
	normal: Option<AbortTask>,
	burst: Option<AbortTask>,
}

impl ReactionUsersTasks {
	fn cancel_all(&mut self) {
		self.target = None;
		drop(self.normal.take());
		drop(self.burst.take());
	}

	fn cancel_for_channel_change(&mut self, channel: model::Id) {
		if self
			.target
			.as_ref()
			.is_some_and(|(current, _, _)| *current != channel)
		{
			self.cancel_all();
		}
	}

	fn replace(
		&mut self,
		channel: model::Id,
		message: model::Id,
		emoji: model::ReactionEmoji,
		burst: bool,
		task: AbortTask,
	) {
		let same_target = self
			.target
			.as_ref()
			.is_some_and(|(c, m, e)| *c == channel && *m == message && e.same(&emoji));
		if !same_target {
			self.cancel_all();
			self.target = Some((channel, message, emoji));
		}
		if burst {
			self.burst = Some(task);
		} else {
			self.normal = Some(task);
		}
	}
}

fn session_ending_failure(event: &Event) -> Option<Failure> {
	let fatal = |failure: Failure| failure.ends_session().then_some(failure);
	let fatal_non_capacity = |failure: Failure| {
		(failure.ends_session() && !matches!(failure, Failure::Capacity | Failure::CapacityAt(_)))
			.then_some(failure)
	};
	match event {
		Event::ChannelPreferences(finished) => finished
			.result
			.as_ref()
			.err()
			.copied()
			.and_then(fatal_non_capacity),
		Event::Mfa(mfa) => match mfa {
			client_core::mfa::Event::Updated { result: Err(f), .. } => fatal_non_capacity(*f),
			client_core::mfa::Event::Updated { result: Ok(_), .. }
			| client_core::mfa::Event::Required(_) => None,
		},
		Event::Autocomplete(completion) => match completion {
			client_core::application_commands::CompletionEvent::Submitted {
				result: Err(f),
				..
			} => fatal_non_capacity(*f),
			client_core::application_commands::CompletionEvent::Submitted {
				result: Ok(_), ..
			}
			| client_core::application_commands::CompletionEvent::Choices { .. } => None,
		},
		Event::Community(community) => community
			.result
			.as_ref()
			.err()
			.copied()
			.and_then(fatal_non_capacity),
		Event::Polls(poll) => match poll {
			client_core::polls::Event::Result { result: Err(f), .. }
			| client_core::polls::Event::Voters { result: Err(f), .. } => fatal_non_capacity(*f),
			client_core::polls::Event::Result { result: Ok(_), .. }
			| client_core::polls::Event::Voters { result: Ok(_), .. }
			| client_core::polls::Event::Vote { .. } => None,
		},
		Event::Soundboard(sound) => match sound {
			client_core::soundboard::Event::Settings { result: Err(f), .. }
			| client_core::soundboard::Event::Default { result: Err(f), .. }
			| client_core::soundboard::Event::Guild { result: Err(f), .. }
			| client_core::soundboard::Event::Sent { result: Err(f), .. }
			| client_core::soundboard::Event::EmojiSent { result: Err(f), .. } => fatal_non_capacity(*f),
			client_core::soundboard::Event::Settings { result: Ok(_), .. }
			| client_core::soundboard::Event::Default { result: Ok(_), .. }
			| client_core::soundboard::Event::Guild { result: Ok(_), .. }
			| client_core::soundboard::Event::Sent { result: Ok(_), .. }
			| client_core::soundboard::Event::EmojiSent { result: Ok(_), .. }
			| client_core::soundboard::Event::Effect { .. }
			| client_core::soundboard::Event::Changed(_) => None,
		},
		Event::StickerPacks(result) => result.as_ref().err().copied().and_then(fatal_non_capacity),
		Event::Sticker { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::Interaction(interaction) => match interaction {
			client_core::interactions::Event::Submitted { result: Err(f), .. } => {
				fatal_non_capacity(*f)
			}
			client_core::interactions::Event::Submitted { result: Ok(_), .. }
			| client_core::interactions::Event::Session(_)
			| client_core::interactions::Event::Success { .. }
			| client_core::interactions::Event::Failed { .. }
			| client_core::interactions::Event::Modal { .. }
			| client_core::interactions::Event::Ephemeral(_) => None,
		},
		Event::ApplicationCommands { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::MemberSearch { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::MessagingPermissions { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::ChannelAction(action) => match action {
			client_core::channel_actions::Event::Finished { result: Err(f), .. } => {
				fatal_non_capacity(*f)
			}
			client_core::channel_actions::Event::Finished { result: Ok(_), .. } => None,
		},
		Event::ServerAdmin(admin) => admin
			.result
			.as_ref()
			.err()
			.copied()
			.and_then(fatal_non_capacity),
		Event::ServerSettings(settings) => settings
			.result
			.as_ref()
			.err()
			.copied()
			.and_then(fatal_non_capacity),
		Event::MemberGuide(guide) => guide
			.result
			.as_ref()
			.err()
			.copied()
			.and_then(fatal_non_capacity),
		Event::Onboarding(onboarding) => match onboarding {
			client_core::onboarding::Event::Loaded { result: Err(f), .. }
			| client_core::onboarding::Event::Submitted { result: Err(f), .. } => fatal_non_capacity(*f),
			client_core::onboarding::Event::Loaded { result: Ok(_), .. }
			| client_core::onboarding::Event::Submitted { result: Ok(_), .. }
			| client_core::onboarding::Event::Gates { .. } => None,
		},
		Event::JoinInvite { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::GuildCreated { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::GuildFolders(result) => result.as_ref().err().copied().and_then(fatal_non_capacity),
		Event::UserAction(action) => match action {
			client_core::user_actions::Event::DmOpened { result: Err(f), .. }
			| client_core::user_actions::Event::NoteLoaded { result: Err(f), .. }
			| client_core::user_actions::Event::Written { result: Err(f), .. } => fatal_non_capacity(*f),
			client_core::user_actions::Event::DmOpened { result: Ok(_), .. }
			| client_core::user_actions::Event::NoteLoaded { result: Ok(_), .. }
			| client_core::user_actions::Event::Written { result: Ok(_), .. }
			| client_core::user_actions::Event::NoteChanged { .. }
			| client_core::user_actions::Event::Nicknames(_)
			| client_core::user_actions::Event::FriendsSince { .. }
			| client_core::user_actions::Event::Nickname { .. }
			| client_core::user_actions::Event::Requests(_)
			| client_core::user_actions::Event::Request { .. }
			| client_core::user_actions::Event::FriendProfile(_)
			| client_core::user_actions::Event::Friends(_)
			| client_core::user_actions::Event::Friend { .. }
			| client_core::user_actions::Event::Restrictions(_)
			| client_core::user_actions::Event::Restriction { .. }
			| client_core::user_actions::Event::Relationships(_)
			| client_core::user_actions::Event::Relationship { .. }
			| client_core::user_actions::Event::MessageRequests(_)
			| client_core::user_actions::Event::MessageRequest { .. }
			| client_core::user_actions::Event::MessageSpams(_)
			| client_core::user_actions::Event::DirectInbox { .. }
			| client_core::user_actions::Event::DirectDeleted(_)
			| client_core::user_actions::Event::RequestSpams(_)
			| client_core::user_actions::Event::RequestSpam { .. }
			| client_core::user_actions::Event::Challenge { .. } => None,
		},
		Event::ServerAction(action) => match action {
			client_core::server_actions::Event::InviteSent { result: Err(f), .. }
			| client_core::server_actions::Event::Written { result: Err(f), .. } => fatal_non_capacity(*f),
			client_core::server_actions::Event::InviteSent { result: Ok(_), .. }
			| client_core::server_actions::Event::Written { result: Ok(_), .. } => None,
		},
		Event::GroupAction(action) => match action {
			client_core::group_actions::Event::Created { result: Err(f), .. }
			| client_core::group_actions::Event::MembersLoaded { result: Err(f), .. }
			| client_core::group_actions::Event::Written { result: Err(f), .. }
			| client_core::group_actions::Event::InviteCreated { result: Err(f), .. } => {
				fatal_non_capacity(*f)
			}
			client_core::group_actions::Event::Created { result: Ok(_), .. }
			| client_core::group_actions::Event::MembersLoaded { result: Ok(_), .. }
			| client_core::group_actions::Event::Written { result: Ok(_), .. }
			| client_core::group_actions::Event::InviteCreated { result: Ok(_), .. } => None,
		},
		Event::Invite { result, .. } => result.as_ref().err().copied().and_then(fatal_non_capacity),
		Event::PostCreated { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::Archives { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::ThreadStarter { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::ForumSummaries { results, .. } => results
			.iter()
			.find_map(|(_, result)| result.as_ref().err().copied().and_then(fatal_non_capacity)),
		Event::ForumPosts { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::Search { result, .. } => result.as_ref().err().copied().and_then(fatal_non_capacity),
		Event::Mentions { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::UnreadPreview { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::InboxAction { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::Report(report) => report
			.result
			.as_ref()
			.err()
			.copied()
			.and_then(fatal_non_capacity),
		Event::FirstDirectMessage { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::VoiceStatusSet { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::Gifs { result, .. } => result.as_ref().err().copied().and_then(fatal_non_capacity),
		Event::GifFavorites { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::ReactionPreferences { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::ReadState(read) => match read {
			client_core::read_state::Event::Result { result: Err(f), .. }
			| client_core::read_state::Event::GuildAck { result: Err(f), .. }
			| client_core::read_state::Event::AllAck { result: Err(f), .. } => fatal_non_capacity(*f),
			client_core::read_state::Event::Result { result: Ok(_), .. }
			| client_core::read_state::Event::GuildAck { result: Ok(_), .. }
			| client_core::read_state::Event::AllAck { result: Ok(_), .. }
			| client_core::read_state::Event::Snapshot { .. }
			| client_core::read_state::Event::Ack { .. }
			| client_core::read_state::Event::Latest(_) => None,
		},
		Event::Reactions(reaction) => match reaction {
			client_core::reactions::Event::Read { result: Err(f), .. }
			| client_core::reactions::Event::Written { result: Err(f), .. }
			| client_core::reactions::Event::Users { result: Err(f), .. } => fatal_non_capacity(*f),
			client_core::reactions::Event::Read { result: Ok(_), .. }
			| client_core::reactions::Event::Written { result: Ok(_), .. }
			| client_core::reactions::Event::Users { result: Ok(_), .. }
			| client_core::reactions::Event::Delta { .. }
			| client_core::reactions::Event::Cleared { .. }
			| client_core::reactions::Event::Changed { .. } => None,
		},
		Event::Profile { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::StreamPreview { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::BadgeSettings { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::ProfileEdited { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::ServerProfile(profile) => profile
			.result
			.as_ref()
			.err()
			.copied()
			.and_then(fatal_non_capacity),
		Event::OwnedCosmetics(cosmetics) => cosmetics
			.result
			.as_ref()
			.err()
			.copied()
			.and_then(fatal_non_capacity),
		Event::AccountOverview { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::AccountConnections { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::AuthorizedApps { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::AuthSessions { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::PrimaryGuildUpdated { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::HistoryFailed { failure, .. } => fatal_non_capacity(*failure),
		Event::ReplyPreview(preview) => preview
			.result
			.as_ref()
			.err()
			.copied()
			.and_then(fatal_non_capacity),
		Event::Edited { result, .. } => result.as_ref().err().copied().and_then(fatal_non_capacity),
		Event::Pinned { result, .. } => result.as_ref().err().copied().and_then(fatal_non_capacity),
		Event::SendResult { result, .. } => {
			result.as_ref().err().copied().and_then(fatal_non_capacity)
		}
		Event::Failure(failure) => fatal(*failure),
		Event::CommunityChanged { .. }
		| Event::ActiveEvents { .. }
		| Event::ActiveEventChanged { .. }
		| Event::CommunityFence(_)
		| Event::StickerEntitlement { .. }
		| Event::GuildStickers { .. }
		| Event::MemberSearchPartial { .. }
		| Event::MemberIdentity(_)
		| Event::Startup(_)
		| Event::StartupWarnings(_)
		| Event::FailureDetail(_)
		| Event::InviteChallenge { .. }
		| Event::MemberReviewProgress(_)
		| Event::BulkModeration { .. }
		| Event::GuildJoined(_)
		| Event::GuildRemoved(_)
		| Event::AccountSettings { .. }
		| Event::Typing(_)
		| Event::InboxInvalidated
		| Event::GifFavoritesChanged
		| Event::ReactionPreferencesChanged
		| Event::NotificationPreferences(_)
		| Event::AuthSessionHash(_)
		| Event::Voice(_)
		| Event::ChannelCreated(_)
		| Event::ChannelRestored(_)
		| Event::ChannelChanged(_)
		| Event::ThreadChanged { .. }
		| Event::ThreadRemoved { .. }
		| Event::ThreadsSync { .. }
		| Event::GuildChanged(_)
		| Event::GuildDisplayMetadata(_)
		| Event::ServerIncident { .. }
		| Event::GuildApplicationChanged { .. }
		| Event::GuildEmojis { .. }
		| Event::Members(_)
		| Event::DirectPresence(_)
		| Event::MemberPresence { .. }
		| Event::RecipientAdded { .. }
		| Event::RecipientRemoved { .. }
		| Event::Ready { .. }
		| Event::History { .. }
		| Event::Message(_)
		| Event::Patch(_)
		| Event::Delete { .. }
		| Event::DeleteBulk { .. }
		| Event::SendThrottled { .. }
		| Event::SendChallenge { .. }
		| Event::Disconnected
		| Event::Resumed
		| Event::Resync
		| Event::Unavailable(_)
		| Event::PermissionsChanged
		| Event::Permissions(_)
		| Event::CommandRejected(_)
		| Event::Rejected(_)
		| Event::MemberSearchCooldown { .. } => None,
	}
}

fn release_ready(pending: Option<client_core::voice::Command>, online: bool) -> bool {
	pending.is_some()
		&& (online || !matches!(pending, Some(client_core::voice::Command::Leave { .. })))
}

fn dispatch_release(
	permit: mpsc::Permit<'_, client_core::voice::Command>,
	pending: &mut Option<client_core::voice::Command>,
	online: bool,
) {
	// A disconnect may race the queue reservation. Remote Leave must survive
	// until RESUME; local AbandonSession retains its existing dispatch semantics.
	if release_ready(*pending, online) {
		permit.send(pending.take().expect("pending voice release"));
	}
}

struct AbortJoin<T>(Option<tokio::task::JoinHandle<T>>);
impl<T> Drop for AbortJoin<T> {
	fn drop(&mut self) {
		if let Some(handle) = self.0.take() {
			handle.abort();
		}
	}
}

impl Connection {
	pub fn start(
		runtime: &Handle,
		secret: Arc<SessionSecret>,
		generation: u64,
		expected_user: Option<model::Id>,
		cached_presence: BTreeMap<model::Id, model::OwnPresence>,
		api_proxy: watch::Receiver<Option<discord_api::proxy::ApiProxy>>,
		ctx: egui::Context,
	) -> Self {
		Self::start_with_wake(
			runtime,
			secret,
			generation,
			expected_user,
			cached_presence,
			api_proxy,
			UiWake::from_context(ctx),
		)
	}

	/// Start connecting before `eframe` creates an `egui::Context`; repaints requested during
	/// GPU/window initialization are flushed when `Connection::attach_context` runs.
	pub fn start_early(
		runtime: &Handle,
		secret: Arc<SessionSecret>,
		generation: u64,
		expected_user: Option<model::Id>,
		cached_presence: BTreeMap<model::Id, model::OwnPresence>,
		api_proxy: watch::Receiver<Option<discord_api::proxy::ApiProxy>>,
	) -> Self {
		Self::start_with_wake(
			runtime,
			secret,
			generation,
			expected_user,
			cached_presence,
			api_proxy,
			UiWake::default(),
		)
	}

	fn start_with_wake(
		runtime: &Handle,
		secret: Arc<SessionSecret>,
		generation: u64,
		expected_user: Option<model::Id>,
		cached_presence: BTreeMap<model::Id, model::OwnPresence>,
		api_proxy: watch::Receiver<Option<discord_api::proxy::ApiProxy>>,
		wake: UiWake,
	) -> Self {
		let wake_handle = wake.clone();
		let (commands, mut receive) = mpsc::channel(COMMAND_SLOTS);
		let (sync_api_send, sync_api) = watch::channel(None);
		let (sync_roster, sync_roster_input) = discord_gateway::roster::channel();
		let (member_watches, member_watch_receive) = watch::channel(None);
		let (admin_scopes, mut admin_scope) = watch::channel(ReadScopes::default());
		let (preference_scope, mut preference_updates) = watch::channel(None);
		let (uploads, mut upload_receive) = mpsc::channel::<crate::uploads::UploadRequest>(1);
		let (send, events) = reliable_events(wake.clone());
		let (typing_send, typing) = mpsc::channel(8);
		let (finished, terminal) = watch::channel(None);
		let sync_failure = finished.clone();
		let (confirmation_report, confirmation_failure) = watch::channel(None);
		let (share_activity, share_receive) = watch::channel(false);
		let (custom_rich_presence, custom_receive) = watch::channel(None);
		let (own_presence, presence_receive) = watch::channel(model::OwnPresence::default());
		let (presence_edits, presence_edit_events) = watch::channel(None);
		let (account_presence_send, account_presence) = watch::channel(None);
		let (presence_error_send, presence_error) = watch::channel(None);
		let presence_send = own_presence.clone();
		let (game_report, game_activity) = watch::channel(Ok(None));
		let (registered_games, registered_receive) = watch::channel(Vec::new());
		let (running_send, running_game) = watch::channel(None);
		let (spotify_send, spotify_activity) = watch::channel(None);
		let spotify_receive = spotify_activity.clone();
		let (invite_send, rpc_invite) = mpsc::channel(4);
		let (activity_observed, activity_observation) =
			watch::channel(discord_gateway::ActivityObservation::Unconfirmed);
		let (sharing_report, activity_sharing) = watch::channel(Ok(None));
		let (activity_sharing_request, sharing_requests) = mpsc::channel(1);
		let ctx = wake.clone();
		let typing_channel = Arc::new(AtomicU64::new(0));
		let active_typing = typing_channel.clone();
		let typing_gate = Mutex::new(TypingGate::default());
		let reconnect = Arc::new(tokio::sync::Notify::new());
		let gateway_reconnect = reconnect.clone();
		let diagnostics = discord_gateway::ConnectionDiagnostics::default();
		let diagnostic_revision = diagnostics.revision();
		let diagnostics = Arc::new(Mutex::new(diagnostics));
		let gateway_diagnostics = diagnostics.clone();
		let gateway_report: super::GatewayReportSlot = Arc::new(Mutex::new(None));
		let report_slot = gateway_report.clone();
		let status_changed = Arc::new(tokio::sync::Notify::new());
		let status_refresh = status_changed.clone();
		let (community_fence, community_scope) = watch::channel(0u64);
		let task=runtime.spawn(async move {
            let gateway_delivery=send.clone();
            let delivery_gate=send.delivery();
            let emit_scoped=Arc::new(move |event:Event,epoch:Option<u64>| -> Result<(),Failure> {
                if event.changes_access() || matches!(&event,Event::Disconnected|Event::Resumed|Event::Voice(client_core::voice::Event::TakenOver{..})) {
                    community_fence.send_modify(|r|*r=r.wrapping_add(1));
                    emit_event_at(&send,&typing_send,Envelope{generation,event:Event::CommunityFence(*community_fence.borrow())},&ctx,epoch)?;
                }
                if let Event::AccountSettings { status: true, .. } = &event { status_changed.notify_one(); }
                if let Event::Typing(signal) = &event {
                    let active = active_typing.load(Ordering::Relaxed);
                    if !typing_gate.lock().is_ok_and(|mut gate| gate.accept(signal, active, Instant::now())) { return Ok(()); }
                }
                emit_event_at(&send, &typing_send, Envelope {generation,event}, &ctx,epoch)
            });
            let gateway_emit_scoped=emit_scoped.clone();
            // HTTP completion loss triggers a fresh snapshot, never a repeated mutation.
            let emit=move |event| {let result=emit_scoped(event,None);if result==Err(Failure::Busy){Ok(())}else{result}};
            let result=async {
                // Warm Gateway TLS roots and build the REST client concurrently off async workers.
                let _tls_warm = tokio::task::spawn_blocking(discord_gateway::warm_tls);
                let gateway_proxy = api_proxy.clone();
                let api_secret = secret.clone();
                let api_build = tokio::task::spawn_blocking(move || {
                    DiscordApi::with_proxy(api_secret, api_proxy)
                });

                // Dial the canonical Gateway URL immediately in parallel with REST bootstrap and
                // remote presence discovery. Zero credentials are sent until BootstrapOutcome::Ready
                // unblocks initial IDENTIFY after HELLO.
                let (bootstrap_send, bootstrap_receive) =
                    watch::channel::<Option<discord_gateway::BootstrapOutcome>>(None);
                let (presence_ready_send, presence_ready_receive) = watch::channel(false);
                let has_cached_presence = expected_user.map_or_else(
                    || cached_presence.values().any(model::OwnPresence::valid),
                    |id| cached_presence.get(&id).is_some_and(model::OwnPresence::valid),
                );
                let presence_gate = discord_gateway::PresenceGate {
                    ready: presence_ready_receive,
                    grace: if has_cached_presence {
                        std::time::Duration::from_millis(600)
                    } else {
                        std::time::Duration::from_millis(1500)
                    },
                    bootstrap: Some(bootstrap_receive),
                };
                let (member_send,member_receive)=watch::channel(None);
                let (voice_send,voice_receive)=mpsc::channel(32);
				let (activity_send,activity_receive)=watch::channel(None);
				let (member_query_send, member_query_receive) = watch::channel([None, None]);
                let dm_channels=Arc::new(Mutex::new(BTreeMap::new()));
                let (recipient_scope,mut recipient_scope_changed)=watch::channel(0u64);
                let recipient_call=Arc::new(Mutex::new(RecipientCalls::default()));
                let gateway_recipient_call=recipient_call.clone();
                let gateway_channels=dm_channels.clone();
                let (voice_online,mut voice_availability)=watch::channel(false);
                let (stream_ended,mut stream_ended_receive)=watch::channel(None);
                let (voice_lifecycle,mut lifecycle_changed)=watch::channel(VoiceLifecycle::default());
                let (takeover_send,mut takeover_receive)=watch::channel(None);
                let gateway_takeover=takeover_send.clone();
                let api_slot: Arc<std::sync::OnceLock<Arc<DiscordApi>>> = Arc::new(std::sync::OnceLock::new());
                let owner_slot: Arc<std::sync::OnceLock<model::Id>> = Arc::new(std::sync::OnceLock::new());
                let gateway_api_slot=api_slot.clone();
                let gateway_owner_slot=owner_slot.clone();
                let gateway_emit=gateway_emit_scoped;let terminal_send=finished.clone();
                let gateway_wake=wake.clone();
                let activity_wake=wake.clone();
                let gateway_delivery_gate=delivery_gate.clone();
                let spotify_presence=presence_receive.clone();
                let mut gateway_task=AbortTask(tokio::spawn(async move {
					let error=discord_gateway::run_with_activity_recovery_diagnostics_sync_proxy_presence_report(secret,discord_gateway::DEFAULT_GATEWAY_URL.to_owned(),member_receive,voice_receive,gateway_reconnect,(activity_receive,presence_receive,member_query_receive,spotify_receive),Some(presence_gate),Some(member_watch_receive),Some(sync_roster_input),gateway_delivery_gate,gateway_diagnostics,Some(gateway_proxy),move |observation| {
                        if activity_observed.send_if_modified(|current| { if *current == observation { false } else { *current = observation; true } }) { activity_wake.request_repaint(); }
                        Ok(())
                    },move |report| {
                        if let Ok(mut slot) = report_slot.lock() {
                            *slot = Some((report, Instant::now()));
                        }
                    },|event,epoch|{
                        if pre_bootstrap_gateway_event_ignored(&event, gateway_owner_slot.get().is_some()) {
                            if let Some(gateway_api) = gateway_api_slot.get() {
                                let _ = gateway_api.interaction_session(None);
                            }
                            let _ = voice_online.send(false);
                            return Ok(());
                        }
                        let gateway_api = gateway_api_slot.get().ok_or(Failure::Protocol)?;
                        let owner_id = *gateway_owner_slot.get().ok_or(Failure::Protocol)?;
                        if gateway_delivery.delivery_blocked() {let _=voice_online.send(false);gateway_api.interaction_session(None)?;return Err(Failure::Busy);}
                        if let Event::Interaction(client_core::interactions::Event::Session(session)) = event { return gateway_api.interaction_session(Some(session)); }
                        if matches!(&event,Event::Disconnected|Event::Resync) { gateway_api.interaction_session(None)?; }
                        if let Some((ready_user,_,channels))=event.ready_navigation() {
                            if ready_user.id!=owner_id {return Err(Failure::InvalidCredential);}
                            *gateway_channels.lock().map_err(|_|Failure::Protocol)?=channels.iter().filter(|c|private_call(c)).take(client_core::MAX_NAV).map(|c|(c.id,recipient_ids(c))).collect();
                        }
                        if let Event::ChannelCreated(channel)=&event {
                            let mut channels=gateway_channels.lock().map_err(|_|Failure::Protocol)?;
                            channels.remove(&channel.id);
                            if private_call(channel) && channels.len()<client_core::MAX_NAV {channels.insert(channel.id,recipient_ids(channel));}
                        }
                        if let Event::Unavailable(channel)=&event {gateway_channels.lock().map_err(|_|Failure::Protocol)?.remove(channel);}
                        if let Event::RecipientRemoved {channel,user:removed}=&event {
                            let mut channels=gateway_channels.lock().map_err(|_|Failure::Protocol)?;
                            if *removed==owner_id {channels.remove(channel);}
                            else if let Some(recipients)=channels.get_mut(channel) {recipients.retain(|id|id!=removed);}
                        }
                        if let Event::RecipientAdded {channel,user:added}=&event && let Some(recipients)=gateway_channels.lock().map_err(|_|Failure::Protocol)?.get_mut(channel) && !recipients.contains(&added.id) {
                            if recipients.len()+1<client_core::voice::MAX_PARTICIPANTS {recipients.push(added.id);} else {recipients.clear();}
                        }
                        let invalidates_recipient = {
                            let channels=gateway_channels.lock().map_err(|_|Failure::Protocol)?;
                            let mut calls=gateway_recipient_call.lock().map_err(|_|Failure::Protocol)?;
                            let (invalidates,released)=calls.observe_scoped(&event,owner_id,&channels);
                            if let Some(scope)=released {let _=gateway_takeover.send_replace(Some(scope));}
                            invalidates
                        };
                        if invalidates_recipient {
                            recipient_scope.send_modify(|revision|*revision=revision.wrapping_add(1));
                        }
                        if let Event::ChannelChanged(patch)=&event && let model::Patch::Value(kind)=patch.kind && !matches!(kind,1|3) {gateway_channels.lock().map_err(|_|Failure::Protocol)?.remove(&patch.id);}

                        if event.ready_navigation().is_some() || matches!(&event,Event::Resumed) {let _=voice_online.send(true);}
                        if matches!(&event,Event::Disconnected|Event::Resync) {let _=voice_online.send(false);}
                        if let Event::Voice(client_core::voice::Event::Stream{channel,request,stream_request,event:client_core::screen::Event::Deleted{..}})=&event {let _=stream_ended.send_replace(Some((*channel,*request,*stream_request)));}
                        voice_lifecycle.send_if_modified(|lifecycle|lifecycle.observe(&event));
                        if let Event::Voice(client_core::voice::Event::TakenOver { channel, request, .. })=&event {let _=gateway_takeover.send_replace(Some((*channel,*request)));}
                        gateway_emit(event,Some(epoch))?;
                        if gateway_delivery.delivery_blocked(){let _=voice_online.send(false);gateway_api.interaction_session(None)?;Err(Failure::Busy)}else{Ok(())}
                    }).await.err().unwrap_or(Failure::Network).protocol_at("Gateway connection: unsupported handshake or event");
                    if let Some(gateway_api) = gateway_api_slot.get() { gateway_api.stop(); }
                    let _=terminal_send.send(Some(error));gateway_wake.request_repaint();
                }));

                let api = match api_build.await {
                    Ok(Ok(api)) => Arc::new(api),
                    Ok(Err(err)) => {
                        let _ = bootstrap_send.send(Some(discord_gateway::BootstrapOutcome::Failed(err)));
                        return Err(err);
                    }
                    Err(_) => {
                        let _ = bootstrap_send.send(Some(discord_gateway::BootstrapOutcome::Failed(Failure::Network)));
                        return Err(Failure::Network);
                    }
                };
                let _ = api_slot.set(api.clone());
                // Multiplex GET /users/@me/settings-proto/1 on the same HTTP/2 connection as
                // GET /users/@me and GET /gateway, overlapped with Gateway dial + HELLO.
                let remote_presence_api = api.clone();
                let mut remote_presence_guard = AbortJoin(Some(tokio::spawn(async move {
                    tokio::time::timeout(
                        std::time::Duration::from_secs(8),
                        remote_presence_api.account_presence(),
                    )
                    .await
                    .ok()
                    .and_then(Result::ok)
                })));
                let (user,gateway)=match api.bootstrap().await {
                    Ok(pair) => pair,
                    Err(err) => {
                        let _ = bootstrap_send.send(Some(discord_gateway::BootstrapOutcome::Failed(err)));
                        return Err(err);
                    }
                };
                if expected_user.is_some_and(|id|id!=user.id){
                    let _ = bootstrap_send.send(Some(discord_gateway::BootstrapOutcome::Failed(Failure::InvalidCredential)));
                    return Err(Failure::InvalidCredential);
                }
                let _ = owner_slot.set(user.id);
				let _ = sync_api_send.send_replace(Some(api.clone()));
				let cached = cached_presence.get(&user.id).cloned().filter(|presence| presence.valid());
				if let Some(cached) = &cached {
					let _ = presence_send.send_if_modified(|slot| {
						if *slot == model::OwnPresence::default() && *slot != *cached {
							slot.clone_from(cached);
							true
						} else {
							false
						}
					});
				}
				let account_presence_send = Arc::new(account_presence_send);
				let _presence_edits = AbortTask(tokio::spawn(run_presence_sync(PresenceSync {
					api: api.clone(),
					edits: presence_edit_events,
					remote_changed: status_refresh,
					presence: presence_send.clone(),
					account: account_presence_send.clone(),
					note: presence_error_send,
					finished: finished.clone(),
					wake: wake.clone(),
				})));
				let remote_presence_handle = remote_presence_guard.0.take().expect("presence task");
				let _initial_presence = if remote_presence_handle.is_finished() {
					let chosen = resolve_account_presence_from_remote(
						async move { remote_presence_handle.await.ok().flatten() },
						&presence_send,
						cached,
					)
					.await;
					if chosen.is_some() {
						wake.request_repaint();
					}
					let _ = account_presence_send.send_replace(chosen);
					let _ = presence_ready_send.send(true);
					None
				} else {
					let presence_watch = presence_send.clone();
					let presence_account = account_presence_send.clone();
					let presence_wake = wake.clone();
					Some(AbortTask(tokio::spawn(async move {
						let chosen = resolve_account_presence_from_remote(
							async move { remote_presence_handle.await.ok().flatten() },
							&presence_watch,
							cached,
						)
						.await;
						if chosen.is_some() {
							presence_wake.request_repaint();
						}
						let _ = presence_account.send_replace(chosen);
						let _ = presence_ready_send.send(true);
					})))
				};
                let emit=Arc::new(emit);
                let mfa_emit=emit.clone();
                api.set_mfa_notifier(move |event| mfa_emit(Event::Mfa(event)))?;
                let review_emit=emit.clone();
                api.set_member_review_notifier(move |event| review_emit(Event::MemberReviewProgress(event)))?;
                // Identity, notifiers and cached/settled presence are now wired: unblock IDENTIFY.
                let _ = bootstrap_send.send(Some(discord_gateway::BootstrapOutcome::Ready {
                    gateway_url: gateway,
                }));
				let _sharing_task=AbortTask(tokio::spawn(run_activity_sharing(api.clone(),share_receive.clone(),sharing_requests,sharing_report,finished.clone(),wake.clone())));
				let _activity_task=AbortTask(tokio::spawn(crate::game_activity::run((share_receive,custom_receive,crate::game_activity::Registered{games:registered_receive,current:running_send}),activity_send,game_report,invite_send,wake.clone(),user.clone(),api.clone())));
				let _spotify_task=AbortTask(tokio::spawn(crate::spotify::run(api.clone(),user.id,spotify_presence,spotify_send,wake.clone())));
                // Keep hangup/mute controls responsive while an HTTP message write is awaiting Discord.
                let (write_send,mut write_receive)=mpsc::channel(COMMAND_SLOTS);
                let write_api=api.clone();let write_emit=emit.clone();let write_finished=finished.clone();let write_wake=wake.clone();
                let upload_delivery=delivery_gate.clone();
                let mut reaction_delivery=delivery_gate.clone();
                let mut write_delivery=delivery_gate;
                let mut writes=AbortTask(tokio::spawn(async move {
                    while let Some(command)=write_receive.recv().await {
                        if write_delivery.wait_for(|state| !state.blocked && !state.recovering).await.is_err(){break;}
                        let event=write_api.execute_write(command,|nonce|{let _=write_emit(Event::SendThrottled{nonce:nonce.to_owned()});write_wake.request_repaint();}).await;
                        let failure=session_ending_failure(&event);
                        let error=write_emit(event).err().or(failure);
                        if let Some(error)=error {write_api.stop();let _=write_finished.send(Some(error));write_wake.request_repaint();break;}
                    }
                }));
                // Dedicated reaction write lane so 429 message-send retries or MarkRead bursts never stall clicks.
                let (reaction_write_send,mut reaction_write_receive)=mpsc::channel(COMMAND_SLOTS);
                let reaction_api=api.clone();let reaction_emit=emit.clone();let reaction_finished=finished.clone();let reaction_wake=wake.clone();
                let mut reaction_writes=AbortTask(tokio::spawn(async move {
                    while let Some(command)=reaction_write_receive.recv().await {
                        if reaction_delivery.wait_for(|state| !state.blocked && !state.recovering).await.is_err(){break;}
                        let event=reaction_api.execute(command).await;
                        let failure=session_ending_failure(&event);
                        let error=reaction_emit(event).err().or(failure);
                        if let Some(error)=error {reaction_api.stop();let _=reaction_finished.send(Some(error));reaction_wake.request_repaint();break;}
                        reaction_wake.request_repaint();
                    }
                }));
                // Administrative writes may wait for owner verification without holding up
                // the ordinary message-send queue. One protected operation and one check.
                let mut administrative:Option<AbortTask>=None;
                let mut pending_preferences:Option<Box<client_core::preferences_sync::Request>>=None;
				let mut admin_reads = AdminReads::default();
                let mut mfa_job:Option<AbortTask>=None;
                let mut history:Option<AbortTask>=None;
                let mut reply_previews:Vec<AbortTask>=Vec::new();
                // Preloads never cancel the open conversation's reads or each other; each kind
                // keeps at most one in flight, so this list stays tiny.
                let mut prefetches:Vec<AbortTask>=Vec::new();
                let mut community_job:Option<AbortTask>=None;
                let mut community_call:Option<(model::Id,u64,model::Id,u64)>=None;
                let mut profile:Option<AbortTask>=None;
                let mut profile_note:Option<AbortTask>=None;
				let mut stream_preview:Option<AbortTask>=None;
                let mut invite:Option<AbortTask>=None;
                let mut search:Option<AbortTask>=None;
                let mut search_channel:Option<model::Id>=None;
                let mut inbox=InboxTasks::default();
                let mut gifs:Option<AbortTask>=None;
                let mut gif_favorites:Option<AbortTask>=None;
                let mut application_commands:Option<AbortTask>=None;
                let mut autocomplete:Option<AbortTask>=None;
                let mut sticker_packs:Option<AbortTask>=None;
                let mut sticker_detail:Option<AbortTask>=None;
                // Default, current and external catalogs, playback, and one preference transaction.
                let mut soundboard:[Option<AbortTask>;6]=[None,None,None,None,None,None];
                let mut poll_voters:Option<AbortTask>=None;
                let mut reaction_read:Option<AbortTask>=None;
                let mut reaction_users=ReactionUsersTasks::default();
                let mut typing_send:Option<AbortTask>=None;
                let mut ringing:Option<AbortTask>=None;
                let mut recipient_ringing:Option<(client_core::voice::Command,AbortTask)>=None;
                let mut upload:Option<AbortTask>=None;
                let mut upload_cancel:Option<watch::Sender<bool>>=None;
                let mut voice_request:Option<(model::Id,u64,bool)>=None;
				let (soundboard_owner,soundboard_owner_changed)=watch::channel(None);
                let mut current_lifecycle=VoiceLifecycle::default();
                // One release may wait for queue space; later joins cannot overtake it.
                let mut pending_release=None;
                let mut stream_stops=StreamStops::default();
                loop {
					let owner=voice_request.map(|(channel,request,_)|(channel,request));
					stream_stops.acknowledge(*stream_ended_receive.borrow_and_update());
					stream_stops.reconcile(owner,*voice_availability.borrow(),lifecycle_changed.borrow().interruption,*takeover_receive.borrow());
					soundboard_owner.send_if_modified(|current| {if *current==owner {false} else {*current=owner;true}});
                    if pending_preferences.is_some() && !admin_mutation_busy(&administrative,&community_job) {
                        let request=pending_preferences.take().expect("one queued preference write");
                        let request=match super::lanes::admit_preference(request,*preference_updates.borrow()){
                            Ok(request)=>request,Err(event)=>{emit(Event::ChannelPreferences(*event))?;continue;}
                        };
                        let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();let preference_scope=preference_updates.clone();
                        administrative=Some(AbortTask(tokio::spawn(async move {
                            // A spawned task can be scheduled after the next UI/Gateway update.
                            // Recheck the unsent request at the actual worker entry, before HTTP.
                            let scope=*preference_scope.borrow();
                            let request=match super::lanes::admit_preference(request,scope){
                                Ok(request)=>request,Err(event)=>{if let Err(error)=emit(Event::ChannelPreferences(*event)){api.stop();let _=finished.send(Some(error));}wake.request_repaint();return;}
                            };
                            let event=api.execute(Command::ChannelPreferences(request)).await;
                            let failure=session_ending_failure(&event);
                            if let Some(error)=emit(event).err().or(failure) {api.stop();let _=finished.send(Some(error));}
                            wake.request_repaint();
                        })));
                    }
                    tokio::select! {
                        changed=preference_updates.changed()=>{
                            if changed.is_err(){break;}
                            let scope=*preference_updates.borrow_and_update();
                            if pending_preferences.as_ref().is_some_and(|request|scope!=Some((request.generation,request.guild,request.request))){
                                let request=pending_preferences.take().expect("retired queued preference");
                                if let Err(event)=super::lanes::admit_preference(request,scope){emit(Event::ChannelPreferences(*event))?;}
                            }
                        }
                        _=super::lanes::admin_mutation_finished(&mut administrative,&mut community_job), if pending_preferences.is_some()=>{}
						changed=admin_scope.changed()=> {
							if changed.is_err() {break;}
							admin_reads.retire(*admin_scope.borrow_and_update());
						}
                        _=&mut gateway_task.0=>{break;}
                        _=&mut writes.0=>{break;}
                        _=&mut reaction_writes.0=>{break;}
                        changed=recipient_scope_changed.changed()=> {
                            if changed.is_err() {break;}
                            recipient_scope_changed.borrow_and_update();
                            let channels=dm_channels.lock().map_err(|_|Failure::Protocol)?;
                            let calls=recipient_call.lock().map_err(|_|Failure::Protocol)?;
                            if recipient_ringing.as_ref().is_some_and(|(control,_)| !recipient_write_allowed(*control,&calls,&channels)) {drop(recipient_ringing.take());}
                        }
                        permit=voice_send.reserve(), if release_ready(pending_release,*voice_availability.borrow())=> {
                            if let Ok(permit)=permit {
                                dispatch_release(permit,&mut pending_release,*voice_availability.borrow());
                            } else {
                                // The Gateway task owns connection termination when its queue closes.
                                pending_release=None;
                            }
                        }
                        changed=stream_ended_receive.changed()=> {
                            if changed.is_err() {break;}
                            stream_stops.acknowledge(*stream_ended_receive.borrow_and_update());
                        }
                        permit=voice_send.reserve(), if stream_stops.pending && pending_release.is_none() && *voice_availability.borrow()=> {
                            // Watch changes can become ready in the same select as capacity.
                            // Recheck them before sending a deletion for the retired call.
                            stream_stops.acknowledge(*stream_ended_receive.borrow_and_update());
                            let online=*voice_availability.borrow();
                            stream_stops.reconcile(voice_request.map(|(channel,request,_)|(channel,request)),online,lifecycle_changed.borrow().interruption,*takeover_receive.borrow());
                            if let Ok(permit)=permit {
                                if online && let Some(control)=stream_stops.take_pending() {permit.send(control);}
                            } else {
                                stream_stops=StreamStops::default();
                            }
                        }
                        changed=takeover_receive.changed()=> {
                            if changed.is_err() {break;}
                            if release_taken_over(&mut voice_request,*takeover_receive.borrow_and_update()) {drop(ringing.take());drop(recipient_ringing.take());recipient_call.lock().map_err(|_|Failure::Protocol)?.active=None;}
                        }
                        changed=voice_availability.changed()=> {
								if changed.is_err() {break;}
								if !*voice_availability.borrow_and_update() {drop(ringing.take());drop(recipient_ringing.take());drop(stream_preview.take());drop(typing_send.take());}
                        }
                        changed=lifecycle_changed.changed()=> {
                            if changed.is_err() {break;}
                            let latest=*lifecycle_changed.borrow_and_update();
                            let session_reset=current_lifecycle.session!=latest.session;
                            let channels=dm_channels.lock().map_err(|_|Failure::Protocol)?;
                            let calls=recipient_call.lock().map_err(|_|Failure::Protocol)?;
                            if apply_voice_lifecycle(&mut current_lifecycle,latest,&mut voice_request,&calls,&channels) {
                                drop(ringing.take());drop(recipient_ringing.take());drop(stream_preview.take());drop(typing_send.take());
                                if session_reset {
                                    drop(pending_preferences.take());drop(profile.take());drop(search.take());inbox.cancel_read();reaction_users.cancel_all();
                                    if let Some(cancel)=&upload_cancel {let _=cancel.send(true);}
                                }
                            }
                        }
                        request=upload_receive.recv()=>{
                            let Some(request)=request else {break;};
                            if upload_delivery.borrow().blocked || upload.as_ref().is_some_and(|job|!job.0.is_finished()) {
                                match request.command {
                                    Command::Interaction(request)=>emit(Event::Interaction(client_core::interactions::Event::Submitted{nonce:request.nonce,result:Err(Failure::ProtocolAt("Upload unavailable; reselect the file to retry"))}))?,
                                    Command::Send{nonce,..}=>emit(Event::SendResult{nonce,result:Err(Failure::ProtocolAt("Upload unavailable; reselect the file to retry"))})?,
                                    Command::CreatePost{parent,request,..}=>emit(Event::PostCreated{parent,request,result:Err(Failure::ProtocolAt("Upload unavailable; reselect the file to retry"))})?,
                                    _=>{}
                                }
                                request.progress.send_replace(discord_api::upload::Status::Failed("Upload unavailable; reselect the file to retry"));
                                continue;
                            }
                            upload_cancel=Some(request.cancel.clone());
                            let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                            upload=Some(AbortTask(tokio::spawn(async move {
                                let mut updates=request.progress.subscribe();
                                let operation=async {
                                    if let Some(voice)=request.voice_message {
                                        api.upload_voice_message(request.command,voice,request.progress,request.cancel.subscribe()).await
                                    } else {
                                        api.upload_messages(request.command,request.source,request.progress,request.cancel.subscribe()).await
                                    }
                                };
                                tokio::pin!(operation);
                                let mut observing=true;
                                let event=loop {
                                    tokio::select! {
                                        event=&mut operation=>break event,
                                        changed=updates.changed(), if observing=>{observing=changed.is_ok();wake.request_repaint();}
                                    }
                                };
                                let failure=session_ending_failure(&event);
                                let error=emit(event).err().or(failure);
                                if let Some(error)=error {api.stop();let _=finished.send(Some(error));}
                                wake.request_repaint();
                            })));
                        }
                        command=receive.recv()=>{
                            // Select can admit a queued command before the changed-watch branch.
                            if release_taken_over(&mut voice_request,*takeover_receive.borrow()) {drop(ringing.take());drop(recipient_ringing.take());recipient_call.lock().map_err(|_|Failure::Protocol)?.active=None;}
                            {
                                let latest=*lifecycle_changed.borrow_and_update();
                                let session_reset=current_lifecycle.session!=latest.session;
                                let channels=dm_channels.lock().map_err(|_|Failure::Protocol)?;
                                let calls=recipient_call.lock().map_err(|_|Failure::Protocol)?;
                                if apply_voice_lifecycle(&mut current_lifecycle,latest,&mut voice_request,&calls,&channels) {
                                    drop(ringing.take());drop(recipient_ringing.take());drop(stream_preview.take());
                                    if session_reset {
                                        drop(pending_preferences.take());drop(profile.take());drop(search.take());inbox.cancel_read();reaction_users.cancel_all();
                                        if let Some(cancel)=&upload_cancel {let _=cancel.send(true);}
                                    }
                                }
                            }
                            let Some(command)=command else {break;};
							if let Some(key)=ReadKey::of(&command,generation) {
								let scopes=*admin_scope.borrow_and_update();
								admin_reads.retire(scopes);
								// A queued read can be superseded before the transport sees it.
								if !scopes.contains(key) {continue;}
								if let Command::Community {fence,action,..}=&command {
									let call=match action.as_ref(){model::community::Action::GetStage {channel,call_request:Some(request)}=>Some((*channel,*request)),_=>None};
									if *community_scope.borrow()!=*fence || call.is_some_and(|call|voice_request.map(|(c,r,_)|(c,r))!=Some(call)) {
										emit(key.rejected(Failure::ProtocolAt("Community read expired; refresh to continue")))?;
										continue;
									}
								}
								if !admin_reads.replace(key) {
									emit(key.rejected(Failure::ProtocolAt("Administration reads are busy; refresh to retry")))?;
									continue;
								}
								let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();let scope=admin_scope.clone();
								admin_reads.track(key,tokio::spawn(async move {
									let Some(event)=scoped_admin_read(api.execute(command),scope,key).await else {return;};
									let failure=admin_read_failure(&event);
									if let Some(error)=emit(event).err().or(failure) {api.stop();let _=finished.send(Some(error));}
									wake.request_repaint();
								}));
								continue;
							}
                            if let Command::ChannelPreferences(request)=command {
                                if request.generation!=generation || pending_preferences.is_some() {
                                    emit(Event::ChannelPreferences(client_core::preferences_sync::Finished{generation:request.generation,guild:request.guild,request:request.request,result:Err(Failure::ProtocolAt("Preference save expired before admission; retry"))}))?;
                                } else { pending_preferences=Some(request); }
                                continue;
                            }
                            if let Command::Mfa(request)=command {
                                if !mfa_job_available(&mfa_job,&request,api.mfa_resume_ready(request.id)) {
                                    emit(Event::Mfa(client_core::mfa::Event::Updated{id:request.id,result:Err(Failure::ProtocolAt("A security check is already in progress"))}))?;
                                    continue;
                                }
                                drop(mfa_job.take());
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                                mfa_job=Some(AbortTask(tokio::spawn(async move {
                                    let event=api.execute(Command::Mfa(request)).await;
                                    let failure=session_ending_failure(&event);
                                    if let Some(error)=emit(event).err().or(failure) {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            // Community writes keep their existing call/fence cancellation path below.
                            if let Some(target)=client_core::mfa::Target::from_command(&command).filter(|_|!matches!(&command,Command::Community {..})) {
                                if admin_mutation_busy(&administrative,&community_job) {
                                    emit(target.rejected(Failure::ProtocolAt("Finish the current server action first")))?;
                                    continue;
                                }
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                                administrative=Some(AbortTask(tokio::spawn(async move {
                                    let event=api.execute(command).await;
                                    let failure=session_ending_failure(&event);
                                    if let Some(error)=emit(event).err().or(failure) {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }

                            if let Command::Community {guild,request,fence,action,..} = &command {
                                let (guild,request,fence)=(*guild,*request,*fence);
                                let call=match action.as_ref(){model::community::Action::StageVoice{channel,call_request,..}|model::community::Action::GetStage{channel,call_request:Some(call_request)}=>Some((*channel,*call_request)),_=>None};
                                if call.is_some_and(|call|voice_request.map(|(c,r,_)|(c,r))!=Some(call)) || *community_scope.borrow()!=fence || admin_mutation_busy(&administrative,&community_job) {
                                    emit(Event::Community(client_core::community::Event {guild,request,result:Err(Failure::ProtocolAt("Community action expired or is already pending; refresh to continue"))}))?;continue;
                                }
                                drop(community_job.take());
                                community_call=call.map(|(c,r)|(guild,request,c,r));
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();let mut scope=community_scope.clone();
                                community_job=Some(AbortTask(tokio::spawn(async move {
                                    let event=tokio::select! {
                                        biased;
                                        _=async {loop {
                                        if *scope.borrow_and_update()!=fence {break;}
                                        if scope.changed().await.is_err(){break;}
                                    }}=>return,
                                        event=api.execute(command)=>event,
                                    };
                                    let failure=session_ending_failure(&event);
                                    if let Some(error)=emit(event).err().or(failure) {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            if matches!(command,Command::CancelSearch) {drop(search.take());continue;}
                            if matches!(command,Command::CancelReplyPreviews) {reply_previews.clear();continue;}
                            if let Command::ReplyPreview { channel, message, request } = command {
                                reply_previews.retain(|task| !task.0.is_finished());
                                if reply_previews.len() >= 2 {
                                    emit(Event::ReplyPreview(client_core::reply_previews::ResultEvent {channel,message,request,result:Err(Failure::ProtocolAt("Preview queue is full; retry"))}))?;
                                    wake.request_repaint();
                                    continue;
                                }
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                                reply_previews.push(AbortTask(tokio::spawn(async move {
                                    let event=api.execute(Command::ReplyPreview { channel,message,request }).await;
                                    let failure=session_ending_failure(&event);
                                    if let Some(error)=emit(event).err().or(failure) {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            if matches!(command,Command::CancelMentions) {inbox.cancel_read();continue;}
                            if matches!(command,Command::Mentions{..}|Command::InboxAction{..}|Command::UnreadPreview{..}) {
                                let write=matches!(&command,Command::InboxAction{action,..} if action.write());
                                if !inbox.can_start(write) {
                                    match command {
                                        Command::InboxAction { request, .. } => {
                                            emit(Event::InboxAction{request,result:Err(Failure::ProtocolAt("An Inbox change is still pending; refresh after it finishes"))})?;
                                        }
                                        Command::Mentions { request, .. } => {
                                            emit(Event::Mentions { request, result: Err(Failure::Busy) })?;
                                        }
                                        Command::UnreadPreview { channel, request, .. } => {
                                            emit(Event::UnreadPreview { channel, request, result: Err(Failure::Busy) })?;
                                        }
                                        _ => {}
                                    }
                                    wake.request_repaint();
                                    continue;
                                }
                                if !write {inbox.cancel_read();}
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                                inbox.track(write,tokio::spawn(async move {
                                    let event=api.execute(command).await;
                                    let failure=session_ending_failure(&event);
                                    let error=emit(event).err().or(failure);
                                    if let Some(error)=error {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                }));
                                continue;
                            }
                            if matches!(command,Command::CancelGifs) {drop(gifs.take());continue;}
                            if matches!(command,Command::GifFavorites{..}) {
                                drop(gif_favorites.take());
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                                gif_favorites=Some(AbortTask(tokio::spawn(async move {
                                    let event=api.execute(command).await;
                                    let failure=session_ending_failure(&event);
                                    let error=emit(event).err().or(failure);
                                    if let Some(error)=error {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            if matches!(command,Command::CancelAutocomplete) {drop(autocomplete.take());continue;}
                            if matches!(command,Command::Autocomplete(_)) {
                                drop(autocomplete.take());
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                                autocomplete=Some(AbortTask(tokio::spawn(async move {
                                    let event=api.execute(command).await;
                                    let failure=session_ending_failure(&event);
                                    let error=emit(event).err().or(failure);
                                    if let Some(error)=error {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            if matches!(command,Command::ApplicationCommands{..}) {
                                drop(application_commands.take());
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                                application_commands=Some(AbortTask(tokio::spawn(async move {
                                    let event=api.execute(command).await;
                                    let failure=match &event {Event::ApplicationCommands{result:Err(f),..} if f.ends_session() && *f!=Failure::Capacity=>Some(*f),_=>None};
                                    let error=emit(event).err().or(failure);
                                    if let Some(error)=error {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            if matches!(command,Command::StickerPacks|Command::Sticker(_)) {
                                let task=if matches!(command,Command::StickerPacks) {&mut sticker_packs} else {&mut sticker_detail};
                                drop(task.take());
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                                *task=Some(AbortTask(tokio::spawn(async move {
                                    let event=api.execute(command).await;
                                    let failure=match &event {Event::StickerPacks(Err(f))|Event::Sticker{result:Err(f),..} if f.ends_session() && *f!=Failure::Capacity=>Some(*f),_=>None};
                                    let error=emit(event).err().or(failure);
                                    if let Some(error)=error {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            if let Command::Soundboard(request)=&command {
                                use client_core::soundboard::{Event as E,Request as R};
								let scope=match request {R::Send {request,call,channel,sound,..}|R::SendEntrance {request,call,channel,sound,..}=>Some((*request,*channel,*sound,*call)),_=>None};
								if let Some((request,channel,sound,call))=scope && *soundboard_owner.borrow()!=Some((channel,call)) {
									emit(Event::Soundboard(E::Sent {request,channel,sound,result:Err(Failure::ProtocolAt("Call changed; the sound was not sent"))}))?;
									continue;
								}
								let emoji_scope=match request {R::SendEmojiEffect {request,call,channel,..}=>Some((*request,*channel,*call)),_=>None};
								if let Some((request,channel,call))=emoji_scope && *soundboard_owner.borrow()!=Some((channel,call)) {
									emit(Event::Soundboard(E::EmojiSent {request,channel,result:Err(Failure::ProtocolAt("Call changed; the reaction was not sent"))}))?;
									continue;
								}
                                let settings=match request {R::Settings(work)=>Some(*work),_=>None};
                                if let Some(work)=settings && (work.generation!=generation || work.call_owner().is_some_and(|owner| *soundboard_owner.borrow()!=Some(owner))) {
                                    emit(Event::Soundboard(E::Settings {work,result:Err(Failure::ProtocolAt("voice-soundboard-settings-interrupted"))}))?;
                                    wake.request_repaint();
                                    continue;
                                }
                                let task=&mut soundboard[match request {R::Default{..}=>0,R::Guild{..}=>1,R::Send{..}|R::SendEntrance{..}=>2,R::ExternalGuild{..}=>3,R::Settings(..)=>4,R::SendEmojiEffect{..}=>5}];
                                drop(task.take());
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
								let owner=soundboard_owner_changed.clone();let lifecycle=lifecycle_changed.clone();let revision=current_lifecycle.interruption;
                                *task=Some(AbortTask(tokio::spawn(async move {
									let event=if let Some((request,channel,sound,call))=scope {
										scoped_soundboard_event(api.execute(command),owner,(channel,call),lifecycle,revision).await.unwrap_or(Event::Soundboard(E::Sent {request,channel,sound,result:Err(Failure::Ambiguous)}))
									} else if let Some((request,channel,call))=emoji_scope {
										scoped_soundboard_event(api.execute(command),owner,(channel,call),lifecycle,revision).await.unwrap_or(Event::Soundboard(E::EmojiSent {request,channel,result:Err(Failure::Ambiguous)}))
									} else if let Some(work)=settings {
                                            let result = if let Some(call_owner)=work.call_owner() {
                                                scoped_soundboard_event(api.execute(command),owner,call_owner,lifecycle,revision).await
                                            } else {
                                                tokio::select! {
                                                    biased;
                                                    _ = super::voice::wait_for_voice_interruption(lifecycle, revision) => None,
                                                    event = api.execute(command) => Some(event),
                                                }
                                            };
                                            result.unwrap_or(Event::Soundboard(E::Settings {work,result:Err(Failure::Ambiguous)}))
                                        } else {api.execute(command).await};
                                    let failure=match &event {Event::Soundboard(E::Default{result:Err(f),..}|E::Guild{result:Err(f),..}|E::Sent{result:Err(f),..}|E::EmojiSent{result:Err(f),..}|E::Settings{result:Err(f),..}) if f.ends_session() && *f!=Failure::Capacity=>Some(*f),_=>None};
                                    let error=emit(event).err().or(failure);
                                    if let Some(error)=error {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            if matches!(command,Command::Gifs{..}) {
                                drop(gifs.take());
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                                gifs=Some(AbortTask(tokio::spawn(async move {
                                    let event=api.execute(command).await;
                                    let failure=match &event {Event::Gifs{result:Err(f),..} if f.ends_session() && *f!=Failure::Capacity=>Some(*f),_=>None};
                                    let error=emit(event).err().or(failure);
                                    if let Some(error)=error {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            if let Command::Polls(request)=&command && matches!(request.action,client_core::polls::Action::Voters{..}) {
                                drop(poll_voters.take());
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                                poll_voters=Some(AbortTask(tokio::spawn(async move {
                                    let event=api.execute(command).await;
                                    let failure=match &event {
                                        Event::Polls(client_core::polls::Event::Voters{result:Err(f),..}) if f.ends_session() && *f!=Failure::Capacity=>Some(*f),
                                        _=>None,
                                    };
                                    let error=emit(event).err().or(failure);
                                    if let Some(error)=error {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            if matches!(command,Command::Search{..}|Command::Pins{..}|Command::Archives{..}) {
                                drop(search.take());
                                search_channel=match &command {Command::Search{channel,..}=>Some(*channel),_=>None};
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                                search=Some(AbortTask(tokio::spawn(async move {
                                    let event=api.execute(command).await;
                                    let failure=match &event {Event::Search{result:Err(f),..}|Event::Archives{result:Err(f),..} if f.ends_session() && *f!=Failure::Capacity=>Some(*f),_=>None};
                                    let error=emit(event).err().or(failure);
                                    if let Some(error)=error {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            if let Command::SendTyping(channel)=command {
                                drop(typing_send.take());
                                let api=api.clone();
                                typing_send=Some(AbortTask(tokio::spawn(async move {
                                    let _=api.send_typing(channel).await;
                                })));
                                continue;
                            }
                            if let Command::SetCallRegion { channel, region } = command {
                                let api = api.clone();
                                let emit = emit.clone();
                                let finished = finished.clone();
                                let wake = wake.clone();
                                tokio::spawn(async move {
                                    if let Err(failure) = api.set_call_region(channel, region.as_deref()).await {
                                        let terminal = failure.ends_session().then_some(failure);
                                        let error = emit(Event::Rejected(Box::new(Command::SetCallRegion { channel, region }))).err().or(terminal);
                                        if let Some(error) = error {
                                            api.stop();
                                            let _ = finished.send(Some(error));
                                        }
                                        wake.request_repaint();
                                    }
                                });
                                continue;
                            }
                            if matches!(command,Command::Reactions(client_core::reactions::Command::Read{..})) {
                                drop(reaction_read.take());
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                                reaction_read=Some(AbortTask(tokio::spawn(async move {
                                    let event=api.execute(command).await;
                                    let failure=session_ending_failure(&event);
                                    let error=emit(event).err().or(failure);
                                    if let Some(error)=error {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            if let Command::Reactions(client_core::reactions::Command::Users { channel, message, ref emoji, burst, .. }) = command {
                                let (channel, message, emoji, burst) = (channel, message, emoji.clone(), burst);
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                                reaction_users.replace(channel, message, emoji, burst, AbortTask(tokio::spawn(async move {
                                    let event=api.execute(command).await;
                                    let failure=session_ending_failure(&event);
                                    let error=emit(event).err().or(failure);
                                    if let Some(error)=error {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            if matches!(command,Command::Reactions(
                                client_core::reactions::Command::Set{..}
                                | client_core::reactions::Command::RemoveAll{..}
                                | client_core::reactions::Command::RemoveEmoji{..}
                                | client_core::reactions::Command::RemoveUser{..}
                            )) {
                                queue_write(&reaction_write_send,command,&*emit)?;
                                continue;
                            }
                            if let Command::Voice(control @ client_core::voice::Command::ChannelInfo { guild }) = &command {
                                if !*voice_availability.borrow() || voice_send.try_send(*control).is_err() {
                                    emit(Event::Voice(client_core::voice::Event::ChannelInfoUnavailable { guild: *guild }))?;
                                    wake.request_repaint();
                                }
                                continue;
                            }
							if let Command::Voice(control @ client_core::voice::Command::Sync { channel }) = &command {
								if !*voice_availability.borrow()
									|| !dm_channels.lock().map_err(|_|Failure::Protocol)?.contains_key(channel)
								{
									emit(Event::Rejected(Box::new(Command::Voice(*control))))?;
									wake.request_repaint();
								} else if let Err(mpsc::error::TrySendError::Full(control)) = voice_send.try_send(*control) {
									emit(Event::Rejected(Box::new(Command::Voice(control))))?;
									wake.request_repaint();
								}
								continue;
							}
							if let Command::Voice(control @ (client_core::voice::Command::StartStream{..}|client_core::voice::Command::StopStream{..}))=&command {
								use client_core::{screen,voice::Event as E};
								let control=*control;
								let (channel,request,stream_request)=match control {
									client_core::voice::Command::StartStream{channel,request,stream_request}
									|client_core::voice::Command::StopStream{channel,request,stream_request}=>(channel,request,stream_request),
									_=>unreachable!(),
								};
								let owner=voice_request.map(|(channel,request,_)|(channel,request));
								let online=*voice_availability.borrow();
								let interruption=lifecycle_changed.borrow().interruption;
								stream_stops.acknowledge(*stream_ended_receive.borrow_and_update());
								stream_stops.reconcile(owner,online,interruption,*takeover_receive.borrow());
								let message=if matches!(control,client_core::voice::Command::StopStream{..}) {
									match stream_stops.request(&voice_send,(channel,request,stream_request),online) {
										Ok(true)=>None,
										Ok(false)=>{
											// No Start for this identity entered the Gateway queue,
											// or its call was already replaced/released.
											emit(Event::Voice(E::Stream{channel,request,stream_request,event:screen::Event::Deleted{reason:None}}))?;
											continue;
										}
										Err(message)=>Some(message),
									}
								} else if !online {
									Some("Voice signaling is disconnected; screen-share action was not sent")
								} else if owner!=Some((channel,request)) {
									Some("The call changed; screen sharing was not started")
								} else if pending_release.is_some() || stream_stops.pending {
									Some("The previous screen share is stopping; retry after it finishes")
								} else {
									match voice_send.try_send(control) {
										Ok(())=>{stream_stops.started((channel,request,stream_request),interruption);None},
										Err(mpsc::error::TrySendError::Full(_))=>Some("Screen-share action was not sent; the voice queue is full"),
										Err(mpsc::error::TrySendError::Closed(_))=>Some("Voice signaling is disconnected; screen-share action was not sent"),
									}
								};
								if let Some(message)=message {
									emit(Event::Voice(E::Stream{channel,request,stream_request,event:screen::Event::Failed(message)}))?;
								}
								continue;
							}
							if let Command::Voice(control @ (client_core::voice::Command::WatchStream{..}|client_core::voice::Command::StopWatching{..}))=&command {
								use client_core::{screen,voice::{Command as V,Event as E}};
								let control=*control;
								let (channel,request,stream_request,streamer)=match control {
									V::WatchStream{channel,request,stream_request,streamer}=>(channel,request,stream_request,Some(streamer)),
									V::StopWatching{channel,request,stream_request,streamer: _}=>(channel,request,stream_request,None),
									_=>unreachable!(),
								};
								let message=if !*voice_availability.borrow() {
									Some("Voice signaling is disconnected; the stream request was not sent")
								} else if voice_send.try_send(control).is_err() {
									Some("Stream request was not sent; the voice queue is full")
								} else {None};
								if let (Some(message),Some(streamer))=(message,streamer) {
									emit(Event::Voice(E::Watch{channel,request,stream_request,streamer,event:screen::Event::Failed(message)}))?;
								}
								continue;
							}
                            if let Command::Voice(client_core::voice::Command::RingRecipient{channel,request,recipient,stop})=&command {
                                use client_core::voice::Event as E;
                                let (channel,request,recipient,stop)=(*channel,*request,*recipient,*stop);
                                // Consume prior invalidations before starting a write for the current revision.
                                recipient_scope_changed.borrow_and_update();
                                let eligible=recipient_action(channel,request,recipient,user.id,voice_request,dm_channels.lock().map_err(|_|Failure::Protocol)?.get(&channel).map(Vec::as_slice))
                                    && recipient_call.lock().map_err(|_|Failure::Protocol)?.as_ref().is_some_and(|call|call.allows(channel,request,recipient,stop));
                                let message=if !*voice_availability.borrow() {Some("Recipient ringing unavailable while disconnected")}
                                    else if !eligible {Some("Recipient ringing expired; no request was sent")}
                                    else if recipient_ringing.as_ref().is_some_and(|(_,job)|!job.0.is_finished()) {Some("Recipient ringing is already pending; wait for the result")}
                                    else {None};
                                if let Some(message)=message {emit(Event::Voice(E::RingFailed{channel,request,message}))?;continue;}
                                drop(recipient_ringing.take());
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let ring_wake=wake.clone();
                                let takeover=takeover_receive.clone();
                                let members=recipient_scope_changed.clone();
                                let available=voice_availability.clone();
                                let lifecycle=lifecycle_changed.clone();let revision=current_lifecycle.interruption;
                                let call_metadata=recipient_call.clone();let call_members=dm_channels.clone();
                                let control=client_core::voice::Command::RingRecipient{channel,request,recipient,stop};
                                recipient_ringing=Some((control,AbortTask(tokio::spawn(async move {
                                    let result=tokio::select! {
                                        biased;
                                        _=wait_for_takeover(takeover,(channel,request))=>return,
                                        _=wait_for_voice_interruption(lifecycle,revision)=>return,
                                        _=wait_for_recipient_invalidation(members,available,control,call_metadata,call_members)=>return,
                                        result=api.ring_call(channel,Some(recipient),stop)=>result,
                                    };
                                    if let Err(failure)=result {
                                        let _=emit(Event::Voice(E::RingFailed{channel,request,message:failure.label()}));
                                        if failure.ends_session(){api.stop();let _=finished.send(Some(failure));}
                                    }
                                    ring_wake.request_repaint();
                                }))));
                                continue;
                            }
							if let Command::Voice(control)=command {
                                use client_core::voice::{Command as V,Event as E};
                                if matches!(control,V::Join{..}|V::Leave{..}|V::AbandonSession{..}) && let Some((guild,request,_,_))=community_call.take() {
                                    drop(community_job.take());
                                    emit(Event::Community(client_core::community::Event{guild,request,result:Err(Failure::Ambiguous)}))?;
                                }
                                let (channel,request)=match control {V::AbandonSession{channel,request}|V::ConfirmSession{channel,request,..}|V::Join{channel,request,..}|V::Ring{channel,request}|V::Leave{channel,request}|V::SetMute{channel,request,..}|V::SetCamera{channel,request,..}=>(channel,request),V::Decline{channel}=>(channel,0),V::ChannelInfo{..}|V::RingRecipient{..}|V::Sync{..}|V::StartStream{..}|V::StopStream{..}|V::WatchStream{..}|V::StopWatching{..}=>unreachable!("sync and stream actions routed above")};
                                if let V::AbandonSession{channel,request}=control {
                                    let owner=voice_request.map(|(channel,request,_)|(channel,request));
                                    if voice_request.is_some_and(|(id,r,_)|id==channel && r==request) {
                                        let _=takeover_send.send_replace(Some((channel,request)));
                                        let _=release_taken_over(&mut voice_request,Some((channel,request)));
                                        drop(ringing.take());drop(recipient_ringing.take());
                                        recipient_call.lock().map_err(|_|Failure::Protocol)?.active=None;
                                    }
                                    queue_abandonment(&voice_send,&mut pending_release,control,owner);
                                    continue;
                                }
                                if matches!(control,V::ConfirmSession{..}) {
                                    if let Some(error)=queue_confirmation(&voice_send,control,voice_request,*voice_availability.borrow()) {report_confirmation_failure(&confirmation_report,generation,error,voice_request,&wake);}
                                    continue;
                                }
                                if let V::Leave{channel,request}=control {
                                    let online=*voice_availability.borrow();
                                    if voice_request.is_some_and(|(id,r,_)|id==channel && r==request) {
                                        drop(ringing.take());drop(recipient_ringing.take());
                                        recipient_call.lock().map_err(|_|Failure::Protocol)?.active=None;
                                    }
                                    let previous_owner=voice_request.map(|(channel,request,_)|(channel,request));
                                    let dm=dm_channels.lock().map_err(|_|Failure::Protocol)?.contains_key(&channel);
                                    let ring=ring_action(control,user.id,&mut voice_request,dm).expect("Leave never fails ring_action");
                                    queue_leave(&voice_send,&mut pending_release,control,previous_owner,online)?;
                                    if online && let Some((recipient,stop))=ring {
                                        drop(ringing.take());
                                        let api=api.clone();let emit=emit.clone();let finished=finished.clone();let ring_wake=wake.clone();
                                        let takeover=takeover_receive.clone();
                                        let lifecycle=lifecycle_changed.clone();let revision=current_lifecycle.interruption;
                                        ringing=Some(AbortTask(tokio::spawn(async move {
                                            let result=tokio::select! {
                                                biased;
                                                _=wait_for_takeover(takeover,(channel,request))=>return,
                                                _=wait_for_voice_interruption(lifecycle,revision)=>return,
                                                result=api.ring_call(channel,recipient,stop)=>result,
                                            };
                                            if let Err(failure)=result {
                                                let _=emit(Event::Voice(E::Failed{channel,request,message:failure.label()}));
                                                if failure.ends_session(){api.stop();let _=finished.send(Some(failure));ring_wake.request_repaint();}
                                            }
                                        })));
                                    }
                                    continue;
                                }
                                if abandonment_blocks_join(pending_release,control) {
                                    emit(Event::Voice(E::Failed{channel,request,message:"Previous call is releasing locally; retry joining after it finishes"}))?;continue;
                                }
                                if !*voice_availability.borrow() {
                                    emit(offline_voice_event(control))?;continue;
                                }
                                if join_taken_over(control,*takeover_receive.borrow()) {
                                    emit(Event::Voice(E::Failed{channel,request,message:"Call attempt ended; join again to start a new attempt"}))?;continue;
                                }
                                if matches!(control,V::Join{..}) {drop(ringing.take());drop(recipient_ringing.take());}
                                let ring=match ring_action(control,user.id,&mut voice_request,dm_channels.lock().map_err(|_|Failure::Protocol)?.contains_key(&channel)) {
                                    Ok(action)=>action,
                                    Err(())=>{emit(Event::Voice(E::Failed{channel,request,message:"Call action expired; no ringing request was sent"}))?;continue;}
                                };
                                if matches!(control,V::Join{..}) {
                                    if let Some(error)=queue_join(&voice_send,control,(channel,request),&mut voice_request) {
                                        recipient_call.lock().map_err(|_|Failure::Protocol)?.active=None;
                                        emit(Event::Voice(error))?;
                                        continue;
                                    }
                                    let private=dm_channels.lock().map_err(|_|Failure::Protocol)?.contains_key(&channel);
                                    recipient_call.lock().map_err(|_|Failure::Protocol)?.join(channel,request,private);
                                } else {
                                    match voice_send.try_send(control) {
                                        Ok(())=>{},
                                        Err(mpsc::error::TrySendError::Full(control))=>emit(Event::Rejected(Box::new(Command::Voice(control))))?,
                                        Err(mpsc::error::TrySendError::Closed(_))=>return Err(Failure::Network),
                                    }
                                }
                                if let Some((recipient,stop))=ring {
                                    drop(ringing.take());
                                    let api=api.clone();let emit=emit.clone();let voice_send=voice_send.clone();let finished=finished.clone();let ring_wake=wake.clone();
                                    let takeover=takeover_receive.clone();
                                    let lifecycle=lifecycle_changed.clone();let revision=current_lifecycle.interruption;
                                    ringing=Some(AbortTask(tokio::spawn(async move {
                                        let result=tokio::select! {
                                            biased;
                                            _=wait_for_takeover(takeover,(channel,request))=>return,
                                            _=wait_for_voice_interruption(lifecycle,revision)=>return,
                                            result=api.ring_call(channel,recipient,stop)=>result,
                                        };
                                        if let Err(failure)=result {
                                            if !stop {let _=voice_send.try_send(V::Leave{channel,request});}
                                            let _=emit(Event::Voice(E::Failed{channel,request,message:failure.label()}));
                                            if failure.ends_session(){api.stop();let _=finished.send(Some(failure));ring_wake.request_repaint();}
                                        }
                                    })));
                                }
                                continue;
                            }
                            if matches!(command, Command::Invite {..}) {
                                drop(invite.take());
                                let api=api.clone(); let emit=emit.clone(); let finished=finished.clone(); let wake=wake.clone();
                                invite=Some(AbortTask(tokio::spawn(async move {
                                    let event=api.execute(command).await;
                                    let failure=match &event {Event::Invite{result:Err(f),..} if f.ends_session()=>Some(*f),_=>None};
                                    if let Some(error)=emit(event).err().or(failure) {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            if matches!(command,Command::CancelProfile) {drop(profile.take());drop(profile_note.take());continue;}
							if matches!(command,Command::StreamPreview{..}) {
								drop(stream_preview.take());
								let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
								stream_preview=Some(AbortTask(tokio::spawn(async move {
									let event=api.execute(command).await;
									let failure=stream_preview_session_failure(&event);
									let error=emit(event).err().or(failure);
									if let Some(error)=error {api.stop();let _=finished.send(Some(error));}
									wake.request_repaint();
								})));
								continue;
							}

                            if matches!(&command, Command::UserAction { action: client_core::user_actions::Action::LoadNote(_), .. }) {
                                drop(profile_note.take());
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                                profile_note=Some(AbortTask(tokio::spawn(async move {
                                    let event=api.execute(command).await;
                                    let failure=session_ending_failure(&event);
                                    if let Some(error)=emit(event).err().or(failure) {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            if matches!(command,Command::Profile{..}) {
                                drop(profile.take());
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                                profile=Some(AbortTask(tokio::spawn(async move {
                                    let event=api.execute(command).await;
                                    let failure=session_ending_failure(&event);
                                    let error=emit(event).err().or(failure);
                                    if let Some(error)=error {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            if let Command::MemberSearch(request) = command {
                                if request.valid() {
                                    member_query_send.send_modify(|queries| { let slot=request.slot; queries[slot]=Some(request); });
                                }
                                continue;
                            }
                            if let Command::Members {guild,channel,request,list_id,thread,ranges} = command {
                                if let Some(channel)=channel {
                                    member_query_send.send_if_modified(|queries| {
                                        let mut changed=false;
                                        for query in queries { if query.as_ref().is_some_and(|r| r.channel!=channel || Some(r.guild)!=guild) { *query=None; changed=true; } }
                                        changed
                                    });
                                }

                                let subscription=match (guild,channel,list_id) {
                                    (Some(guild),Some(channel),list_id) if thread || list_id.is_some() => Some(discord_gateway::MemberSubscription {guild,channel,request,thread,list_id:list_id.unwrap_or_default(),ranges}),
                                    _=>None
                                };
                                member_send.send(subscription).map_err(|_|Failure::Network)?;
                                continue;
                            }
                            if let Command::Prefetch(preload) = command {
                                if let Some(event) = reject_prefetch_at_capacity(&mut prefetches, &preload) {
                                    emit(event)?;
                                    wake.request_repaint();
                                    continue;
                                }
                                let history = match &*preload { Command::History{channel,request,..} => Some((*channel,*request)), _ => None };
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let wake=wake.clone();
                                prefetches.push(AbortTask(tokio::spawn(async move {
                                    let event=api.execute(*preload).await;
                                    let event=match history {Some((channel,request))=>scope_history_failure(event,channel,request),None=>event};
                                    let failure=match &event {Event::Failure(f)|Event::Profile{result:Err(f),..} if f.ends_session() && !matches!(*f,Failure::Capacity|Failure::CapacityAt(_))=>Some(*f),_=>None};
                                    if let Some(error)=emit(event).err().or(failure) {api.stop();let _=finished.send(Some(error));}
                                    wake.request_repaint();
                                })));
                                continue;
                            }
                            if let Command::History { channel, request, .. } | Command::HistoryAround { channel, request, .. } = &command {
                                reply_previews.clear();
                                retain_search_for_history(&mut search,&mut search_channel,*channel);
                                drop(reaction_read.take());
                                reaction_users.cancel_for_channel_change(*channel);
                                let (channel, request) = (*channel, *request);
                                drop(history.take());
                                let api=api.clone();let emit=emit.clone();let finished=finished.clone();let history_wake=wake.clone();
                                history=Some(AbortTask(tokio::spawn(async move {
                                    let event=scope_history_failure(api.execute(command).await,channel,request);
                                    if let Event::Failure(f)=&event&& f.ends_session(){api.stop();let _=finished.send(Some(*f));}
                                    if let Err(f)=emit(event){api.stop();let _=finished.send(Some(f));}
                                    history_wake.request_repaint();
                                })));
                            } else {
                                queue_write(&write_send,command,&*emit)?;
                            }
                        }
                    }
                }
                Ok::<(),Failure>(())
            }.await;
            if let Err(f)=result {let _=finished.send(Some(f));wake.request_repaint();}
        });
		Self {
			sync_api,
			sync_roster,
			sync_failure,
			commands,
			admin_scopes,
			member_watches,
			member_watch_key: std::cell::Cell::new(None),
			preference_scope,
			uploads,
			events,
			typing,
			terminal,
			confirmation_failure,
			share_activity,
			own_presence,
			presence_edits,
			account_presence,
			presence_error,
			game_activity,
			registered_games,
			running_game,
			custom_rich_presence,
			spotify_activity,
			rpc_invite,
			activity_observation,
			activity_sharing,
			activity_sharing_request,
			typing_channel,
			reconnect,
			diagnostics,
			diagnostic_revision,
			diagnostic_copied: std::cell::Cell::new(0),
			gateway_report,
			foreground: std::cell::Cell::new(super::ForegroundRecovery::new(Instant::now())),
			send_recovery_pending: std::cell::Cell::new(false),
			generation,
			wake: wake_handle,
			task,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[tokio::test]
	async fn history_keeps_same_channel_search_running_but_retires_other_reads() {
		let (sender, mut receiver) = tokio::sync::oneshot::channel::<()>();
		let mut search = Some(AbortTask(tokio::spawn(async move {
			let _sender = sender;
			std::future::pending::<()>().await;
		})));
		tokio::task::yield_now().await;
		let mut channel = Some(model::Id(1));
		retain_search_for_history(&mut search, &mut channel, model::Id(1));
		assert!(search.is_some());
		assert!(matches!(
			receiver.try_recv(),
			Err(tokio::sync::oneshot::error::TryRecvError::Empty)
		));
		retain_search_for_history(&mut search, &mut channel, model::Id(2));
		assert!(search.is_none());
		assert_eq!(channel, None);
		assert!(receiver.await.is_err());
	}
	#[test]
	fn full_write_lane_rejects_the_unsent_message_and_keeps_the_account() {
		let (send, mut receive) = mpsc::channel(1);
		send.try_send(Command::CancelSearch)
			.unwrap_or_else(|_| panic!("empty fixture queue"));
		let mut state = test_support::demo_state();
		let command = state
			.prepare_text_send("Synthetic rejected message")
			.unwrap();
		let content = state.pending.last().unwrap().content.clone();
		let state = Mutex::new(state);
		queue_write(&send, command, &|event| {
			let mut state = state.lock().unwrap();
			let generation = state.generation;
			state.apply(Envelope { generation, event });
			Ok(())
		})
		.unwrap();
		let state = state.lock().unwrap();
		assert_eq!(state.auth, client_core::auth::AuthState::Authenticated);
		assert_eq!(state.pending.last().unwrap().content, content);
		assert_eq!(
			state.pending.last().unwrap().delivery,
			model::Delivery::Rejected
		);
		assert!(matches!(receive.try_recv(), Ok(Command::CancelSearch)));
		assert!(receive.try_recv().is_err());
	}
	use client_core::voice::Command as V;
	use model::Id;

	fn fill(sender: &mpsc::Sender<V>) {
		for _ in 0..8 {
			sender
				.try_send(V::SetMute {
					channel: Id(10),
					request: 2,
					mute: false,
					deaf: false,
				})
				.unwrap();
		}
	}

	#[tokio::test]
	async fn full_voice_queue_retains_one_stop_until_capacity_returns() {
		let (sender, mut receive) = mpsc::channel(8);
		fill(&sender);
		let scope = (Id(10), 2, 3);
		let mut stops = StreamStops::default();
		stops.started(scope, 7);
		assert!(stops.request(&sender, scope, true).unwrap());
		assert!(stops.pending);
		assert!(stops.request(&sender, scope, true).unwrap());
		assert_eq!(receive.len(), 8);

		let _ = receive.recv().await.unwrap();
		let permit = sender.reserve().await.unwrap();
		stops.reconcile(Some((Id(10), 2)), true, 7, None);
		permit.send(stops.take_pending().unwrap());
		assert!(!stops.pending);
		// A delayed server acknowledgement does not make another Stop necessary.
		assert!(stops.request(&sender, scope, true).unwrap());
		assert!(stops.take_pending().is_none());
		let mut deletions = 0;
		while let Ok(command) = receive.try_recv() {
			if let V::StopStream {
				channel,
				request,
				stream_request,
			} = command
			{
				assert_eq!((channel, request, stream_request), scope);
				deletions += 1;
			}
		}
		assert_eq!(deletions, 1);
	}

	#[tokio::test]
	async fn pending_stop_cannot_delete_a_rejoined_or_replacement_share() {
		let (sender, mut receive) = mpsc::channel(8);
		fill(&sender);
		let old = (Id(10), 2, 3);
		let replacement = (Id(10), 4, 5);
		let mut stops = StreamStops::default();
		stops.started(old, 7);
		assert!(stops.request(&sender, old, true).unwrap());

		// Match the production dispatch fence when capacity and a new owner
		// become observable in the same select turn.
		let _ = receive.recv().await.unwrap();
		let permit = sender.reserve().await.unwrap();
		stops.reconcile(Some((Id(10), 4)), true, 7, None);
		assert!(stops.take_pending().is_none());
		drop(permit);
		stops.started(replacement, 7);
		assert!(!stops.request(&sender, old, true).unwrap());
		assert!(stops.request(&sender, replacement, true).unwrap());
		assert!(receive.try_recv().is_ok());
		let controls: Vec<_> = std::iter::from_fn(|| receive.try_recv().ok()).collect();
		assert_eq!(controls.len(), 7);
		assert!(matches!(
			controls.last(),
			Some(V::StopStream {
				channel: Id(10),
				request: 4,
				stream_request: 5
			})
		));
		assert_eq!(
			controls
				.iter()
				.filter(|command| matches!(command, V::StopStream { .. }))
				.count(),
			1
		);
	}

	#[tokio::test]
	async fn pending_stop_expires_on_call_replacement_and_takeover() {
		for (owner, taken_over) in [
			(None, None),
			(Some((Id(10), 4)), None),
			(Some((Id(10), 2)), Some((Id(10), 2))),
		] {
			let (sender, _receive) = mpsc::channel(8);
			fill(&sender);
			let mut stops = StreamStops::default();
			stops.started((Id(10), 2, 3), 7);
			assert!(stops.request(&sender, (Id(10), 2, 3), true).unwrap());
			stops.reconcile(owner, true, 7, taken_over);
			assert!(stops.active.is_none());
			assert!(stops.take_pending().is_none());
		}
	}

	#[tokio::test]
	async fn requested_stop_survives_resume_once_and_matching_ack_finishes_it() {
		let (sender, mut receive) = mpsc::channel(8);
		let scope = (Id(10), 2, 3);
		let owner = Some((Id(10), 2));
		let mut stops = StreamStops::default();
		stops.started(scope, 7);
		assert!(stops.request(&sender, scope, true).unwrap());
		// The Gateway can consume a delete immediately before the socket dies.
		assert!(matches!(receive.recv().await, Some(V::StopStream { .. })));
		stops.reconcile(owner, false, 8, None);
		assert!(stops.pending);
		assert_eq!(stops.active, Some(scope));
		assert!(stops.request(&sender, scope, false).unwrap());
		assert!(receive.try_recv().is_err());
		stops.reconcile(owner, true, 8, None);
		sender
			.reserve()
			.await
			.unwrap()
			.send(stops.take_pending().unwrap());
		assert!(matches!(
			receive.recv().await,
			Some(V::StopStream {
				channel: Id(10),
				request: 2,
				stream_request: 3
			})
		));
		stops.reconcile(owner, true, 8, None);
		assert!(stops.take_pending().is_none());
		stops.acknowledge(Some((Id(10), 2, 1)));
		assert_eq!(stops.active, Some(scope));
		stops.acknowledge(Some(scope));
		assert!(stops.active.is_none());
		stops.reconcile(owner, false, 9, None);
		assert!(stops.take_pending().is_none());
	}

	#[tokio::test]
	async fn leave_under_queue_pressure_releases_stream_before_a_new_join() {
		let (sender, mut receive) = mpsc::channel(8);
		fill(&sender);
		let old = (Id(10), 2, 3);
		let mut stops = StreamStops::default();
		stops.started(old, 7);
		assert!(stops.request(&sender, old, true).unwrap());
		let leave = V::Leave {
			channel: Id(10),
			request: 2,
		};
		let mut pending = None;
		queue_leave(&sender, &mut pending, leave, Some((Id(10), 2)), true).unwrap();
		// Leave supersedes the still-unsent Stop and is kept in the ordered
		// release lane; its Gateway handler clears the old stream ownership.
		stops.reconcile(None, true, 7, None);
		assert!(stops.take_pending().is_none());
		let join = V::Join {
			channel: Id(10),
			request: 4,
			ring: false,
			mute: false,
			deaf: false,
		};
		assert!(abandonment_blocks_join(pending, join));
		let _ = receive.recv().await.unwrap();
		sender
			.reserve()
			.await
			.unwrap()
			.send(pending.take().unwrap());
		assert!(!abandonment_blocks_join(pending, join));
		let controls: Vec<_> = std::iter::from_fn(|| receive.try_recv().ok()).collect();
		assert!(matches!(
			controls.last(),
			Some(V::Leave {
				channel: Id(10),
				request: 2
			})
		));
		assert!(
			!controls
				.iter()
				.any(|command| matches!(command, V::StopStream { .. }))
		);
		queue_leave(&sender, &mut pending, leave, Some((Id(10), 4)), true).unwrap();
		assert!(receive.try_recv().is_err());
		assert!(pending.is_none());
	}

	#[tokio::test]
	async fn retained_leave_waits_for_resume_and_rechecks_a_reserved_slot() {
		let (sender, mut receive) = mpsc::channel(8);
		fill(&sender);
		let mut pending = None;
		queue_leave(
			&sender,
			&mut pending,
			V::Leave {
				channel: Id(10),
				request: 2,
			},
			Some((Id(10), 2)),
			true,
		)
		.unwrap();
		assert!(release_ready(pending, true));
		assert!(!release_ready(pending, false));
		// Model the Gateway draining controls during its reconnect setup.
		while receive.try_recv().is_ok() {}
		// Capacity was reserved while online, then the offline watch arrived.
		dispatch_release(sender.reserve().await.unwrap(), &mut pending, false);
		assert!(matches!(
			pending,
			Some(V::Leave {
				channel: Id(10),
				request: 2
			})
		));
		assert!(receive.try_recv().is_err());
		dispatch_release(sender.reserve().await.unwrap(), &mut pending, true);
		assert!(pending.is_none());
		assert!(matches!(
			receive.try_recv(),
			Ok(V::Leave {
				channel: Id(10),
				request: 2
			})
		));
		assert!(receive.try_recv().is_err());
		pending = Some(V::AbandonSession {
			channel: Id(10),
			request: 2,
		});
		assert!(release_ready(pending, false));
		dispatch_release(sender.reserve().await.unwrap(), &mut pending, false);
		assert!(matches!(
			receive.try_recv(),
			Ok(V::AbandonSession {
				channel: Id(10),
				request: 2
			})
		));
		assert!(pending.is_none());
	}

	#[tokio::test]
	async fn sent_stop_and_pending_leave_keep_fifo_order_and_closed_queue_is_explicit() {
		let (sender, mut receive) = mpsc::channel(8);
		fill(&sender);
		let scope = (Id(10), 2, 3);
		let mut stops = StreamStops::default();
		stops.started(scope, 7);
		assert!(stops.request(&sender, scope, true).unwrap());
		let _ = receive.recv().await.unwrap();
		sender
			.reserve()
			.await
			.unwrap()
			.send(stops.take_pending().unwrap());
		let mut pending = None;
		queue_leave(
			&sender,
			&mut pending,
			V::Leave {
				channel: Id(10),
				request: 2,
			},
			Some((Id(10), 2)),
			true,
		)
		.unwrap();
		let controls: Vec<_> = std::iter::from_fn(|| receive.try_recv().ok()).collect();
		assert!(matches!(
			controls.last(),
			Some(V::StopStream {
				channel: Id(10),
				request: 2,
				stream_request: 3
			})
		));
		sender
			.reserve()
			.await
			.unwrap()
			.send(pending.take().unwrap());
		assert!(matches!(
			receive.recv().await,
			Some(V::Leave {
				channel: Id(10),
				request: 2
			})
		));
		drop(receive);
		stops.started((Id(10), 2, 4), 7);
		assert!(
			stops
				.request(&sender, (Id(10), 2, 4), true)
				.unwrap_err()
				.contains("disconnected")
		);
	}

	#[tokio::test]
	async fn offline_leave_parks_for_resume_and_offline_controls_keep_call_alive() {
		let (sender, mut receive) = mpsc::channel(8);
		let leave = V::Leave {
			channel: Id(10),
			request: 2,
		};
		let mut pending = None;
		queue_leave(&sender, &mut pending, leave, Some((Id(10), 2)), false).unwrap();
		assert!(receive.try_recv().is_err());
		assert!(matches!(
			pending,
			Some(V::Leave {
				channel: Id(10),
				request: 2,
			})
		));
		assert!(!release_ready(pending, false));
		assert!(release_ready(pending, true));
		dispatch_release(sender.reserve().await.unwrap(), &mut pending, true);
		assert!(pending.is_none());
		assert!(matches!(
			receive.try_recv(),
			Ok(V::Leave {
				channel: Id(10),
				request: 2,
			})
		));

		let mut state = test_support::voice_demo_state();
		let active = state.voice.active.as_ref().unwrap();
		let (channel, request) = (active.channel, active.request);
		state.voice.active.as_mut().unwrap().camera = true;
		let generation = state.generation;
		for control in [
			V::SetMute {
				channel,
				request,
				mute: true,
				deaf: false,
			},
			V::SetCamera {
				channel,
				request,
				enabled: true,
			},
			V::Decline { channel },
		] {
			let event = offline_voice_event(control);
			assert!(matches!(event, Event::CommandRejected(_)));
			state.apply(Envelope { generation, event });
		}
		let active = state.voice.active.as_ref().unwrap();
		assert_ne!(active.phase, client_core::voice::Phase::Failed);
		assert!(!active.camera);

		for start in [
			V::Join {
				channel,
				request,
				ring: false,
				mute: false,
				deaf: false,
			},
			V::Ring { channel, request },
		] {
			assert!(matches!(
				offline_voice_event(start),
				Event::Voice(client_core::voice::Event::Failed { .. })
			));
		}
	}

	#[test]
	fn session_ending_failure_covers_write_and_upload_variants() {
		let fatal_events = [
			Event::PostCreated {
				parent: Id(1),
				request: 1,
				result: Err(Failure::Expired),
			},
			Event::Polls(client_core::polls::Event::Result {
				channel: Id(1),
				message: None,
				request: 1,
				result: Err(Failure::Challenged),
			}),
			Event::Report(client_core::reporting::Event {
				target: model::reporting::Target::message(Id(1), Id(2)),
				request: 1,
				result: Err(Failure::InvalidCredential),
			}),
			Event::Reactions(client_core::reactions::Event::Users {
				channel: Id(1),
				message: Id(2),
				emoji: model::ReactionEmoji {
					id: None,
					name: Some("👍".into()),
				},
				burst: false,
				request: 1,
				result: Err(Failure::Expired),
			}),
			Event::ReadState(client_core::read_state::Event::GuildAck {
				guild: Id(1),
				request: 1,
				result: Err(Failure::Expired),
			}),
			Event::ReadState(client_core::read_state::Event::AllAck {
				request: 1,
				acked: 0,
				result: Err(Failure::Expired),
			}),
			Event::ThreadStarter {
				thread: Id(1),
				request: 1,
				result: Err(Failure::Expired),
			},
			Event::FirstDirectMessage {
				channel: Id(1),
				request: 1,
				result: Err(Failure::Expired),
			},
			Event::ForumPosts {
				parent: Id(1),
				request: 1,
				result: Err(Failure::Expired),
			},
			Event::ForumSummaries {
				request: 1,
				results: vec![(Id(1), Err(Failure::Expired))],
			},
			Event::VoiceStatusSet {
				channel: Id(1),
				status: String::new(),
				request: 1,
				result: Err(Failure::Expired),
			},
			Event::BadgeSettings {
				request: 1,
				result: Err(Failure::Expired),
			},
			Event::ReactionPreferences {
				request: 1,
				result: Err(Failure::Expired),
			},
			Event::GroupAction(client_core::group_actions::Event::InviteCreated {
				channel: Id(1),
				request: 1,
				result: Err(Failure::Expired),
			}),
			Event::UnreadPreview {
				channel: Id(1),
				request: 1,
				result: Err(Failure::Expired),
			},
			Event::AuthorizedApps {
				user: Id(1),
				request: 1,
				result: Err(Failure::Expired),
			},
			Event::AuthSessions {
				user: Id(1),
				request: 1,
				result: Err(Failure::Expired),
			},
			Event::PrimaryGuildUpdated {
				user: Id(1),
				request: 1,
				guild: None,
				result: Err(Failure::Expired),
			},
		];
		for event in &fatal_events {
			assert!(session_ending_failure(event).is_some());
		}
		assert_eq!(
			session_ending_failure(&Event::PostCreated {
				parent: Id(1),
				request: 1,
				result: Err(Failure::Capacity),
			}),
			None
		);
		assert_eq!(
			session_ending_failure(&Event::PostCreated {
				parent: Id(1),
				request: 1,
				result: Err(Failure::Forbidden),
			}),
			None
		);
		assert_eq!(
			session_ending_failure(&Event::AuthorizedApps {
				user: Id(1),
				request: 1,
				result: Err(Failure::Capacity),
			}),
			None
		);
		assert_eq!(session_ending_failure(&Event::AuthSessionHash(None)), None);
		assert_eq!(
			session_ending_failure(&Event::VoiceStatusSet {
				channel: Id(1),
				status: String::new(),
				request: 1,
				result: Err(Failure::Capacity),
			}),
			None
		);
	}

	#[test]
	fn speculative_attempt_zero_retry_before_owner_slot_does_not_kill_session() {
		assert!(pre_bootstrap_gateway_event_ignored(
			&Event::Disconnected,
			false
		));
		assert!(pre_bootstrap_gateway_event_ignored(&Event::Resync, false));
		assert!(!pre_bootstrap_gateway_event_ignored(
			&Event::Disconnected,
			true
		));
		assert!(!pre_bootstrap_gateway_event_ignored(&Event::Resumed, false));
	}

	#[test]
	fn rest_capacity_error_does_not_abort_live_gateway() {
		let non_fatal_capacity = [
			Event::VoiceStatusSet {
				channel: Id(1),
				status: String::new(),
				request: 1,
				result: Err(Failure::Capacity),
			},
			Event::SendResult {
				nonce: "n1".into(),
				result: Err(Failure::Capacity),
			},
			Event::Reactions(client_core::reactions::Event::Written {
				channel: Id(1),
				message: Id(2),
				request: 1,
				result: Err(Failure::Capacity),
			}),
			Event::Reactions(client_core::reactions::Event::Users {
				channel: Id(1),
				message: Id(2),
				emoji: model::ReactionEmoji {
					id: None,
					name: Some("👍".into()),
				},
				burst: false,
				request: 1,
				result: Err(Failure::CapacityAt("Synthetic oversized list")),
			}),
			Event::ChannelAction(client_core::channel_actions::Event::Finished {
				guild: Id(1),
				channel: Id(1),
				request: 1,
				result: Err(Failure::Capacity),
			}),
			Event::ReplyPreview(client_core::reply_previews::ResultEvent {
				channel: Id(1),
				message: Id(2),
				request: 1,
				result: Err(Failure::Capacity),
			}),
		];
		for event in &non_fatal_capacity {
			assert_eq!(session_ending_failure(event), None);
		}
		// Real auth/credential failures still end the session immediately.
		assert_eq!(
			session_ending_failure(&Event::SendResult {
				nonce: "n2".into(),
				result: Err(Failure::Expired),
			}),
			Some(Failure::Expired)
		);
	}

	#[test]
	fn full_write_queue_rejects_sends_with_sending_too_fast_and_others_with_rejected() {
		let (send, _recv) = mpsc::channel(1);
		send.try_send(Command::CancelSearch).unwrap();
		let emitted = std::cell::RefCell::new(Vec::new());
		let emit = |event| {
			emitted.borrow_mut().push(event);
			Ok(())
		};
		queue_write(
			&send,
			Command::Send {
				sticker: None,
				channel: model::Id(1),
				content: "hi".into(),
				nonce: "n-full".into(),
				reply: None,
				tts: false,
			},
			&emit,
		)
		.unwrap();
		assert!(matches!(
			emitted.borrow_mut().pop(),
			Some(Event::SendResult {
				nonce,
				result: Err(error),
			}) if nonce == "n-full" && error == client_core::SENDING_TOO_FAST
		));
		queue_write(
			&send,
			Command::Delete {
				channel: model::Id(1),
				message: model::Id(9),
			},
			&emit,
		)
		.unwrap();
		assert!(matches!(
			emitted.borrow_mut().pop(),
			Some(Event::Rejected(cmd)) if matches!(*cmd, Command::Delete { .. })
		));
	}

	#[test]
	fn ephemeral_drop_under_pressure_latches_and_clears_stale_flags() {
		let wake = super::super::UiWake::default();
		let (reliable, mut events) = super::super::reliable_events(wake.clone());
		let (typing_send, _typing_recv) = mpsc::channel(8);
		let mut held = Vec::new();
		for _ in 0..=(super::super::RELIABLE_ITEMS / 2) {
			let permit = reliable.bytes.clone().try_acquire_owned().unwrap();
			let (tx, _rx) = (reliable.send.clone(), ());
			tx.try_send((
				Envelope {
					generation: 1,
					event: Event::Disconnected,
				},
				permit,
				0,
			))
			.unwrap();
			held.push(());
		}
		super::super::emit_event_at(
			&reliable,
			&typing_send,
			Envelope {
				generation: 1,
				event: Event::Voice(client_core::voice::Event::ChannelStatus {
					guild: model::Id(1),
					channel: model::Id(7),
					status: Some("busy".into()),
				}),
			},
			&wake,
			Some(0),
		)
		.unwrap();
		assert_eq!(events.take_dropped_ephemeral(), (false, false));
		while events.receive.try_recv().is_ok() {}
		assert_eq!(events.take_dropped_ephemeral(), (false, true));
		assert_eq!(events.take_dropped_ephemeral(), (false, false));
	}
}
