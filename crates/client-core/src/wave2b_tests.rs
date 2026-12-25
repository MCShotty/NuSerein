use crate::{
	Command, Envelope, Event, State,
	auth::{AuthState, Failure},
	inbox, presence, reactions, read_state, user_actions, voice,
};
use model::{
	Channel, CustomEmoji, Delivery, Freshness, Guild, Id, Member, Message, Patch, ReactionEmoji,
	User, permissions as p,
};

fn user(id: u64, name: &str) -> User {
	User {
		id: Id(id),
		name: name.into(),
		username: Some(name.to_ascii_lowercase().into()),
		avatar: None,
		member_avatar: None,
		webhook: false,
		kind: Default::default(),
		discriminator: 0,
		primary_guild: None,
		cosmetics: None,
	}
}

fn guild(id: u64, name: &str) -> Guild {
	Guild {
		id: Id(id),
		name: name.into(),
		icon: None,
		default_message_notifications: None,
		emojis: None,
		stickers: None,
	}
}

fn channel(id: u64, guild: Option<u64>, parent_id: Option<u64>, kind: u8) -> Channel {
	Channel {
		id: Id(id),
		guild: guild.map(Id),
		parent_id: parent_id.map(Id),
		kind,
		name: format!("ch-{id}"),
		topic: None,
		rate_limit_per_user: 0,
		user_limit: 0,
		nsfw: false,
		last_pin_timestamp: None,
		position: 0,
		recipients: vec![],
		last_message: None,
		icon: None,
		member_list_id: None,
		tags: None,
		message_count: None,
	}
}

fn msg(channel: u64, id: u64, author_id: u64) -> Message {
	let mut m = crate::tests::message(id);
	m.channel = Id(channel);
	m.author = user(author_id, "Author");
	m
}

fn apply(state: &mut State, event: Event) {
	state.apply(Envelope {
		generation: state.generation,
		event,
	});
}

fn base_guild_state(
	guild_id: u64,
	channel_id: u64,
	bits: u128,
	overwrites: Vec<p::Overwrite>,
) -> State {
	let mut state = State {
		auth: AuthState::Authenticated,
		gateway_connected: true,
		freshness: Freshness::Fresh,
		user: Some(user(99, "Owner")),
		guilds: vec![guild(guild_id, "Server")],
		channels: vec![channel(channel_id, Some(guild_id), None, 0)],
		selected: Some(Id(channel_id)),
		..State::default()
	};
	state
		.permissions
		.replace(p::Snapshot {
			guilds: vec![p::Guild {
				id: Id(guild_id),
				owner: Some(Id(500)),
				roles: Some(vec![p::Role {
					id: Id(guild_id),
					name: "@everyone".into(),
					bits,
					color: 0,
					secondary_color: None,
					tertiary_color: None,
					position: 0,
					hoist: false,
					icon: None,
					unicode_emoji: None,
				}]),
				member: Some(p::Member {
					roles: vec![],
					timeout_until: None,
				}),
			}],
			channels: vec![p::Channel {
				id: Id(channel_id),
				guild: Id(guild_id),
				overwrites: Some(overwrites),
			}],
		})
		.unwrap();
	state
}

#[test]
fn guild_permission_does_not_collide_with_channel_sharing_guild_id() {
	// Legacy Discord guilds have #general with channel.id == guild.id.
	let mut state = base_guild_state(
		10,
		10,
		p::VIEW_CHANNEL | p::MANAGE_ROLES,
		vec![p::Overwrite {
			id: Id(10),
			kind: 0,
			allow: p::MANAGE_GUILD,
			deny: p::MANAGE_ROLES,
		}],
	);
	// Populate channel cache first (at=0, until=MAX): channel overwrites deny MANAGE_ROLES and allow MANAGE_GUILD.
	assert_eq!(state.permission(Id(10), p::MANAGE_ROLES), Some(false));
	assert_eq!(state.permission(Id(10), p::MANAGE_GUILD), Some(true));
	// Guild-level permission must NOT reuse the channel cache entry!
	assert!(state.guild_permission(Id(10), p::MANAGE_ROLES));
	assert!(!state.guild_permission(Id(10), p::MANAGE_GUILD));

	// Reverse order with an active timeout timestamp and VIEW_CHANNEL deny on channel:
	// guild_permission must not poison channel permission cache and bypass VIEW_CHANNEL deny.
	state
		.permissions
		.channels
		.get_mut(&Id(10))
		.unwrap()
		.overwrites = Some(vec![p::Overwrite {
		id: Id(10),
		kind: 0,
		allow: 0,
		deny: p::VIEW_CHANNEL,
	}]);
	state.permissions.clear_cache();
	let future = State::permission_time() + 600;
	state
		.permissions
		.guilds
		.get_mut(&Id(10))
		.unwrap()
		.member
		.as_mut()
		.unwrap()
		.timeout_until = Some(future);
	assert!(state.guild_permission(Id(10), p::VIEW_CHANNEL));
	assert_eq!(state.permission(Id(10), p::VIEW_CHANNEL), Some(false));
}

