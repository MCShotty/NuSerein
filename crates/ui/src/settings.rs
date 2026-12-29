//! User settings modal in Discord's layout: a sidebar of pages on the left, the selected page
//! on the right, and a round close control with its Escape hint.
use crate::{MessagingUi, design, i18n::Language, icons};
use client_core::State;
use egui::RichText;
use std::cell::RefCell;

#[cfg(test)]
mod search_tests {
	use super::*;

	#[test]
	fn translated_control_labels_find_their_real_page_and_target() {
		for (language, query, key, page) in [
			(
				Language::French,
				"synchroniser tout le compte",
				"force-sync-account",
				Page::Storage,
			),
			(
				Language::English,
				"start minimized",
				"general-start-minimized",
				Page::General,
			),
			(
				Language::French,
				"fuseau horaire personnalisé",
				"timezone-custom",
				Page::LanguageTime,
			),
			(
				Language::Spanish,
				"zona horaria del sistema",
				"timezone-system",
				Page::LanguageTime,
			),
			(
				Language::English,
				"noise suppression",
				"voice-voice-processing-controls-noise-suppression",
				Page::Voice,
			),
			(
				Language::Spanish,
				"solicitudes de amistad",
				"messaging-permissions-tab-friend-requests",
				Page::MessagingPermissions,
			),
		] {
			let query = query.to_lowercase();
			let target = search_targets(&query, language)
				.find(|target| target.label == key)
				.unwrap();
			assert_eq!(target.page, page);
			let mut settings = Settings {
				query,
				..Default::default()
			};
			settings.refresh_search(language);
			assert!(settings.search_matches_page(page));
		}
		assert_eq!(search_targets("  ", Language::English).count(), 0);
		for target in SEARCH_TARGETS {
			for key in [target.label, target.anchor] {
				for language in Language::ALL {
					assert!(
						!language.text(key).starts_with("Unknown localization key:"),
						"{language:?}: {key}"
					);
				}
			}
		}
	}

	#[test]
	fn typing_preserves_the_current_page_and_drafts_until_a_result_is_activated() {
		fn text_shapes(shape: &egui::Shape, result: &mut Vec<(String, egui::Rect)>) {
			match shape {
				egui::Shape::Text(text) => {
					result.push((text.galley.job.text.clone(), text.visual_bounding_rect()))
				}
				egui::Shape::Vec(shapes) => {
					for shape in shapes {
						text_shapes(shape, result);
					}
				}
				_ => {}
			}
		}
		crate::i18n::set_current(Language::English);
		let ctx = egui::Context::default();
		let mut view = MessagingUi::default();
		view.settings.page = Page::Profile;
		view.settings.timezone_query = "unsaved region".into();
		{
			let mut frame = |events| {
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(520.0, 600.0),
						)),
						focused: true,
						events,
						..Default::default()
					},
					|ui| view.settings_search(ui),
				);
				let mut shapes = Vec::new();
				for shape in &output.shapes {
					text_shapes(&shape.shape, &mut shapes);
				}
				output.drop_without_applying_deltas();
				(
					shapes,
					view.settings.page,
					view.settings.timezone_query.clone(),
				)
			};
			frame(vec![]);
			let click = |point, pressed| {
				vec![
					egui::Event::PointerMoved(point),
					egui::Event::PointerButton {
						pos: point,
						button: egui::PointerButton::Primary,
						pressed,
						modifiers: egui::Modifiers::NONE,
					},
				]
			};
			let search = egui::pos2(25.0, 18.0);
			frame(click(search, true));
			frame(click(search, false));
			let (labels, page_before_activation, draft_before_activation) =
				frame(vec![egui::Event::Text("custom timezone".into())]);
			assert_eq!(
				page_before_activation,
				Page::Profile,
				"typing must not navigate"
			);
			assert_eq!(draft_before_activation, "unsaved region");
			let result = labels
				.iter()
				.find(|(text, _)| text.starts_with("Custom timezone · "))
				.expect("matching translated control result")
				.1
				.center();
			frame(click(result, true));
			frame(click(result, false));
		}
		assert_eq!(view.settings.query, "custom timezone");
		assert_eq!(view.settings.page, Page::LanguageTime);
		assert_eq!(view.settings.search_jump.unwrap().anchor, "timezone-custom");
		assert_eq!(view.settings.timezone_query, "unsaved region");
	}

	#[test]
	fn search_jump_scrolls_to_a_real_control_once_without_activating_it() {
		let ctx = egui::Context::default();
		crate::i18n::set_current(Language::English);
		let target = search_targets("start minimized", Language::English)
			.next()
			.unwrap();
		let mut selected = false;
		let offset = {
			let mut frame = |jump, time| {
				let mut offset = 0.0;
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(400.0, 180.0),
						)),
						time: Some(time),
						..Default::default()
					},
					|ui| {
						offset = egui::ScrollArea::vertical()
							.id_salt("search-jump-test")
							.max_height(100.0)
							.show(ui, |ui| {
								let _scope = SearchScrollScope::new(jump, Language::English);
								ui.add_space(700.0);
								design::switch(ui, target.anchor, None, &mut selected);
								ui.add_space(300.0);
							})
							.state
							.clamped_offset()
							.y;
					},
				);
				output.drop_without_applying_deltas();
				offset
			};
			frame(None, 0.0);
			frame(Some(target), 0.05);
			let mut offset = 0.0;
			for step in 2..30 {
				offset = frame(None, f64::from(step) * 0.05);
			}
			offset
		};
		assert!(
			offset > 500.0,
			"expected control to be scrolled into view, got {offset}"
		);
		assert!(!selected, "search navigation must not activate settings");
		SEARCH_SCROLL_TARGET.with(|slot| assert!(slot.borrow().is_none()));
	}

	#[test]
	fn spanish_search_navigates_after_preferences_load_without_discarding_the_draft() {
		use client_core::{Command, auth::AuthState};
		use model::messaging_permissions::{Change, Snapshot};
		crate::i18n::set_current(Language::Spanish);
		let ctx = egui::Context::default();
		let mut view = MessagingUi::default();
		let mut state = test_support::demo_state();
		state.demo = false;
		state.auth = AuthState::Authenticated;
		state.gateway_connected = true;
		state.messaging_permissions.draft = Some(Change::Everyone(false));
		view.language = Language::Spanish;
		view.settings.open = true;
		view.settings.page = Page::Profile;
		view.settings.query = "solicitudes de amistad".into();
		let target = search_targets(&view.settings.query, view.language)
			.find(|target| target.label == "messaging-permissions-tab-friend-requests")
			.unwrap();
		view.activate_search_target(target);
		let mut commands = Vec::new();
		let input = |time| egui::RawInput {
			screen_rect: Some(egui::Rect::from_min_size(
				egui::Pos2::ZERO,
				egui::vec2(900.0, 500.0),
			)),
			focused: true,
			time: Some(time),
			..Default::default()
		};
		ctx.run_ui(input(0.0), |ui| {
			view.show_settings(ui.ctx(), &mut state, &mut commands)
		})
		.drop_without_applying_deltas();
		assert_eq!(view.settings.page, Page::MessagingPermissions);
		assert!(
			view.settings.messaging_permissions.jump
				== Some(crate::messaging_permissions::Tab::FriendRequests)
		);
		assert_eq!(
			state.messaging_permissions.draft,
			Some(Change::Everyone(false))
		);
		let request = commands
			.iter()
			.find_map(|command| match command {
				Command::MessagingPermissions {
					request,
					change: None,
				} => Some(*request),
				_ => None,
			})
			.expect("search navigates through the existing preferences read");
		assert!(commands.iter().all(|command| !matches!(
			command,
			Command::MessagingPermissions {
				change: Some(_),
				..
			}
		)));
		state.apply_messaging_permissions(request, Ok(Snapshot::default()));
		let heading = Language::Spanish.text("messaging-permissions-heading-friend-requests");
		let mut visible = false;
		for step in 1..=30 {
			let output = ctx.run_ui(input(f64::from(step) * 0.05), |ui| {
				view.show_settings(ui.ctx(), &mut state, &mut commands)
			});
			for clipped in &output.shapes {
				if let egui::Shape::Text(text) = &clipped.shape
					&& text.galley.job.text == heading
					&& clipped.clip_rect.intersects(text.visual_bounding_rect())
				{
					visible = true;
				}
			}
			output.drop_without_applying_deltas();
			if visible {
				break;
			}
		}
		assert!(
			visible,
			"the translated target should scroll into the actual settings viewport"
		);
		assert_eq!(
			state.messaging_permissions.draft,
			Some(Change::Everyone(false))
		);
		assert_eq!(
			state
				.messaging_permissions
				.snapshot
				.as_ref()
				.unwrap()
				.friend_source_flags,
			Snapshot::default().friend_source_flags
		);
		assert!(commands.iter().all(|command| !matches!(
			command,
			Command::MessagingPermissions {
				change: Some(_),
				..
			}
		)));
		crate::i18n::set_current(Language::English);
	}

	#[test]
	fn manual_content_interaction_cancels_a_pending_search_jump() {
		let ctx = egui::Context::default();
		let mut view = MessagingUi::default();
		view.settings.search_jump =
			Some(target(Page::Profile, "profile-edit-form-profile-picture"));
		view.settings.messaging_permissions.jump =
			Some(crate::messaging_permissions::Tab::FriendRequests);
		let point = egui::pos2(50.0, 50.0);
		ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(200.0, 180.0),
				)),
				events: vec![
					egui::Event::PointerMoved(point),
					egui::Event::PointerButton {
						pos: point,
						button: egui::PointerButton::Primary,
						pressed: true,
						modifiers: egui::Modifiers::NONE,
					},
				],
				..Default::default()
			},
			|ui| view.cancel_search_jump_on_content_interaction(ui),
		)
		.drop_without_applying_deltas();
		assert!(view.settings.search_jump.is_none());
		assert!(view.settings.messaging_permissions.jump.is_none());
	}

	#[test]
	fn indexed_settings_anchors_reach_their_production_controls() {
		crate::i18n::set_current(Language::English);
		for &target in SEARCH_TARGETS {
			let ctx = egui::Context::default();
			let mut view = MessagingUi::default();
			let mut state = test_support::demo_state();
			state.messaging_permissions.snapshot =
				Some(model::messaging_permissions::Snapshot::default());
			view.settings.open = true;
			view.activate_search_target(target);
			if target.page == Page::Profile {
				state.own_profile.loading = true;
			}
			let mut commands = Vec::new();
			let mut frame = |view: &mut MessagingUi, state: &mut State| {
				ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(1000.0, 650.0),
						)),
						..Default::default()
					},
					|ui| view.show_settings(ui.ctx(), state, &mut commands),
				)
				.drop_without_applying_deltas();
			};
			frame(&mut view, &mut state);
			if target.page == Page::Profile {
				assert_eq!(
					view.settings.search_jump,
					Some(target),
					"profile target must survive loading"
				);
				state.own_profile.loading = false;
				state.own_profile.data = Some(crate::profiles::synthetic(
					state.user.as_ref().unwrap(),
					None,
				));
				frame(&mut view, &mut state);
			}
			if target.page == Page::MessagingPermissions {
				assert!(
					view.settings.messaging_permissions.jump.is_some(),
					"missing tab jump for {target:?}"
				);
				frame(&mut view, &mut state);
				assert!(
					view.settings.messaging_permissions.jump.is_none(),
					"tab heading not found for {target:?}"
				);
			} else {
				// The first modal pass measures an invisible area; navigation must survive it.
				if view.settings.search_jump.is_some() {
					frame(&mut view, &mut state);
				}
				assert!(
					view.settings.search_jump.is_none(),
					"no production control found for {target:?}"
				);
			}
		}
	}

	#[test]
	fn tiny_settings_modal_keeps_its_accessible_close_button_on_screen() {
		crate::i18n::set_current(Language::English);
		for size in [egui::vec2(200.0, 180.0), egui::vec2(250.0, 260.0)] {
			let ctx = egui::Context::default();
			ctx.enable_accesskit();
			let mut view = MessagingUi::default();
			let mut state = test_support::demo_state();
			view.settings.open = true;
			let input = |events| egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
				focused: true,
				events,
				..Default::default()
			};
			let label = Language::English.text("settings-close-control-close-settings-esc");
			let mut bounds = None;
			for _ in 0..8 {
				let output = ctx.run_ui(input(vec![]), |ui| {
					view.show_settings(ui.ctx(), &mut state, &mut Vec::new())
				});
				if let Some(update) = output.platform_output.accesskit_update.as_ref() {
					bounds = bounds.or_else(|| {
						update.nodes.iter().find_map(|(_, node)| {
							(node.label() == Some(label.as_str()))
								.then(|| node.bounds())
								.flatten()
						})
					});
				}
				output.drop_without_applying_deltas();
			}
			let bounds = bounds.expect("close button retains an accessible label");
			assert!(
				bounds.x0 >= 0.0
					&& bounds.y0 >= 0.0
					&& bounds.x1 <= f64::from(size.x)
					&& bounds.y1 <= f64::from(size.y),
				"close bounds {bounds:?}, viewport {size:?}"
			);
			let point = egui::pos2(
				((bounds.x0 + bounds.x1) * 0.5) as f32,
				((bounds.y0 + bounds.y1) * 0.5) as f32,
			);
			for pressed in [true, false] {
				ctx.run_ui(
					input(vec![
						egui::Event::PointerMoved(point),
						egui::Event::PointerButton {
							pos: point,
							button: egui::PointerButton::Primary,
							pressed,
							modifiers: egui::Modifiers::NONE,
						},
					]),
					|ui| view.show_settings(ui.ctx(), &mut state, &mut Vec::new()),
				)
				.drop_without_applying_deltas();
			}
			assert!(!view.settings.open, "close remains usable in {size:?}");
		}
	}

	#[test]
	fn tiny_settings_modal_supports_keyboard_close_and_scrolls_to_a_control() {
		crate::i18n::set_current(Language::English);
		let ctx = egui::Context::default();
		ctx.enable_accesskit();
		let mut view = MessagingUi::default();
		let mut state = test_support::demo_state();
		view.settings.open = true;
		let input = |time, events| egui::RawInput {
			screen_rect: Some(egui::Rect::from_min_size(
				egui::Pos2::ZERO,
				egui::vec2(200.0, 180.0),
			)),
			focused: true,
			time: Some(time),
			events,
			..Default::default()
		};
		view.activate_search_target(target(
			Page::Storage,
			"settings-storage-page-plaintext-login",
		));
		let label = Language::English.text("settings-storage-page-plaintext-login");
		let mut visible = false;
		let mut geometry = None;
		let mut close_id = None;
		for step in 0..30 {
			let output = ctx.run_ui(input(f64::from(step) * 0.05, vec![]), |ui| {
				view.show_settings(ui.ctx(), &mut state, &mut Vec::new());
			});
			if let Some(update) = output.platform_output.accesskit_update.as_ref() {
				let close = Language::English.text("settings-close-control-close-settings-esc");
				if let Some((id, _)) = update
					.nodes
					.iter()
					.find(|(_, node)| node.label() == Some(close.as_str()))
				{
					close_id = Some(*id);
				}
			}
			for clipped in &output.shapes {
				if let egui::Shape::Text(text) = &clipped.shape
					&& text.galley.job.text == label
				{
					geometry = Some((text.visual_bounding_rect(), clipped.clip_rect));
					visible |= clipped.clip_rect.intersects(text.visual_bounding_rect());
				}
			}
			output.drop_without_applying_deltas();
		}
		assert!(
			visible,
			"search target should be scrollable within the tiny modal: {geometry:?}"
		);
		let close_id = close_id.expect("close is exposed to accessibility");
		let key = |key, pressed| egui::Event::Key {
			key,
			physical_key: None,
			pressed,
			repeat: false,
			modifiers: egui::Modifiers::NONE,
		};
		let mut focused = false;
		for step in 30..94 {
			ctx.run_ui(
				input(
					f64::from(step) * 0.05,
					vec![key(egui::Key::Tab, true), key(egui::Key::Tab, false)],
				),
				|ui| {
					view.show_settings(ui.ctx(), &mut state, &mut Vec::new());
				},
			)
			.drop_without_applying_deltas();
			if ctx.memory(|memory| memory.focused().map(|id| id.accesskit_id()) == Some(close_id)) {
				focused = true;
				break;
			}
		}
		assert!(focused, "keyboard navigation reaches the close button");
		ctx.run_ui(
			input(
				5.0,
				vec![key(egui::Key::Enter, true), key(egui::Key::Enter, false)],
			),
			|ui| {
				view.show_settings(ui.ctx(), &mut state, &mut Vec::new());
			},
		)
		.drop_without_applying_deltas();
		assert!(!view.settings.open, "keyboard activation closes settings");
	}
}

