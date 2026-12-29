use client_core::{Command, State};
use model::archives::Kind;

#[derive(Default)]
pub struct ArchivesUi {
	pub focus: bool,
	/// Parent channel a new thread was requested for from this dialog.
	pub create_requested: Option<model::Id>,
	filter: String,
}

impl ArchivesUi {
	pub fn show(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		commands: &mut Vec<Command>,
		avatars: &mut crate::avatars::Avatars,
	) {
		let Some(view) = &state.archives else {
			return;
		};
		let parent = view.parent;
		let allowed = state.can_archive(parent, view.kind);
		let supports_private = state.channel(parent).is_some_and(|c| c.kind == 0);
		let mut request = None;
		let mut target = None;
		let mut active_target = None;
		let active = state.active_threads(parent);
		let mut create = false;
		let filter = self.filter.trim().to_lowercase();
		let matches = |name: &str| filter.is_empty() || name.to_lowercase().contains(&filter);
		let can_create = state.can_create_thread(parent) || state.can_create_private_thread(parent);
		let action_pending = state.channel_action_pending();
		let toolbar_stacked = std::cell::Cell::new(false);
		let response = crate::dialog::Dialog::new(
			"archived-threads",
			crate::i18n::translate("archives-show-threads"),
		)
		.icon(crate::icons::Icon::Thread)
		.width(520.0)
		.show_with_toolbar(
			ctx,
			|d| {
				let available_height = d.available_height();
				d.content(|ui| {
					let colors = crate::design::palette(ui);
					let shown: Vec<_> = active
						.iter()
						.filter(|thread| matches(&thread.name))
						.collect();
					let has_active = !active.is_empty();
					let has_older_area = view.loading || view.page.is_some();
					let chrome = 240.0
						+ if toolbar_stacked.get() { 44.0 } else { 0.0 }
						+ if has_active { 40.0 } else { 0.0 }
						+ if !allowed { 48.0 } else { 0.0 }
						+ if view.error.is_some() { 48.0 } else { 0.0 };
					let list_budget = (available_height - chrome).clamp(120.0, 540.0);
					let (active_max_height, older_max_height) = match (has_active, has_older_area) {
						(true, true) => {
							let min_each = (list_budget * 0.5).min(72.0);
							let active_share = (list_budget * 0.48).clamp(min_each, 236.0);
							let older_share = (list_budget - active_share).clamp(min_each, 304.0);
							(active_share, older_share)
						}
						(true, false) => (list_budget.min(360.0), 0.0),
						(false, _) => (0.0, list_budget.min(420.0)),
					};
					if has_active {
						section(
							ui,
							&format!(
								"{} {}",
								shown.len(),
								crate::i18n::translate("archives-show-archives-active-threads")
							),
							&colors,
						);
						if shown.is_empty() {
							crate::dialog::hint(
								ui,
								"archives-show-no-active-thread-matches-this-search",
							);
						} else {
							egui::ScrollArea::vertical()
								.id_salt(("active-threads", parent))
								.max_height(active_max_height)
								.auto_shrink([false, true])
								.animated(false)
								.show(ui, |ui| {
									ui.spacing_mut().item_spacing.y = CARD_GAP;
									for thread in &shown {
										let card = thread_card(ui, state, thread, avatars, &colors);
										if card.clicked() {
											active_target = Some(thread.id);
										}
									}
								});
						}
						ui.add_space(12.0);
					}
					ui.horizontal(|ui| {
						ui.label(
							crate::design::semibold(
								ui,
								crate::i18n::translate("archives-show-older-threads"),
								12.0,
							)
							.color(colors.muted),
						);
						ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
							if supports_private {
								let mut kind = view.kind;
								ui.add_enabled_ui(allowed && !view.loading, |ui| {
									egui::ComboBox::from_id_salt(("archive-kind", parent))
										.width(112.0)
										.selected_text(crate::i18n::translate(match kind {
											Kind::Public => "archive-public",
											Kind::JoinedPrivate => "archive-joined-private",
											Kind::Private => "archive-private",
										}))
										.show_ui(ui, |ui| {
											for (option, label) in [
												(Kind::Public, "archive-public"),
												(Kind::JoinedPrivate, "archive-joined-private"),
												(Kind::Private, "archive-private"),
											] {
												ui.add_enabled_ui(
													state.can_archive(parent, option),
													|ui| {
														ui.selectable_value(
															&mut kind,
															option,
															crate::i18n::translate(label),
														);
													},
												);
											}
										});
								});
								if kind != view.kind {
									request = Some((kind, None));
								}
							}
							let action = if view.error.is_some() {
								Some(("archives-action-retry", view.before))
							} else {
								view.page
									.as_ref()
									.and_then(|page| page.next)
									.map(|before| ("archives-action-older", Some(before)))
							};
							if let Some((label, before)) = action
								&& ui
									.add_enabled_ui(allowed && !view.loading, |ui| {
										crate::dialog::action(
											ui,
											label,
											crate::dialog::Action::Neutral,
										)
									})
									.inner
									.clicked()
							{
								request = Some((view.kind, before));
							}
							if ui
								.add_enabled_ui(allowed && !view.loading, |ui| {
									crate::icons::button(
										ui,
										crate::icons::Icon::Reload,
										24.0,
										"archives-action-reload",
									)
								})
								.inner
								.clicked()
							{
								request = Some((view.kind, None));
							}
						});
					});
					ui.add_space(6.0);
					if !allowed {
						crate::dialog::notice(
							ui,
							crate::dialog::Level::Warning,
							"archives-show-archives-are-unavailable-while-disconnected-or-without-channel-access",
						);
					}
					if let Some(error) = view.error {
						crate::dialog::notice(ui, crate::dialog::Level::Error, error);
					}
					if view.loading {
						let skeletons = ((older_max_height / (CARD_HEIGHT + CARD_GAP)).floor()
							as usize)
							.clamp(1, 3);
						ui.scope(|ui| {
							ui.spacing_mut().item_spacing.y = CARD_GAP;
							for index in 0..skeletons {
								thread_card_skeleton(ui, &colors, index == 0);
							}
						});
					} else if let Some(page) = &view.page {
						let older: Vec<_> = page
							.threads
							.iter()
							.filter(|thread| matches(&thread.name))
							.collect();
						if !older.is_empty() {
							ui.scope(|ui| {
								ui.spacing_mut().item_spacing.y = CARD_GAP;
								egui::ScrollArea::vertical()
									.id_salt(("archive-page", view.request))
									.max_height(older_max_height)
									.auto_shrink([false, true])
									.animated(false)
									.show_rows(ui, CARD_HEIGHT, older.len(), |ui, range| {
										for thread in &older[range] {
											ui.push_id(thread.id, |ui| {
												ui.add_enabled_ui(allowed && !view.loading, |ui| {
													if thread_card(
														ui, state, thread, avatars, &colors,
													)
													.clicked()
													{
														target = Some(thread.id);
													}
												});
											});
										}
									});
							});
						} else if !view.loading {
							crate::dialog::hint(
								ui,
								if page.threads.is_empty() {
									"archives-show-no-older-threads-returned"
								} else {
									"archives-show-no-older-thread-matches-this-search"
								},
							);
						}
					}
				});
			},
			|ui| {
				let available = ui.available_width();
				let create_label = crate::i18n::translate("archives-show-create");
				let label_width = ui
					.painter()
					.layout_no_wrap(
						create_label,
						egui::FontId::new(14.0, crate::design::medium_family(ui.ctx())),
						egui::Color32::WHITE,
					)
					.size()
					.x;
				let shared_width = available - (label_width + 32.0).max(92.0) - 8.0;
				// Long translated labels can move below the full-width field. Keep the
				// same child ID and focus order in both arrangements.
				let stacked = shared_width < 120.0;
				toolbar_stacked.set(stacked);
				let layout = if stacked {
					egui::Layout::top_down(egui::Align::Min)
				} else {
					egui::Layout::left_to_right(egui::Align::Center)
				};
				let field_width = if stacked { available } else { shared_width };
				let row_height = if stacked {
					crate::design::BUTTON_HEIGHT * 2.0 + 8.0
				} else {
					crate::design::BUTTON_HEIGHT
				};
				ui.allocate_ui_with_layout(egui::vec2(available, row_height), layout, |ui| {
					ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
					let field = ui
						.allocate_ui_with_layout(
							egui::vec2(field_width, crate::design::BUTTON_HEIGHT),
							egui::Layout::left_to_right(egui::Align::Center),
							|ui| {
								crate::dialog::input(
									ui,
									egui::TextEdit::singleline(&mut self.filter)
										.align(egui::Align2::LEFT_CENTER)
										.char_limit(100)
										.hint_text(crate::i18n::translate(
											"archives-show-search-for-thread-name",
										)),
								)
							},
						)
						.inner;
					self.filter.shrink_to_fit();
					ui.add_enabled_ui(can_create && !action_pending, |ui| {
						create = crate::dialog::action(
							ui,
							"archives-show-create",
							crate::dialog::Action::Primary,
						)
						.on_disabled_hover_text(crate::i18n::translate(
							"archives-show-you-cannot-start-a-thread-in-this-channel",
						))
						.clicked();
					});
					if field.changed() {
						ui.ctx().request_repaint();
					}
					if self.focus {
						field.request_focus();
						self.focus = false;
					}
				});
			},
		);
		if create {
			self.create_requested = Some(parent);
		}
		if response.close {
			self.filter.clear();
			commands.push(state.clear_archives());
		} else if let Some((kind, before)) = request {
			if let Some(command) = state.request_archives(parent, kind, before) {
				commands.push(command);
			}
		} else if let Some(target) = target
			&& let Some(command) = state.open_archived_thread(target)
		{
			commands.push(command);
		} else if let Some(target) = active_target {
			commands.push(state.clear_archives());
			if let Some(command) = state.select(target) {
				commands.push(command);
			}
		}
	}
}