#[test]
fn own_send_result_before_gateway_echo_acknowledges_channel() {
	let mut state = base_guild_state(
		10,
		20,
		p::VIEW_CHANNEL | p::READ_MESSAGE_HISTORY | p::SEND_MESSAGES,
		vec![],
	);
	state.channels[0].last_message = Some(Id(100));
	apply(
		&mut state,
		Event::ReadState(read_state::Event::Snapshot {
			entries: Some(vec![(Id(20), Some(Id(50)), 2)]),
			version: None,
			partial: false,
		}),
	);
	assert_eq!(state.unread(Id(20)), Some(true));
	assert_eq!(state.mention_count(Id(20)), 2);

	state.drafts.insert(Id(20), "hello".into());
	let Command::Send { nonce, .. } = state.prepare_send().unwrap() else {
		panic!("expected send");
	};
	let mut sent = msg(20, 105, 99);
	sent.nonce = Some(nonce.clone());
	// REST SendResult beats Gateway MESSAGE_CREATE.
	apply(
		&mut state,
		Event::SendResult {
			nonce,
			result: Ok(sent),
		},
	);
	assert_eq!(state.read_marker(Id(20)), Some(Some(Id(105))));
	assert_eq!(state.unread(Id(20)), Some(false));
	assert_eq!(state.mention_count(Id(20)), 0);

	// Also verify Gateway own message after high_water already matches still ACKs when read_marker lags.
	apply(
		&mut state,
		Event::ReadState(read_state::Event::Ack {
			channel: Id(20),
			message: Some(Id(105)),
			manual: true,
			mention_count: Some(1),
			version: None,
		}),
	);
	state.channels[0].last_message = Some(Id(110));
	state.read_state.activity.observe_latest(Id(20), Id(110));
	let own_gw = msg(20, 110, 99);
	apply(&mut state, Event::Message(own_gw));
	assert_eq!(state.read_marker(Id(20)), Some(Some(Id(110))));
	assert_eq!(state.mention_count(Id(20)), 0);
}

#[test]
fn ephemeral_message_does_not_corrupt_last_message_count_or_unread() {
	let mut state = base_guild_state(10, 20, p::VIEW_CHANNEL | p::READ_MESSAGE_HISTORY, vec![]);
	let mut post = channel(30, Some(10), Some(20), 11);
	post.last_message = Some(Id(100));
	post.message_count = Some(5);
	state.channels.push(post);
	apply(
		&mut state,
		Event::ReadState(read_state::Event::Snapshot {
			entries: Some(vec![(Id(30), Some(Id(100)), 0)]),
			version: None,
			partial: false,
		}),
	);
	assert_eq!(state.unread(Id(30)), Some(false));

	let mut eph = msg(30, 200, 42);
	eph.ephemeral = true;
	eph.flags = 64;
	eph.mentions = vec![user(99, "Owner")];
	apply(&mut state, Event::Message(eph));

	assert_eq!(state.channel(Id(30)).unwrap().last_message, Some(Id(100)));
	assert_eq!(state.channel(Id(30)).unwrap().message_count, Some(5));
	assert_eq!(state.unread(Id(30)), Some(false));
	assert_eq!(state.mention_count(Id(30)), 0);
}

#[test]
fn forum_loading_and_posting_reset_on_disconnect_resync_ready_fail_and_server_removal() {
	let make = || {
		let mut state = base_guild_state(
			10,
			20,
			p::VIEW_CHANNEL | p::READ_MESSAGE_HISTORY | p::SEND_MESSAGES,
			vec![],
		);
		state.channels[0].kind = 15;
		state
	};
	for kind in 0..5_u8 {
		let mut state = make();
		assert!(state.request_forum_posts(Id(20), false).is_some());
		assert!(state.create_post(Id(20), "Title", "Body").is_some());
		assert!(state.posts.loading && state.posting.pending.is_some());
		match kind {
			0 => apply(&mut state, Event::Disconnected),
			1 => apply(&mut state, Event::Resync),
			2 => {
				let channels = state.channels.clone();
				apply(
					&mut state,
					Event::Ready {
						user: user(99, "Owner"),
						guilds: vec![guild(10, "Server")],
						channels,
						permissions: Default::default(),
					},
				);
			}
			3 => apply(&mut state, Event::Failure(Failure::Expired)),
			_ => apply(&mut state, Event::GuildRemoved(Id(10))),
		}
		assert!(!state.posts.loading, "kind={kind}");
		assert!(state.posting.pending.is_none(), "kind={kind}");
	}
}

