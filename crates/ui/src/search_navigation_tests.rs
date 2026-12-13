use super::*;

fn state() -> State {
	let mut owner = test_support::message(1, Id(10)).author;
	owner.id = Id(1);
	State {
		user: Some(owner),
		auth: client_core::auth::AuthState::Authenticated,
		gateway_connected: true,
		freshness: Freshness::Fresh,
		selected: Some(Id(10)),
		channels: vec![model::Channel {
			topic: None,
			rate_limit_per_user: 0,
			user_limit: 0,
			id: Id(10),
			guild: None,
			parent_id: None,
			position: 0,
			name: "Synthetic search conversation".into(),
			kind: 1,
			recipients: vec![test_support::message(2, Id(10)).author],
			icon: None,
			member_list_id: None,
			tags: None,
			message_count: None,
			last_message: None,
			nsfw: false,
			last_pin_timestamp: None,
		}],
		..State::default()
	}
}
fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
	egui::Event::Key {
		key,
		physical_key: None,
		pressed: true,
		repeat: false,
		modifiers,
	}
}
fn primary() -> egui::Modifiers {
	egui::Modifiers {
		command: true,
		ctrl: !cfg!(target_os = "macos"),
		mac_cmd: cfg!(target_os = "macos"),
		..Default::default()
	}
}
fn frame(
	ctx: &egui::Context,
	view: &mut MessagingUi,
	state: &mut State,
	events: Vec<egui::Event>,
	pane: bool,
	modal: bool,
) -> (Vec<Command>, Vec<(String, egui::Rect)>) {
	frame_with_width(ctx, view, state, events, pane, modal, 420.0)
}
fn frame_with_width(
	ctx: &egui::Context,
	view: &mut MessagingUi,
	state: &mut State,
	events: Vec<egui::Event>,
	pane: bool,
	modal: bool,
	pane_width: f32,
) -> (Vec<Command>, Vec<(String, egui::Rect)>) {
	let mut commands = Vec::new();
	let output = ctx.run_ui(
		egui::RawInput {
			screen_rect: Some(egui::Rect::from_min_size(
				egui::Pos2::ZERO,
				if pane {
					egui::vec2(pane_width, 700.0)
				} else {
					egui::vec2(1200.0, 800.0)
				},
			)),
			events,
			..Default::default()
		},
		|ui| {
			if modal {
				egui::Modal::new(egui::Id::unique("synthetic-search-guard")).show(ctx, |ui| {
					ui.label("Synthetic confirmation");
				});
			}
			if pane {
				view.search.sync(ctx, state, &mut commands);
				view.search.pane(
					ui,
					state,
					&mut commands,
					&mut view.avatars,
					search::MediaUi {
						download: &mut view.timeline.download,
						audio: &mut view.timeline.audio,
						video: &mut view.timeline.video,
					},
					&mut view.profile,
				);
			} else {
				commands.extend(view.show(ui, state));
			}
		},
	);
	fn collect(shape: &egui::Shape, labels: &mut Vec<(String, egui::Rect)>) {
		match shape {
			egui::Shape::Text(text) => labels.push((
				text.galley.text().to_owned(),
				egui::Rect::from_min_size(text.pos, text.galley.size()),
			)),
			egui::Shape::Vec(shapes) => {
				for shape in shapes {
					collect(shape, labels);
				}
			}
			_ => {}
		}
	}
	let mut labels = Vec::new();
	for shape in &output.shapes {
		collect(&shape.shape, &mut labels);
	}
	output.drop_without_applying_deltas();
	ctx.input_mut(|input| input.keys_down.clear());
	(commands, labels)
}
fn page(state: &mut State, total: u64) {
	let request = state.search.as_ref().unwrap().request;
	state.apply_search(
		Id(10),
		request,
		Ok(client_core::search::Outcome::Page(model::SearchPage {
			hits: vec![model::SearchHit {
				id: Id(90),
				channel: Id(10),
				author: test_support::message(90, Id(10)).author,
				mentions: vec![],
				excerpt: "Synthetic result to revisit".into(),
				attachments: vec![],
				embeds: vec![],
				embeds_suppressed: false,
				forwarded: false,
				reactions: vec![],
				sticker_items: vec![],
				reply_to: None,
				reply_deleted: false,
				reply_preview: None,
			}],
			total,
			partial: false,
			pin_cursor: None,
		})),
	);
}
fn click(
	ctx: &egui::Context,
	view: &mut MessagingUi,
	state: &mut State,
	point: egui::Pos2,
) -> Vec<Command> {
	let mut commands = Vec::new();
	for pressed in [true, false] {
		commands.extend(
			frame(
				ctx,
				view,
				state,
				vec![
					egui::Event::PointerMoved(point),
					egui::Event::PointerButton {
						pos: point,
						button: egui::PointerButton::Primary,
						pressed,
						modifiers: egui::Modifiers::NONE,
					},
				],
				true,
				false,
			)
			.0,
		);
	}
	commands
}

