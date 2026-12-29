//! One bounded in-flight poll action, with authoritative readback and no replay.
use crate::{
	State,
	auth::{AuthState, Failure},
};
use model::{Freshness, Id, Message, Patch, polls::Create};

pub const MAX_VOTERS: usize = 100;
pub const MAX_TOTAL_VOTERS: usize = 500;
pub const MAX_VOTER_BYTES: usize = 256 * 1024;

pub enum Action {
	Create(Box<Create>),
	Vote(Vec<u32>),
	End,
	Read,
	Voters { answer: u32, after: Option<Id> },
}
pub struct Request {
	pub channel: Id,
	pub message: Option<Id>,
	pub request: u64,
	pub nonce: String,
	pub action: Action,
}
pub enum Event {
	Result {
		channel: Id,
		message: Option<Id>,
		request: u64,
		result: Result<Box<Message>, Failure>,
	},
	Vote {
		channel: Id,
		message: Id,
		user: Id,
		answer: u32,
		add: bool,
	},
	Voters {
		channel: Id,
		message: Id,
		answer: u32,
		request: u64,
		result: Result<Vec<model::User>, Failure>,
	},
}
#[derive(Clone)]
pub struct Voters {
	pub channel: Id,
	pub message: Id,
	pub answer: u32,
	pub request: u64,
	pub loading: bool,
	pub exhausted: bool,
	pub users: Vec<model::User>,
	pub error: Option<&'static str>,
	bytes: usize,
}
#[derive(Default)]
pub struct Polls {
	pub pending: Option<(Id, Option<Id>, u64)>,
	pub voters: Option<Voters>,
	pub created: u64,
	pub error: Option<&'static str>,
	sequence: u64,
	revision: Option<u64>,
}
impl Polls {
	pub fn reset(&mut self) {
		self.pending = None;
		self.voters = None;
		self.error = None;
		self.sequence = self.sequence.wrapping_add(1);
	}
}
pub fn now_ms() -> i128 {
	std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.unwrap_or_default()
		.as_millis() as i128
}
impl State {
	pub fn can_create_poll(&self, channel: Id) -> bool {
		self.gateway_connected
			&& self.can_send(channel)
			&& self.permission(channel, model::permissions::SEND_POLLS) == Some(true)
	}
	pub fn can_vote_poll(&self, message: &Message) -> bool {
		self.auth == AuthState::Authenticated
			&& self.gateway_connected
			&& self.selected == Some(message.channel)
			&& self.freshness == Freshness::Fresh
			&& self.can_read_history(message.channel)
			&& !self.timed_out(message.channel)
			&& !message.forwarded
			&& !message.ephemeral
			&& !self.timeline.is_deleted(message.id)
			&& message.poll.as_ref().is_some_and(|p| !p.ended(now_ms()))
	}
	pub fn clear_poll_voters(&mut self) {
		self.polls.voters = None;
	}
	pub fn prepare_poll(&mut self, message: Option<Id>, action: Action) -> Option<crate::Command> {
		let channel = self.selected?;
		if let Action::Voters { answer, after } = action {
			let id = message?;
			let source = self.timeline.get(id)?;
			let poll = source.poll.as_ref()?;
			let connected = self.demo
				|| (self.auth == AuthState::Authenticated
					&& self.gateway_connected
					&& self.freshness == Freshness::Fresh);
			if !connected
				|| source.channel != channel
				|| !self.can_read_history(channel)
				|| source.forwarded
				|| source.ephemeral
				|| self.timeline.is_deleted(source.id)
				|| !poll.answers.iter().any(|a| a.id == answer)
			{
				return None;
			}
			self.polls.sequence = self.polls.sequence.wrapping_add(1);
			let request = self.polls.sequence;
			if after.is_some()
				&& let Some(existing) = self.polls.voters.as_mut()
				&& existing.channel == channel
				&& existing.message == id
				&& existing.answer == answer
			{
				if existing.loading
					|| existing.exhausted
					|| existing.users.len() >= MAX_TOTAL_VOTERS
				{
					return None;
				}
				existing.loading = true;
				existing.error = None;
				existing.request = request;
			} else {
				self.polls.voters = Some(Voters {
					channel,
					message: id,
					answer,
					request,
					loading: true,
					exhausted: false,
					users: Vec::new(),
					error: None,
					bytes: 0,
				});
			}
			return Some(crate::Command::Polls(Request {
				channel,
				message: Some(id),
				request,
				nonce: String::new(),
				action: Action::Voters { answer, after },
			}));
		}
		if self.polls.pending.is_some() {
			self.status = "Wait for the current poll action";
			return None;
		}
		let valid = match &action {
			Action::Create(create) => {
				message.is_none() && create.valid() && self.can_create_poll(channel)
			}
			_ => {
				let source = self.timeline.get(message?)?;
				let poll = source.poll.as_ref()?;
				if source.channel != channel
					|| source.forwarded
					|| source.ephemeral
					|| self.timeline.is_deleted(source.id)
				{
					return None;
				}
				match &action {
					Action::Vote(answers) => {
						self.can_vote_poll(source)
							&& answers.len() <= model::polls::MAX_ANSWERS
							&& (poll.multiselect || answers.len() <= 1)
							&& answers.iter().enumerate().all(|(i, id)| {
								poll.answers.iter().any(|a| a.id == *id)
									&& !answers[..i].contains(id)
							})
					}
					Action::End => {
						self.can_vote_poll(source)
							&& self.user.as_ref().is_some_and(|u| u.id == source.author.id)
					}
					Action::Read => {
						self.auth == AuthState::Authenticated
							&& self.gateway_connected
							&& self.can_read_history(channel)
					}
					Action::Create(_) | Action::Voters { .. } => false,
				}
			}
		};
		if !valid {
			self.status = "Poll action is unavailable with the current permissions or poll state";
			return None;
		}
		self.polls.sequence = self.polls.sequence.wrapping_add(1);
		let request = self.polls.sequence;
		self.polls.pending = Some((channel, message, request));
		self.polls.revision = message.and_then(|id| self.timeline.get(id).map(|m| m.revision));
		self.polls.error = None;
		self.send_sequence = self.send_sequence.wrapping_add(1);
		let nonce = crate::fingerprint::nonce(now_ms() as u128, self.send_sequence);
		Some(crate::Command::Polls(Request {
			channel,
			message,
			request,
			nonce,
			action,
		}))
	}
	pub(crate) fn apply_poll(&mut self, event: Event) -> Result<(), &'static str> {
		match event {
			Event::Result {
				channel,
				message,
				request,
				result,
			} => {
				if self.polls.pending != Some((channel, message, request)) {
					return Ok(());
				}
				self.polls.pending = None;
				match result {
					Ok(updated)
						if updated.channel == channel
							&& message.is_none_or(|id| id == updated.id)
							&& updated.poll.is_some()
							&& session_cache::Timeline::valid_message(&updated) =>
					{
						let updated = *updated;
						self.resident.remove(channel);
						if message.is_none() {
							self.polls.created = self.polls.created.wrapping_add(1);
							self.apply(crate::Envelope {
								generation: self.generation,
								event: crate::Event::Message(updated),
							});
						} else if self.selected == Some(channel)
							&& self.can_read_history(channel)
							&& self.timeline.get(updated.id).is_some_and(|m| {
								Some(m.revision) == self.polls.revision
									|| updated.poll.as_ref().is_some_and(|p| p.finalized)
							}) {
							// Later Gateway mutations win unless this is the finalized tally.
							let mut patch = crate::message_actions::content_patch(
								channel,
								updated.id,
								String::new(),
							);
							patch.content = Patch::Absent;
							patch.poll = Patch::Value(updated.poll);
							patch.extra_content.poll = Patch::Value(true);
							self.timeline.patch(patch)?;
							self.revision += 1;
						}
					}
					result => {
						let failure = result.err().unwrap_or(Failure::Protocol);
						if failure.ends_session() && failure != Failure::Capacity {
							self.fail(failure);
						}
						self.polls.error = Some(
							if matches!(failure, Failure::Network | Failure::Ambiguous) {
								"Poll action could not be confirmed. Refresh before trying again."
							} else if failure == Failure::Capacity {
								"Work queue full; poll action was not sent."
							} else {
								"Poll action failed. Check permissions and refresh the conversation."
							},
						);
						self.status = self.polls.error.unwrap();
					}
				}
			}
			Event::Voters {
				channel,
				message,
				answer,
				request,
				result,
			} => {
				let matches = self.polls.voters.as_ref().is_some_and(|roster| {
					roster.channel == channel
						&& roster.message == message
						&& roster.answer == answer
						&& roster.request == request
						&& roster.loading
				});
				if !matches {
					return Ok(());
				}
				if self.selected != Some(channel) || !self.can_read_history(channel) {
					self.polls.voters = None;
					return Ok(());
				}
				match result {
					Ok(users) => {
						if users.len() > MAX_VOTERS || users.iter().any(|user| user.id.0 == 0) {
							if let Some(roster) = self.polls.voters.as_mut() {
								roster.loading = false;
								roster.error = Some(Failure::Protocol.label());
							}
							return Ok(());
						}
						let full_page = users.len() == MAX_VOTERS;
						if let Some(roster) = self.polls.voters.as_mut() {
							roster.loading = false;
							roster.error = None;
							let mut appended = false;
							for user in users {
								if roster.users.len() >= MAX_TOTAL_VOTERS {
									break;
								}
								if !roster.users.iter().any(|known| known.id == user.id) {
									let bytes =
										std::mem::size_of::<model::User>() + user.heap_bytes();
									if roster.bytes.saturating_add(bytes) > MAX_VOTER_BYTES {
										roster.exhausted = true;
										break;
									}
									roster.bytes += bytes;
									roster.users.push(user);
									appended = true;
								}
							}
							roster.exhausted |=
								!full_page || !appended || roster.users.len() >= MAX_TOTAL_VOTERS;
						}
					}
					Err(failure) if failure.ends_session() && failure != Failure::Capacity => {
						self.polls.voters = None;
						self.fail(failure);
					}
					Err(_) => {
						if let Some(roster) = self.polls.voters.as_mut() {
							roster.loading = false;
							roster.error = Some("Could not load poll voters.");
						}
					}
				}
			}
			Event::Vote {
				channel,
				message,
				user,
				answer,
				add,
			} => {
				self.resident.remove(channel);
				if self.selected != Some(channel) || !self.can_read_history(channel) {
					return Ok(());
				}
				let Some(source) = self.timeline.get(message).filter(|m| !m.forwarded) else {
					return Ok(());
				};
				let Some(mut poll) = source
					.poll
					.clone()
					.filter(|p| p.results_known && !p.finalized)
				else {
					return Ok(());
				};
				let Some(option) = poll.answers.iter_mut().find(|a| a.id == answer) else {
					return Ok(());
				};
				let own = self.user.as_ref().is_some_and(|u| u.id == user);
				if own && option.me == add {
					return Ok(());
				}
				option.votes = if add {
					option.votes.saturating_add(1)
				} else {
					option.votes.saturating_sub(1)
				};
				if own {
					option.me = add;
				}
				let mut patch =
					crate::message_actions::content_patch(channel, message, String::new());
				patch.content = Patch::Absent;
				patch.poll = Patch::Value(Some(poll));
				self.timeline.patch(patch)?;
				self.revision += 1;
			}
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn poll_creation_waits_for_connection_and_rejects_retired_completions_without_losing_drafts() {
		let mut state = State {
			auth: AuthState::Authenticated,
			selected: Some(Id(10)),
			freshness: Freshness::Fresh,
			user: Some(model::User {
				member_avatar: None,
				username: None,
				id: Id(1),
				name: "Synthetic".into(),
				avatar: None,
				webhook: false,
				kind: Default::default(),
				discriminator: 0,
				primary_guild: None,
				cosmetics: None,
			}),
			channels: vec![model::Channel {
				nsfw: false,
				last_pin_timestamp: None,
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				id: Id(10),
				guild: None,
				kind: 1,
				name: "Synthetic DM".into(),
				parent_id: None,
				position: 0,
				recipients: vec![],
				last_message: None,
				icon: None,
				member_list_id: None,
				tags: None,
				message_count: None,
			}],
			..State::default()
		};
		state
			.drafts
			.insert(Id(10), "Keep ordinary composer draft".into());
		let poll = || {
			Action::Create(Box::new(Create {
				question: "Choose one".into(),
				duration: 24,
				multiselect: false,
				answers: vec![
					model::polls::Media {
						text: "One".into(),
						emoji: None,
					},
					model::polls::Media {
						text: "Two".into(),
						emoji: None,
					},
				],
			}))
		};
		assert!(state.prepare_poll(None, poll()).is_none());
		assert!(state.polls.pending.is_none());
		state.gateway_connected = true;
		let crate::Command::Polls(request) = state.prepare_poll(None, poll()).unwrap() else {
			panic!();
		};
		assert!(state.prepare_poll(None, poll()).is_none());
		state.polls.reset();
		state
			.apply_poll(Event::Result {
				channel: Id(10),
				message: None,
				request: request.request,
				result: Err(Failure::Ambiguous),
			})
			.unwrap();
		assert!(state.polls.pending.is_none() && state.polls.error.is_none());
		assert_eq!(state.drafts[&Id(10)], "Keep ordinary composer draft");
	}

	#[test]
	fn poll_voters_load_rejects_stale_responses_and_caps_at_limit() {
		let mut state = State {
			auth: AuthState::Authenticated,
			gateway_connected: true,
			selected: Some(Id(10)),
			freshness: Freshness::Fresh,
			user: Some(model::User {
				member_avatar: None,
				username: None,
				id: Id(1),
				name: "Synthetic".into(),
				avatar: None,
				webhook: false,
				kind: Default::default(),
				discriminator: 0,
				primary_guild: None,
				cosmetics: None,
			}),
			channels: vec![model::Channel {
				nsfw: false,
				last_pin_timestamp: None,
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				id: Id(10),
				guild: None,
				kind: 1,
				name: "Synthetic DM".into(),
				parent_id: None,
				position: 0,
				recipients: vec![],
				last_message: None,
				icon: None,
				member_list_id: None,
				tags: None,
				message_count: None,
			}],
			..State::default()
		};
		let create = Create {
			question: "Choose one".into(),
			duration: 24,
			multiselect: false,
			answers: vec![
				model::polls::Media {
					text: "One".into(),
					emoji: None,
				},
				model::polls::Media {
					text: "Two".into(),
					emoji: None,
				},
			],
		};
		let msg = model::Message {
			forward_origin: None,
			call: None,
			id: Id(50),
			channel: Id(10),
			author: state.user.clone().unwrap(),
			content: String::new(),
			poll: Some(Box::new(create.fixture(now_ms()))),
			author_nick: None,
			author_roles: vec![],
			mention_roles: vec![],
			mention_everyone: false,
			suppress_notifications: false,
			tts: false,
			mentions: vec![],
			reactions: Some(vec![]),
			reply_preview: None,
			sticker_items: vec![],
			edited: false,
			edited_at: None,
			revision: 0,
			nonce: None,
			reply_to: None,
			reply_deleted: false,
			interaction: None,
			forwarded: false,
			kind: 0,
			unsupported: false,
			components: vec![],
			application_id: None,
			flags: 0,
			ephemeral: false,
			extra_content: Default::default(),
			embeds: vec![],
			attachments: vec![],
			embeds_suppressed: false,
		};
		state.timeline.insert(msg, true, false).unwrap();
		// Unknown answer ID is rejected.
		assert!(
			state
				.prepare_poll(
					Some(Id(50)),
					Action::Voters {
						after: None,
						answer: 99
					}
				)
				.is_none()
		);
		let Some(crate::Command::Polls(req)) = state.prepare_poll(
			Some(Id(50)),
			Action::Voters {
				after: None,
				answer: 1,
			},
		) else {
			panic!("voters request")
		};
		assert!(state.polls.voters.as_ref().is_some_and(|v| v.loading));
		// Stale request ID is ignored.
		state
			.apply_poll(Event::Voters {
				channel: Id(10),
				message: Id(50),
				answer: 1,
				request: req.request.wrapping_add(1),
				result: Ok(vec![]),
			})
			.unwrap();
		assert!(state.polls.voters.as_ref().is_some_and(|v| v.loading));
		// Full page succeeds at MAX_VOTERS.
		let full_page: Vec<_> = (0..MAX_VOTERS as u64)
			.map(|i| {
				let mut u = state.user.clone().unwrap();
				u.id = Id(100 + i);
				u
			})
			.collect();
		state
			.apply_poll(Event::Voters {
				channel: Id(10),
				message: Id(50),
				answer: 1,
				request: req.request,
				result: Ok(full_page),
			})
			.unwrap();
		let roster = state.polls.voters.as_ref().expect("voters roster");
		assert!(!roster.loading);
		assert_eq!(roster.users.len(), MAX_VOTERS);
	}

	#[test]
	fn a_malformed_voter_page_fails_only_its_own_list() {
		let message = crate::tests::message(10);
		let (channel, id) = (message.channel, message.id);
		let user = |id| model::User {
			id: Id(id),
			..message.author.clone()
		};
		for users in [
			(1..=(MAX_VOTERS as u64 + 1)).map(user).collect::<Vec<_>>(),
			vec![user(0)],
		] {
			let mut state = State {
				selected: Some(channel),
				gateway_connected: true,
				auth: AuthState::Authenticated,
				freshness: Freshness::Fresh,
				channels: vec![model::Channel {
					nsfw: false,
					last_pin_timestamp: None,
					topic: None,
					rate_limit_per_user: 0,
					user_limit: 0,
					id: channel,
					guild: None,
					kind: 1,
					name: "Synthetic DM".into(),
					parent_id: None,
					position: 0,
					recipients: vec![],
					last_message: None,
					icon: None,
					member_list_id: None,
					tags: None,
					message_count: None,
				}],
				..State::default()
			};
			state
				.timeline
				.insert(message.clone(), false, false)
				.unwrap();
			state.polls.voters = Some(Voters {
				channel,
				message: id,
				answer: 1,
				users: vec![],
				loading: true,
				exhausted: false,
				error: None,
				bytes: 0,
				request: 1,
			});
			state.apply(crate::Envelope {
				generation: state.generation,
				event: crate::Event::Polls(Event::Voters {
					channel,
					message: id,
					answer: 1,
					request: 1,
					result: Ok(users),
				}),
			});
			assert!(state.timeline.get(id).is_some());
			assert_eq!(state.freshness, Freshness::Fresh);
			let voters = state.polls.voters.as_ref().unwrap();
			assert!(voters.error.is_some() && voters.users.is_empty() && !voters.loading);
		}
	}
}