#[test]
fn voice_incoming_calls_and_dm_regions_clear_on_disconnect_and_ready() {
	let mut dm1 = channel(1, None, None, 1);
	dm1.recipients = vec![user(2, "Peer1")];
	let mut dm2 = channel(2, None, None, 1);
	dm2.recipients = vec![user(3, "Peer2")];
	let mut state = State {
		auth: AuthState::Authenticated,
		gateway_connected: true,
		user: Some(user(99, "Owner")),
		channels: vec![dm1.clone(), dm2.clone()],
		..State::default()
	};
	state.apply_voice(voice::Event::Call {
		channel: Id(1),
		ringing: Some(vec![Id(99)]),
		participants: Some(vec![]),
		region: Some("us-east".into()),
		unavailable: false,
	});
	assert_eq!(state.voice.incoming, Some(Id(1)));
	assert_eq!(state.voice.incoming_calls, vec![Id(1)]);

	// Disconnect clears incoming_calls too so a later Call event cannot resurrect Id(1).
	apply(&mut state, Event::Disconnected);
	assert!(state.voice.incoming.is_none());
	assert!(state.voice.incoming_calls.is_empty());
	state.gateway_connected = true;
	state.apply_voice(voice::Event::Call {
		channel: Id(2),
		ringing: Some(vec![Id(99)]),
		participants: Some(vec![]),
		region: Some("eu-west".into()),
		unavailable: false,
	});
	assert_eq!(state.voice.incoming, Some(Id(2)));
	assert_eq!(state.voice.incoming_calls, vec![Id(2)]);

	// Fresh READY clears incoming_calls, dm_call_regions, and outgoing.
	apply(
		&mut state,
		Event::Ready {
			user: user(99, "Owner"),
			guilds: vec![],
			channels: vec![dm1, dm2],
			permissions: Default::default(),
		},
	);
	assert!(state.voice.incoming.is_none());
	assert!(state.voice.incoming_calls.is_empty());
	assert!(state.voice.dm_call_region(Id(2)).is_none());
}

#[test]
fn view_revisions_advance_on_guild_read_to_unread_and_selected_read_state() {
	let mut state = base_guild_state(10, 20, p::VIEW_CHANNEL | p::READ_MESSAGE_HISTORY, vec![]);
	let mut other = channel(21, Some(10), None, 0);
	other.last_message = Some(Id(50));
	state.channels.push(other);
	state.permissions.channels.insert(
		Id(21),
		p::Channel {
			id: Id(21),
			guild: Id(10),
			overwrites: Some(vec![]),
		},
	);
	apply(
		&mut state,
		Event::ReadState(read_state::Event::Snapshot {
			entries: Some(vec![(Id(20), Some(Id(50)), 0), (Id(21), Some(Id(50)), 0)]),
			version: None,
			partial: false,
		}),
	);
	assert_eq!(state.unread(Id(21)), Some(false));

	// Transitioning guild channel Id(21) from read -> unread MUST advance channel_list_revision.
	let list_before = state.channel_list_revision();
	apply(&mut state, Event::Message(msg(21, 51, 42)));
	assert_eq!(state.unread(Id(21)), Some(true));
	assert_eq!(state.channel_list_revision(), list_before + 1);

	// Subsequent ordinary message in already-unread Id(21) still skips sidebar rebuild.
	let list_after = state.channel_list_revision();
	apply(&mut state, Event::Message(msg(21, 52, 42)));
	assert_eq!(state.channel_list_revision(), list_after);

	// ReadState Ack on selected channel MUST advance timeline_revision, while off-channel skips it.
	let tl_before = state.timeline_revision();
	apply(
		&mut state,
		Event::ReadState(read_state::Event::Ack {
			channel: Id(21),
			message: Some(Id(52)),
			manual: false,
			mention_count: Some(0),
			version: None,
		}),
	);
	assert_eq!(state.timeline_revision(), tl_before);
	apply(
		&mut state,
		Event::ReadState(read_state::Event::Ack {
			channel: Id(20),
			message: Some(Id(40)),
			manual: true,
			mention_count: None,
			version: None,
		}),
	);
	assert_eq!(state.timeline_revision(), tl_before + 1);
}

#[test]
fn unrelated_guild_voice_roster_overflow_does_not_disconnect_active_call() {
	let mut state = State {
		auth: AuthState::Authenticated,
		gateway_connected: true,
		user: Some(user(99, "Owner")),
		guilds: vec![guild(10, "ActiveGuild"), guild(20, "NoisyGuild")],
		channels: vec![
			channel(100, Some(10), None, 2),
			channel(200, Some(20), None, 2),
		],
		..State::default()
	};
	crate::tests::grant_permissions(&mut state);
	let cmd = state.start_call(Id(100), false);
	assert!(cmd.is_some());
	let request = state.voice.active.as_ref().unwrap().request;
	state.apply_voice(voice::Event::Progress {
		channel: Id(100),
		request,
		phase: voice::Phase::Connected,
	});
	assert_eq!(
		state.voice.active.as_ref().unwrap().phase,
		voice::Phase::Connected
	);

	// Unrelated guild sends a giant member payload exceeding MAX_ROSTER_BYTES.
	let mut big_member = Member {
		user: user(77, "Giant"),
		roles: vec![],
		nick: None,
		status: None,
		custom_status: None,
		custom_status_emoji: None,
		activities: vec![],
		clients: Default::default(),
	};
	big_member.user.name = "x".repeat(voice::MAX_ROSTER_BYTES);
	state.apply_voice(voice::Event::State {
		guild: Some(Id(20)),
		channel: Some(Id(200)),
		user: Id(77),
		request: None,
		session: None,
		negotiation_revision: None,
		member: Some(Box::new(big_member)),
		muted: false,
		deafened: false,
		server_muted: false,
		server_deafened: false,
		stage: Default::default(),
		video: false,
		streaming: false,
	});
	// Active call stays Connected!
	assert_eq!(
		state.voice.active.as_ref().unwrap().phase,
		voice::Phase::Connected
	);
}