const CARD_HEIGHT: f32 = 64.0;
const CARD_GAP: f32 = 8.0;

fn section(ui: &mut egui::Ui, label: &str, colors: &crate::design::Palette) {
	ui.label(crate::design::semibold(ui, label, 12.0).color(colors.muted));
	ui.add_space(6.0);
}

fn thread_card_skeleton(ui: &mut egui::Ui, colors: &crate::design::Palette, announce: bool) {
	let (rect, response) = ui.allocate_exact_size(
		egui::vec2(ui.available_width(), CARD_HEIGHT),
		egui::Sense::hover(),
	);
	if ui.is_rect_visible(rect) {
		ui.painter()
			.rect_filled(rect, crate::design::RADIUS_CONTROL, colors.raised);
		let inner_width = (rect.width() - 28.0).max(40.0);
		let title_bar = egui::Rect::from_min_size(
			egui::pos2(rect.left() + 14.0, rect.top() + 13.0),
			egui::vec2((inner_width * 0.56).min(240.0), 14.0),
		);
		let avatar = egui::pos2(rect.left() + 22.0, rect.top() + 44.0);
		let meta_bar = egui::Rect::from_min_size(
			egui::pos2(rect.left() + 36.0, rect.top() + 39.0),
			egui::vec2((inner_width * 0.38).min(170.0), 11.0),
		);
		ui.painter()
			.rect_filled(title_bar, crate::design::RADIUS_MICRO, colors.hover);
		ui.painter().circle_filled(avatar, 8.0, colors.hover);
		ui.painter()
			.rect_filled(meta_bar, crate::design::RADIUS_MICRO, colors.hover);
	}
	if announce {
		response.widget_info(|| {
			egui::WidgetInfo::labeled(
				egui::Role::ProgressIndicator,
				ui.is_enabled(),
				crate::i18n::translate("archives-show-loading-older-threads"),
			)
		});
	}
}