#[cfg(test)]
mod clock_tests {
	#[test]
	fn settled_language_page_wakes_at_the_next_minute_and_suspends_its_timer_when_minimized() {
		let ctx = egui::Context::default();
		let _zone = crate::local_time::pin_timezone("UTC");
		let _now =
			crate::local_time::pin_now(time::OffsetDateTime::from_unix_timestamp(30).unwrap());
		let mut app = crate::MessagingUi::default();
		let mut frame = |minimized| {
			let mut input = egui::RawInput::default();
			input
				.viewports
				.get_mut(&egui::ViewportId::ROOT)
				.unwrap()
				.minimized = Some(minimized);
			let output = ctx.run_ui(input, |ui| app.language_time_settings(ui));
			let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
			output.drop_without_applying_deltas();
			delay
		};
		for _ in 0..3 {
			frame(false);
		}
		assert_eq!(frame(false), std::time::Duration::from_secs(30));
		for _ in 0..3 {
			frame(true);
		}
		assert_eq!(frame(true), std::time::Duration::MAX);
	}
}

#[derive(Default)]
pub(super) struct Settings {
	pub open: bool,
	page: Page,
	query: String,
	search_jump: Option<SearchTarget>,
	search_cache: Option<(Language, String)>,
	search_results: Vec<SearchResult>,
	search_pages: u32,
	language_time_format: Option<(model::TimeFormat, Language, model::TimeZonePreference)>,
	timezone_query: String,
	timezone_filter: Option<String>,
	timezone_matches: Vec<usize>,
	timezone_fixed: String,
	timezone_fixed_for: Option<i16>,
	custom_timezone: Option<model::TimeZonePreference>,
	clock_preview: Option<(i64, u64, String, String)>,
	pub(super) editor: crate::profile_edit::Editor,
	pub(super) server_editor: crate::server_profile::Editor,
	pub(super) account: crate::account_settings::AccountUi,
	pub(super) authorized_apps: crate::authorized_apps::AuthorizedAppsUi,
	pub(super) devices: crate::devices::DevicesUi,
	pub(super) owned_cosmetics: crate::owned_cosmetics::Navigation,
	server_profile: bool,
	ime_active: bool,
	pub(super) notifications: crate::notification_settings::Navigation,
	pub(super) messaging_permissions: crate::messaging_permissions::Navigation,
	pub(super) games: crate::registered_games::Page,
	confirm_clear_cache: bool,
}

impl Settings {
	pub(crate) fn open_server_profile(
		&mut self,
		state: &mut State,
		guild: model::Id,
		commands: &mut Vec<client_core::Command>,
	) {
		self.open = true;
		self.page = Page::Profile;
		self.server_profile = true;
		self.server_editor.open_guild(state, guild, commands);
	}
	pub(crate) fn open_server_privacy(&mut self, guild: model::Id) {
		self.open = true;
		self.page = Page::MessagingPermissions;
		self.messaging_permissions.guild = Some(guild);
		self.messaging_permissions.jump = Some(crate::messaging_permissions::Tab::DirectMessages);
	}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
	Account,
	Profile,
	AuthorizedApps,
	Devices,
	General,
	#[default]
	Appearance,
	Chat,
	MessagingPermissions,
	Privacy,
	ContentFilters,
	Connections,
	Accessibility,
	Notifications,
	StreamerMode,
	/// Discord's Registered Games: activity sharing, the current game and Added Games.
	Activity,
	Voice,
	Keybinds,
	/// Display language and clock style.
	LanguageTime,
	Storage,
	Updates,
	Extensions,
	Themes,
}
impl Page {
	fn all() -> impl Iterator<Item = Self> {
		Self::SECTIONS
			.iter()
			.flat_map(|(_, pages)| pages.iter().copied())
	}
	/// Sidebar sections: account-level choices first, then how this app looks and behaves,
	/// then community add-ons.
	const SECTIONS: [(&'static str, &'static [Self]); 3] = [
		(
			"section-user",
			&[
				Self::Account,
				Self::Profile,
				Self::MessagingPermissions,
				Self::Privacy,
				Self::ContentFilters,
				Self::Connections,
				Self::AuthorizedApps,
				Self::Devices,
				Self::Storage,
			],
		),
		(
			"section-app",
			&[
				Self::Appearance,
				Self::Chat,
				Self::Notifications,
				Self::Voice,
				Self::Keybinds,
				Self::Accessibility,
				Self::StreamerMode,
				Self::Activity,
				Self::LanguageTime,
				Self::General,
				Self::Updates,
			],
		),
		("section-customization", &[Self::Themes, Self::Extensions]),
	];
	fn label_key(self) -> &'static str {
		match self {
			Self::Account => "page-account",
			Self::Profile => "page-profile",
			Self::AuthorizedApps => "page-authorized-apps",
			Self::Devices => "page-devices",
			Self::General => "page-general",
			Self::LanguageTime => "page-language-time",
			Self::Appearance => "page-appearance",
			Self::Chat => "page-chat",
			Self::MessagingPermissions => "page-messaging-permissions",
			Self::Privacy => "page-privacy",
			Self::ContentFilters => "page-content-filters",
			Self::Connections => "page-connections",
			Self::Accessibility => "page-accessibility",
			Self::Notifications => "page-notifications",
			Self::StreamerMode => "page-streamer-mode",
			Self::Activity => "page-registered-games",
			Self::Voice => "page-voice",
			Self::Keybinds => "page-keybinds",
			Self::Storage => "page-storage",
			Self::Updates => "page-updates",
			Self::Extensions => "page-extensions",
			Self::Themes => "page-themes",
		}
	}
	fn label(self, language: Language) -> String {
		language.text(self.label_key())
	}
	fn description_key(self) -> &'static str {
		match self {
			Self::Account => "description-account",
			Self::Profile => "description-profile",
			Self::AuthorizedApps => "description-authorized-apps",
			Self::Devices => "description-devices",
			Self::General => "description-general",
			Self::LanguageTime => "description-language-time",
			Self::Appearance => "description-appearance",
			Self::Chat => "description-chat",
			Self::MessagingPermissions => "description-messaging-permissions",
			Self::Privacy => "description-privacy",
			Self::ContentFilters => "description-content-filters",
			Self::Connections => "description-connections",
			Self::Accessibility => "description-accessibility",
			Self::Notifications => "description-notifications",
			Self::StreamerMode => "description-streamer-mode",
			Self::Activity => "description-registered-games",
			Self::Voice => "description-voice",
			Self::Keybinds => "description-keybinds",
			Self::Storage => "description-storage",
			Self::Updates => "description-updates",
			Self::Extensions => "description-extensions",
			Self::Themes => "description-themes",
		}
	}
	fn description(self, language: Language) -> String {
		language.text(self.description_key())
	}
	fn matches(self, query: &str, language: Language) -> bool {
		if query.trim().is_empty() {
			return true;
		}
		let keywords = match self {
			Self::Account => {
				"my account username email phone mfa security subscription billing profile logout"
			}
			Self::AuthorizedApps => {
				"authorized apps oauth2 third party tokens scopes permissions deauthorize revoke"
			}
			Self::Devices => {
				"devices active sessions login logout remote current device security location"
			}
			Self::StreamerMode => {
				"streamer mode obs streamlabs xsplit broadcast hide personal info invite links sounds notifications"
			}
			Self::Privacy => {
				"profile privacy audience friends local time data safety warnings training"
			}
			Self::ContentFilters => {
				"content filters sensitive graphic gore self harm blur block profanity slurs sexual"
			}
			Self::Connections => {
				"connections connected accounts spotify github twitch oauth display profile sync activity disconnect"
			}
			Self::Accessibility => {
				"accessibility keyboard reading zoom compact motion animations smooth scrolling saturation role colors underline links sticker emoji reduced motion"
			}
			Self::Profile => {
				"profile edit server nickname avatar banner theme display name about me bio pronouns color colour cosmetics owned equip decoration effect nameplate frame server tag clan crop"
			}
			Self::General => {
				"general windows macos linux login menu bar startup autostart automatically open minimized minimize close tray background title bar caption window buttons decorations borderless tiling graphics gpu adapter render discrete integrated hardware acceleration performance battery auto idle inactivity"
			}
			Self::Appearance => {
				"appearance customization font typography import ttf otf primary accent hex window effects transparency blur theme dark light system mode zoom scale layout sidebar width people members member list reset colour color preset density chat font size group spacing saturation role colors underline links"
			}
			Self::Chat => {
				"chat messages media reading animate animated gifs autoplay hide image links confirm confirmation external browser smooth scrolling scroll speed motion trackpad wheel hidden channels channel list reset emoji emojis nitro fake suggestions autocomplete locked emoticons chat box automatically convert embeds reactions spoilers"
			}
			Self::MessagingPermissions => {
				"messaging permissions spam filters direct messages dm friend requests personalized connected games"
			}
			Self::Notifications => {
				"notifications desktop system alerts overview sounds badges message ring hide preview taskbar flash dock bounce friend online tts text to speech rate"
			}
			Self::Activity => {
				"game activity playing osu status presence sharing registered games added current game detection detected process program executable rename wrong add hide last played"
			}
			Self::Voice => {
				"voice video camera preview audio microphone speakers devices volume gain noise suppression push to talk"
			}
			Self::LanguageTime => {
				"language time clock 12 hour 24 hour am pm format locale translation timezone time zone utc daylight saving region offset"
			}
			Self::Storage => {
				"data privacy local storage clear cache drafts credentials force sync synchronization server account roles members history"
			}
			Self::Updates => {
				"updates auto update release channel production stable nightly download restart version check diagnostics issue bug system info debug"
			}
			Self::Keybinds => {
				"system keybinds keyboard shortcuts custom default formatting navigation"
			}
			Self::Extensions => "extensions plugins shop store catalog import community tools",
			Self::Themes => "themes shop store catalog import community appearance colors",
		};
		keywords.contains(query)
			|| self.label(language).to_lowercase().contains(query)
			|| self.description(language).to_lowercase().contains(query)
	}
}

/// An existing setting and the rendered control or section to reveal. A section target is
/// used when the control requires a different mode; searching never changes that mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SearchTarget {
	page: Page,
	label: &'static str,
	anchor: &'static str,
}

struct SearchResult {
	target: SearchTarget,
	label: String,
}

impl SearchTarget {
	fn matches(self, query: &str, language: Language) -> bool {
		let label = language.text(self.label).to_lowercase();
		query.split_whitespace().all(|word| label.contains(word))
	}
}

const fn target(page: Page, label: &'static str) -> SearchTarget {
	SearchTarget {
		page,
		label,
		anchor: label,
	}
}

const fn section_target(page: Page, label: &'static str, anchor: &'static str) -> SearchTarget {
	SearchTarget {
		page,
		label,
		anchor,
	}
}