#[test]
fn ready_clears_message_actions_and_remove_server_cleans_guild_scoped_caches() {
	let mut state = base_guild_state(
		10,
		20,
		p::VIEW_CHANNEL
			| p::READ_MESSAGE_HISTORY
			| p::SEND_MESSAGES
			| p::PIN_MESSAGES
			| p::USE_APPLICATION_COMMANDS,
		vec![],
	);
	state
		.timeline
		.insert(msg(20, 100, 99), false, false)
		.unwrap();
	assert!(
		state
			.prepare_edit(Id(20), Id(100), "Pending".into())
			.is_some()
	);
	assert!(state.optimistic_pin(Id(20), Id(100), true).is_some());
	assert!(state.message_actions.edit_pending(Id(20), Id(100)));
	assert!(state.is_pinned(Id(20), Id(100)));

	let channels = state.channels.clone();
	apply(
		&mut state,
		Event::Ready {
			user: user(99, "Owner"),
			guilds: vec![guild(10, "Server")],
			channels,
			permissions: Default::default(),
		},
	);
	assert!(!state.message_actions.edit_pending(Id(20), Id(100)));
	assert!(!state.is_pinned(Id(20), Id(100)));

	// remove_server clears guild-scoped application_commands, force_sync_banners, and guild_clans.
	state.application_commands.scope = Some(Id(10));
	state.observe_force_sync_banner(
		Id(10),
		Patch::Value("0123456789abcdef0123456789abcdef".into()),
	);
	assert!(state.force_sync_banner_bytes() > 0);
	state.guild_clans.insert(
		Id(10),
		model::ClanTag {
			guild: Id(10),
			tag: "TAG".into(),
			badge: None,
		},
	);
	state.remove_server(Id(10));
	assert!(state.application_commands.scope.is_none());
	assert_eq!(state.force_sync_banner_bytes(), 0);
	assert!(!state.guild_clans.contains_key(&Id(10)));
}

#[test]
fn rapid_double_toggle_reaction_failure_does_not_resurrect_phantom_reaction() {
	let mut state = base_guild_state(
		10,
		20,
		p::VIEW_CHANNEL | p::READ_MESSAGE_HISTORY | p::ADD_REACTIONS,
		vec![],
	);
	let mut m = msg(20, 100, 42);
	m.reactions = Some(vec![]);
	state.timeline.insert(m, false, false).unwrap();
	let emoji = ReactionEmoji {
		id: None,
		name: Some("👍".into()),
	};
	let Some(Command::Reactions(reactions::Command::Set { request: r1, .. })) =
		state.prepare_reaction(Id(100), emoji.clone())
	else {
		panic!("first toggle");
	};
	let Some(Command::Reactions(reactions::Command::Set { request: r2, .. })) =
		state.prepare_reaction(Id(100), emoji)
	else {
		panic!("second toggle");
	};
	// Both HTTP writes fail (Op1 Forbidden, Op2 Protocol).
	state
		.apply_reactions(reactions::Event::Written {
			channel: Id(20),
			message: Id(100),
			request: r1,
			result: Err(Failure::Forbidden),
		})
		.unwrap();
	state
		.apply_reactions(reactions::Event::Written {
			channel: Id(20),
			message: Id(100),
			request: r2,
			result: Err(Failure::Protocol),
		})
		.unwrap();
	// Must NOT have resurrected a phantom me=true reaction; should request authoritative refresh.
	let reactions = state.timeline.get(Id(100)).unwrap().reactions.as_ref();
	assert!(
		reactions.is_none_or(|items| items.iter().all(|r| !r.me)),
		"double-toggle failure must never resurrect a phantom me=true reaction"
	);
}

