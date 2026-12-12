//! Synthetic Channels & Roles questions for the demo workspace (guild 10).
//! Handcrafted; never evidence of a live server's onboarding or of Discord compatibility.
use client_core::{Envelope, Event, State, onboarding::Event as OnboardingEvent};
use model::{
	Id,
	onboarding::{
		COMPLETED_ONBOARDING, Features, Form, GuildGate, MemberGate, Onboarding, Prompt,
		PromptOption,
	},
};

/// The demo server whose member already finished onboarding.
pub const ONBOARDING_GUILD: Id = Id(10);

fn option(id: u64, emoji: &str, title: &str, description: Option<&str>) -> PromptOption {
	PromptOption {
		id: Id(id),
		title: title.into(),
		description: description.map(Into::into),
		emoji: Some(emoji.into()),
		emoji_id: None,
		emoji_animated: false,
	}
}

/// Two join questions plus one customization-only question, with saved answers preselected.
pub fn onboarding() -> Onboarding {
	Onboarding {
		prompts: vec![
			Prompt {
				id: Id(9001),
				title: "What brings you here?".into(),
				kind: 0,
				single_select: true,
				required: true,
				in_onboarding: true,
				options: vec![
					option(9101, "🎨", "Design", Some("Mockups, icons and themes")),
					option(9102, "🦀", "Rust", Some("Native code and performance")),
					option(9103, "🎧", "Hanging out", Some("Voice chat and music")),
				],
			},
			Prompt {
				id: Id(9002),
				title: "Pick your topics".into(),
				kind: 0,
				single_select: false,
				required: false,
				in_onboarding: true,
				options: vec![
					option(9201, "📣", "Announcements", Some("Release notes and news")),
					option(9202, "🧪", "Testing", Some("Try preview builds first")),
					option(9203, "🌍", "Translations", Some("Help localize the app")),
					option(9204, "🎮", "Games", None),
				],
			},
			Prompt {
				id: Id(9003),
				title: "Notification style".into(),
				kind: 1,
				single_select: true,
				required: false,
				in_onboarding: false,
				options: vec![
					option(
						9301,
						"🔔",
						"Everything",
						Some("Get pinged for announcements"),
					),
					option(9302, "🌙", "Quiet", Some("Only direct mentions")),
				],
			},
		],
		responses: vec![Id(9102), Id(9201), Id(9202)],
	}
}

/// The offline answer to a Channels & Roles load: questions only, no rules screening.
pub fn onboarding_form() -> Form {
	Form {
		verification: None,
		onboarding: Some(onboarding()),
	}
}

/// Marks the demo member as having completed onboarding in guild 10, so the sidebar offers
/// Channels & Roles and Customize opens with the saved answers.
pub fn seed_onboarding(state: &mut State) {
	state.apply(Envelope {
		generation: state.generation,
		event: Event::Onboarding(OnboardingEvent::Gates {
			snapshot: false,
			gates: vec![GuildGate {
				guild: ONBOARDING_GUILD,
				features: Some(Features {
					verification: false,
					onboarding: true,
				}),
				member: Some(MemberGate {
					pending: false,
					flags: COMPLETED_ONBOARDING,
				}),
			}],
		}),
	});
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn demo_member_has_channels_and_roles_with_valid_saved_answers() {
		let mut state = crate::demo_state();
		seed_onboarding(&mut state);
		assert!(state.has_member_onboarding(ONBOARDING_GUILD));
		assert!(!state.needs_onboarding(ONBOARDING_GUILD));
		let form = onboarding_form();
		assert!(form.valid());
		let questions = form.onboarding.unwrap();
		assert!(questions.complete_for(&questions.responses, true));
		assert_eq!(questions.shown(false).count(), 2);
		assert_eq!(questions.shown(true).count(), 3);
	}
}