const SEARCH_TARGETS: &[SearchTarget] = &[
	target(Page::Profile, "profile-edit-form-profile-picture"),
	target(Page::MessagingPermissions, "messaging-permissions-tab-spam"),
	target(
		Page::MessagingPermissions,
		"messaging-permissions-tab-direct-messages",
	),
	target(
		Page::MessagingPermissions,
		"messaging-permissions-tab-friend-requests",
	),
	target(
		Page::MessagingPermissions,
		"messaging-permissions-tab-connected-games",
	),
	target(Page::LanguageTime, "language-label"),
	target(Page::LanguageTime, "time-format-group"),
	target(Page::LanguageTime, "time-format-12-hour"),
	target(Page::LanguageTime, "time-format-24-hour"),
	target(Page::LanguageTime, "timezone-system"),
	target(Page::LanguageTime, "timezone-custom"),
	section_target(Page::LanguageTime, "timezone-region", "timezone-custom"),
	section_target(Page::LanguageTime, "timezone-fixed", "timezone-custom"),
	target(Page::General, "general-open-at-startup"),
	target(Page::General, "general-start-minimized"),
	#[cfg(target_os = "linux")]
	target(Page::General, "general-hide-decorations"),
	#[cfg(any(target_os = "windows", target_os = "macos"))]
	target(Page::General, "general-hide-title-bar"),
	#[cfg(target_os = "macos")]
	target(Page::General, "general-keep-menu-bar"),
	#[cfg(not(target_os = "macos"))]
	target(Page::General, "general-keep-system-tray"),
	target(Page::General, "general-render-with"),
	target(
		Page::Appearance,
		"settings-appearance-settings-primary-color",
	),
	target(
		Page::Appearance,
		"settings-appearance-settings-transparency-blur",
	),
	target(Page::Appearance, "settings-cosmetics-decorations"),
	target(Page::Appearance, "settings-cosmetics-nameplates"),
	target(Page::Appearance, "settings-cosmetics-effects"),
	target(Page::Appearance, "settings-cosmetics-frames"),
	target(Page::Appearance, "settings-cosmetics-name-styles"),
	target(Page::Appearance, "reading-zoom-row-zoom"),
	target(Page::Appearance, "reading-layout-settings-sidebar-width"),
	target(
		Page::Appearance,
		"reading-layout-settings-show-people-in-servers",
	),
	target(
		Page::Appearance,
		"reading-layout-settings-show-people-in-direct-messages",
	),
	target(Page::Chat, "settings-convert-emoticons"),
	target(Page::Chat, "settings-preload-on-hover"),
	target(Page::Chat, "settings-chat-settings-suggest-nitro-emojis"),
	target(Page::Chat, "reading-chat-reading-settings-animate-gifs"),
	target(
		Page::Chat,
		"reading-chat-reading-settings-hide-image-and-gif-links",
	),
	target(
		Page::Chat,
		"reading-chat-reading-settings-compact-message-spacing",
	),
	target(Page::Chat, "reading-double-click-reaction"),
	target(
		Page::Chat,
		"reading-chat-reading-settings-confirm-before-opening-links",
	),
	target(Page::Chat, "reading-chat-reading-settings-smooth-scrolling"),
	target(Page::Chat, "reading-chat-reading-settings-scrolling-speed"),
	target(Page::Accessibility, "reading-zoom-row-zoom"),
	target(
		Page::Accessibility,
		"reading-chat-reading-settings-compact-message-spacing",
	),
	target(Page::Accessibility, "accessibility-reduce-interface-motion"),
	target(Page::Accessibility, "accessibility-animate-artwork"),
	target(
		Page::Accessibility,
		"reading-chat-reading-settings-smooth-scrolling",
	),
	target(
		Page::Accessibility,
		"reading-chat-reading-settings-scrolling-speed",
	),
	target(Page::Storage, "force-sync-account"),
	target(Page::Storage, "settings-storage-page-clear-cache"),
	target(Page::Storage, "settings-storage-page-plaintext-login"),
	target(Page::Storage, "settings-image-cache-media"),
	target(Page::Storage, "settings-image-cache-artwork"),
	target(Page::Storage, "settings-image-cache-retention"),
	target(Page::Updates, "updates-update-settings-auto-update"),
	target(Page::Updates, "updates-update-settings-release-channel"),
	target(Page::Keybinds, "keybinds-show-voice-enable-global-keybinds"),
	target(
		Page::Activity,
		"settings-activity-settings-share-game-activity",
	),
	target(
		Page::Notifications,
		"notification-settings-notification-settings-enable-desktop-notifications",
	),
	target(
		Page::Notifications,
		"notification-settings-notification-settings-sound-volume",
	),
	target(
		Page::Notifications,
		"notification-settings-notification-settings-disable-all-notification-sounds",
	),
	target(
		Page::Notifications,
		"notification-settings-notification-settings-enable-unread-message-badge",
	),
	section_target(
		Page::Voice,
		"voice-voice-audio-controls-microphone",
		"voice-voice-settings-content-devices-levels",
	),
	section_target(
		Page::Voice,
		"voice-voice-audio-controls-speakers",
		"voice-voice-settings-content-devices-levels",
	),
	section_target(
		Page::Voice,
		"voice-voice-processing-controls-noise-suppression",
		"voice-voice-settings-content-voice-processing",
	),
	target(Page::Voice, "voice-voice-processing-controls-push-to-talk"),
	target(Page::Voice, "voice-voice-settings-content-camera"),
	section_target(
		Page::Voice,
		"voice-disable-incoming-cameras",
		"voice-voice-settings-content-camera",
	),
	section_target(
		Page::Voice,
		"voice-disable-local-camera",
		"voice-voice-settings-content-camera",
	),
	section_target(
		Page::Voice,
		"voice-auto-pip",
		"voice-voice-settings-content-camera",
	),
	target(Page::Voice, "voice-soundboard-global-entrance"),
	target(Page::Voice, "voice-video-settings-title"),
	target(Page::StreamerMode, "streamer-mode-enable"),
	target(Page::StreamerMode, "streamer-mode-auto-detect"),
	target(Page::StreamerMode, "streamer-mode-hide-personal"),
	target(Page::StreamerMode, "streamer-mode-hide-invites"),
	target(Page::StreamerMode, "streamer-mode-disable-sounds"),
	target(Page::StreamerMode, "streamer-mode-disable-notifications"),
	target(Page::General, "auto-idle-label"),
	target(Page::Appearance, "appearance-chat-font-size"),
	target(Page::Appearance, "appearance-group-spacing"),
	target(Page::Appearance, "appearance-ui-density"),
	target(Page::Appearance, "appearance-color-saturation"),
	target(Page::Appearance, "appearance-role-color-mode"),
	target(Page::Appearance, "appearance-always-underline-links"),
	target(Page::Accessibility, "accessibility-sync-os-reduced-motion"),
	target(Page::Accessibility, "accessibility-emoji-animation"),
	target(Page::Accessibility, "accessibility-sticker-animation"),
	target(Page::Chat, "chat-show-uploaded-media"),
	target(Page::Chat, "chat-show-linked-images"),
	target(Page::Chat, "chat-show-embeds"),
	target(Page::Chat, "chat-show-reactions"),
	target(Page::Chat, "chat-spoiler-policy"),
	target(Page::Notifications, "notification-hide-preview"),
	target(Page::Notifications, "notification-taskbar-flash"),
	target(Page::Notifications, "notification-friend-online"),
	target(Page::Notifications, "notification-tts-rate"),
	target(Page::Notifications, "notification-tts-scope"),
];

fn search_targets(query: &str, language: Language) -> impl Iterator<Item = SearchTarget> + '_ {
	let query = query.trim();
	SEARCH_TARGETS
		.iter()
		.copied()
		.filter(move |target| !query.is_empty() && target.matches(query, language))
}

impl Settings {
	fn refresh_search(&mut self, language: Language) {
		let raw_query = self.query.trim();
		if self
			.search_cache
			.as_ref()
			.is_some_and(|(cached_language, cached_query)| {
				*cached_language == language && cached_query.as_str() == raw_query
			}) {
			return;
		}
		let query = raw_query.to_lowercase();
		self.search_results = search_targets(&query, language)
			.map(|target| SearchResult {
				target,
				label: format!(
					"{} · {}",
					language.text(target.label),
					target.page.label(language)
				),
			})
			.collect();
		self.search_pages = 0;
		for page in Page::all() {
			if page.matches(&query, language)
				|| self
					.search_results
					.iter()
					.any(|result| result.target.page == page)
			{
				self.search_pages |= 1u32 << page as u8;
			}
		}
		self.search_cache = Some((language, raw_query.to_owned()));
	}

	fn search_matches_page(&self, page: Page) -> bool {
		self.search_pages & (1u32 << page as u8) != 0
	}
}