#[test]
fn forum_post_reaction_permissions_and_live_card_deltas() {
	let mut state = base_guild_state(10, 20, p::VIEW_CHANNEL | p::READ_MESSAGE_HISTORY, vec![]);
	state.channels[0].kind = 15;
	let post = channel(30, Some(10), Some(20), 11);
	state.channels.push(post);
	let emoji = ReactionEmoji {
		id: None,
		name: Some("🔥".into()),
	};
	// Without ADD_REACTIONS, reacting to a new emoji is blocked, but reacting to an existing one is allowed.
	assert!(
		state
			.prepare_forum_post_reaction(Id(30), emoji.clone())
			.is_none()
	);
	// Live gateway delta from another user updates forum post card preview reactions!
	state
		.apply_reactions(reactions::Event::Delta {
			channel: Id(30),
			message: Id(30),
			user: Id(42),
			emoji: emoji.clone(),
			add: true,
			burst: false,
			burst_colors: vec![],
		})
		.unwrap();
	assert_eq!(state.posts.preview_reactions(Id(30)).unwrap().len(), 1);
	assert_eq!(state.posts.preview_reactions(Id(30)).unwrap()[0].count, 1);
	// Now reacting to existing emoji succeeds without ADD_REACTIONS.
	assert!(
		state
			.prepare_forum_post_reaction(Id(30), emoji.clone())
			.is_some()
	);
	assert_eq!(state.posts.preview_reactions(Id(30)).unwrap()[0].count, 2);
	// Clearing the reaction removes it from the forum post card preview.
	state
		.apply_reactions(reactions::Event::Cleared {
			channel: Id(30),
			message: Id(30),
			emoji: Some(emoji),
		})
		.unwrap();
	assert!(state.posts.preview_reactions(Id(30)).unwrap().is_empty());

	// External custom emoji without USE_EXTERNAL_EMOJIS / Nitro is blocked.
	state
		.permissions
		.guilds
		.get_mut(&Id(10))
		.unwrap()
		.roles
		.as_mut()
		.unwrap()[0]
		.bits |= p::ADD_REACTIONS;
	state.permissions.clear_cache();
	let ext_guild = Guild {
		id: Id(20),
		name: "Other".into(),
		icon: None,
		default_message_notifications: None,
		stickers: None,
		emojis: Some(vec![CustomEmoji {
			id: Id(555),
			name: "ext".into(),
			animated: false,
			available: true,
			managed: false,
			roles: None,
		}]),
	};
	state.guilds.push(ext_guild);
	let custom = ReactionEmoji {
		id: Some(Id(555)),
		name: Some("ext".into()),
	};
	assert!(state.prepare_forum_post_reaction(Id(30), custom).is_none());
}

#[test]
fn permission_gates_enforce_timeout_ephemeral_system_verification_nsfw_and_pin() {
	let mut state = base_guild_state(
		10,
		20,
		p::VIEW_CHANNEL
			| p::READ_MESSAGE_HISTORY
			| p::SEND_MESSAGES
			| p::MANAGE_MESSAGES
			| p::USE_APPLICATION_COMMANDS,
		vec![],
	);
	state.channels[0].nsfw = true;
	let thread = channel(21, Some(10), Some(20), 11);
	state.channels.push(thread);
	let mut normal = msg(20, 100, 99);
	normal.poll = Some(Box::new(model::polls::Poll {
		question: "Q?".into(),
		answers: vec![model::polls::Answer {
			id: 1,
			media: model::polls::Media {
				text: "Yes".into(),
				emoji: None,
			},
			votes: 0,
			me: false,
		}],
		expiry: None,
		multiselect: false,
		finalized: false,
		results_known: true,
	}));
	state.timeline.insert(normal, false, false).unwrap();
	let mut sys = msg(20, 101, 99);
	sys.kind = 6; // PINNED_MESSAGE system notice
	state.timeline.insert(sys, false, false).unwrap();
	let mut eph = msg(20, 102, 99);
	eph.ephemeral = true;
	state.timeline.insert(eph, false, false).unwrap();

	assert!(state.can_edit(Id(20), Id(100)));
	assert!(!state.can_edit(Id(20), Id(101)));
	assert!(!state.can_edit(Id(20), Id(102)));
	// can_pin aligned with can_unpin_hit (MANAGE_MESSAGES allowed).
	assert!(state.can_pin(Id(20), Id(100)));

	// Timeout blocks can_edit and can_vote_poll.
	let future = State::permission_time() + 600;
	state
		.permissions
		.guilds
		.get_mut(&Id(10))
		.unwrap()
		.member
		.as_mut()
		.unwrap()
		.timeout_until = Some(future);
	state.permissions.clear_cache();
	assert!(!state.can_edit(Id(20), Id(100)));
	assert!(!state.can_vote_poll(state.timeline.get(Id(100)).unwrap()));
	state
		.permissions
		.guilds
		.get_mut(&Id(10))
		.unwrap()
		.member
		.as_mut()
		.unwrap()
		.timeout_until = None;
	state.permissions.clear_cache();

	// Thread inherits parent NSFW for NSFW application command.
	state.selected = Some(Id(21));
	let mut nsfw_cmd = model::application_commands::Command {
		id: Id(1),
		application_id: Id(2),
		application_name: "App".into(),
		application_icon: None,
		guild_id: Some(Id(10)),
		name: "nsfw".into(),
		description: "nsfw".into(),
		version: Id(1),
		kind: 1,
		options: vec![],
		default_member_permissions: None,
		nsfw: true,
		contexts: None,
		integration_types: None,
		permissions: Default::default(),
		application_permissions: Default::default(),
	};
	state
		.permissions
		.guilds
		.get_mut(&Id(10))
		.unwrap()
		.roles
		.as_mut()
		.unwrap()[0]
		.bits |= p::SEND_MESSAGES_IN_THREADS;
	state.permissions.clear_cache();
	assert!(state.can_use_application_command(Id(21), &nsfw_cmd));
	state.channels[0].nsfw = false;
	assert!(!state.can_use_application_command(Id(21), &nsfw_cmd));
	nsfw_cmd.nsfw = false;
	assert!(state.can_use_application_command(Id(21), &nsfw_cmd));
}

