//! Offline rules screening and onboarding fixture; Discord is never contacted.
use client_core::{
	Envelope, Event, State,
	onboarding::{Action, Event as OnboardingEvent},
};
use model::{
	Id,
	onboarding::{Features, Field, FieldKind, Form, GuildGate, MemberGate, Outcome, Verification},
};

fn form() -> Form {
	Form {
		verification: Some(Verification {
			version: None,
			description: Some("A calm synthetic workspace for trying NuSerein offline.".into()),
			fields: vec![Field {
				kind: FieldKind::Terms,
				wire_kind: "TERMS".into(),
				label: "Read and agree to the server rules".into(),
				description: None,
				placeholder: None,
				rules: vec![
					"Be kind and assume good intent.".into(),
					"Keep conversations in the matching channel.".into(),
					"No spam, advertising or unsolicited DMs.".into(),
				],
				choices: Vec::new(),
				required: true,
			}],
		}),
		// The same synthetic questions back the join prompt and Channels & Roles → Customize.
		onboarding: test_support::onboarding_form().onboarding,
	}
}

pub fn execute(guild: Id, request: u64, action: Action) -> Event {
	Event::Onboarding(match action {
		Action::Load {
			verification,
			onboarding,
		} => {
			let mut form = form();
			if verification {
				// A member still behind the rules is a fresh join with nothing answered yet.
				if let Some(questions) = form.onboarding.as_mut() {
					questions.responses.clear();
				}
			} else {
				form.verification = None;
			}
			if !onboarding {
				form.onboarding = None;
			}
			OnboardingEvent::Loaded {
				guild,
				request,
				result: Ok(Box::new(form)),
			}
		}
		Action::Submit { .. } => OnboardingEvent::Submitted {
			guild,
			request,
			result: Ok(Outcome::Approved),
		},
	})
}

/// Marks the first fixture server as freshly joined and still behind its rules.
pub fn open(state: &mut State) {
	let guild = state.guilds[0].id;
	state.apply(Envelope {
		generation: state.generation,
		event: Event::Onboarding(OnboardingEvent::Gates {
			snapshot: false,
			gates: vec![GuildGate {
				guild,
				features: Some(Features {
					verification: true,
					onboarding: true,
				}),
				member: Some(MemberGate {
					pending: true,
					flags: 0,
				}),
			}],
		}),
	});
	if !std::env::args().any(|arg| arg == "--demo-onboarding=closed") {
		state.open_onboarding(guild);
	}
	state.status = "Offline fixture · server onboarding opened at startup";
}