// The target exists only while painting the selected settings page. A scoped, thread-local slot
// avoids locking or allocating for ordinary settings controls and cannot affect another window.
thread_local! {
	static SEARCH_SCROLL_TARGET: RefCell<Option<(&'static str, String)>> = const { RefCell::new(None) };
}

struct SearchScrollScope(Option<(&'static str, String)>);
impl SearchScrollScope {
	fn new(target: Option<SearchTarget>, language: Language) -> Self {
		let previous = SEARCH_SCROLL_TARGET.with(|slot| {
			slot.replace(target.map(|target| (target.anchor, language.text(target.anchor))))
		});
		Self(previous)
	}

	fn revealed(&self) -> bool {
		SEARCH_SCROLL_TARGET.with(|slot| slot.borrow().is_none())
	}
}
impl Drop for SearchScrollScope {
	fn drop(&mut self) {
		SEARCH_SCROLL_TARGET.with(|slot| {
			slot.replace(self.0.take());
		});
	}
}

/// Reveal the matching real control without activating it or changing its value.
pub(super) fn reveal_search_target(ui: &mut egui::Ui, label: &str) {
	let matched = SEARCH_SCROLL_TARGET.with(|slot| {
		slot.borrow()
			.as_ref()
			.is_some_and(|(key, translated)| label == *key || label == translated)
	});
	if matched {
		if ui.is_sizing_pass() {
			// A newly opened Area first measures invisibly; keep the request until its
			// geometry is real rather than scrolling against provisional coordinates.
			ui.ctx().request_repaint();
			return;
		}
		SEARCH_SCROLL_TARGET.with(|slot| {
			slot.borrow_mut().take();
		});
		ui.scroll_to_rect(
			egui::Rect::from_min_size(ui.cursor().min, egui::vec2(1.0, 48.0)),
			Some(egui::Align::Min),
		);
	}
}

fn gpu_label(language: Language, preference: model::GpuPreference) -> String {
	language.text(match preference {
		model::GpuPreference::Automatic => "gpu-automatic",
		model::GpuPreference::HighPerformance => "gpu-high-performance",
		model::GpuPreference::PowerSaving => "gpu-power-saving",
	})
}

fn gpu_description(language: Language, preference: model::GpuPreference) -> String {
	language.text(match preference {
		model::GpuPreference::Automatic => "gpu-automatic-description",
		model::GpuPreference::HighPerformance => "gpu-high-performance-description",
		model::GpuPreference::PowerSaving => "gpu-power-saving-description",
	})
}

fn auto_idle_label(language: Language, minutes: u16) -> String {
	language.text(match minutes {
		5 => "auto-idle-5",
		10 => "auto-idle-10",
		15 => "auto-idle-15",
		30 => "auto-idle-30",
		_ => "auto-idle-off",
	})
}

fn density_label(density: model::UiDensity) -> String {
	crate::i18n::translate(match density {
		model::UiDensity::Compact => "appearance-density-compact",
		model::UiDensity::Default => "appearance-density-default",
		model::UiDensity::Spacious => "appearance-density-spacious",
	})
}

fn spoiler_policy_label(policy: model::SpoilerPolicy) -> String {
	crate::i18n::translate(match policy {
		model::SpoilerPolicy::OnClick => "chat-spoiler-on-click",
		model::SpoilerPolicy::ModeratedServers => "chat-spoiler-moderated",
		model::SpoilerPolicy::Always => "chat-spoiler-always",
	})
}

impl MessagingUi {
	pub(super) fn open_extension_settings(&mut self, view: extensions::AppView) {
		self.settings.page = match view {
			extensions::AppView::Settings => Page::General,
			extensions::AppView::Account => Page::Account,
			extensions::AppView::ProfileSettings => Page::Profile,
			extensions::AppView::Appearance => Page::Appearance,
			extensions::AppView::MessagingPermissions => Page::MessagingPermissions,
			extensions::AppView::Notifications => Page::Notifications,
			extensions::AppView::Activity => Page::Activity,
			extensions::AppView::Extensions => Page::Extensions,
			extensions::AppView::Themes => Page::Themes,
			extensions::AppView::VoiceSettings => Page::Voice,
			extensions::AppView::Keybinds => Page::Keybinds,
			extensions::AppView::Storage => Page::Storage,
			extensions::AppView::Updates => Page::Updates,
			_ => return,
		};
		self.settings.query.clear();
		self.settings.open = true;
	}

	pub(super) fn theme_preview_navigation(&mut self, ui: &mut egui::Ui) {
		if self.extensions.begin_gallery_preview(ui.ctx()) {
			self.settings.open = false;
		}
		if self.settings.open {
			self.extensions.stop_theme_preview(ui.ctx());
		} else if self.extensions.theme_preview_bar(
			ui,
			if self.shows_title_bar() {
				design::TRAFFIC_LIGHT_INSET
			} else {
				0.0
			},
		) {
			self.settings.open = true;
			self.settings.page = Page::Themes;
			self.settings.query.clear();
		}
	}
	/// Opens settings on the last viewed page, as the macOS Settings menu item does.
	pub fn open_settings(&mut self) {
		self.settings.open = true;
	}
	pub fn open_update_settings(&mut self) {
		self.settings.open = true;
		self.settings.page = Page::Updates;
		self.settings.query.clear();
	}

	pub fn open_keybinds_settings(&mut self) {
		self.settings.open = true;
		self.settings.page = Page::Keybinds;
		self.settings.query.clear();
	}

	pub fn open_streamer_mode_settings(&mut self) {
		self.settings.open = true;
		self.settings.page = Page::StreamerMode;
		self.settings.query.clear();
	}

	pub(super) fn keybinds_shortcut(&mut self, ctx: &egui::Context) {
		let settings_layer = user_settings_modal_layer();
		let shortcuts_layer = shortcuts_modal_layer();
		if !self.server_settings.is_open()
			&& !self.switcher.is_open()
			&& self.keybind_capture.is_none()
			&& !self.ime_active
			&& !egui::Popup::is_any_open(ctx)
			&& ctx.memory(|memory| {
				memory.top_modal_layer().is_none()
					|| memory.top_modal_layer() == Some(settings_layer)
					|| (self.shortcuts_modal_open
						&& memory.top_modal_layer() == Some(shortcuts_layer))
			}) && ctx.input(|input| {
			input.focused
				&& !input
					.events
					.iter()
					.any(|event| matches!(event, egui::Event::Ime(_)))
		}) && ctx.input_mut(|input| {
			crate::keybinds::pressed(
				input,
				self.keybinds.chord(model::KeybindAction::ShowShortcuts),
			)
		}) {
			self.shortcuts_modal_open = !self.shortcuts_modal_open;
		}
	}

	pub fn extension_settings_page(&self) -> Option<extensions::ExtensionKind> {
		if !self.settings.open {
			return None;
		}
		match self.settings.page {
			Page::Themes => Some(extensions::ExtensionKind::Theme),
			Page::Extensions => Some(extensions::ExtensionKind::Plugin),
			_ => None,
		}
	}

	pub fn voice_settings_open(&self) -> bool {
		self.settings.open && self.settings.page == Page::Voice
	}

	pub(super) fn open_voice_settings(&mut self) {
		self.settings.open = true;
		self.settings.page = Page::Voice;
		self.settings.query.clear();
	}

	/// Fixture-only entry point: opens the theme maker on the requested editor tab.
	#[cfg(feature = "demo")]
	pub fn preview_theme_maker(&mut self, tab: &str) {
		self.preview_settings("themes");
		self.extensions.preview_theme_maker(tab);
	}
	/// Fixture-only entry point for the native offline settings preview.
	pub fn preview_settings(&mut self, page: &str) {
		self.settings.open = true;
		if page == "activity" {
			self.settings.page = Page::Activity;
			return;
		}
		if page == "profiles-server" {
			self.settings.page = Page::Profile;
			self.settings.server_profile = true;
			return;
		}
		// A label wins; keywords still reach pages that were merged or renamed ("activity").
		if let Some(page) = Page::all()
			.find(|candidate| {
				candidate
					.label(Language::English)
					.to_lowercase()
					.contains(page)
			})
			.or_else(|| Page::all().find(|candidate| candidate.matches(page, Language::English)))
		{
			self.settings.page = page;
		}
	}
	pub(super) fn show_settings(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		commands: &mut Vec<client_core::Command>,
	) {
		let ime_this_frame = ctx.input(|input| {
			if !input.focused {
				self.settings.ime_active = false;
			}
			let mut changed = false;
			for event in &input.events {
				if let egui::Event::Ime(ime) = event {
					changed = true;
					match ime {
						egui::ImeEvent::Preedit { text, .. } => {
							self.settings.ime_active = !text.is_empty()
						}
						egui::ImeEvent::Commit(_) => self.settings.ime_active = false,
						_ => {}
					}
				}
			}
			changed
		});
		let composing = self.settings.ime_active || ime_this_frame;
		let was_capturing = self.keybind_capture.is_some();
		let colors = design::palette_for(ctx);
		let screen = ctx.content_rect();
		let width = screen.width();
		let height = screen.height();
		let compact = width < 280.0 || height < 240.0;
		let wide = width >= 620.0;
		let inner_width = width.min(1160.0);
		let id = egui::Id::unique("user-settings");
		let modal = egui::Modal::new(id)
			.area(egui::Modal::default_area(id).fixed_pos(screen.min))
			.backdrop_color(colors.chat.to_opaque())
			.frame(egui::Frame::new().fill(colors.chat.to_opaque()))
			.show(ctx, |ui| {
				ui.set_min_size(screen.size());
				ui.set_max_size(screen.size());
				let inner_rect =
					egui::Rect::from_center_size(screen.center(), egui::vec2(inner_width, height));
				if wide {
					let sidebar_right = inner_rect.left() + 232.0;
					let sidebar_bg = egui::Rect::from_min_max(
						screen.left_top(),
						egui::pos2(sidebar_right, screen.bottom()),
					);
					ui.painter()
						.rect_filled(sidebar_bg, 0, colors.sidebar.to_opaque());
					ui.painter().vline(
						sidebar_right - 0.5,
						screen.y_range(),
						egui::Stroke::new(1.0, colors.border),
					);
				}
				ui.scope_builder(egui::UiBuilder::new().max_rect(inner_rect), |ui| {
					ui.set_width(inner_width);
					ui.set_height(height);
					if wide {
						egui::Panel::left("settings-navigation")
							.exact_size(232.0)
							.resizable(false)
							.show_separator_line(false)
							.frame(
								egui::Frame::new()
									.fill(colors.sidebar.to_opaque())
									.inner_margin(egui::Margin {
										left: 12,
										right: 8,
										top: 24,
										bottom: 16,
									}),
							)
							.show(ui, |ui| self.settings_navigation(ui, state));
					}
					egui::CentralPanel::default()
						.frame(egui::Frame::new().inner_margin(egui::Margin {
							left: if wide {
								32
							} else if compact {
								8
							} else {
								20
							},
							right: if compact { 8 } else { 20 },
							top: if compact { 8 } else { 24 },
							bottom: if compact { 8 } else { 24 },
						}))
						.show(ui, |ui| {
							let editing_theme = self.settings.page == Page::Themes
								&& self.extensions.editing_theme();
							let heading = if editing_theme {
								self.language.text("theme-maker")
							} else {
								self.settings.page.label(self.language)
							};
							let description = if editing_theme {
								self.language.text("theme-maker-description")
							} else {
								self.settings.page.description(self.language)
							};
							if page_header(ui, &heading, &description, compact).clicked() {
								self.settings.open = false;
							}
							if !wide {
								ui.add_space(if compact { 2.0 } else { 8.0 });
								if compact {
									ui.horizontal_top(|ui| {
										let search_width = ((ui.available_width()
											- ui.spacing().item_spacing.x) * 0.5)
											.max(1.0);
										ui.allocate_ui_with_layout(
											egui::vec2(search_width, 0.0),
											egui::Layout::top_down(egui::Align::Min),
											|ui| {
												ui.set_width(search_width);
												self.settings_search(ui);
											},
										);
										self.settings_page_picker(ui);
									});
								} else {
									self.settings_search(ui);
									self.settings_page_picker(ui);
								}
							}
							ui.add_space(if compact { 0.0 } else { 8.0 });
							crate::dialog::settings_signal(
								ui,
								egui::Id::unique("user-settings-page"),
								egui::Id::unique((
									self.settings.page as u8,
									self.extensions.theme_editor_tab_key(),
								)),
							);
							if self.settings.page == Page::Themes && self.extensions.editing_theme()
							{
								self.extensions.theme_editor_toolbar(ui);
								ui.add_space(12.0);
							}
							self.cancel_search_jump_on_content_interaction(ui);
							let content_scroll = if compact {
								egui::ScrollArea::both()
							} else {
								egui::ScrollArea::vertical()
							};
							content_scroll
								.id_salt((
									"settings-content",
									self.settings.page as u8,
									self.extensions.theme_editor_tab_key(),
								))
								.auto_shrink([false, false])
								.show(ui, |ui| {
									crate::scroll::claim_wheel_content(ui);
									ui.set_width(
										ui.available_width().min(design::SETTINGS_CONTENT_WIDTH),
									);
									ui.spacing_mut().item_spacing.y = 12.0;
									let jump = self
										.settings
										.search_jump
										.take()
										.filter(|target| target.page == self.settings.page);
									let section_jump = jump
										.filter(|target| target.page == Page::MessagingPermissions);
									let control_jump = jump
										.filter(|target| target.page != Page::MessagingPermissions);
									let search_scope =
										SearchScrollScope::new(control_jump, self.language);
									match self.settings.page {
										Page::General => self.general_settings(ui, state.demo),
										Page::LanguageTime => self.language_time_settings(ui),
										Page::Account => self.account_page(ui, state, commands),
										Page::Privacy => {
											self.privacy_settings(ui, state, commands, false)
										}
										Page::ContentFilters => {
											self.privacy_settings(ui, state, commands, true)
										}
										Page::Connections => {
											self.connection_settings(ui, state, commands)
										}
										Page::AuthorizedApps => {
											self.authorized_apps_settings(ui, state, commands)
										}
										Page::Devices => self.devices_settings(ui, state, commands),
										Page::StreamerMode => self.streamer_mode_settings(ui),
										Page::Accessibility => self.accessibility_settings(ui),
										Page::Profile => self.profile_settings(ui, state, commands),
										Page::Appearance => {
											self.appearance_settings(ui, state.demo)
										}
										Page::Chat => self.chat_settings(ui, state.demo),
										Page::MessagingPermissions => {
											self.messaging_permissions_settings(
												ui, state, commands,
											);
											if let Some(target) = section_jump
												&& let Some(tab) =
													crate::messaging_permissions::Tab::ALL
														.into_iter()
														.find(|tab| tab.label() == target.anchor)
											{
												self.settings.messaging_permissions.jump =
													Some(tab);
												self.settings.messaging_permissions.active = tab;
												ui.ctx().request_repaint();
											}
										}
										Page::Notifications => {
											self.notification_settings(ui, state.demo)
										}
										Page::Activity => self.activity_settings(ui, state),
										Page::Voice => {
											self.voice_settings_content(
												ui,
												state.demo,
												state.voice.active.is_some(),
												false,
											);
											crate::voice::global_entrance_settings(
												ui, state, commands,
											);
										}
										Page::Storage => self.storage_page(ui, state),
										Page::Updates => self.update_settings(ui, state.demo),
										Page::Keybinds => crate::keybinds::show(
											ui,
											&mut self.keybinds,
											&mut self.keybind_capture,
											self.global_keybind_status,
										),
										Page::Extensions | Page::Themes => {
											self.extensions.confirm_external_links =
												self.reading_preferences.confirm_external_links;
											self.extensions
												.select_themes(self.settings.page == Page::Themes);
											self.extensions.settings(ui, state);
										}
									}
									if let Some(target) = control_jump
										&& !search_scope.revealed()
									{
										// A profile can still be loading. Keep one bounded target until it appears,
										// the query/page changes, or the settings window closes.
										self.settings.search_jump = Some(target);
									}
									if state.demo {
										ui.add_space(20.0);
										design::hint(ui, &self.language.text("offline-preview"));
									}
									ui.add_space(24.0);
								});
						});
				});
			});
		if modal.backdrop_response.clicked()
			|| modal.response.should_close()
			|| (!composing
				&& !was_capturing
				&& self.keybind_capture.is_none()
				&& modal.should_close())
		{
			self.settings.open = false;
		}
		if !was_capturing
			&& self.keybind_capture.is_none()
			&& !composing
			&& modal.is_top_modal
			&& !modal.any_popup_open
			&& ctx.input_mut(|input| {
				crate::keybinds::pressed_exact(
					input,
					self.keybinds.chord(model::KeybindAction::CloseOverlay),
				)
			}) {
			self.settings.open = false;
		}
		if !self.settings.open {
			self.settings.messaging_permissions.requested = false;
			self.settings.ime_active = false;
			self.settings.search_jump = None;
		}
		if !self.settings.open || self.settings.page != Page::MessagingPermissions {
			self.settings.messaging_permissions.jump = None;
		}
		if !self.settings.open || self.settings.page != Page::Storage {
			self.settings.confirm_clear_cache = false;
		}
		if !self.settings.open || self.settings.page != Page::Account {
			self.settings.account.conceal();
		}
		if !self.settings.open || !matches!(self.settings.page, Page::Keybinds | Page::Voice) {
			self.keybind_capture = None;
		}
	}

	fn profile_settings(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<client_core::Command>,
	) {
		ui.horizontal_wrapped(|ui| {
			ui.selectable_value(
				&mut self.settings.server_profile,
				false,
				crate::i18n::translate("settings-profile-tab-user"),
			);
			ui.selectable_value(
				&mut self.settings.server_profile,
				true,
				crate::i18n::translate("settings-profile-tab-server"),
			);
		});
		ui.add_space(8.0);
		if self.settings.server_profile {
			self.settings
				.server_editor
				.show(ui, state, &mut self.avatars, commands);
		} else {
			self.settings
				.editor
				.show(ui, state, &mut self.avatars, commands);
		}
		ui.add_space(16.0);
		self.owned_cosmetic_settings(ui, state, commands);
	}
	pub fn profile_picture_is_banner(&self) -> bool {
		self.settings.editor.banner_picker
	}
	pub fn take_server_profile_image_request(&mut self) -> Option<((u64, model::Id, u64), bool)> {
		self.settings.server_editor.image_request.take()
	}
	pub fn accept_server_profile_image(
		&mut self,
		ctx: &egui::Context,
		scope: (u64, model::Id, u64),
		result: Result<Option<(String, egui::ColorImage)>, &'static str>,
	) {
		if let Err(error) = self.settings.server_editor.accept_image(ctx, scope, result) {
			self.toasts.push(design::Level::Error, error);
		}
	}

	fn settings_navigation(&mut self, ui: &mut egui::Ui, state: &State) {
		let colors = design::palette(ui);
		let language = self.language;
		egui::ScrollArea::vertical()
			.id_salt("settings-navigation-scroll")
			.auto_shrink([false, false])
			.show(ui, |ui| {
				crate::scroll::claim_wheel_content(ui);
				ui.spacing_mut().item_spacing.y = 2.0;
				self.settings_search(ui);
				for (heading, pages) in Page::SECTIONS {
					let visible: Vec<Page> = pages
						.iter()
						.copied()
						.filter(|page| self.settings.search_matches_page(*page))
						.collect();
					if visible.is_empty() {
						continue;
					}
					ui.add_space(12.0);
					ui.add(egui::Label::new(design::eyebrow(
						ui,
						language.text(heading),
						colors.muted,
					)));
					ui.add_space(2.0);
					for page in visible {
						if nav_item(ui, &page.label(language), self.settings.page == page).clicked()
						{
							if page == Page::MessagingPermissions && self.settings.page != page {
								self.settings.messaging_permissions.requested = false;
							}
							self.settings.page = page;
						}
						if page == Page::MessagingPermissions && self.settings.page == page {
							ui.indent("messaging-permission-sections", |ui| {
								for tab in crate::messaging_permissions::Tab::ALL {
									if sub_nav_item(
										ui,
										tab.label(),
										self.settings.messaging_permissions.active == tab,
									)
									.clicked()
									{
										self.settings.messaging_permissions.jump = Some(tab);
										self.settings.messaging_permissions.active = tab;
									}
								}
							});
						}
						if page == Page::Notifications && self.settings.page == page {
							ui.indent("notification-sections", |ui| {
								for tab in crate::notification_settings::Tab::ALL {
									if sub_nav_item(
										ui,
										tab.label(),
										self.settings.notifications.active == tab,
									)
									.clicked()
									{
										self.settings.notifications.jump = Some(tab);
										self.settings.notifications.active = tab;
									}
								}
							});
						}
					}
				}
				ui.add_space(8.0);
				ui.separator();
				ui.add_space(4.0);
				self.settings_logout(ui, state.demo);
				ui.add_space(12.0);
				ui.label(
					RichText::new(format!("{} {}", model::APP_NAME, self.build.version))
						.size(12.0)
						.color(colors.muted),
				);
				ui.label(
					RichText::new(language.text("unofficial"))
						.size(design::FONT_CAPTION)
						.color(colors.muted),
				);
			});
	}

	fn settings_page_picker(&mut self, ui: &mut egui::Ui) {
		egui::ComboBox::from_id_salt("settings-page")
			.selected_text(self.settings.page.label(self.language))
			.width(ui.available_width().max(1.0))
			.truncate()
			.show_ui(ui, |ui| {
				for page in Page::all() {
					if self.settings.search_matches_page(page) {
						ui.selectable_value(
							&mut self.settings.page,
							page,
							page.label(self.language),
						);
					}
				}
			});
	}

	fn activate_search_target(&mut self, target: SearchTarget) {
		if target.page == Page::MessagingPermissions && self.settings.page != target.page {
			self.settings.messaging_permissions.requested = false;
		}
		if target.page == Page::Profile {
			self.settings.server_profile = false;
		}
		self.settings.page = target.page;
		self.settings.search_jump = Some(target);
	}

	fn cancel_search_jump_on_content_interaction(&mut self, ui: &egui::Ui) {
		if !ui.rect_contains_pointer(ui.available_rect_before_wrap()) {
			return;
		}
		let manual = ui.input(|input| {
			input.smooth_scroll_delta() != egui::Vec2::ZERO
				|| input.pointer.any_pressed()
				|| [
					egui::Key::PageUp,
					egui::Key::PageDown,
					egui::Key::Home,
					egui::Key::End,
				]
				.into_iter()
				.any(|key| input.key_pressed(key))
		});
		if manual {
			self.settings.search_jump = None;
			self.settings.messaging_permissions.jump = None;
		}
	}

	fn settings_search(&mut self, ui: &mut egui::Ui) {
		let language = self.language;
		let response = design::search_input(
			ui,
			"settings-sidebar-search",
			&mut self.settings.query,
			&language.text("search"),
		);
		if self.settings.query.chars().count() > 64 {
			self.settings.query = self.settings.query.chars().take(64).collect();
		}
		if response.changed() {
			self.settings.search_jump = None;
			self.settings.messaging_permissions.jump = None;
		}
		self.settings.refresh_search(language);
		if !self.settings.query.trim().is_empty() {
			if !self.settings.search_results.is_empty() {
				let max_height = (ui.available_height() * 0.3).clamp(40.0, 200.0);
				let mut selected = None;
				egui::ScrollArea::vertical()
					.id_salt("settings-search-results")
					.max_height(max_height)
					.auto_shrink([false, true])
					.show_rows(ui, 34.0, self.settings.search_results.len(), |ui, range| {
						for index in range {
							let result = &self.settings.search_results[index];
							if nav_item(ui, &result.label, false).clicked() {
								selected = Some(result.target);
							}
						}
					});
				if let Some(target) = selected {
					self.activate_search_target(target);
				}
			}
			if self.settings.search_pages == 0 {
				ui.weak(language.text("no-settings-found"));
			}
		}
	}

	fn settings_logout(&mut self, ui: &mut egui::Ui, demo: bool) {
		let label = self
			.language
			.text(if demo { "exit-preview" } else { "log-out" });
		if crate::dialog::danger_nav_item_with_icon(ui, &label, Some(icons::Icon::External))
			.clicked()
		{
			self.logout_requested = true;
			self.settings.open = false;
		}
	}

	fn account_page(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<client_core::Command>,
	) {
		let colors = design::palette(ui);
		let name = state
			.user
			.as_ref()
			.map_or_else(|| self.language.text("your-account"), |u| u.name.clone());
		egui::Frame::new()
			.fill(colors.raised)
			.corner_radius(design::RADIUS_OVERLAY)
			.show(ui, |ui| {
				ui.set_width(ui.available_width());
				ui.spacing_mut().item_spacing.y = 0.0;
				let (banner, _) = ui.allocate_exact_size(
					egui::vec2(ui.available_width(), 96.0),
					egui::Sense::hover(),
				);
				ui.painter().rect_filled(
					banner,
					egui::CornerRadius {
						nw: design::RADIUS_OVERLAY,
						ne: design::RADIUS_OVERLAY,
						sw: 0,
						se: 0,
					},
					colors.accent,
				);
				egui::Frame::new()
					.inner_margin(egui::Margin {
						left: 16,
						right: 16,
						top: 12,
						bottom: 16,
					})
					.show(ui, |ui| {
						ui.set_width(ui.available_width());
						ui.horizontal(|ui| {
							ui.add_space(96.0);
							ui.vertical(|ui| {
								ui.spacing_mut().item_spacing.y = 2.0;
								design::truncated_label(
									ui,
									design::semibold(ui, name.clone(), design::FONT_PAGE_COMPACT)
										.color(colors.text_strong),
								);
								ui.label(
									RichText::new(crate::i18n::translate_if_key(if state.demo {
										"settings-account-page-offline-preview-synthetic-account"
									} else {
										"settings-account-page-signed-in-with-your-discord-account"
									}))
									.size(design::FONT_BODY)
									.color(colors.muted),
								);
							});
						});
						ui.add_space(16.0);
						egui::Frame::new()
							.fill(colors.chat)
							.corner_radius(design::RADIUS_CONTROL)
							.inner_margin(egui::Margin::symmetric(16, 12))
							.show(ui, |ui| {
								ui.set_width(ui.available_width());
								ui.spacing_mut().item_spacing.y = 10.0;
								account_row(ui, "settings-account-page-display-name", &name);
							});
						ui.add_space(12.0);
						ui.horizontal(|ui| {
							ui.with_layout(
								egui::Layout::right_to_left(egui::Align::Center),
								|ui| {
									if design::button(
										ui,
										&crate::i18n::translate(
											"settings-account-page-edit-profile",
										),
										design::ButtonKind::Outline,
									)
									.clicked()
									{
										self.settings.server_profile = false;
										self.settings.page = Page::Profile;
									}
								},
							);
						});
					});
				// Avatar overlapping the banner edge, ringed by the card surface.
				let avatar = egui::Rect::from_min_size(
					banner.left_bottom() + egui::vec2(16.0, -40.0),
					egui::Vec2::splat(80.0),
				);
				ui.painter()
					.circle_filled(avatar.center(), 44.0, colors.raised);
				ui.scope_builder(egui::UiBuilder::new().max_rect(avatar), |ui| {
					if let Some(user) = &state.user {
						self.avatars.with_avatar_animation(true, |avatars| {
							avatars.show(ui, user, 80.0, state.demo)
						});
					} else {
						design::avatar(ui, &name, 80.0);
					}
				});
			});
		self.account_overview_details(ui, state, commands);
		let label = self.language.text(if state.demo {
			"exit-preview"
		} else {
			"log-out"
		});
		design::group(
			ui,
			&crate::i18n::translate("settings-account-page-session"),
			|ui| {
				if design::row(
					ui,
					&label,
					Some(if state.demo {
						"settings-account-page-closes-the-offline-fixture-nothing-is-stored-for-the-preview"
					} else {
						"settings-account-page-removes-the-saved-login-and-clears-this-account-s-local"
					}),
					|ui| design::button(ui, &label, design::ButtonKind::Danger),
				)
				.clicked()
				{
					self.logout_requested = true;
					self.settings.open = false;
				}
			},
		);
	}

	fn language_time_settings(&mut self, ui: &mut egui::Ui) {
		let language = self.language;
		let title = language.text("language-group");
		design::group(ui, &title, |ui| {
			let label = language.text("language-label");
			let description = language.text("language-description");
			design::row(ui, &label, Some(&description), |ui| {
				egui::ComboBox::from_id_salt("display-language")
					.selected_text(self.language.name(language))
					.width(ui.available_width().min(220.0))
					.show_ui(ui, |ui| {
						for candidate in Language::ALL {
							ui.selectable_value(
								&mut self.language,
								candidate,
								candidate.name(language),
							);
						}
					});
			});
		});
		let title = language.text("time-format-group");
		design::group(ui, &title, |ui| {
			for (format, key) in [
				(model::TimeFormat::Auto, "time-format-auto"),
				(model::TimeFormat::TwelveHour, "time-format-12-hour"),
				(model::TimeFormat::TwentyFourHour, "time-format-24-hour"),
			] {
				if design::radio_row(ui, self.time_format == format, &language.text(key), None)
					.clicked()
				{
					self.time_format = format;
				}
			}
		});
		let title = language.text("timezone-group");
		design::group(ui, &title, |ui| {
			let system = self.time_zone == model::TimeZonePreference::System;
			if design::radio_row(ui, system, &language.text("timezone-system"), None).clicked() {
				if !system {
					self.settings.custom_timezone = Some(self.time_zone.clone());
				}
				self.time_zone = model::TimeZonePreference::System;
			}
			if design::radio_row(ui, !system, &language.text("timezone-custom"), None).clicked()
				&& system
			{
				self.time_zone = self
					.settings
					.custom_timezone
					.clone()
					.unwrap_or_else(|| model::TimeZonePreference::Named("UTC".into()));
			}
			ui.add_enabled_ui(self.time_zone != model::TimeZonePreference::System, |ui| {
				let previous_fixed =
					matches!(self.time_zone, model::TimeZonePreference::FixedOffset(_));
				let mut fixed = previous_fixed;
				egui::ComboBox::from_id_salt("timezone-kind")
					.selected_text(language.text(if fixed {
						"timezone-fixed"
					} else {
						"timezone-region"
					}))
					.show_ui(ui, |ui| {
						ui.selectable_value(&mut fixed, false, language.text("timezone-region"));
						ui.selectable_value(&mut fixed, true, language.text("timezone-fixed"));
					});
				if fixed != previous_fixed {
					self.time_zone = if fixed {
						model::TimeZonePreference::FixedOffset(0)
					} else {
						model::TimeZonePreference::Named("UTC".into())
					};
				}
				if let model::TimeZonePreference::FixedOffset(minutes) = self.time_zone {
					if self.settings.timezone_fixed_for != Some(minutes) {
						self.settings.timezone_fixed =
							model::TimeZonePreference::fixed_label(minutes);
						self.settings.timezone_fixed_for = Some(minutes);
					}
					ui.horizontal_wrapped(|ui| {
						design::input_width(
							ui,
							egui::TextEdit::singleline(&mut self.settings.timezone_fixed)
								.align(egui::Align2::LEFT_CENTER)
								.char_limit(9)
								.hint_text("UTC+03:00"),
							140.0,
						);
						let parsed =
							model::TimeZonePreference::parse_fixed(&self.settings.timezone_fixed);
						if ui
							.add_enabled_ui(parsed.is_some(), |ui| {
								design::button(
									ui,
									&language.text("timezone-apply"),
									design::ButtonKind::Outline,
								)
							})
							.inner
							.clicked()
						{
							self.time_zone = parsed.unwrap_or_default();
						}
					});
					if model::TimeZonePreference::parse_fixed(&self.settings.timezone_fixed)
						.is_none()
					{
						design::hint(ui, &language.text("timezone-offset-invalid"));
					}
				} else {
					let selected = match &self.time_zone {
						model::TimeZonePreference::Named(name) => name.as_str(),
						_ => "UTC",
					};
					egui::ComboBox::from_id_salt("timezone-region")
						.selected_text(selected.replace('_', " "))
						.width(ui.available_width().min(300.0))
						.show_ui(ui, |ui| {
							design::input(
								ui,
								egui::TextEdit::singleline(&mut self.settings.timezone_query)
									.align(egui::Align2::LEFT_CENTER)
									.char_limit(128)
									.hint_text(language.text("timezone-search")),
							);
							ui.add_space(4.0);
							let query = self
								.settings
								.timezone_query
								.trim()
								.replace('_', " ")
								.to_ascii_lowercase();
							let names = crate::local_time::timezone_names();
							if self.settings.timezone_filter.as_deref() != Some(&query) {
								self.settings.timezone_matches = names
									.iter()
									.enumerate()
									.filter_map(|(index, (_, search))| {
										search.contains(&query).then_some(index)
									})
									.collect();
								self.settings.timezone_filter = Some(query);
							}
							ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
							let row_height = ui.spacing().interact_size.y.max(
								ui.text_style_height(&egui::TextStyle::Button)
									+ 2.0 * ui.spacing().button_padding.y,
							);
							egui::ScrollArea::vertical()
								.id_salt("timezone-region-results")
								.max_height(220.0)
								.show_rows(
									ui,
									row_height,
									self.settings.timezone_matches.len(),
									|ui, rows| {
										crate::scroll::claim_wheel_content(ui);
										for row in rows {
											let (name, _) =
												&names[self.settings.timezone_matches[row]];
											ui.selectable_value(
												&mut self.time_zone,
												model::TimeZonePreference::Named(name.clone()),
												name.replace('_', " "),
											)
											.on_hover_text(name);
										}
									},
								);
						});
					design::hint(ui, &language.text("timezone-region-description"));
				}
			});
		});
		let format = (self.time_format, self.language, self.time_zone.clone());
		if self.settings.language_time_format.as_ref() != Some(&format) {
			crate::local_time::set_format(self.time_format, self.language);
			crate::local_time::set_timezone(&self.time_zone);
			self.settings.language_time_format = Some(format);
		}
		let now = crate::local_time::now();
		let minute = now.unix_timestamp().div_euclid(60);
		let revision = crate::local_time::format_revision();
		if self
			.settings
			.clock_preview
			.as_ref()
			.is_none_or(|cached| (cached.0, cached.1) != (minute, revision))
		{
			self.settings.clock_preview = Some((
				minute,
				revision,
				crate::local_time::timezone_label(),
				crate::local_time::full(now),
			));
		}
		if let Some((_, _, label, example)) = &self.settings.clock_preview {
			design::hint(ui, label);
			ui.label(example);
		}
		if ui.is_visible() && !ui.input(|input| input.viewport().minimized.unwrap_or(false)) {
			ui.ctx()
				.request_repaint_after(crate::local_time::minute_deadline(now));
		}
		if let Some(status) = crate::local_time::timezone_status() {
			design::hint(ui, &language.text(status));
		}
	}

	fn general_settings(&mut self, ui: &mut egui::Ui, _demo: bool) {
		let language = self.language;
		let title = language.text("general-startup");
		design::group(ui, &title, |ui| {
			if !self.startup_available {
				design::notice_banner(ui, &language.text("general-startup-unavailable"));
			}
			ui.add_enabled_ui(self.startup_available && !self.startup_busy, |ui| {
				let label = language.text("general-open-at-startup");
				let description = language.text("general-open-at-startup-description");
				design::switch(ui, &label, Some(&description), &mut self.startup_enabled);
				design::card_divider(ui);
				// An already-disabled parent has applied the disabled opacity.
				let nested_enabled = !ui.is_enabled() || self.startup_enabled;
				ui.add_enabled_ui(nested_enabled, |ui| {
					let label = language.text("general-start-minimized");
					let description = language.text("general-start-minimized-description");
					design::switch(ui, &label, Some(&description), &mut self.startup_minimized);
				});
			});
			if self.startup_available && !self.startup_status.is_empty() {
				design::hint(ui, self.startup_status);
			}
		});
		let title = language.text("general-window");
		design::group(ui, &title, |ui| {
			#[cfg(target_os = "linux")]
			{
				let label = language.text("general-hide-decorations");
				let description = language.text("general-hide-decorations-description");
				design::switch(
					ui,
					&label,
					Some(&description),
					&mut self.hide_window_decorations,
				);
				design::card_divider(ui);
			}
			#[cfg(any(target_os = "windows", target_os = "macos"))]
			{
				let label = language.text("general-hide-title-bar");
				let description = language.text("general-hide-title-bar-description");
				design::switch(ui, &label, Some(&description), &mut self.hide_title_bar);
				design::card_divider(ui);
			}
			if !self.tray_available {
				design::notice_banner(ui, &language.text("general-tray-unavailable"));
			}
			ui.add_enabled_ui(self.tray_available, |ui| {
				let label = language.text(if cfg!(target_os = "macos") {
					"general-keep-menu-bar"
				} else {
					"general-keep-system-tray"
				});
				let description = language.text(if cfg!(target_os = "macos") {
					"general-menu-bar-description"
				} else if cfg!(target_os = "linux") {
					"general-linux-tray-description"
				} else {
					"general-windows-tray-description"
				});
				design::switch(ui, &label, Some(&description), &mut self.minimize_to_tray);
			});
			if self.tray_available && !self.tray_status.is_empty() {
				design::hint(ui, self.tray_status);
			}
		});
		let title = language.text("general-graphics");
		design::group(ui, &title, |ui| {
			let restart = language.text("general-gpu-restart");
			let detail = if self.gpu_adapter.is_empty() {
				restart
			} else {
				format!(
					"{} {}. {}",
					language.text("general-gpu-current-prefix"),
					self.gpu_adapter,
					restart
				)
			};
			let label = language.text("general-render-with");
			design::row(ui, &label, Some(&detail), |ui| {
				egui::ComboBox::from_id_salt("gpu-preference")
					.selected_text(gpu_label(language, self.gpu_preference))
					.width(ui.available_width().min(220.0))
					.show_ui(ui, |ui| {
						for preference in model::GpuPreference::ALL {
							ui.selectable_value(
								&mut self.gpu_preference,
								preference,
								gpu_label(language, preference),
							)
							.on_hover_text(gpu_description(language, preference));
						}
					});
			});
		});
		design::card(ui, |ui| {
			design::row(ui, "auto-idle-label", Some("auto-idle-desc"), |ui| {
				egui::ComboBox::from_id_salt("auto-idle-minutes")
					.selected_text(auto_idle_label(language, self.auto_idle_minutes))
					.width(ui.available_width().min(design::CONTROL_DROPDOWN_WIDTH))
					.show_ui(ui, |ui| {
						for minutes in model::ALLOWED_AUTO_IDLE_MINUTES {
							ui.selectable_value(
								&mut self.auto_idle_minutes,
								minutes,
								auto_idle_label(language, minutes),
							);
						}
					});
			});
		});
	}

	/// Compact appearance popup for the signed-out header: mode, colour preset and zoom.
	/// Deliberately narrower than the settings page; everything else lives in Settings.
	pub fn appearance_menu(&mut self, ui: &mut egui::Ui) {
		let colors = design::palette(ui);
		let width = design::clamped_popup_width(ui.ctx(), 324.0);
		ui.set_min_width(width);
		ui.set_max_width(width);
		ui.spacing_mut().item_spacing.y = 6.0;
		ui.label(design::eyebrow(
			ui,
			crate::i18n::translate("settings-appearance-menu-mode"),
			colors.muted,
		));
		theme_preference_cards(ui);
		ui.add_space(6.0);
		ui.label(design::eyebrow(
			ui,
			crate::i18n::translate("settings-appearance-menu-theme"),
			colors.muted,
		));
		let current = design::variant();
		ui.horizontal_wrapped(|ui| {
			ui.spacing_mut().item_spacing = egui::vec2(0.0, 4.0);
			for variant in design::Variant::ALL {
				let swatch = design::builtin_colors(ui.visuals().dark_mode, variant);
				let selected = variant == current;
				if preset_swatch(ui, variant.label(), &swatch, selected).clicked() && !selected {
					design::set_variant(variant);
					design::apply(ui.ctx());
					self.theme_variant_changed = Some(variant);
				}
			}
		});
		ui.add_space(6.0);
		ui.label(design::eyebrow(
			ui,
			crate::i18n::translate("settings-appearance-menu-display"),
			colors.muted,
		));
		let mut value = self.reading_preferences;
		ui.spacing_mut().slider_width = 96.0;
		self.zoom_row(ui, &mut value);
		if value != self.reading_preferences {
			self.apply_reading_preferences(ui.ctx(), value);
		}
	}

	fn appearance_settings(&mut self, ui: &mut egui::Ui, demo: bool) {
		let colors = design::palette(ui);
		ui.add_space(4.0);
		ui.label(design::eyebrow(
			ui,
			crate::i18n::translate("settings-appearance-settings-theme"),
			colors.muted,
		));
		theme_preference_cards(ui);
		self.colour_preset_settings(ui);
		self.custom_font.show(ui);
		design::group(
			ui,
			&crate::i18n::translate("settings-appearance-settings-accent"),
			|ui| {
				let themed_accent = design::theme_sets_accent(ui.visuals().dark_mode);
				design::row(
					ui,
					"settings-appearance-settings-primary-color",
					Some(if themed_accent {
						"settings-appearance-settings-the-active-theme-brings-its-own-accent-it-takes-over"
					} else {
						"settings-appearance-settings-used-for-buttons-selection-and-message-highlights"
					}),
					|ui| {
						ui.add_enabled_ui(!themed_accent, |ui| {
							if self.primary_color.is_some()
								&& design::text_action(
									ui,
									&crate::i18n::translate("settings-appearance-settings-reset"),
								)
								.clicked()
							{
								self.primary_color = None;
							}
							let mut color =
								self.primary_color.unwrap_or(design::DEFAULT_PRIMARY_COLOR);
							if design::color_edit(ui, &mut color)
								.on_hover_text(crate::i18n::translate(
									"settings-appearance-settings-choose-primary-color",
								))
								.changed()
							{
								self.primary_color = Some(color);
							}
						});
					},
				);
			},
		);
		design::group(
			ui,
			&crate::i18n::translate("settings-appearance-settings-window-effects"),
			|ui| {
				design::switch(
					ui,
					"settings-appearance-settings-transparency-blur",
					Some(
						"settings-appearance-settings-restart-serein-after-changing-this-themes-can-customize-effects-while",
					),
					&mut self.transparency_blur,
				);
				if self.transparency_blur {
					design::card_divider(ui);
					design::slider_row(
						ui,
						"settings-appearance-settings-transparency",
						None,
						&mut self.transparency,
						0..=100,
						"%",
					);
					ui.add_space(8.0);
					design::blur_control(
						ui,
						"settings-appearance-settings-blur",
						"settings-appearance-settings-the-system-applies-its-standard-blur-strength",
						&mut self.blur,
					);
				}
			},
		);
		self.cosmetic_settings(ui);
		self.appearance_display_settings(ui);
		self.layout_settings(ui, demo);
	}

	fn appearance_display_settings(&mut self, ui: &mut egui::Ui) {
		let before = self.appearance;
		design::group(
			ui,
			&crate::i18n::translate("settings-appearance-menu-display"),
			|ui| {
				design::slider_row(
					ui,
					"appearance-chat-font-size",
					Some("appearance-chat-font-size-desc"),
					&mut self.appearance.chat_font_size,
					model::MIN_CHAT_FONT_SIZE..=model::MAX_CHAT_FONT_SIZE,
					" px",
				);
				design::card_divider(ui);
				design::row(
					ui,
					"appearance-group-spacing",
					Some("appearance-group-spacing-desc"),
					|ui| {
						egui::ComboBox::from_id_salt("appearance-group-spacing")
							.width(ui.available_width().min(160.0))
							.selected_text(format!("{} px", self.appearance.message_group_spacing))
							.show_ui(ui, |ui| {
								for px in model::ALLOWED_MESSAGE_GROUP_SPACING {
									ui.selectable_value(
										&mut self.appearance.message_group_spacing,
										px,
										format!("{px} px"),
									);
								}
							});
					},
				);
				design::card_divider(ui);
				design::row(
					ui,
					"appearance-ui-density",
					Some("appearance-ui-density-desc"),
					|ui| {
						egui::ComboBox::from_id_salt("appearance-ui-density")
							.width(ui.available_width().min(180.0))
							.selected_text(density_label(self.appearance.ui_density))
							.show_ui(ui, |ui| {
								for density in model::UiDensity::ALL {
									ui.selectable_value(
										&mut self.appearance.ui_density,
										density,
										density_label(density),
									);
								}
							});
					},
				);
				design::card_divider(ui);
				design::slider_row(
					ui,
					"appearance-color-saturation",
					Some("appearance-color-saturation-desc"),
					&mut self.appearance.color_saturation,
					0..=100,
					"%",
				);
				design::card_divider(ui);
				design::row(
					ui,
					"appearance-role-color-mode",
					Some("appearance-role-color-mode-desc"),
					|ui| {
						egui::ComboBox::from_id_salt("appearance-role-color-mode")
							.width(ui.available_width().min(220.0))
							.selected_text(crate::privacy_settings::role_color_mode_label(
								self.appearance.role_color_mode,
							))
							.show_ui(ui, |ui| {
								for mode in model::RoleColorMode::ALL {
									ui.selectable_value(
										&mut self.appearance.role_color_mode,
										mode,
										crate::privacy_settings::role_color_mode_label(mode),
									);
								}
							});
					},
				);
				design::card_divider(ui);
				design::switch(
					ui,
					"appearance-always-underline-links",
					Some("appearance-always-underline-links-desc"),
					&mut self.appearance.always_underline_links,
				);
			},
		);
		if self.appearance != before {
			design::apply_appearance(&self.appearance);
			design::apply(ui.ctx());
		}
	}

	/// Device-local switches for profile cosmetics. Hidden ones are neither drawn nor loaded.
	fn cosmetic_settings(&mut self, ui: &mut egui::Ui) {
		design::group(ui, &crate::i18n::translate("settings-cosmetics"), |ui| {
			let cosmetics = &mut self.cosmetics;
			for (index, (label, detail, value)) in [
				(
					"settings-cosmetics-decorations",
					"settings-cosmetics-decorations-description",
					&mut cosmetics.decorations,
				),
				(
					"settings-cosmetics-nameplates",
					"settings-cosmetics-nameplates-description",
					&mut cosmetics.nameplates,
				),
				(
					"settings-cosmetics-effects",
					"settings-cosmetics-effects-description",
					&mut cosmetics.effects,
				),
				(
					"settings-cosmetics-frames",
					"settings-cosmetics-frames-description",
					&mut cosmetics.frames,
				),
				(
					"settings-cosmetics-name-styles",
					"settings-cosmetics-name-styles-description",
					&mut cosmetics.name_styles,
				),
			]
			.into_iter()
			.enumerate()
			{
				if index > 0 {
					design::card_divider(ui);
				}
				design::switch(ui, label, Some(detail), value);
			}
			design::card_divider(ui);
			design::hint(
				ui,
				&crate::i18n::translate("settings-cosmetics-hidden-are-not-downloaded"),
			);
		});
	}

	/// Shows device-local reading, composer and channel-list preferences.
	fn chat_settings(&mut self, ui: &mut egui::Ui, demo: bool) {
		self.chat_reading_settings(ui, demo);
		design::group(ui, &crate::i18n::translate("settings-chat-box"), |ui| {
			design::switch(
				ui,
				"settings-convert-emoticons",
				Some("settings-convert-emoticons-description"),
				&mut self.convert_emoticons,
			);
		});
		design::group(
			ui,
			&crate::i18n::translate("settings-chat-settings-channel-list"),
			|ui| {
				design::switch(
					ui,
					"settings-chat-show-permission-locked-channels",
					Some("settings-chat-settings-show-channels-you-cannot-currently-access"),
					&mut self.show_hidden_channels,
				);
				design::switch(
					ui,
					"settings-preload-on-hover",
					Some("settings-preload-on-hover-description"),
					&mut self.preload_on_hover,
				);
			},
		);
		design::group(ui, &crate::i18n::translate("chat-display-heading"), |ui| {
			design::switch(
				ui,
				"chat-show-uploaded-media",
				Some("chat-show-uploaded-media-desc"),
				&mut self.appearance.show_uploaded_media,
			);
			design::card_divider(ui);
			design::switch(
				ui,
				"chat-show-linked-images",
				Some("chat-show-linked-images-desc"),
				&mut self.appearance.show_linked_images,
			);
			design::card_divider(ui);
			design::switch(
				ui,
				"chat-show-embeds",
				Some("chat-show-embeds-desc"),
				&mut self.appearance.show_embeds,
			);
			design::card_divider(ui);
			design::switch(
				ui,
				"chat-show-reactions",
				Some("chat-show-reactions-desc"),
				&mut self.appearance.show_reactions,
			);
			design::card_divider(ui);
			design::row(
				ui,
				"chat-spoiler-policy",
				Some("chat-spoiler-policy-desc"),
				|ui| {
					egui::ComboBox::from_id_salt("chat-spoiler-policy")
						.width(ui.available_width().min(200.0))
						.selected_text(spoiler_policy_label(self.appearance.spoiler_policy))
						.show_ui(ui, |ui| {
							for policy in model::SpoilerPolicy::ALL {
								ui.selectable_value(
									&mut self.appearance.spoiler_policy,
									policy,
									spoiler_policy_label(policy),
								);
							}
						});
				},
			);
		});
		design::group(
			ui,
			&crate::i18n::translate("settings-chat-settings-emoji"),
			|ui| {
				let mut suggest = !self.hide_nitro_emojis;
				design::switch(
					ui,
					"settings-chat-settings-suggest-nitro-emojis",
					Some("settings-chat-settings-suggest-nitro-emojis-description"),
					&mut suggest,
				);
				self.hide_nitro_emojis = !suggest;
			},
		);
	}

	/// Built-in presets plus enabled community themes, one swatch each.
	fn colour_preset_settings(&mut self, ui: &mut egui::Ui) {
		let current = design::variant();
		let mut presets: Vec<_> = design::Variant::ALL
			.into_iter()
			.map(|variant| {
				(
					Some(variant),
					None,
					variant.label().to_owned(),
					design::builtin_colors(ui.visuals().dark_mode, variant),
				)
			})
			.collect();
		presets.extend(self.extensions.entries.iter().filter_map(|entry| {
			if !entry.enabled || entry.manifest.kind != extensions::ExtensionKind::Theme {
				return None;
			}
			Some((
				None,
				Some(entry.manifest.id.clone()),
				entry.manifest.name.clone(),
				design::theme_preview_palette(ui, entry.theme_preview.as_ref()?),
			))
		}));
		design::group(
			ui,
			&crate::i18n::translate("settings-colour-preset-settings-colour-preset"),
			|ui| {
				ui.horizontal_wrapped(|ui| {
					ui.spacing_mut().item_spacing = egui::vec2(12.0, 10.0);
					for (variant, id, label, swatch) in presets {
						let selected = if let Some(active) = &self.extensions.active_theme {
							id.as_ref() == Some(active)
						} else {
							variant == Some(current)
						};
						let response = preset_swatch(ui, &label, &swatch, selected);
						if response.on_hover_text(&label).clicked()
							&& !selected && !self.extensions.busy
						{
							if let Some(variant) = variant {
								design::set_variant(variant);
								design::apply(ui.ctx());
								self.theme_variant_changed = Some(variant);
							}
							self.extensions
								.queue(ui.ctx(), crate::ExtensionRequest::SelectTheme { id });
						}
					}
				});
			},
		);
	}

	fn activity_settings(&mut self, ui: &mut egui::Ui, state: &State) {
		if state.demo {
			design::notice_banner(
				ui,
				&crate::i18n::translate("settings-activity-status-offline-preview"),
			);
		}
		design::card(ui, |ui| {
			design::switch(
				ui,
				"settings-activity-settings-share-game-activity",
				Some(
					"settings-activity-settings-detect-running-games-and-ask-discord-to-share-them-as",
				),
				&mut self.share_game_activity,
			);
			design::card_divider(ui);
			let playing = self.own_game.is_some() || self.running_game.is_some();
			let action = if self.share_game_activity && state.gateway_connected && !state.demo {
				if self.discord_activity_sharing == Some(false) {
					Some(("settings-activity-enable-on-discord", true))
				} else if self.discord_activity_sharing_retry {
					Some(("settings-activity-check-again", false))
				} else {
					None
				}
			} else {
				None
			};
			// The game itself is shown under Current Game; this row is about sharing it.
			let title = if !self.share_game_activity {
				"settings-activity-sharing-is-off"
			} else if playing {
				"settings-activity-sharing-your-game"
			} else {
				"settings-activity-looking"
			};
			let detail = if state.demo {
				"settings-activity-demo-detail"
			} else {
				self.game_activity_status
			};
			design::row(ui, title, (!detail.is_empty()).then_some(detail), |ui| {
				if let Some((label, enable)) = action {
					ui.add_enabled_ui(!self.discord_activity_sharing_busy, |ui| {
						if design::button(ui, label, design::ButtonKind::Outline).clicked() {
							self.discord_activity_sharing_request = Some(enable);
						}
					});
				}
			});
		});
		ui.add_space(24.0);
		self.registered_games_settings(ui, state.demo);
	}

	/// Background workers can refresh usage only while its controls or progress are visible.
	pub fn force_sync_usage_visible(&self) -> bool {
		self.force_sync_open || (self.settings.open && self.settings.page == Page::Storage)
	}

	fn storage_page(&mut self, ui: &mut egui::Ui, state: &State) {
		if state.demo {
			design::notice_banner(
				ui,
				&crate::i18n::translate("settings-storage-offline-disabled"),
			);
		}
		self.force_sync_settings(ui, state);
		design::group(
			ui,
			&crate::i18n::translate("settings-storage-page-local-storage"),
			|ui| {
				design::row(
					ui,
					"settings-storage-page-clear-cache",
					Some(
						"settings-storage-page-removes-cached-messages-and-media-drafts-and-your-login-stay",
					),
					|ui| {
						ui.add_enabled_ui(!state.demo, |ui| {
							if design::button(
								ui,
								&crate::i18n::translate("settings-storage-page-clear-cache"),
								design::ButtonKind::Outline,
							)
							.clicked()
							{
								self.settings.confirm_clear_cache = true;
							}
						});
					},
				);
				if self.settings.confirm_clear_cache {
					if state.demo {
						self.settings.confirm_clear_cache = false;
					} else {
						ui.add_space(6.0);
						if let Some(confirmed) = design::inline_confirm(
							ui,
							"settings-storage-clear-cache-confirm-message",
							"settings-storage-clear-cache-confirm-action",
							"dialog-module-cancel",
							true,
						) {
							self.settings.confirm_clear_cache = false;
							if confirmed {
								self.clear_cache_requested = true;
							}
						}
					}
				}
				if !state.demo && !self.storage_status.is_empty() {
					design::hint(ui, self.storage_status);
				}
				design::card_divider(ui);
				design::hint(
					ui,
					&crate::i18n::translate(
						"settings-storage-page-messages-and-drafts-are-cached-on-this-device-inside-bounded",
					),
				);
			},
		);
		self.image_cache_settings(ui, state.demo);
		design::group(ui, "settings-storage-page-saved-login", |ui| {
			ui.add_enabled_ui(!state.demo, |ui| {
				design::switch(
					ui,
					"settings-storage-page-plaintext-login",
					Some("settings-storage-page-plaintext-login-description"),
					&mut self.plaintext_login,
				);
			});
		});
		design::group(
			ui,
			&crate::i18n::translate("settings-storage-page-your-privacy"),
			|ui| {
				design::hint(
					ui,
					&crate::i18n::translate(
						"settings-storage-page-serein-does-not-collect-telemetry-or-upload-diagnostics-discord-retains",
					),
				);
			},
		);
	}
}

impl MessagingUi {
	/// Disk budgets for downloaded images, their measured use, and per-cache removal.
	fn image_cache_settings(&mut self, ui: &mut egui::Ui, demo: bool) {
		let usage = self.image_cache_usage;
		let detail = |description: &str, partition: model::CachePartition, limit: u32| {
			let used = match usage {
				Some(usage) => crate::i18n::translate_args(
					"settings-image-cache-usage",
					&[
						(
							"used",
							&format!(
								"{:.2} MB",
								usage[partition as usize].bytes as f64 / 1_000_000.0
							),
						),
						("limit", &cache_size_label(limit)),
					],
				),
				None => crate::i18n::translate("settings-image-cache-usage-unavailable"),
			};
			format!("{} {used}", crate::i18n::translate(description))
		};
		let media = detail(
			"settings-image-cache-media-description",
			model::CachePartition::Media,
			self.image_cache.media_mib,
		);
		let artwork = detail(
			"settings-image-cache-artwork-description",
			model::CachePartition::Artwork,
			self.image_cache.artwork_mib,
		);
		let mut clear = None;
		let cache = &mut self.image_cache;
		design::group(ui, &crate::i18n::translate("settings-image-cache"), |ui| {
			for (index, (title, detail, partition, value, presets)) in [
				(
					"settings-image-cache-media",
					&media,
					model::CachePartition::Media,
					&mut cache.media_mib,
					&model::MEDIA_CACHE_MIB[..],
				),
				(
					"settings-image-cache-artwork",
					&artwork,
					model::CachePartition::Artwork,
					&mut cache.artwork_mib,
					&model::ARTWORK_CACHE_MIB[..],
				),
			]
			.into_iter()
			.enumerate()
			{
				if index > 0 {
					design::card_divider(ui);
				}
				design::row(ui, title, Some(detail), |ui| {
					preset_combo(ui, title, value, presets, |mib| cache_size_label(*mib));
					ui.add_enabled_ui(!demo, |ui| {
						if design::text_action(
							ui,
							&crate::i18n::translate("settings-image-cache-clear"),
						)
						.on_hover_text(crate::i18n::translate(
							"settings-image-cache-clear-description",
						))
						.clicked()
						{
							clear = Some(partition);
						}
					});
				});
			}
			design::card_divider(ui);
			design::row(
				ui,
				"settings-image-cache-retention",
				Some("settings-image-cache-retention-description"),
				|ui| {
					preset_combo(
						ui,
						"settings-image-cache-retention",
						&mut cache.retention_days,
						&model::CACHE_RETENTION_DAYS,
						|days| {
							crate::i18n::translate_count(
								"settings-image-cache-days",
								usize::from(*days),
								&[],
							)
						},
					);
				},
			);
		});
		if clear.is_some() {
			self.clear_image_cache = clear;
		}
	}
}

/// Compact picker for one bounded preset list.
fn preset_combo<T: Copy + PartialEq>(
	ui: &mut egui::Ui,
	id: &str,
	value: &mut T,
	presets: &[T],
	label: impl Fn(&T) -> String,
) {
	egui::ComboBox::from_id_salt(id)
		.selected_text(label(value))
		.width(ui.available_width().min(120.0))
		.show_ui(ui, |ui| {
			for preset in presets {
				ui.selectable_value(value, *preset, label(preset));
			}
		});
}

fn cache_size_label(mib: u32) -> String {
	if mib >= 1024 && mib.is_multiple_of(1024) {
		format!("{} GB", mib / 1024)
	} else {
		format!("{mib} MB")
	}
}

fn account_row(ui: &mut egui::Ui, label: &str, value: &str) {
	let label = crate::i18n::translate_if_key(label);
	let colors = design::palette(ui);
	ui.vertical(|ui| {
		ui.set_width(ui.available_width());
		ui.spacing_mut().item_spacing.y = 2.0;
		ui.label(design::eyebrow(ui, label, colors.muted));
		design::truncated_label(
			ui,
			RichText::new(value).size(15.0).color(colors.text_strong),
		);
	});
}

/// Reserve the close column before wrapping a page's title and description.
fn page_header(
	ui: &mut egui::Ui,
	heading: &str,
	description: &str,
	compact: bool,
) -> egui::Response {
	ui.horizontal_top(|ui| {
		let text_width = (ui.available_width() - 40.0 - ui.spacing().item_spacing.x).max(1.0);
		ui.allocate_ui_with_layout(
			egui::vec2(text_width, 0.0),
			egui::Layout::top_down(egui::Align::Min),
			|ui| {
				ui.set_width(text_width);
				ui.spacing_mut().item_spacing.y = design::HEADING_GAP;
				let title = egui::Label::new(design::page_heading(ui, heading, compact));
				let title = ui.add(if compact {
					title.truncate()
				} else {
					title.wrap()
				});
				if compact {
					title.on_hover_ui(|ui| {
						ui.strong(heading);
						ui.label(description);
					});
				} else {
					ui.add(egui::Label::new(design::supporting_text(ui, description)).wrap());
				}
			},
		);
		close_control_mode(ui, compact)
	})
	.inner
}

/// Sidebar entry in the settings modal; the selected page uses the strong surface and text.
pub(super) fn nav_item(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
	nav_item_in_lane(
		ui,
		label,
		selected,
		egui::Id::unique("settings-nav-selection"),
	)
}

/// Indented sub-section entry using its own selection indicator so it never collides with
/// the parent page's gliding selection lane.
fn sub_nav_item(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let colors = design::palette(ui);
	let (rect, response) =
		ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
	response.widget_info(|| {
		egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, &label)
	});
	let hot = response.hovered() || response.has_focus();
	if selected {
		ui.painter()
			.rect_filled(rect, design::RADIUS_CONTROL, colors.selected);
		let rail = egui::Rect::from_min_size(
			egui::pos2(rect.left() + 3.0, rect.top() + 7.0),
			egui::vec2(2.5, rect.height() - 14.0),
		);
		ui.painter().rect_filled(rail, 2, colors.accent);
	} else if hot {
		ui.painter()
			.rect_filled(rect, design::RADIUS_CONTROL, colors.hover);
	}
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	let color = if selected {
		colors.text_strong
	} else if hot {
		colors.text
	} else {
		colors.muted
	};
	let mut job = egui::text::LayoutJob::simple_singleline(
		label.clone(),
		egui::FontId::new(design::FONT_BODY, design::medium_family(ui.ctx())),
		color,
	);
	job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 22.0).max(1.0));
	let galley = ui.painter().layout_job(job);
	let elided = galley.elided;
	ui.painter().galley(
		egui::pos2(rect.left() + 12.0, rect.center().y - galley.size().y / 2.0),
		galley,
		color,
	);
	if elided {
		response.on_hover_text(label)
	} else {
		response
	}
}