#[test]
fn presence_blocks_dm_recipients_suppresses_lossy_alerts_and_bounds_single_record() {
	let mut dm = channel(1, None, None, 1);
	dm.recipients = vec![user(2, "BlockedDM")];
	let mut state = State {
		auth: AuthState::Authenticated,
		gateway_connected: true,
		user: Some(user(99, "Owner")),
		channels: vec![dm],
		..State::default()
	};
	let online_update = |u: u64| presence::Update {
		user: Id(u),
		status: Patch::Value("online".into()),
		custom_status: Patch::Absent,
		custom_status_emoji: Patch::Absent,
		activities: Patch::Absent,
		clients: Patch::Absent,
	};
	state.apply_direct_presence(&[online_update(2)]);
	assert!(state.presence_for(Id(2)).is_some());
	state
		.apply_user_action(user_actions::Event::Relationship {
			user: Id(2),
			blocked: true,
		})
		.unwrap();
	assert!(state.presence_for(Id(2)).is_none());

	// Lossy store suppresses false friend-online alerts.
	state
		.apply_user_action(user_actions::Event::Friends(Some(vec![(
			user(3, "Friend"),
			"friend".into(),
		)])))
		.unwrap();
	state
		.apply_user_action(user_actions::Event::Relationships(Some(vec![])))
		.unwrap();
	state.direct_presence_lossy = true;
	state.apply_direct_presence(&[online_update(3)]);
	assert!(state.take_friend_online_alert().is_none());
}

#[test]
fn inbox_preserves_saved_on_filter_change_and_prunes_unread_previews() {
	let mut state = base_guild_state(10, 20, p::VIEW_CHANNEL | p::READ_MESSAGE_HISTORY, vec![]);
	let m = msg(20, 101, 42);
	state.inbox.saved.push(model::inbox::SavedMessage {
		channel: Id(20),
		message: Id(100),
		guild: Some(Id(10)),
		due_at: None,
		body: None,
	});
	state.inbox.saved_loaded = true;
	let req = match state.request_unread_preview(Id(20)).unwrap() {
		Command::UnreadPreview { request, .. } => request,
		_ => panic!("preview"),
	};
	state.apply_unread_preview(Id(20), req, Ok(vec![m]));
	assert_eq!(state.inbox.unread_previews[&Id(20)].messages.len(), 1);

	// Changing mentions filter preserves saved bookmarks.
	let new_filter = inbox::MentionsFilter {
		roles: false,
		everyone: true,
		guild: None,
	};
	let Command::Mentions { request, .. } =
		state.request_mentions_filtered(None, new_filter).unwrap()
	else {
		panic!("mentions");
	};
	assert_eq!(state.inbox.saved.len(), 1);
	assert!(state.inbox.saved_loaded);
	state.apply_mentions(request, Ok(vec![]));

	// Deleting a preview message prunes it from unread_previews; removing channel removes the preview entry.
	apply(
		&mut state,
		Event::Delete {
			channel: Id(20),
			id: Id(101),
		},
	);
	assert!(state.inbox.unread_previews[&Id(20)].messages.is_empty());
	apply(&mut state, Event::Unavailable(Id(20)));
	assert!(!state.inbox.unread_previews.contains_key(&Id(20)));
}

#[test]
fn gif_search_interrupts_on_disconnect_and_command_rejected_handles_region_and_delete() {
	let mut dm = channel(1, None, None, 1);
	dm.recipients = vec![user(2, "Peer")];
	let mut state = State {
		auth: AuthState::Authenticated,
		gateway_connected: true,
		freshness: Freshness::Fresh,
		user: Some(user(99, "Owner")),
		channels: vec![dm],
		selected: Some(Id(1)),
		..State::default()
	};
	assert!(state.request_gifs(Some("cats")).is_some());
	assert!(state.gifs.view.as_ref().unwrap().loading);
	apply(&mut state, Event::Disconnected);
	assert!(!state.gifs.view.as_ref().unwrap().loading);
	assert!(state.gifs.view.as_ref().unwrap().error.is_some());

	// SetCallRegion and Delete rejections do not mark timeline Stale, and SetCallRegion rolls back.
	state.gateway_connected = true;
	state.freshness = Freshness::Fresh;
	state.start_call(Id(1), false);
	let cmd = state
		.set_dm_call_region(Id(1), Some("us-west".into()))
		.unwrap();
	assert_eq!(state.voice.dm_call_region(Id(1)), Some("us-west"));
	state.command_rejected(cmd);
	assert!(state.voice.dm_call_region(Id(1)).is_none());
	assert_eq!(state.freshness, Freshness::Fresh);

	state.command_rejected(Command::Delete {
		channel: Id(1),
		message: Id(50),
	});
	assert_eq!(state.freshness, Freshness::Fresh);
}