#[test]
fn conversation_search_shortcut_focuses_from_composer_and_preserves_results() {
	let ctx = egui::Context::default();
	let mut state = state();
	let mut view = MessagingUi::default();
	for _ in 0..3 {
		frame(&ctx, &mut view, &mut state, vec![], false, false);
	}
	frame(
		&ctx,
		&mut view,
		&mut state,
		vec![egui::Event::Text("Draft stays".into())],
		false,
		false,
	);
	assert_eq!(
		state.drafts.get(&Id(10)).map(String::as_str),
		Some("Draft stays")
	);
	frame(
		&ctx,
		&mut view,
		&mut state,
		vec![key(egui::Key::F, primary())],
		false,
		false,
	);
	assert!(view.search.open);
	frame(
		&ctx,
		&mut view,
		&mut state,
		vec![egui::Event::Text("needle".into())],
		false,
		false,
	);
	let (commands, _) = frame(
		&ctx,
		&mut view,
		&mut state,
		vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
		false,
		false,
	);
	assert!(commands.iter().any(|command| matches!(command, Command::Search { channel: Id(10), guild: None, query, offset: 0, .. } if query == "needle")));
	assert!(
		!commands
			.iter()
			.any(|command| matches!(command, Command::Send { .. }))
	);
	page(&mut state, 75);
	state.request_search_page(1).unwrap();
	page(&mut state, 75);
	let request = state.search.as_ref().unwrap().request;
	frame(
		&ctx,
		&mut view,
		&mut state,
		vec![key(egui::Key::F, primary())],
		false,
		false,
	);
	let search = state.search.as_ref().unwrap();
	assert_eq!(
		(search.request, search.offset, search.query.as_str()),
		(request, 25, "needle")
	);
	assert_eq!(search.page.as_ref().unwrap().hits[0].id, Id(90));
	assert_eq!(state.drafts[&Id(10)], "Draft stays");
}

#[test]
fn conversation_search_shortcut_respects_guards_and_remapping() {
	for guard in 0..4 {
		let ctx = egui::Context::default();
		let mut state = state();
		let mut view = MessagingUi::default();
		frame(&ctx, &mut view, &mut state, vec![], false, false);
		view.settings.open = guard == 0;
		view.ime_active = guard == 1;
		if guard == 3 {
			frame(&ctx, &mut view, &mut state, vec![], false, true);
		}
		let mut events = vec![key(egui::Key::F, primary())];
		if guard == 2 {
			events.insert(
				0,
				egui::Event::Ime(egui::ImeEvent::Preedit {
					text: "語".into(),
					active_range_chars: None,
				}),
			);
		}
		frame(&ctx, &mut view, &mut state, events, false, guard == 3);
		assert!(!view.search.open, "guard {guard} opened background search");
		assert!(state.search.is_none());
	}
	let ctx = egui::Context::default();
	let mut state = state();
	let mut view = MessagingUi::default();
	view.keybinds.search_conversation = model::KeyChord::new("J", model::keybinds::PRIMARY);
	frame(&ctx, &mut view, &mut state, vec![], false, false);
	frame(
		&ctx,
		&mut view,
		&mut state,
		vec![key(egui::Key::F, primary())],
		false,
		false,
	);
	assert!(!view.search.open);
	frame(
		&ctx,
		&mut view,
		&mut state,
		vec![key(egui::Key::J, primary())],
		false,
		false,
	);
	assert!(view.search.open);
	let ctx = egui::Context::default();
	let mut state = self::state();
	let mut view = MessagingUi::default();
	frame(&ctx, &mut view, &mut state, vec![], false, false);
	frame(
		&ctx,
		&mut view,
		&mut state,
		vec![
			egui::Event::Ime(egui::ImeEvent::Preedit {
				text: String::new(),
				active_range_chars: None,
			}),
			key(egui::Key::F, primary()),
		],
		false,
		false,
	);
	assert!(
		view.search.open,
		"idle IME must not block the search shortcut"
	);
}