fn nav_item_in_lane(
	ui: &mut egui::Ui,
	label: &str,
	selected: bool,
	lane: egui::Id,
) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let colors = design::palette(ui);
	let (rect, response) =
		ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), egui::Sense::click());
	response.widget_info(|| {
		egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, &label)
	});
	let hot = response.hovered() || response.has_focus();
	if selected {
		design::gliding_selection(ui, lane, egui::Id::unique(&label), rect);
	} else if hot {
		ui.painter()
			.rect_filled(rect, design::RADIUS_CONTROL, colors.hover);
	}
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	let color = if selected {
		colors.text_strong
	} else if hot {
		colors.text
	} else {
		colors.muted
	};
	// Long localized page names elide inside the row; hovering shows the full name.
	let mut job = egui::text::LayoutJob::simple_singleline(
		label.clone(),
		egui::FontId::new(15.0, design::medium_family(ui.ctx())),
		color,
	);
	job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 24.0).max(1.0));
	let galley = ui.painter().layout_job(job);
	let elided = galley.elided;
	ui.painter().galley(
		egui::pos2(rect.left() + 12.0, rect.center().y - galley.size().y / 2.0),
		galley,
		color,
	);
	if elided {
		response.on_hover_text(label)
	} else {
		response
	}
}

/// Discord's round close button with the "ESC" hint underneath.
pub(super) fn close_control(ui: &mut egui::Ui) -> egui::Response {
	close_control_mode(ui, false)
}