#[test]
fn parity_brand_new_dm_unread_guild_joined_recovery_edit_mentions_and_ambiguous_history() {
	// 1. Brand-new DM with no read_state entry is unread when read_state.known == true.
	let mut dm = channel(1, None, None, 1);
	dm.recipients = vec![user(2, "Peer")];
	dm.last_message = Some(Id(50));
	let mut state = State {
		auth: AuthState::Authenticated,
		gateway_connected: true,
		freshness: Freshness::Fresh,
		user: Some(user(99, "Owner")),
		guilds: vec![guild(10, "OldStub")],
		channels: vec![dm],
		selected: Some(Id(1)),
		..State::default()
	};
	apply(
		&mut state,
		Event::ReadState(read_state::Event::Snapshot {
			entries: Some(vec![]),
			version: None,
			partial: false,
		}),
	);
	assert_eq!(state.unread(Id(1)), Some(true));

	// 2. GuildJoined updates an existing guild stub in place.
	apply(&mut state, Event::GuildJoined(guild(10, "RecoveredName")));
	assert_eq!(state.guilds.len(), 1);
	assert_eq!(state.guild(Id(10)).unwrap().name, "RecoveredName");

	// 3. apply_edit_result reconciles mention_roles and mention_everyone.
	state
		.timeline
		.insert(msg(1, 100, 99), false, false)
		.unwrap();
	let Command::Edit { request, .. } = state.prepare_edit(Id(1), Id(100), "Ping!".into()).unwrap()
	else {
		panic!("edit");
	};
	let mut edited = msg(1, 100, 99);
	edited.content = "Ping!".into();
	edited.edited = true;
	edited.edited_at = Some(10);
	edited.mention_roles = vec![Id(77)];
	edited.mention_everyone = true;
	state.apply_edit_result(Id(1), Id(100), request, Ok(edited));
	let row = state.timeline.get(Id(100)).unwrap();
	assert_eq!(row.mention_roles, vec![Id(77)]);
	assert!(row.mention_everyone);

	// 4. Event::History reconciles and clears Delivery::Ambiguous pending rows.
	state.drafts.insert(Id(1), "ambiguous text".into());
	let Command::Send { nonce, .. } = state.prepare_send().unwrap() else {
		panic!("send");
	};
	apply(
		&mut state,
		Event::SendResult {
			nonce,
			result: Err(Failure::Ambiguous),
		},
	);
	assert_eq!(state.pending.len(), 1);
	assert_eq!(state.pending[0].delivery, Delivery::Ambiguous);
	let Command::History { request, .. } = state.history(None) else {
		panic!("history");
	};
	let mut server_row = msg(1, 200, 99);
	server_row.content = "ambiguous text".into();
	apply(
		&mut state,
		Event::History {
			channel: Id(1),
			request,
			older: false,
			messages: vec![server_row],
		},
	);
	assert!(state.pending.is_empty());
	assert!(state.pending_anchors.is_empty());
}

#[test]
fn ambiguous_history_reconciliation_requires_live_tail_after_anchor_and_finish_page_ok() {
	let mut dm = channel(1, None, None, 1);
	dm.recipients = vec![user(2, "Peer")];
	dm.last_message = Some(Id(100));
	let mut state = State {
		auth: AuthState::Authenticated,
		gateway_connected: true,
		freshness: Freshness::Fresh,
		user: Some(user(99, "Owner")),
		channels: vec![dm],
		selected: Some(Id(1)),
		..State::default()
	};
	let mut existing = msg(1, 100, 99);
	existing.content = "ok".into();
	state
		.timeline
		.insert(existing.clone(), false, false)
		.unwrap();

	// Prepare a send with identical text "ok"; anchor must be Id(100).
	state.drafts.insert(Id(1), "ok".into());
	let Command::Send { nonce, .. } = state.prepare_send().unwrap() else {
		panic!("send");
	};
	assert_eq!(state.pending_anchors.get(&nonce), Some(&Id(100)));
	apply(
		&mut state,
		Event::SendResult {
			nonce: nonce.clone(),
			result: Err(Failure::Ambiguous),
		},
	);
	assert_eq!(state.pending.len(), 1);

	// 1. Live-tail reload returning only pre-existing Id(100) ("ok") MUST NOT clear Ambiguous.
	let Command::History { request, .. } = state.history(None) else {
		panic!("history");
	};
	apply(
		&mut state,
		Event::History {
			channel: Id(1),
			request,
			older: false,
			messages: vec![existing.clone()],
		},
	);
	assert_eq!(state.pending.len(), 1);

	// 2. Older history page (older == true) MUST NOT clear Ambiguous even with matching content.
	let Command::History { request, .. } = state.history(Some(Id(100))) else {
		panic!("older");
	};
	let mut older_msg = msg(1, 50, 99);
	older_msg.content = "ok".into();
	apply(
		&mut state,
		Event::History {
			channel: Id(1),
			request,
			older: true,
			messages: vec![older_msg],
		},
	);
	assert_eq!(state.pending.len(), 1);

	// 3. Targeted history-around load (history_targeted == true) MUST NOT clear Ambiguous.
	let Command::HistoryAround { request, .. } = state.open_target_window(Id(200)).unwrap() else {
		panic!("around");
	};
	let mut newer = msg(1, 200, 99);
	newer.content = "ok".into();
	apply(
		&mut state,
		Event::History {
			channel: Id(1),
			request,
			older: false,
			messages: vec![newer.clone()],
		},
	);
	assert_eq!(state.pending.len(), 1);

	// 4. Failed finish_page (oversized invalid message) MUST NOT clear Ambiguous.
	let Command::History { request, .. } = state.history(None) else {
		panic!("history");
	};
	let mut invalid = msg(1, 201, 99);
	invalid.content = "z".repeat(64 * 1024 + 1);
	apply(
		&mut state,
		Event::History {
			channel: Id(1),
			request,
			older: false,
			messages: vec![newer.clone(), invalid],
		},
	);
	assert_eq!(state.pending.len(), 1);

	// 5. Valid live-tail history load with message.id > anchor (200 > 100) DOES clear Ambiguous!
	let Command::History { request, .. } = state.history(None) else {
		panic!("history");
	};
	apply(
		&mut state,
		Event::History {
			channel: Id(1),
			request,
			older: false,
			messages: vec![existing, newer],
		},
	);
	assert!(state.pending.is_empty());
	assert!(state.pending_anchors.is_empty());
}