/// Discord-style thread card: bold name, who started it (when the starter message is in the
/// open channel) and relative activity. The whole card opens the thread.
fn thread_card(
	ui: &mut egui::Ui,
	state: &State,
	thread: &model::Channel,
	avatars: &mut crate::avatars::Avatars,
	colors: &crate::design::Palette,
) -> egui::Response {
	let (rect, response) = ui.allocate_exact_size(
		egui::vec2(ui.available_width(), CARD_HEIGHT),
		egui::Sense::click(),
	);
	let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
	if ui.is_rect_visible(rect) {
		let frame = crate::design::interactive_card_frame(ui, &response);
		ui.painter().add(frame.paint(rect));
		let inner = rect.shrink2(egui::vec2(14.0, 9.0));
		ui.scope_builder(
			egui::UiBuilder::new()
				.max_rect(inner)
				.layout(egui::Layout::top_down(egui::Align::Min)),
			|ui| {
				ui.spacing_mut().item_spacing = egui::vec2(5.0, 4.0);
				ui.add(
					egui::Label::new(
						crate::design::semibold(ui, thread.name.as_str(), 15.0)
							.color(colors.text_strong),
					)
					.truncate()
					.selectable(false),
				);
				ui.horizontal(|ui| {
					// The thread shares its id with its starter, so the open channel may hold it.
					if let Some(starter) = state.timeline.get(thread.id) {
						avatars.show_plain(ui, &starter.author, 16.0, state.demo);
						ui.add(
							egui::Label::new(
								egui::RichText::new(crate::i18n::translate(
									"archives-thread-card-started-by",
								))
								.size(12.0)
								.color(colors.muted),
							)
							.selectable(false),
						);
						ui.add(
							egui::Label::new(crate::role_names::galley(
								ui,
								state.message_author_name(starter),
								egui::FontId::new(12.0, crate::design::medium_family(ui.ctx())),
								state.message_author_colors(starter),
								colors.raised,
								colors.text_strong,
								ui.available_width(),
							))
							.truncate()
							.selectable(false),
						);
						ui.add(
							egui::Label::new(
								egui::RichText::new("·").size(12.0).color(colors.muted),
							)
							.selectable(false),
						);
					}
					ui.add(
						egui::Label::new(
							egui::RichText::new(crate::timeline::thread_activity(thread))
								.size(12.0)
								.color(colors.muted),
						)
						.truncate()
						.selectable(false),
					);
				});
			},
		);
	}
	let label = format!(
		"{} “{}”",
		crate::i18n::translate("archives-thread-card-open-thread"),
		thread.name
	);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
	response.on_hover_text(label)
}