fn close_control_mode(ui: &mut egui::Ui, compact: bool) -> egui::Response {
	let colors = design::palette(ui);
	let (rect, response) = ui.allocate_exact_size(
		egui::vec2(40.0, if compact { 40.0 } else { 56.0 }),
		egui::Sense::click(),
	);
	response.widget_info(|| {
		egui::WidgetInfo::labeled(
			egui::Role::Button,
			ui.is_enabled(),
			crate::i18n::translate("settings-close-control-close-settings-esc"),
		)
	});
	let hot = response.hovered() || response.has_focus();
	let center = egui::pos2(rect.center().x, rect.top() + 18.0);
	ui.painter().circle(
		center,
		18.0,
		if hot {
			colors.hover
		} else {
			egui::Color32::TRANSPARENT
		},
		egui::Stroke::new(2.0, if hot { colors.text } else { colors.muted }),
	);
	if response.has_focus() {
		ui.painter()
			.circle_stroke(center, 20.0, egui::Stroke::new(2.0, colors.link));
	}
	icons::paint(
		ui.painter(),
		icons::Icon::Close,
		egui::Rect::from_center_size(center, egui::Vec2::splat(16.0)),
		if hot {
			colors.text_strong
		} else {
			colors.muted
		},
	);
	if !compact {
		ui.painter().text(
			egui::pos2(rect.center().x, rect.bottom() - 6.0),
			egui::Align2::CENTER_CENTER,
			"ESC",
			egui::FontId::new(design::FONT_CAPTION, design::semibold_family(ui.ctx())),
			colors.muted,
		);
	}
	response.on_hover_text(crate::i18n::translate(
		"settings-close-control-close-settings-esc",
	))
}

