//! Rules screening and onboarding questions that stand between a fresh member and the composer.
//! Writes are never retried automatically; the gateway member stays authoritative.
use crate::{
	Command, State,
	auth::{AuthState, Failure},
};
use model::{
	Id,
	onboarding::{
		COMPLETED_ONBOARDING, Features, Form, GuildGate, MemberGate, Outcome, Submission,
	},
};
use std::collections::BTreeMap;

pub enum Action {
	Load {
		verification: bool,
		onboarding: bool,
	},
	Submit {
		form: Box<Form>,
		submission: Box<Submission>,
	},
}
pub enum Event {
	/// Gateway observations; a snapshot replaces every known gate.
	Gates {
		snapshot: bool,
		gates: Vec<GuildGate>,
	},
	Loaded {
		guild: Id,
		request: u64,
		result: Result<Box<Form>, Failure>,
	},
	Submitted {
		guild: Id,
		request: u64,
		result: Result<Outcome, Failure>,
	},
}
impl Event {
	pub fn bytes(&self) -> usize {
		match self {
			Self::Gates { gates, .. } => gates.capacity() * size_of::<GuildGate>(),
			Self::Loaded { result, .. } => result.as_ref().map_or(0, |form| form.bytes()),
			Self::Submitted { .. } => 0,
		}
	}
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gate {
	pub features: Features,
	pub member: Option<MemberGate>,
}
impl Gate {
	fn relevant(&self) -> bool {
		self.features.verification
			|| self.features.onboarding
			|| self.member.is_some_and(|m| m.pending)
	}
}
pub struct Flow {
	pub guild: Id,
	pub form: Option<Form>,
	pub loading: bool,
	pub submitting: bool,
	pub error: Option<&'static str>,
	pub outcome: Option<Outcome>,
	/// Opened by the member rather than by a fresh join.
	pub explicit: bool,
	/// Channels & Roles → Customize: every prompt, editable after onboarding was completed.
	pub customize: bool,
	submitted_onboarding: bool,
	/// Customize answers in flight; they become the saved responses once Discord accepts them.
	submitted: Option<Vec<Id>>,
	request: u64,
}
#[derive(Default)]
pub struct Onboarding {
	pub gates: BTreeMap<Id, Gate>,
	pub flow: Option<Flow>,
	/// A server joined in this session whose gate is still being discovered.
	watch: Option<Id>,
	sequence: u64,
}

impl State {
	fn gate(&self, guild: Id) -> Option<&Gate> {
		self.onboarding.gates.get(&guild)
	}
	/// Discord still holds this member behind the server rules; they can read but not talk.
	pub fn verification_pending(&self, guild: Id) -> bool {
		self.gate(guild)
			.and_then(|g| g.member)
			.is_some_and(|m| m.pending)
	}
	pub fn onboarding_incomplete(&self, guild: Id) -> bool {
		self.gate(guild).is_some_and(|g| {
			g.features.onboarding
				&& g.member
					.is_some_and(|m| m.flags & COMPLETED_ONBOARDING == 0)
		})
	}
	pub fn needs_onboarding(&self, guild: Id) -> bool {
		self.verification_pending(guild) || self.onboarding_incomplete(guild)
	}
	pub fn has_member_onboarding(&self, guild: Id) -> bool {
		self.guild(guild).is_some()
			&& self
				.gate(guild)
				.is_some_and(|gate| gate.features.onboarding)
	}