#[test]
fn result_jump_and_numeric_pager_keep_scope_and_allow_explicit_retry() {
	let ctx = egui::Context::default();
	let mut state = state();
	let mut view = MessagingUi::default();
	view.search
		.open_extension(Id(10), false, Some("needle".into()));
	state.request_search("needle".into(), None).unwrap();
	page(&mut state, 75);
	let request = state.search.as_ref().unwrap().request;
	let mut labels = Vec::new();
	for _ in 0..3 {
		labels = frame(&ctx, &mut view, &mut state, vec![], true, false).1;
	}
	// The explicit jump control is visible without hovering over the result.
	let jump = labels
		.iter()
		.find(|(text, _)| text == "Jump")
		.unwrap()
		.1
		.center();
	let commands = click(&ctx, &mut view, &mut state, jump);
	assert!(commands.iter().any(|command| matches!(
		command,
		Command::HistoryAround {
			channel: Id(10),
			target: Id(90),
			..
		}
	)));
	assert!(view.search.open);
	assert_eq!(state.search.as_ref().unwrap().request, request);
	assert_eq!(state.search.as_ref().unwrap().query, "needle");
	let page_button = |labels: &[(String, egui::Rect)], page: &str| {
		labels
			.iter()
			.find(|(text, _)| text == page)
			.unwrap_or_else(|| panic!("page {page} in {labels:?}"))
			.1
			.center()
	};
	let labels = frame(&ctx, &mut view, &mut state, vec![], true, false).1;
	let loaded = page_button(&labels, "1");
	let commands = click(&ctx, &mut view, &mut state, page_button(&labels, "3"));
	assert!(commands.iter().any(|command| matches!(command, Command::Search { channel: Id(10), query, before: None, offset: 50, .. } if query == "needle")));
	// The next page has no results yet; the pager must stay at the pane's foot.
	let labels = frame(&ctx, &mut view, &mut state, vec![], true, false).1;
	let loading = page_button(&labels, "1");
	assert!(
		(loading.y - loaded.y).abs() < 1.0 && loaded.y > 600.0,
		"pager moved from {loaded:?} to {loading:?} while the page loaded"
	);
	let loading_request = state.search.as_ref().unwrap().request;
	let commands = frame(
		&ctx,
		&mut view,
		&mut state,
		vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
		true,
		false,
	)
	.0;
	assert!(
		!commands
			.iter()
			.any(|command| matches!(command, Command::Search { .. }))
	);
	state.apply_search(
		Id(10),
		loading_request,
		Err(client_core::auth::Failure::Network),
	);
	let labels = frame(&ctx, &mut view, &mut state, vec![], true, false).1;
	let retry = labels
		.iter()
		.find(|(text, _)| text == "Retry page")
		.unwrap()
		.1
		.center();
	let commands = click(&ctx, &mut view, &mut state, retry);
	assert!(
		commands
			.iter()
			.any(|command| matches!(command, Command::Search { offset: 50, .. }))
	);
	let retry_request = state.search.as_ref().unwrap().request;
	state.apply_search(
		Id(10),
		retry_request,
		Err(client_core::auth::Failure::Network),
	);
	let labels = frame(&ctx, &mut view, &mut state, vec![], true, false).1;
	let commands = click(&ctx, &mut view, &mut state, page_button(&labels, "2"));
	assert!(
		commands
			.iter()
			.any(|command| matches!(command, Command::Search { offset: 25, .. }))
	);
	page(&mut state, 75);
	for dark in [false, true] {
		ctx.set_visuals(if dark {
			egui::Visuals::dark()
		} else {
			egui::Visuals::light()
		});
		for width in [200.0, 220.0] {
			let mut labels = Vec::new();
			for _ in 0..3 {
				labels =
					frame_with_width(&ctx, &mut view, &mut state, vec![], true, false, width).1;
			}
			let pager: Vec<_> = labels
				.iter()
				.filter(|(text, _)| matches!(text.as_str(), "1" | "2" | "3"))
				.collect();
			assert_eq!(pager.len(), 3, "every page stays visible: {labels:?}");
			assert!(
				pager.iter().all(|(_, rect)| rect.left() >= 0.0
					&& rect.right() <= width
					&& rect.bottom() <= 700.0),
				"pager exceeds {width}px pane: {pager:?}"
			);
		}
	}
}