/// Dark, light or system cards with a miniature of each palette and a radio marker.
/// One colour-preset cell: the palette circles, the selection ring and the caption.
fn preset_swatch(
	ui: &mut egui::Ui,
	label: &str,
	swatch: &design::Palette,
	selected: bool,
) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let colors = design::palette(ui);
	let (rect, response) = ui.allocate_exact_size(egui::vec2(76.0, 70.0), egui::Sense::click());
	response.widget_info(|| {
		egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, &label)
	});
	let painter = &ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
	if response.hovered() || response.has_focus() {
		painter.rect_filled(rect, design::RADIUS_CONTROL, colors.hover);
	}
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	let center = egui::pos2(rect.center().x, rect.top() + 24.0);
	let [top, bottom] = swatch.backdrop.unwrap_or_else(|| {
		// Opaque presets run from their lightest surface to their darkest one.
		let mut surfaces = [swatch.chat, swatch.selected, swatch.base];
		surfaces.sort_by(|a, b| design::luminance(*b).total_cmp(&design::luminance(*a)));
		[surfaces[0], surfaces[2]]
	});
	gradient_circle(painter, center, 20.0, top, bottom);
	painter.circle_stroke(
		center,
		20.0,
		egui::Stroke::new(
			if selected { 2.5 } else { 1.0 },
			if selected {
				colors.accent
			} else {
				colors.border
			},
		),
	);
	if selected {
		painter.circle_filled(center, 10.0, colors.accent);
		icons::paint(
			painter,
			icons::Icon::Check,
			egui::Rect::from_center_size(center, egui::Vec2::splat(12.0)),
			colors.accent_text,
		);
	}
	painter.text(
		egui::pos2(rect.center().x, rect.bottom() - 10.0),
		egui::Align2::CENTER_CENTER,
		&label,
		egui::FontId::proportional(design::FONT_CAPTION),
		if selected {
			colors.text_strong
		} else {
			colors.muted
		},
	);
	response
}

/// Diagonal gradient from `top` (top-left) to `bottom` (bottom-right), like the window backdrop.
fn gradient_circle(
	painter: &egui::Painter,
	center: egui::Pos2,
	radius: f32,
	top: egui::Color32,
	bottom: egui::Color32,
) {
	const SEGMENTS: u32 = 48;
	let color_at = |offset: egui::Vec2| {
		let t = (offset.x + offset.y) / (2.0 * std::f32::consts::SQRT_2 * radius) + 0.5;
		top.lerp_to_gamma(bottom, t)
	};
	let mut mesh = egui::Mesh::default();
	mesh.colored_vertex(center, color_at(egui::Vec2::ZERO));
	for i in 0..SEGMENTS {
		let offset =
			egui::Vec2::angled(i as f32 * std::f32::consts::TAU / SEGMENTS as f32) * radius;
		mesh.colored_vertex(center + offset, color_at(offset));
		mesh.add_triangle(0, 1 + i, 1 + (i + 1) % SEGMENTS);
	}
	painter.add(egui::Shape::mesh(mesh));
}

fn theme_preference_cards(ui: &mut egui::Ui) {
	let colors = design::palette(ui);
	let current = ui.ctx().options(|options| options.theme_preference);
	let mut chosen = None;
	ui.horizontal(|ui| {
		ui.spacing_mut().item_spacing.x = 10.0;
		let width = ((ui.available_width() - 20.0) / 3.0).clamp(88.0, 240.0);
		// Narrow cards (the signed-out appearance popup) cannot hold the long system label.
		for (preference, label) in [
			(
				egui::ThemePreference::Dark,
				"theme-editor-appearance-switch-dark",
			),
			(
				egui::ThemePreference::Light,
				"theme-editor-appearance-switch-light",
			),
			(
				egui::ThemePreference::System,
				if width < 140.0 {
					"language-system"
				} else {
					"settings-appearance-sync-with-system"
				},
			),
		] {
			let label = crate::i18n::translate_if_key(label);
			let selected = current == preference;
			let (rect, response) =
				ui.allocate_exact_size(egui::vec2(width, 76.0), egui::Sense::click());
			response.widget_info(|| {
				egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, &label)
			});
			let painter = ui.painter();
			painter.rect(
				rect,
				8,
				if response.hovered() {
					colors.hover
				} else {
					colors.raised
				},
				egui::Stroke::new(
					if selected { 2.0 } else { 1.0 },
					if selected {
						colors.accent
					} else {
						colors.border
					},
				),
				egui::StrokeKind::Inside,
			);
			let swatch = egui::Rect::from_min_size(
				rect.min + egui::vec2(12.0, 12.0),
				egui::vec2(52.0, 34.0),
			);
			let variant = design::variant();
			let (left, right) = match preference {
				egui::ThemePreference::Dark => {
					let p = design::control_colors(true, variant);
					(p.sidebar.to_opaque(), p.chat.to_opaque())
				}
				egui::ThemePreference::Light => {
					let p = design::control_colors(false, variant);
					(p.sidebar.to_opaque(), p.chat.to_opaque())
				}
				egui::ThemePreference::System => (
					design::control_colors(true, variant).chat,
					design::control_colors(false, variant).chat,
				),
			};
			painter.rect_filled(swatch, 6, right);
			painter.rect_filled(
				swatch.with_max_x(swatch.left() + swatch.width() * 0.42),
				egui::CornerRadius {
					nw: 6,
					sw: 6,
					ne: 0,
					se: 0,
				},
				left,
			);
			painter.rect_stroke(
				swatch,
				6,
				egui::Stroke::new(1.0, colors.border),
				egui::StrokeKind::Inside,
			);
			let radio = egui::pos2(rect.right() - 20.0, rect.top() + 20.0);
			painter.circle_stroke(
				radio,
				8.0,
				egui::Stroke::new(
					2.0,
					if selected {
						colors.accent
					} else {
						colors.muted
					},
				),
			);
			if selected {
				painter.circle_filled(radio, 4.5, colors.accent);
			}
			painter.text(
				egui::pos2(rect.left() + 12.0, rect.bottom() - 14.0),
				egui::Align2::LEFT_CENTER,
				&label,
				egui::FontId::new(14.0, design::medium_family(ui.ctx())),
				if selected {
					colors.text_strong
				} else {
					colors.text
				},
			);
			design::focus_outline(ui, &response, 8);
			if response.clicked() {
				chosen = Some(preference);
			}
		}
	});
	if let Some(preference) = chosen {
		ui.ctx().set_theme(preference);
	}
}