#[cfg(test)]
mod tests {
	use super::*;
	use model::{
		Channel, Id,
		archives::{Cursor, Page},
	};

	fn channel(id: u64, kind: u8, parent_id: Option<Id>) -> Channel {
		Channel {
			nsfw: false,
			last_pin_timestamp: None,
			topic: None,
			rate_limit_per_user: 0,
			user_limit: 0,
			id: Id(id),
			guild: Some(Id(100)),
			parent_id,
			kind,
			position: 0,
			name: format!("Synthetic thread {id}"),
			recipients: vec![],
			last_message: None,
			member_list_id: None,
			tags: None,
			message_count: None,
			icon: None,
		}
	}
	fn archive_state(kind: u8) -> State {
		let mut state = test_support::demo_state();
		state.demo = false;
		state.auth = client_core::auth::AuthState::Authenticated;
		state.gateway_connected = true;
		let mut parent = channel(7, kind, None);
		parent.guild = Some(state.guilds[0].id);
		state.channels = vec![parent];
		state
			.permissions
			.replace(test_support::permission_snapshot(&state))
			.unwrap();
		state.request_archives(Id(7), Kind::Public, None).unwrap();
		let request = state.archives.as_ref().unwrap().request;
		state.apply_archives(
			Id(7),
			request,
			Ok(Page {
				threads: vec![],
				next: None,
			}),
		);
		state
	}