	pub fn open_onboarding(&mut self, guild: Id) {
		if let Some(flow) = &self.onboarding.flow
			&& ((flow.guild == guild && !flow.customize) || (flow.customize && flow.submitting))
		{
			return;
		}
		self.start_flow(guild, true, false);
	}
	/// Channels & Roles → Customize: every prompt, including after onboarding was completed.
	pub fn open_channels_roles(&mut self, guild: Id) {
		if let Some(flow) = &self.onboarding.flow
			&& ((flow.guild == guild && flow.customize) || flow.submitting)
		{
			return;
		}
		self.start_flow(guild, true, true);
	}
	/// Leaves Channels & Roles; an outstanding write stays admitted until it completes.
	pub fn close_channels_roles(&mut self) {
		if self
			.onboarding
			.flow
			.as_ref()
			.is_some_and(|f| f.customize && !f.submitting)
		{
			self.onboarding.flow = None;
			// A fresh join that was still being watched can prompt now.
			self.reconcile_onboarding();
		}
	}
	fn start_flow(&mut self, guild: Id, explicit: bool, customize: bool) {
		self.onboarding.sequence = self.onboarding.sequence.wrapping_add(1);
		self.onboarding.flow = Some(Flow {
			guild,
			form: None,
			loading: false,
			submitting: false,
			error: None,
			outcome: None,
			explicit,
			customize,
			submitted_onboarding: false,
			submitted: None,
			request: self.onboarding.sequence,
		});
	}
	fn online(&self) -> bool {
		self.demo || (self.auth == AuthState::Authenticated && self.gateway_connected)
	}
	/// Whether onboarding forms can be loaded or submitted right now.
	pub fn onboarding_online(&self) -> bool {
		self.online()
	}
	/// Issues the one form load the open dialog still needs.
	pub fn load_onboarding(&mut self) -> Option<Command> {
		let online = self.online();
		let gate = self
			.onboarding
			.flow
			.as_ref()
			.and_then(|f| self.gate(f.guild).copied());
		let flow = self.onboarding.flow.as_mut()?;
		if flow.form.is_some() || flow.loading || flow.error.is_some() || !online {
			return None;
		}
		// An unknown member (a server that hides itself until the rules are accepted) loads both.
		let member = gate.and_then(|g| g.member);
		let (verification, onboarding) = if flow.customize {
			// Channels & Roles always shows the questions, even after onboarding was completed.
			(member.is_some_and(|m| m.pending), true)
		} else {
			(
				member.is_none_or(|m| m.pending),
				member.is_none_or(|m| m.flags & COMPLETED_ONBOARDING == 0)
					&& gate.is_none_or(|g| g.features.onboarding || g.member.is_none()),
			)
		};
		self.onboarding.sequence = self.onboarding.sequence.wrapping_add(1);
		flow.request = self.onboarding.sequence;
		flow.loading = true;
		Some(Command::Onboarding {
			guild: flow.guild,
			request: flow.request,
			action: Action::Load {
				verification,
				onboarding,
			},
		})
	}
	pub fn retry_onboarding(&mut self) {
		if let Some(flow) = &mut self.onboarding.flow
			&& !flow.loading
			&& !flow.submitting
		{
			flow.error = None;
			if flow.outcome.is_none() && flow.form.as_ref().is_none_or(Form::is_empty) {
				flow.form = None;
			}
		}
	}
	pub fn submit_onboarding(&mut self, mut submission: Submission) -> Option<Command> {
		let online = self.online();
		let (guild, customize) = self
			.onboarding
			.flow
			.as_ref()
			.map(|f| (f.guild, f.customize))?;
		// Answers the gateway already recorded (for example after a partial failure) are not resent.
		// Channels & Roles deliberately rewrites the responses of a member who already finished.
		let member = self.gate(guild).and_then(|g| g.member);
		if !customize && member.is_some_and(|m| m.flags & COMPLETED_ONBOARDING != 0) {
			submission.onboarding = None;
		}
		if member.is_some_and(|m| !m.pending) {
			submission.verification = None;
		}
		let flow = self.onboarding.flow.as_mut()?;
		let form = flow.form.as_ref()?;
		if flow.loading || flow.submitting || !online {
			return None;
		}
		let onboarding_ok = match (&form.onboarding, &submission.onboarding) {
			(Some(o), Some(chosen)) => o.complete_for(chosen, customize),
			(_, None) => true,
			(None, Some(_)) => false,
		};
		let verification_ok = match (&form.verification, &submission.verification) {
			(Some(v), Some(answers)) => v.complete(answers),
			(_, None) => true,
			(None, Some(_)) => false,
		};
		if !onboarding_ok
			|| !verification_ok
			|| (submission.onboarding.is_none() && submission.verification.is_none())
		{
			return None;
		}
		self.onboarding.sequence = self.onboarding.sequence.wrapping_add(1);
		flow.request = self.onboarding.sequence;
		flow.submitting = true;
		flow.error = None;
		flow.submitted_onboarding = submission.onboarding.is_some();
		flow.submitted = submission.onboarding.clone().filter(|_| customize);
		Some(Command::Onboarding {
			guild,
			request: flow.request,
			action: Action::Submit {
				form: Box::new(form.clone()),
				submission: Box::new(submission),
			},
		})
	}
	pub fn close_onboarding(&mut self) {
		// Keep an outstanding write admitted until its completion arrives.
		if self.onboarding.flow.as_ref().is_some_and(|f| f.submitting) {
			return;
		}
		self.onboarding.flow = None;
		self.onboarding.watch = None;
	}
	pub fn onboarding_command_allowed(&self, guild: Id, request: u64) -> bool {
		self.onboarding.flow.as_ref().is_some_and(|f| {
			f.guild == guild && f.request == request && (f.loading || f.submitting)
		})
	}
	pub(crate) fn onboarding_mfa_allowed(
		&self,
		guild: Id,
		request: u64,
		form: &Form,
		submission: &Submission,
	) -> bool {
		let Some(flow) = self.onboarding.flow.as_ref().filter(|flow| {
			flow.guild == guild
				&& flow.request == request
				&& flow.submitting
				&& flow.form.as_ref() == Some(form)
		}) else {
			return false;
		};
		(match (&form.onboarding, &submission.onboarding) {
			(Some(form), Some(chosen)) => form.complete_for(chosen, flow.customize),
			(_, None) => true,
			_ => false,
		}) && match (&form.verification, &submission.verification) {
			(Some(form), Some(answers)) => form.complete(answers),
			(_, None) => true,
			_ => false,
		} && (submission.onboarding.is_some() || submission.verification.is_some())
	}
	pub(crate) fn cancel_onboarding(&mut self) {
		if let Some(flow) = &mut self.onboarding.flow
			&& (flow.loading || flow.submitting)
		{
			flow.error = Some(if flow.submitting {
				Failure::Ambiguous.label()
			} else {
				"Disconnected; try again"
			});
			flow.loading = false;
			flow.submitting = false;
			self.onboarding.sequence = self.onboarding.sequence.wrapping_add(1);
			flow.request = self.onboarding.sequence;
		}
	}
	pub(crate) fn reset_onboarding(&mut self) {
		self.onboarding = Onboarding {
			sequence: self.onboarding.sequence.wrapping_add(1),
			..Onboarding::default()
		};
	}
	pub(crate) fn remove_onboarding_guild(&mut self, guild: Id) {
		self.onboarding.gates.remove(&guild);
		if self.onboarding.watch == Some(guild) {
			self.onboarding.watch = None;
		}
		if self
			.onboarding
			.flow
			.as_ref()
			.is_some_and(|flow| flow.guild == guild)
		{
			self.onboarding.flow = None;
			self.onboarding.sequence = self.onboarding.sequence.wrapping_add(1);
		}
	}
	/// A fresh invite join: ask for anything the server requires before the member can talk.
	pub(crate) fn watch_onboarding(&mut self, guild: Id) {
		self.onboarding.watch = Some(guild);
		if self.gate(guild).is_some() {
			self.reconcile_onboarding();
		} else if self.guild(guild).is_none() {
			// The server may stay hidden until its rules are accepted; probe the forms directly.
			if self.onboarding.flow.is_none() {
				self.start_flow(guild, false, false);
			}
		} else {
			// Already visible without a gate: nothing stands in the way.
			self.onboarding.watch = None;
		}
	}
	fn reconcile_onboarding(&mut self) {
		if let Some(guild) = self.onboarding.watch
			&& self.onboarding.flow.is_none()
			&& self.gate(guild).is_some_and(|g| g.member.is_some())
		{
			if self.needs_onboarding(guild) {
				self.start_flow(guild, false, false);
			} else {
				self.onboarding.watch = None;
			}
		}
		// Completed elsewhere (another client, a moderator): close an automatic prompt.
		if let Some(flow) = &self.onboarding.flow
			&& !flow.explicit
			&& !flow.submitting
			&& flow.outcome.is_none()
			&& self.gate(flow.guild).is_some_and(|g| g.member.is_some())
			&& !self.needs_onboarding(flow.guild)
		{
			self.onboarding.flow = None;
			self.onboarding.watch = None;
		}
	}
	pub(crate) fn apply_onboarding(&mut self, event: Event) -> Result<(), &'static str> {
		match event {
			Event::Gates { snapshot, gates } => {
				if gates.len() > crate::MAX_NAV {
					return Err("Onboarding gate batch exceeds capacity");
				}
				if snapshot {
					self.onboarding.gates.clear();
				}
				for update in gates {
					let gate = self.onboarding.gates.entry(update.guild).or_default();
					if let Some(features) = update.features {
						gate.features = features;
					}
					if let Some(member) = update.member {
						gate.member = Some(member);
					}
					if !gate.relevant() {
						self.onboarding.gates.remove(&update.guild);
					}
				}
				if self.onboarding.gates.len() > crate::MAX_NAV {
					return Err("Onboarding gates exceed capacity");
				}
				self.reconcile_onboarding();
			}
			Event::Loaded {
				guild,
				request,
				result,
			} => {
				let gate = self.gate(guild).copied();
				let Some(flow) = self
					.onboarding
					.flow
					.as_mut()
					.filter(|f| f.guild == guild && f.request == request && f.loading)
				else {
					return Ok(());
				};
				flow.loading = false;
				match result {
					Ok(form) if form.valid() => {
						let mut form = *form;
						let member = gate.and_then(|g| g.member);
						if member.is_some_and(|m| !m.pending) {
							form.verification = None;
						}
						if !flow.customize {
							if member.is_some_and(|m| m.flags & COMPLETED_ONBOARDING != 0) {
								form.onboarding = None;
							}
							// The join questions show, and later mark as seen, only join prompts.
							if let Some(onboarding) = form.onboarding.as_mut() {
								onboarding.retain_onboarding();
							}
							if form
								.onboarding
								.as_ref()
								.is_some_and(|o| o.prompts.is_empty())
							{
								form.onboarding = None;
							}
						}
						if form.is_empty() && !flow.explicit {
							// Nothing to answer; keep watching only while the member is unknown.
							self.onboarding.flow = None;
							if member.is_some() {
								self.onboarding.watch = None;
							}
							return Ok(());
						}
						flow.form = Some(form);
					}
					Ok(_) => flow.error = Some("Server onboarding response was invalid"),
					Err(failure) => {
						if failure.ends_session() {
							self.fail(failure);
							return Ok(());
						}
						flow.error = Some(failure.label());
					}
				}
			}
			Event::Submitted {
				guild,
				request,
				result,
			} => {
				let Some(flow) = self
					.onboarding
					.flow
					.as_mut()
					.filter(|f| f.guild == guild && f.request == request && f.submitting)
				else {
					return Ok(());
				};
				flow.submitting = false;
				match result {
					Ok(outcome) => {
						let onboarding = flow.submitted_onboarding;
						let customize = flow.customize;
						if customize {
							// Stay on Channels & Roles; the accepted answers are now the saved ones.
							if let Some(chosen) = flow.submitted.take()
								&& let Some(saved) =
									flow.form.as_mut().and_then(|f| f.onboarding.as_mut())
							{
								saved.responses = chosen;
							}
							if outcome == Outcome::Approved
								&& let Some(form) = flow.form.as_mut()
							{
								form.verification = None;
							}
							flow.outcome = (outcome != Outcome::Approved).then_some(outcome);
						} else {
							flow.outcome = Some(outcome);
							self.onboarding.watch = None;
						}
						if let Some(member) = self
							.onboarding
							.gates
							.get_mut(&guild)
							.and_then(|g| g.member.as_mut())
						{
							if outcome == Outcome::Approved {
								member.pending = false;
							}
							if onboarding {
								member.flags |= COMPLETED_ONBOARDING;
							}
						}
						if outcome == Outcome::Approved && !customize {
							self.onboarding.flow = None;
							self.status = "You're in · welcome to the server";
						}
					}
					Err(failure) => {
						if failure.ends_session() {
							self.fail(failure);
							return Ok(());
						}
						flow.error = Some(failure.label());
					}
				}
			}
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use model::onboarding::{Answer, FieldKind, Verification};

	fn rules() -> Form {
		Form {
			verification: Some(Verification {
				version: None,
				description: None,
				fields: vec![model::onboarding::Field {
					kind: FieldKind::Terms,
					wire_kind: "TERMS".into(),
					label: "Rules".into(),
					description: None,
					placeholder: None,
					rules: vec!["Be kind".into()],
					choices: Vec::new(),
					required: true,
				}],
			}),
			onboarding: None,
		}
	}

	#[test]
	fn pending_member_is_prompted_after_join_and_unlocked_on_approval() {
		let mut state = State {
			demo: true,
			..State::default()
		};
		let guild = Id(10);
		state
			.apply_onboarding(Event::Gates {
				snapshot: false,
				gates: vec![GuildGate {
					guild,
					features: Some(Features {
						verification: true,
						onboarding: false,
					}),
					member: Some(MemberGate {
						pending: true,
						flags: 0,
					}),
				}],
			})
			.unwrap();
		assert!(state.verification_pending(guild));
		state.watch_onboarding(guild);
		let Some(Command::Onboarding { request, .. }) = state.load_onboarding() else {
			panic!("expected a form load");
		};
		assert!(state.load_onboarding().is_none());
		state
			.apply_onboarding(Event::Loaded {
				guild,
				request,
				result: Ok(Box::new(rules())),
			})
			.unwrap();
		assert!(
			state
				.submit_onboarding(Submission {
					onboarding: None,
					verification: Some(vec![Answer::Terms(false)]),
				})
				.is_none()
		);
		let Some(Command::Onboarding { request, .. }) = state.submit_onboarding(Submission {
			onboarding: None,
			verification: Some(vec![Answer::Terms(true)]),
		}) else {
			panic!("expected a submission");
		};
		state
			.apply_onboarding(Event::Submitted {
				guild,
				request,
				result: Ok(Outcome::Approved),
			})
			.unwrap();
		assert!(!state.verification_pending(guild));
		assert!(state.onboarding.flow.is_none());
	}

	#[test]
	fn open_member_is_not_prompted_after_join() {
		let mut state = State {
			demo: true,
			..State::default()
		};
		state
			.apply_onboarding(Event::Gates {
				snapshot: false,
				gates: vec![GuildGate {
					guild: Id(10),
					features: Some(Features {
						verification: false,
						onboarding: true,
					}),
					member: Some(MemberGate {
						pending: false,
						flags: COMPLETED_ONBOARDING,
					}),
				}],
			})
			.unwrap();
		state.watch_onboarding(Id(10));
		assert!(state.onboarding.flow.is_none());
	}

	fn questions(responses: Vec<Id>) -> Form {
		use model::onboarding::{Prompt, PromptOption};
		let option = |id| PromptOption {
			id: Id(id),
			title: "Synthetic option".into(),
			description: None,
			emoji: None,
			emoji_id: None,
			emoji_animated: false,
		};
		let prompt = |id, in_onboarding, options| Prompt {
			id: Id(id),
			title: "Synthetic question".into(),
			kind: 0,
			single_select: true,
			required: true,
			in_onboarding,
			options,
		};
		Form {
			verification: None,
			onboarding: Some(model::onboarding::Onboarding {
				prompts: vec![
					prompt(1, true, vec![option(11), option(12)]),
					prompt(2, false, vec![option(21), option(22)]),
				],
				responses,
			}),
		}
	}

	fn gated(flags: u64) -> State {
		let mut state = State {
			demo: true,
			..State::default()
		};
		state
			.apply_onboarding(Event::Gates {
				snapshot: false,
				gates: vec![GuildGate {
					guild: Id(10),
					features: Some(Features {
						verification: false,
						onboarding: true,
					}),
					member: Some(MemberGate {
						pending: false,
						flags,
					}),
				}],
			})
			.unwrap();
		state
	}

	fn load(state: &mut State, form: Form) -> (bool, bool) {
		let Some(Command::Onboarding {
			guild,
			request,
			action: Action::Load {
				verification,
				onboarding,
			},
		}) = state.load_onboarding()
		else {
			panic!("expected a form load");
		};
		state
			.apply_onboarding(Event::Loaded {
				guild,
				request,
				result: Ok(Box::new(form)),
			})
			.unwrap();
		(verification, onboarding)
	}

	#[test]
	fn completed_member_customize_loads_every_prompt_with_saved_answers() {
		let mut state = gated(COMPLETED_ONBOARDING);
		state.open_channels_roles(Id(10));
		let flow = state.onboarding.flow.as_ref().unwrap();
		assert!(flow.customize && flow.explicit);
		assert_eq!(
			load(&mut state, questions(vec![Id(11), Id(21)])),
			(false, true),
			"questions load after completion; rules only while pending"
		);
		let onboarding = state
			.onboarding
			.flow
			.as_ref()
			.unwrap()
			.form
			.as_ref()
			.unwrap();
		let onboarding = onboarding.onboarding.as_ref().expect("questions kept");
		assert_eq!(
			onboarding.prompts.len(),
			2,
			"customization-only prompt kept"
		);
		assert_eq!(onboarding.responses, [Id(11), Id(21)]);
	}

	#[test]
	fn customize_submits_changed_answers_after_completion_and_stays_open() {
		let mut state = gated(COMPLETED_ONBOARDING);
		state.open_channels_roles(Id(10));
		load(&mut state, questions(vec![Id(11), Id(21)]));
		assert!(
			state
				.submit_onboarding(Submission {
					onboarding: Some(vec![Id(12)]),
					verification: None,
				})
				.is_none(),
			"Customize requires every shown required prompt"
		);
		let Some(Command::Onboarding {
			guild,
			request,
			action: Action::Submit { submission, .. },
		}) = state.submit_onboarding(Submission {
			onboarding: Some(vec![Id(12), Id(22)]),
			verification: None,
		})
		else {
			panic!("expected a customize submission");
		};
		assert_eq!(
			submission.onboarding.as_deref(),
			Some(&[Id(12), Id(22)][..])
		);
		assert!(state.onboarding_command_allowed(guild, request));
		state.close_channels_roles();
		assert!(
			state.onboarding.flow.is_some(),
			"an outstanding write stays admitted"
		);
		state
			.apply_onboarding(Event::Submitted {
				guild,
				request,
				result: Ok(Outcome::Approved),
			})
			.unwrap();
		let flow = state.onboarding.flow.as_ref().expect("page stays open");
		assert!(flow.customize && flow.outcome.is_none() && !flow.submitting);
		let saved = flow.form.as_ref().unwrap().onboarding.as_ref().unwrap();
		assert_eq!(saved.responses, [Id(12), Id(22)]);
		state.close_channels_roles();
		assert!(state.onboarding.flow.is_none());
	}

	#[test]
	fn join_flows_keep_skipping_completed_answers_and_customization_prompts() {
		// A completed member's explicit dialog still has nothing left to answer.
		let mut state = gated(COMPLETED_ONBOARDING);
		state.open_onboarding(Id(10));
		assert!(!state.onboarding.flow.as_ref().unwrap().customize);
		assert_eq!(load(&mut state, questions(Vec::new())), (false, false));
		let flow = state.onboarding.flow.as_ref().unwrap();
		assert!(flow.form.as_ref().is_some_and(Form::is_empty));
		assert!(
			state
				.submit_onboarding(Submission {
					onboarding: Some(vec![Id(11)]),
					verification: None,
				})
				.is_none()
		);
		// An incomplete member answers only join prompts and marks only those as seen.
		let mut state = gated(0);
		state.watch_onboarding(Id(10));
		assert!(!state.onboarding.flow.as_ref().unwrap().customize);
		assert_eq!(load(&mut state, questions(Vec::new())), (false, true));
		let form = state
			.onboarding
			.flow
			.as_ref()
			.unwrap()
			.form
			.clone()
			.unwrap();
		assert_eq!(form.onboarding.as_ref().unwrap().prompts.len(), 1);
		let Some(Command::Onboarding {
			guild,
			request,
			action: Action::Submit { form: sent, .. },
		}) = state.submit_onboarding(Submission {
			onboarding: Some(vec![Id(11)]),
			verification: None,
		})
		else {
			panic!("expected a join submission");
		};
		assert_eq!(*sent, form);
		state
			.apply_onboarding(Event::Submitted {
				guild,
				request,
				result: Ok(Outcome::Approved),
			})
			.unwrap();
		assert!(
			state.onboarding.flow.is_none(),
			"the join gate still closes"
		);
		assert!(!state.onboarding_incomplete(Id(10)));
	}
}