fn user_settings_modal_layer() -> egui::LayerId {
	egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("user-settings"))
}

fn shortcuts_modal_layer() -> egui::LayerId {
	egui::LayerId::new(
		egui::Order::Foreground,
		egui::Id::unique("keyboard-shortcuts-reference"),
	)
}

#[cfg(test)]
mod keybind_tests {
	use super::*;

	#[test]
	fn keybind_capture_escape_and_close_overlay_keep_settings_open() {
		let ctx = egui::Context::default();
		crate::design::apply(&ctx);
		let mut view = MessagingUi::default();
		let mut state = test_support::demo_state();
		view.settings.open = true;
		view.settings.page = Page::Keybinds;
		let step = |view: &mut MessagingUi, state: &mut State, events| {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(900.0, 700.0),
					)),
					focused: true,
					events,
					..Default::default()
				},
				|ui| view.show_settings(ui.ctx(), state, &mut Vec::new()),
			);
			output.drop_without_applying_deltas();
		};
		let key = |key| egui::Event::Key {
			key,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: egui::Modifiers::NONE,
		};
		// Settle the Settings modal so it is the active top modal layer.
		step(&mut view, &mut state, vec![]);
		view.keybind_capture = Some(model::KeybindAction::ToggleMute);
		step(&mut view, &mut state, vec![key(egui::Key::Escape)]);
		assert_eq!(view.keybind_capture, None);
		assert!(
			view.settings.open,
			"cancelling keybind capture with Escape must keep Settings open"
		);

		// Recording a key matching CloseOverlay must also keep Settings open.
		view.keybinds.close_overlay = model::KeyChord::new("F9", 0);
		view.keybind_capture = Some(model::KeybindAction::PushToTalk);
		step(&mut view, &mut state, vec![key(egui::Key::F9)]);
		assert_eq!(view.keybind_capture, None);
		assert!(
			view.settings.open,
			"finishing keybind capture on CloseOverlay key must keep Settings open"
		);

		// A subsequent Escape with capture inactive closes Settings normally.
		step(&mut view, &mut state, vec![key(egui::Key::Escape)]);
		assert!(!view.settings.open);
	}

	#[test]
	fn show_shortcuts_respects_keybind_capture_and_settings_child_modals() {
		let ctx = egui::Context::default();
		crate::design::apply(&ctx);
		let mut view = MessagingUi::default();
		let mut state = test_support::demo_state();
		let slash = egui::Event::Key {
			key: egui::Key::Slash,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: egui::Modifiers::COMMAND,
		};
		let run_frame = |view: &mut MessagingUi,
		                 state: &mut State,
		                 events: Vec<egui::Event>,
		                 child_modal: bool| {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(900.0, 700.0),
					)),
					focused: true,
					events,
					..Default::default()
				},
				|ui| {
					view.keybinds_shortcut(ui.ctx());
					if view.settings.open {
						view.show_settings(ui.ctx(), state, &mut Vec::new());
					}
					if child_modal {
						egui::Modal::new(egui::Id::unique("settings-child-modal")).show(
							ui.ctx(),
							|ui| {
								ui.label("Confirm action");
							},
						);
					}
				},
			);
			output.drop_without_applying_deltas();
		};
		// Active keybind capture blocks ShowShortcuts even when Settings is top modal.
		view.settings.open = true;
		view.settings.page = Page::Voice;
		view.keybind_capture = Some(model::KeybindAction::PushToTalk);
		run_frame(&mut view, &mut state, vec![], false);
		run_frame(&mut view, &mut state, vec![slash.clone()], false);
		assert!(
			!view.shortcuts_modal_open && view.settings.page == Page::Voice,
			"ShowShortcuts must not fire during keybind capture"
		);
		view.keybind_capture = None;

		// A child modal above Settings blocks ShowShortcuts (two frames settle egui's
		// Area ordering and top_modal_layer promotion above an already-open modal).
		view.settings.page = Page::Storage;
		for _ in 0..2 {
			run_frame(&mut view, &mut state, vec![], true);
		}
		run_frame(&mut view, &mut state, vec![slash.clone()], true);
		assert!(
			!view.shortcuts_modal_open && view.settings.page == Page::Storage,
			"ShowShortcuts must not bypass a Settings child modal"
		);

		// When Settings itself is the topmost modal with no capture active, ShowShortcuts works.
		run_frame(&mut view, &mut state, vec![], false);
		run_frame(&mut view, &mut state, vec![slash.clone()], false);
		assert!(view.shortcuts_modal_open);

		// When the shortcuts modal itself is topmost, ShowShortcuts toggles it closed.
		view.settings.open = false;
		let run_shortcuts = |view: &mut MessagingUi, events: Vec<egui::Event>| {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(900.0, 700.0),
					)),
					focused: true,
					events,
					..Default::default()
				},
				|ui| {
					view.keybinds_shortcut(ui.ctx());
					let _ = crate::keybinds::show_shortcuts_modal(
						ui.ctx(),
						&view.keybinds,
						&mut view.shortcuts_modal_open,
					);
				},
			);
			output.drop_without_applying_deltas();
		};
		run_shortcuts(&mut view, vec![]);
		run_shortcuts(&mut view, vec![slash]);
		assert!(
			!view.shortcuts_modal_open,
			"ShowShortcuts must toggle the shortcuts modal closed when it is topmost"
		);
	}
	#[test]
	fn profile_settings_escape_keeps_ime_composition_and_new_pages_work_narrow() {
		let ctx = egui::Context::default();
		let mut view = MessagingUi::default();
		let mut state = test_support::demo_state();
		view.settings.open = true;
		view.settings.page = Page::Accessibility;
		let escape = egui::Event::Key {
			key: egui::Key::Escape,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: egui::Modifiers::NONE,
		};
		let frames = [
			vec![
				egui::Event::Ime(egui::ImeEvent::Preedit {
					text: "編集中".into(),
					active_range_chars: None,
				}),
				escape.clone(),
			],
			vec![escape.clone()],
			vec![
				egui::Event::Ime(egui::ImeEvent::Commit("編集中".into())),
				escape.clone(),
			],
			vec![escape],
		];
		for (index, events) in frames.into_iter().enumerate() {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(360.0, 640.0),
					)),
					events,
					..Default::default()
				},
				|ui| view.show_settings(ui.ctx(), &mut state, &mut Vec::new()),
			);
			output.drop_without_applying_deltas();
			assert_eq!(view.settings.open, index != 3, "frame {index}");
		}
		for page in [
			Page::Privacy,
			Page::ContentFilters,
			Page::Connections,
			Page::Accessibility,
		] {
			view.settings.open = true;
			view.settings.page = page;
			for theme in [egui::Theme::Light, egui::Theme::Dark] {
				ctx.set_theme(theme);
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(360.0, 640.0),
						)),
						..Default::default()
					},
					|ui| view.show_settings(ui.ctx(), &mut state, &mut Vec::new()),
				);
				assert!(!output.shapes.is_empty());
				output.drop_without_applying_deltas();
				assert!(view.settings.open);
			}
		}
	}

	#[test]
	fn long_page_headers_wrap_without_displacing_the_close_control() {
		for width in [240.0, 420.0, 640.0] {
			let ctx = egui::Context::default();
			let heading = "A long localized settings heading that needs to wrap";
			let description =
				"This description deliberately occupies several lines in a narrow settings pane. "
					.repeat(3);
			let frame = |events| {
				let mut close = egui::Rect::NOTHING;
				let mut clicked = false;
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(width + 32.0, 400.0),
						)),
						events,
						..Default::default()
					},
					|ui| {
						ui.set_width(width);
						let available = ui.available_rect_before_wrap();
						let response = page_header(ui, heading, &description, false);
						close = response.rect;
						clicked = response.clicked();
						assert!(
							close.right() <= available.right() + 0.1,
							"width={width} close={close:?}"
						);
						assert_eq!(close.width(), 40.0);
					},
				);
				for shape in &output.shapes {
					if let egui::Shape::Text(text) = &shape.shape {
						assert!(
							text.pos.x + text.galley.size().x <= width + 1.0,
							"text exceeds pane at width={width}"
						);
					}
				}
				output.drop_without_applying_deltas();
				(clicked, close)
			};
			frame(vec![]);
			let (_, close) = frame(vec![]);
			let point = close.center();
			let pointer = |pressed| {
				vec![
					egui::Event::PointerMoved(point),
					egui::Event::PointerButton {
						pos: point,
						button: egui::PointerButton::Primary,
						pressed,
						modifiers: egui::Modifiers::NONE,
					},
				]
			};
			frame(pointer(true));
			assert!(
				frame(pointer(false)).0,
				"close is unreachable at width={width}"
			);
		}
	}

	#[test]
	fn keybinds_shortcut_opens_modal_and_respects_ime() {
		let ctx = egui::Context::default();
		let mut view = MessagingUi::default();
		for ime in [true, false] {
			view.ime_active = ime;
			let mut output = ctx.run_ui(
				egui::RawInput {
					events: vec![egui::Event::Key {
						key: egui::Key::Slash,
						physical_key: None,
						pressed: true,
						repeat: false,
						modifiers: egui::Modifiers::COMMAND,
					}],
					..Default::default()
				},
				|ui| view.keybinds_shortcut(ui.ctx()),
			);
			output.textures_delta.clear();
			assert_eq!(view.shortcuts_modal_open, !ime);
			assert!(!view.settings.open);
		}
	}

	#[test]
	fn clear_local_cache_requires_confirmation_and_cancels_cleanly() {
		let ctx = egui::Context::default();
		crate::design::apply(&ctx);
		let mut view = MessagingUi::default();
		view.settings.open = true;
		view.settings.page = Page::Storage;
		let mut state = State {
			demo: false,
			auth: client_core::auth::AuthState::Authenticated,
			gateway_connected: true,
			..test_support::demo_state()
		};
		let step = |view: &mut MessagingUi, state: &mut State, events| {
			let mut labels = Vec::new();
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(1000.0, 800.0),
					)),
					focused: true,
					events,
					..Default::default()
				},
				|ui| view.show_settings(ui.ctx(), state, &mut Vec::new()),
			);
			for shape in &output.shapes {
				crate::test_ui::visual_text(&shape.shape, &mut labels);
			}
			output.drop_without_applying_deltas();
			labels
		};
		let click = |view: &mut MessagingUi,
		             state: &mut State,
		             labels: &[(String, egui::Rect)],
		             label: &str| {
			let pos = labels
				.iter()
				.rfind(|(text, _)| text == label)
				.unwrap_or_else(|| panic!("missing {label}: {labels:?}"))
				.1
				.center();
			for pressed in [true, false] {
				step(
					view,
					state,
					vec![
						egui::Event::PointerMoved(pos),
						egui::Event::PointerButton {
							pos,
							button: egui::PointerButton::Primary,
							pressed,
							modifiers: egui::Modifiers::NONE,
						},
					],
				);
			}
		};

		let _ = step(&mut view, &mut state, vec![]);
		let labels = step(&mut view, &mut state, vec![]);
		click(&mut view, &mut state, &labels, "Clear cache");
		assert!(!view.clear_cache_requested);
		let _ = step(&mut view, &mut state, vec![]);
		let labels = step(&mut view, &mut state, vec![]);
		click(&mut view, &mut state, &labels, "Cancel");
		assert!(!view.clear_cache_requested);
		assert!(view.settings.open);

		let labels = step(&mut view, &mut state, vec![]);
		click(&mut view, &mut state, &labels, "Clear cache");
		let _ = step(&mut view, &mut state, vec![]);
		let labels = step(&mut view, &mut state, vec![]);
		click(&mut view, &mut state, &labels, "Clear local cache");
		assert!(view.clear_cache_requested);
	}

	#[test]
	fn settings_sub_nav_selection_settles_without_infinite_repaints() {
		let ctx = egui::Context::default();
		crate::design::apply(&ctx);
		let mut view = MessagingUi::default();
		view.settings.open = true;
		view.settings.page = Page::MessagingPermissions;
		let mut state = test_support::demo_state();
		let mut time = 0.0_f64;
		let mut last_delay = std::time::Duration::ZERO;
		for _ in 0..40 {
			time += 0.05;
			let output = ctx.run_ui(
				egui::RawInput {
					time: Some(time),
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(1080.0, 800.0),
					)),
					focused: true,
					..Default::default()
				},
				|ui| view.show_settings(ui.ctx(), &mut state, &mut Vec::new()),
			);
			last_delay = output
				.viewport_output
				.values()
				.map(|viewport| viewport.repaint_delay)
				.min()
				.unwrap_or(std::time::Duration::MAX);
			output.drop_without_applying_deltas();
		}
		assert!(
			last_delay >= std::time::Duration::from_secs(1),
			"idle sub-nav page must settle without continuous repaint requests; got {last_delay:?}"
		);
	}

	#[test]
	fn keybind_capture_clears_when_switching_page_or_closing_settings() {
		let ctx = egui::Context::default();
		crate::design::apply(&ctx);
		let mut state = test_support::demo_state();
		let mut view = MessagingUi::default();
		let run = |view: &mut MessagingUi, state: &mut State| {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(1080.0, 800.0),
					)),
					focused: true,
					..Default::default()
				},
				|ui| view.show_settings(ui.ctx(), state, &mut Vec::new()),
			);
			output.drop_without_applying_deltas();
		};
		view.settings.open = true;
		view.settings.page = Page::Keybinds;
		view.keybind_capture = Some(model::KeybindAction::ToggleMute);
		run(&mut view, &mut state);
		assert_eq!(view.keybind_capture, Some(model::KeybindAction::ToggleMute));

		view.settings.page = Page::General;
		run(&mut view, &mut state);
		assert_eq!(
			view.keybind_capture, None,
			"switching off Keybinds/Voice must clear keybind_capture"
		);

		view.settings.page = Page::Voice;
		view.keybind_capture = Some(model::KeybindAction::PushToTalk);
		view.settings.open = false;
		run(&mut view, &mut state);
		assert_eq!(
			view.keybind_capture, None,
			"closing Settings must clear keybind_capture"
		);
	}
}