	#[test]
	fn archive_scope_disables_only_unavailable_kinds() {
		for can_manage in [false, true] {
			let ctx = egui::Context::default();
			ctx.enable_accesskit();
			ctx.memory_mut(|memory| memory.set_everything_is_visible(true));
			let mut state = archive_state(0);
			if !can_manage {
				for guild in state.permissions.guilds.values_mut() {
					for role in guild.roles.as_mut().unwrap() {
						role.bits &= !model::permissions::MANAGE_THREADS;
					}
				}
				state.permissions.clear_cache();
			}
			let mut archives = ArchivesUi::default();
			let mut avatars = crate::avatars::Avatars::default();
			let mut commands = vec![];
			for _ in 0..2 {
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(640.0, 480.0),
						)),
						..Default::default()
					},
					|_| archives.show(&ctx, &mut state, &mut commands, &mut avatars),
				);
				let nodes = &output
					.platform_output
					.accesskit_update
					.as_ref()
					.unwrap()
					.nodes;
				for (label, enabled) in [
					("Public", true),
					("Joined private", true),
					("Private", can_manage),
				] {
					let node = nodes
						.iter()
						.find(|(_, node)| node.label() == Some(label))
						.expect(label);
					assert_eq!(!node.1.is_disabled(), enabled, "{label}");
				}
				output.drop_without_applying_deltas();
			}
			assert!(commands.is_empty());
		}
	}

	#[test]
	fn archive_search_distinguishes_no_matches_from_an_empty_page() {
		let ctx = egui::Context::default();
		ctx.enable_accesskit();
		let mut state = archive_state(15);
		let mut archives = ArchivesUi {
			filter: "absent".into(),
			..Default::default()
		};
		let mut avatars = crate::avatars::Avatars::default();
		let mut commands = vec![];
		for populated in [false, true] {
			if populated {
				let mut thread = channel(8, 11, Some(Id(7)));
				thread.guild = Some(state.guilds[0].id);
				state
					.archives
					.as_mut()
					.unwrap()
					.page
					.as_mut()
					.unwrap()
					.threads
					.push(thread);
			}
			let expected = crate::i18n::translate(if populated {
				"archives-show-no-older-thread-matches-this-search"
			} else {
				"archives-show-no-older-threads-returned"
			});
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(640.0, 480.0),
					)),
					..Default::default()
				},
				|_| archives.show(&ctx, &mut state, &mut commands, &mut avatars),
			);
			let labels: Vec<_> = output
				.platform_output
				.accesskit_update
				.as_ref()
				.unwrap()
				.nodes
				.iter()
				.filter_map(|(_, node)| node.label().or_else(|| node.value()))
				.map(str::to_owned)
				.collect();
			output.drop_without_applying_deltas();
			assert!(labels.contains(&expected), "{expected}: {labels:?}");
		}
		assert!(commands.is_empty());
	}
	fn frame(ctx: &egui::Context, key: Option<egui::Key>, draw: impl FnMut(&mut egui::Ui)) {
		let _ = frame_focus(ctx, key, draw);
	}
	fn frame_focus(
		ctx: &egui::Context,
		key: Option<egui::Key>,
		draw: impl FnMut(&mut egui::Ui),
	) -> Option<String> {
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(420.0, 480.0),
				)),
				events: key
					.into_iter()
					.flat_map(|key| {
						[true, false].map(move |pressed| egui::Event::Key {
							key,
							physical_key: None,
							pressed,
							repeat: false,
							modifiers: egui::Modifiers::NONE,
						})
					})
					.collect(),
				..Default::default()
			},
			draw,
		);
		let no_platform_commands = output.platform_output.commands.is_empty();
		let focused = output
			.platform_output
			.events
			.iter()
			.find_map(|event| match event {
				egui::output::OutputEvent::FocusGained(info) => info.label.clone(),
				_ => None,
			});
		output.drop_without_applying_deltas();
		assert!(no_platform_commands);
		focused
	}

	fn activate_by_tab(ctx: &egui::Context, label: &str, mut draw: impl FnMut(&mut egui::Ui)) {
		// Rebuild the page (and honor its initial search focus), then drive real key taps.
		frame(ctx, None, &mut draw);
		for _ in 0..16 {
			if frame_focus(ctx, Some(egui::Key::Tab), &mut draw).as_deref() == Some(label) {
				frame(ctx, Some(egui::Key::Enter), &mut draw);
				return;
			}
		}
		panic!("archive action not reachable with Tab: {label}");
	}
	#[test]
	fn forum_archive_is_keyboard_accessible_paginates_and_opens_only_history() {
		for dark in [false, true] {
			let ctx = egui::Context::default();
			ctx.set_visuals(if dark {
				egui::Visuals::dark()
			} else {
				egui::Visuals::light()
			});
			let mut state = State {
				user: Some(model::User {
					member_avatar: None,
					username: None,
					id: Id(2),
					name: "Synthetic member".into(),
					avatar: None,
					webhook: false,
					kind: Default::default(),
					discriminator: 0,
					primary_guild: None,
					cosmetics: None,
				}),
				auth: client_core::auth::AuthState::Authenticated,
				gateway_connected: true,
				guilds: vec![model::Guild {
					default_message_notifications: None,
					stickers: None,
					id: Id(100),
					name: "Synthetic".into(),
					icon: None,
					emojis: None,
				}],
				channels: vec![channel(7, 15, None)],
				..State::default()
			};
			state
				.permissions
				.replace(test_support::permission_snapshot(&state))
				.unwrap();
			let mut ui = crate::MessagingUi {
				guild: Some(Id(100)),
				..Default::default()
			};
			frame(&ctx, None, |root| {
				assert!(ui.channel_list(root, &mut state).is_none());
			});
			assert!(ui.archive_parent.is_none());
			// The forum row is now a destination; the header Threads control opens archives.
			for key in [egui::Key::Tab, egui::Key::Enter] {
				frame(&ctx, Some(key), |root| {
					if ui.channel_list(root, &mut state) == Some(Id(7)) {
						ui.archive_parent = Some(Id(7));
					}
				});
			}
			assert_eq!(ui.archive_parent.take(), Some(Id(7)));
			assert!(state.selected.is_none());
			let mut commands = vec![state.request_archives(Id(7), Kind::Public, None).unwrap()];
			ui.archives.focus = true;
			for _ in 0..2 {
				frame(&ctx, None, |_| {
					ui.archives
						.show(&ctx, &mut state, &mut commands, &mut ui.avatars)
				});
			}
			assert_eq!(commands.len(), 1); // Opening/loading never submits another request.
			let request = state.archives.as_ref().unwrap().request;
			let before = Cursor::Time(1_700_000_000_000_000_000);
			state.apply_archives(
				Id(7),
				request,
				Ok(Page {
					threads: vec![channel(8, 11, Some(Id(7)))],
					next: Some(before),
				}),
			);
			activate_by_tab(
				&ctx,
				&crate::i18n::translate("archives-action-older"),
				|_| {
					ui.archives
						.show(&ctx, &mut state, &mut commands, &mut ui.avatars)
				},
			);
			assert!(
				matches!(commands.last(), Some(Command::Archives { before: Some(cursor), .. }) if *cursor == before)
			);
			assert!(state.archives.as_ref().unwrap().page.is_none());
			let request = state.archives.as_ref().unwrap().request;
			state.apply_archives(
				Id(7),
				request,
				Ok(Page {
					threads: vec![channel(9, 11, Some(Id(7)))],
					next: None,
				}),
			);
			ui.archives.focus = true;
			// With no Older control, keyboard Reload returns from an older page to the newest.
			activate_by_tab(
				&ctx,
				&crate::i18n::translate("archives-action-reload"),
				|_| {
					ui.archives
						.show(&ctx, &mut state, &mut commands, &mut ui.avatars)
				},
			);
			assert!(matches!(
				commands.last(),
				Some(Command::Archives {
					parent: Id(7),
					before: None,
					..
				})
			));
			assert!(state.archives.as_ref().unwrap().loading);
			let request = state.archives.as_ref().unwrap().request;
			state.apply_archives(
				Id(7),
				request,
				Ok(Page {
					threads: vec![channel(9, 11, Some(Id(7)))],
					next: None,
				}),
			);
			ui.archives.focus = true;
			// Follow keyboard focus to the named result, independent of toolbar order.
			activate_by_tab(
				&ctx,
				&format!(
					"{} “Synthetic thread 9”",
					crate::i18n::translate("archives-thread-card-open-thread")
				),
				|_| {
					ui.archives
						.show(&ctx, &mut state, &mut commands, &mut ui.avatars)
				},
			);
			assert!(matches!(
				commands.last(),
				Some(Command::History { channel: Id(9), .. })
			));
			assert_eq!(state.selected, Some(Id(9)));
			assert!(state.archives.is_none());
			state.request_archives(Id(7), Kind::Public, None).unwrap();
			let request = state.archives.as_ref().unwrap().request;
			state.apply_archives(
				Id(7),
				request,
				Ok(Page {
					threads: vec![],
					next: None,
				}),
			);
			let count = commands.len();
			frame(&ctx, None, |_| {
				ui.archives
					.show(&ctx, &mut state, &mut commands, &mut ui.avatars)
			});
			assert_eq!(commands.len(), count);
			frame(&ctx, Some(egui::Key::Escape), |_| {
				ui.archives
					.show(&ctx, &mut state, &mut commands, &mut ui.avatars)
			});
			assert!(state.archives.is_none());
			assert!(matches!(commands.last(), Some(Command::CancelSearch)));
		}
	}

	#[test]
	fn archives_escape_respects_popups_and_foreground_modals() {
		let ctx = egui::Context::default();
		let mut state = State {
			user: Some(test_support::message(2, Id(7)).author),
			auth: client_core::auth::AuthState::Authenticated,
			gateway_connected: true,
			guilds: vec![model::Guild {
				default_message_notifications: None,
				stickers: None,
				id: Id(100),
				name: "Synthetic".into(),
				icon: None,
				emojis: None,
			}],
			channels: vec![channel(7, 0, None)],
			..State::default()
		};
		state
			.permissions
			.replace(test_support::permission_snapshot(&state))
			.unwrap();
		state.request_archives(Id(7), Kind::Public, None).unwrap();
		let mut ui = crate::MessagingUi {
			guild: Some(Id(100)),
			..Default::default()
		};
		let mut commands = Vec::new();
		// Settle the modal layout first so top_modal_layer is active.
		frame(&ctx, None, |_| {
			ui.archives
				.show(&ctx, &mut state, &mut commands, &mut ui.avatars);
		});
		// Open an unrelated popup; Escape must not close ArchivesUi while the popup is open.
		let popup_id = egui::Id::unique("synthetic-archives-popup");
		egui::Popup::open_id(&ctx, popup_id);
		assert!(egui::Popup::is_any_open(&ctx));
		frame(&ctx, Some(egui::Key::Escape), |_| {
			ui.archives
				.show(&ctx, &mut state, &mut commands, &mut ui.avatars);
		});
		assert!(
			state.archives.is_some(),
			"ArchivesUi must not steal Escape while a popup is open"
		);
		egui::Popup::close_id(&ctx, popup_id);

		// A foreground modal above ArchivesUi owns Escape first (two frames settle egui's
		// Area ordering and top_modal_layer promotion above an already-open modal).
		let mut foreground_closed = false;
		for _ in 0..2 {
			frame(&ctx, None, |_| {
				ui.archives
					.show(&ctx, &mut state, &mut commands, &mut ui.avatars);
				egui::Modal::new(egui::Id::unique("synthetic-foreground-modal")).show(&ctx, |ui| {
					ui.label("Foreground modal");
				});
			});
		}
		frame(&ctx, Some(egui::Key::Escape), |_| {
			ui.archives
				.show(&ctx, &mut state, &mut commands, &mut ui.avatars);
			let modal =
				egui::Modal::new(egui::Id::unique("synthetic-foreground-modal")).show(&ctx, |ui| {
					ui.label("Foreground modal");
				});
			foreground_closed |= modal.should_close();
		});
		assert!(foreground_closed);
		assert!(
			state.archives.is_some(),
			"ArchivesUi must stay open when a foreground modal handles Escape"
		);
	}

	#[test]
	fn archived_threads_modal_settles_without_runaway_growth() {
		for viewport in [egui::vec2(1280.0, 720.0), egui::vec2(420.0, 480.0)] {
			for loading in [false, true] {
				let ctx = egui::Context::default();
				crate::design::apply(&ctx);
				let mut state = archive_state(0);
				let guild = state.guilds[0].id;
				let mut starter = test_support::message(16, Id(7));
				starter.author.name = "Starter".into();
				state.timeline.insert(starter, false, false).unwrap();
				for id in 11..=16 {
					let mut thread = channel(id, 11, Some(Id(7)));
					thread.guild = Some(guild);
					thread.name = format!("Active thread {id}");
					state.channels.push(thread);
				}
				state.request_archives(Id(7), Kind::Public, None).unwrap();
				if !loading {
					let older = (21..=28)
						.map(|id| {
							let mut thread = channel(id, 11, Some(Id(7)));
							thread.guild = Some(guild);
							thread.name = format!("Older thread {id}");
							thread
						})
						.collect();
					let request = state.archives.as_ref().unwrap().request;
					state.apply_archives(
						Id(7),
						request,
						Ok(Page {
							threads: older,
							next: Some(Cursor::Time(1_700_000_000_000_000_000)),
						}),
					);
				}
				let mut archives = ArchivesUi::default();
				let mut avatars = crate::avatars::Avatars::default();
				let mut commands = Vec::new();
				let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, viewport);
				let mut heights = Vec::new();
				let mut text = Vec::new();
				let mut settled_without_discard = false;
				for _ in 0..8 {
					text.clear();
					let output = ctx.run_ui(
						egui::RawInput {
							screen_rect: Some(screen),
							focused: true,
							..Default::default()
						},
						|_| archives.show(&ctx, &mut state, &mut commands, &mut avatars),
					);
					for shape in &output.shapes {
						crate::test_ui::logical_text(&shape.shape, &mut text);
					}
					let modal_rect = ctx
						.memory(|m| m.area_rect(egui::Id::unique("archived-threads")))
						.expect("archived-threads modal rect");
					heights.push(modal_rect.height());
					settled_without_discard = !ctx.will_discard();
					output.drop_without_applying_deltas();
				}
				let modal_rect = ctx
					.memory(|m| m.area_rect(egui::Id::unique("archived-threads")))
					.unwrap();
				assert!(
					modal_rect.width() <= screen.width() + 1.0,
					"viewport={viewport:?} loading={loading}: modal {modal_rect:?} exceeds width"
				);
				assert!(
					modal_rect.height() <= screen.height() + 1.0,
					"viewport={viewport:?} loading={loading}: modal {modal_rect:?} exceeds height"
				);
				assert!(
					modal_rect.top() >= screen.top() - 1.0
						&& modal_rect.bottom() <= screen.bottom() + 1.0,
					"viewport={viewport:?} loading={loading}: modal {modal_rect:?} clipped vertically"
				);
				let delta = (heights[heights.len() - 1] - heights[heights.len() - 4]).abs();
				assert!(
					delta < 1.0,
					"viewport={viewport:?} loading={loading}: runaway height growth {heights:?}"
				);
				assert!(
					settled_without_discard,
					"viewport={viewport:?} loading={loading}: modal failed to settle without discard"
				);
				let header_title = crate::i18n::translate("archives-show-threads");
				let search_hint = crate::i18n::translate("archives-show-search-for-thread-name");
				let create_label = crate::i18n::translate("archives-show-create");
				for expected in [header_title, search_hint, create_label] {
					let (_, rect) = text
						.iter()
						.find(|(label, _)| label == &expected)
						.unwrap_or_else(|| {
							panic!(
								"viewport={viewport:?} loading={loading}: missing {expected:?} in {text:?}"
							)
						});
					assert!(
						screen.expand(1.0).contains_rect(*rect)
							&& modal_rect.expand(1.0).contains_rect(*rect),
						"viewport={viewport:?} loading={loading}: {expected:?} rect {rect:?} outside screen={screen:?} modal={modal_rect:?}"
					);
				}
				let (_, active_rect) = text
					.iter()
					.find(|(label, _)| label == "Active thread 16")
					.expect("active thread card visible");
				assert!(screen.expand(1.0).contains_rect(*active_rect));
				assert!(
					text.iter().any(|(label, _)| label == "·"),
					"expected middle-dot separator on thread card with starter message"
				);
				assert!(
					!text.iter().any(|(label, _)| label == "•"),
					"bullet separator should be replaced with middle dot"
				);
				if loading {
					assert!(
						!text.iter().any(|(label, _)| label
							== &crate::i18n::translate("archives-show-loading-older-threads")),
						"loading state should use skeletons instead of bare loading text"
					);
				} else {
					let (_, older_rect) = text
						.iter()
						.find(|(label, _)| label == "Older thread 21")
						.expect("older thread card visible");
					assert!(screen.expand(1.0).contains_rect(*older_rect));
				}
			}
		}
	}
}