#[test]
fn search_escape_respects_modals_popups_and_foreground_overlays() {
	let escape = || key(egui::Key::Escape, egui::Modifiers::NONE);

	// 1. Foreground modal blocks SearchUi::sync Escape.
	let ctx = egui::Context::default();
	let mut state = self::state();
	let mut view = MessagingUi::default();
	view.search
		.open_extension(Id(10), false, Some("needle".into()));
	frame(&ctx, &mut view, &mut state, vec![], false, true);
	frame(&ctx, &mut view, &mut state, vec![escape()], false, true);
	assert!(
		view.search.open,
		"background search must not steal Escape from an active modal"
	);

	// 2. Open popup blocks SearchUi::sync Escape.
	let ctx = egui::Context::default();
	let mut state = self::state();
	let mut view = MessagingUi::default();
	view.search
		.open_extension(Id(10), false, Some("needle".into()));
	frame(&ctx, &mut view, &mut state, vec![], false, false);
	let popup_id = egui::Id::unique("synthetic-search-escape-popup");
	egui::Popup::open_id(&ctx, popup_id);
	frame(&ctx, &mut view, &mut state, vec![escape()], false, false);
	assert!(
		view.search.open,
		"background search must not steal Escape from an open popup"
	);
	egui::Popup::close_id(&ctx, popup_id);

	// 3. Profile popout above Search owns Escape first; next Escape closes Search.
	let ctx = egui::Context::default();
	let mut state = self::state();
	let mut view = MessagingUi::default();
	view.search
		.open_extension(Id(10), false, Some("needle".into()));
	let user = state.user.clone().unwrap();
	view.profile.command_open(user);
	frame(&ctx, &mut view, &mut state, vec![], false, false);
	frame(&ctx, &mut view, &mut state, vec![escape()], false, false);
	assert!(
		view.profile.open_user().is_none(),
		"Escape should close the foreground profile popout first"
	);
	assert!(
		view.search.open,
		"background search must remain open while profile popout handles Escape"
	);
	frame(&ctx, &mut view, &mut state, vec![escape()], false, false);
	assert!(!view.search.open);

	// 4. Mentions inbox above Search owns Escape first.
	let ctx = egui::Context::default();
	let mut state = self::state();
	let mut view = MessagingUi::default();
	view.search
		.open_extension(Id(10), false, Some("needle".into()));
	view.inbox_open = true;
	frame(&ctx, &mut view, &mut state, vec![], false, false);
	frame(&ctx, &mut view, &mut state, vec![escape()], false, false);
	assert!(!view.inbox_open);
	assert!(
		view.search.open,
		"background search must remain open while mentions inbox handles Escape"
	);
}

#[test]
fn browse_channels_search_shortcut_respects_guards() {
	for guard in 0..3 {
		let ctx = egui::Context::default();
		let mut state = test_support::demo_state();
		let guild = state.guilds[0].id;
		state.browse_channels = Some(guild);
		let mut view = MessagingUi {
			guild: Some(guild),
			..Default::default()
		};
		frame(&ctx, &mut view, &mut state, vec![], false, false);
		// Clear initial browse_channels search focus before testing Ctrl+F.
		ctx.memory_mut(|m| m.stop_text_input());
		view.settings.open = guard == 0;
		if guard == 1 {
			frame(&ctx, &mut view, &mut state, vec![], false, true);
		}
		let popup_id = egui::Id::unique(("synthetic-browse-popup", guard));
		if guard == 2 {
			egui::Popup::open_id(&ctx, popup_id);
		}
		let mut shortcut_consumed = false;
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(1200.0, 800.0),
				)),
				focused: true,
				events: vec![key(egui::Key::F, primary())],
				..Default::default()
			},
			|ui| {
				if guard == 1 {
					egui::Modal::new(egui::Id::unique("synthetic-browse-guard")).show(
						ui.ctx(),
						|ui| {
							ui.label("Blocking modal");
						},
					);
				}
				let _ = view.show(ui, &mut state);
				shortcut_consumed = !ui.input(|i| i.key_pressed(egui::Key::F));
			},
		);
		output.drop_without_applying_deltas();
		assert!(
			!shortcut_consumed,
			"guard {guard} allowed Browse Channels Ctrl+F to consume shortcut"
		);
	}
}