#[test]
fn guild_channel_action_creates_channel_and_category_in_empty_guild() {
	use crate::channel_actions::{self, Action, CreateKind, Outcome};
	let mut state = State {
		auth: AuthState::Authenticated,
		gateway_connected: true,
		freshness: Freshness::Fresh,
		user: Some(user(99, "Owner")),
		guilds: vec![guild(10, "EmptyServer")],
		channels: vec![],
		..State::default()
	};
	state
		.permissions
		.replace(p::Snapshot {
			guilds: vec![p::Guild {
				id: Id(10),
				owner: Some(Id(500)),
				roles: Some(vec![p::Role {
					id: Id(10),
					name: "@everyone".into(),
					bits: p::MANAGE_CHANNELS,
					color: 0,
					secondary_color: None,
					tertiary_color: None,
					position: 0,
					hoist: false,
					icon: None,
					unicode_emoji: None,
				}]),
				member: Some(p::Member {
					roles: vec![],
					timeout_until: None,
				}),
			}],
			channels: vec![],
		})
		.unwrap();

	// Rejects non-create actions and non-null parent creates for guild-scoped requests.
	assert!(
		state
			.request_guild_channel_action(Id(10), Action::Delete)
			.is_none()
	);
	assert!(
		state
			.request_guild_channel_action(
				Id(10),
				Action::Create {
					kind: CreateKind::Text,
					name: "general".into(),
					parent: Patch::Value(Id(55)),
					overwrites: vec![],
				},
			)
			.is_none()
	);
	assert!(
		state
			.request_guild_channel_action(Id(999), Action::CreateCategory { name: "Cat".into() },)
			.is_none()
	);

	// 1. Admits CreateCategory in an empty guild, validates MFA retry check, and admits returned category.
	let cat_action = Action::CreateCategory {
		name: "General".into(),
	};
	let Some(Command::ChannelAction {
		guild: cmd_guild,
		channel: cmd_channel,
		request,
		action,
	}) = state.request_guild_channel_action(Id(10), cat_action.clone())
	else {
		panic!("expected guild category creation command");
	};
	assert_eq!(cmd_guild, Id(10));
	assert_eq!(cmd_channel, Id(0));
	assert_eq!(action, cat_action);
	assert!(state.channel_action_mfa_allowed(Id(10), Id(0), request, &action));
	// Pending slot blocks concurrent guild channel action.
	assert!(
		state
			.request_guild_channel_action(
				Id(10),
				Action::CreateCategory {
					name: "Other".into(),
				},
			)
			.is_none()
	);
	let created_cat = channel(500, Some(10), None, 4);
	state
		.apply_channel_action(channel_actions::Event::Finished {
			guild: Id(10),
			channel: Id(0),
			request,
			result: Ok(Outcome::Channel {
				channel: Box::new(created_cat),
				permissions: None,
			}),
		})
		.unwrap();
	assert!(state.channel(Id(500)).is_some());

	// 2. Admits Create { parent: Patch::Null, .. } in an empty guild and admits returned text channel.
	state.channels.clear();
	state.invalidate_navigation();
	let ch_action = Action::Create {
		kind: CreateKind::Text,
		name: "welcome".into(),
		parent: Patch::Null,
		overwrites: vec![],
	};
	let Some(Command::ChannelAction {
		guild: cmd_guild,
		channel: cmd_channel,
		request,
		..
	}) = state.request_guild_channel_action(Id(10), ch_action)
	else {
		panic!("expected guild channel creation command");
	};
	assert_eq!(cmd_guild, Id(10));
	assert_eq!(cmd_channel, Id(0));
	let created_ch = channel(501, Some(10), None, 0);
	state
		.apply_channel_action(channel_actions::Event::Finished {
			guild: Id(10),
			channel: Id(0),
			request,
			result: Ok(Outcome::Channel {
				channel: Box::new(created_ch),
				permissions: None,
			}),
		})
		.unwrap();
	assert!(state.channel(Id(501)).is_some());

	// 3. Rejects when MANAGE_CHANNELS permission is revoked.
	state
		.permissions
		.guilds
		.get_mut(&Id(10))
		.unwrap()
		.roles
		.as_mut()
		.unwrap()[0]
		.bits = 0;
	state.permissions.clear_cache();
	assert!(
		state
			.request_guild_channel_action(
				Id(10),
				Action::CreateCategory {
					name: "Denied".into(),
				},
			)
			.is_none()
	);
}
