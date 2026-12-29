//! Discord's "Registered Games" settings page: activity sharing, the game detection currently
//! sees, and Added Games — detected and user-added games with their last-played time, inline
//! renaming, and hiding or restoring wrong detections.
use crate::{MessagingUi, design, i18n::translate as tr, icons};
use egui::RichText;
use model::registered_games::{self as games, RegisteredGame};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum EditSurface {
	Running,
	Added,
}

#[derive(Default)]
pub(super) struct Page {
	/// The "Add it!" picker is open.
	adding: bool,
	query: String,
	selected: Option<String>,
	/// Surface, executable being renamed, and its draft name.
	editing: Option<(EditSurface, String, String)>,
}

/// Rows past this stay reachable through the filter instead of one very long list.
const MAX_PICKER_ROWS: usize = 200;

impl MessagingUi {
	pub(super) fn registered_games_settings(&mut self, ui: &mut egui::Ui, demo: bool) {
		let p = design::palette(ui);
		heading(ui, "settings-activity-current-game");
		ui.add_space(4.0);
		let running = self.running_game.clone();
		design::card(ui, |ui| {
			ui.spacing_mut().item_spacing.y = 4.0;
			if self.settings.games.adding {
				self.process_picker(ui, demo);
				return;
			}
			if let Some(game) = &running {
				ui.horizontal(|ui| {
					ui.vertical(|ui| {
						ui.spacing_mut().item_spacing.y = 2.0;
						self.editable_name(
							ui,
							EditSurface::Running,
							&game.executable,
							&game.name,
							game.application,
						);
						ui.label(
							RichText::new(tr("settings-activity-now-playing"))
								.size(13.0)
								.color(p.positive),
						);
					});
					ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
						if remove_button(ui, "settings-activity-stop-detecting-current").clicked() {
							hide(&mut self.registered_games, game);
							self.running_game = None;
						}
					});
				});
			} else if let Some(own) = self
				.own_game
				.as_deref()
				.filter(|_| self.share_game_activity)
			{
				// A game speaking Rich Presence names itself; there is nothing to rename.
				ui.label(design::semibold(ui, own, 16.0).color(p.text_strong));
				ui.label(
					RichText::new(tr("settings-activity-reported-by-game"))
						.size(13.0)
						.color(p.muted),
				);
			} else {
				ui.label(
					design::semibold(ui, tr("settings-activity-no-game-detected"), 16.0)
						.color(p.text_strong),
				);
				if !self.share_game_activity {
					ui.label(
						RichText::new(tr("settings-activity-turn-on-sharing"))
							.size(13.0)
							.color(p.muted),
					);
				}
			}
			ui.horizontal(|ui| {
				ui.spacing_mut().item_spacing.x = 4.0;
				ui.label(
					RichText::new(tr("settings-activity-not-seeing-your-game"))
						.size(14.0)
						.color(p.muted),
				);
				let add = ui.add(
					egui::Label::new(
						design::medium(ui, tr("settings-activity-add-it"), 14.0).color(p.link),
					)
					.sense(egui::Sense::click()),
				);
				if add
					.on_hover_cursor(egui::CursorIcon::PointingHand)
					.clicked()
				{
					let games = &mut self.settings.games;
					games.adding = true;
					games.query.clear();
					games.selected = None;
					self.running_processes = None;
					self.running_processes_request = !demo;
					if demo {
						self.running_processes = Some(
							[
								"/opt/synthetic/My Game/game.x86_64",
								"/usr/bin/synthetic-tool",
							]
							.map(str::to_owned)
							.to_vec(),
						);
					}
				}
			});
		});
		design::divider(ui);
		heading(ui, "settings-activity-added-games");
		if self.registered_games.is_empty() {
			ui.label(
				RichText::new(tr("settings-activity-no-games-added"))
					.size(14.0)
					.color(p.muted),
			);
			return;
		}
		ui.add_space(4.0);
		let today = crate::local_time::now().date();
		let mut remove = None;
		let mut restore = None;
		// Discord lists the most recently played first; never-played entries keep their order.
		let mut order: Vec<usize> = (0..self.registered_games.len()).collect();
		order.sort_by_key(|&index| std::cmp::Reverse(self.registered_games[index].last_played));
		design::card(ui, |ui| {
			for (pos, index) in order.into_iter().enumerate() {
				if pos > 0 {
					design::card_divider(ui);
				}
				let game = self.registered_games[index].clone();
				let playing = running
					.as_ref()
					.is_some_and(|r| r.executable == game.executable);
				ui.horizontal(|ui| {
					ui.vertical(|ui| {
						ui.spacing_mut().item_spacing.y = 2.0;
						ui.set_max_width((ui.available_width() - 120.0).max(120.0));
						if game.hidden {
							ui.label(design::semibold(ui, &game.name, 16.0).color(p.muted));
						} else {
							self.editable_name(
								ui,
								EditSurface::Added,
								&game.executable,
								&game.name,
								game.application,
							);
						}
						let (detail, color) = if game.hidden {
							(tr("settings-activity-hidden"), p.muted)
						} else if playing {
							(tr("settings-activity-now-playing"), p.positive)
						} else {
							(game_detail(&game, today), p.muted)
						};
						ui.add(
							egui::Label::new(
								RichText::new(detail)
									.size(design::FONT_CAPTION)
									.color(color),
							)
							.truncate(),
						)
						.on_hover_text(&game.executable);
					});
					ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
						if game.hidden {
							if design::button(
								ui,
								"settings-activity-restore",
								design::ButtonKind::Outline,
							)
							.on_hover_text(tr("settings-activity-restore-hint"))
							.clicked()
							{
								restore = Some(index);
							}
						} else if remove_button(
							ui,
							if game.detected() {
								"settings-activity-stop-detecting"
							} else {
								"settings-activity-remove-game"
							},
						)
						.clicked()
						{
							remove = Some(index);
						}
					});
				});
			}
		});
		if let Some(index) = restore {
			self.registered_games[index].hidden = false;
		}
		if let Some(index) = remove {
			let executable = self.registered_games[index].executable.clone();
			// A game Discord knows would be detected right back, so it stays as hidden.
			let game = &mut self.registered_games[index];
			if game.detected() {
				game.hidden = true;
			} else {
				self.registered_games.remove(index);
			}
			if self
				.running_game
				.as_ref()
				.is_some_and(|running| running.executable == executable)
			{
				self.running_game = None;
			}
		}
	}

	/// Click the name to rename it; Enter or focus loss saves, Escape cancels.
	fn editable_name(
		&mut self,
		ui: &mut egui::Ui,
		surface: EditSurface,
		executable: &str,
		name: &str,
		application: Option<model::Id>,
	) {
		let p = design::palette(ui);
		ui.push_id((surface, executable), |ui| {
			let editing = &mut self.settings.games.editing;
			if let Some((_, target, draft)) = editing
				.as_mut()
				.filter(|(active, target, _)| *active == surface && target == executable)
			{
				let response = design::input(
					ui,
					egui::TextEdit::singleline(draft)
						.align(egui::Align2::LEFT_CENTER)
						.char_limit(games::MAX_NAME)
						.font(egui::FontId::new(15.0, design::medium_family(ui.ctx()))),
				);
				if !response.has_focus() && !response.lost_focus() {
					response.request_focus();
				}
				let cancel =
					ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
				if response.lost_focus() || cancel {
					let draft = clamp(draft);
					let target = target.clone();
					*editing = None;
					if !cancel && games::valid_name(&draft) && draft != name {
						if let Some(running) = self
							.running_game
							.as_mut()
							.filter(|running| running.executable == target)
						{
							running.name.clone_from(&draft);
							running.renamed = true;
						}
						rename(&mut self.registered_games, &target, draft, application);
					}
				}
				return;
			}
			let label = ui
				.add(
					egui::Label::new(design::semibold(ui, name, 16.0).color(p.text_strong))
						.truncate()
						.sense(egui::Sense::click()),
				)
				.on_hover_cursor(egui::CursorIcon::Text)
				.on_hover_text(tr("settings-activity-click-to-rename"));
			if label.hovered() {
				let rect = egui::Rect::from_min_size(
					egui::pos2(label.rect.right() + 6.0, label.rect.center().y - 7.0),
					egui::Vec2::splat(14.0),
				);
				icons::paint(ui.painter(), icons::Icon::Pencil, rect, p.muted);
			}
			if label.clicked() {
				*editing = Some((surface, executable.to_owned(), name.to_owned()));
			}
		});
	}

	fn process_picker(&mut self, ui: &mut egui::Ui, demo: bool) {
		let p = design::palette(ui);
		ui.label(
			design::semibold(ui, tr("settings-activity-add-a-game"), 16.0).color(p.text_strong),
		);
		ui.label(
			RichText::new(tr("settings-activity-choose-program"))
				.size(13.0)
				.color(p.muted),
		);
		ui.add_space(6.0);
		let picker = &mut self.settings.games;
		design::input(
			ui,
			egui::TextEdit::singleline(&mut picker.query)
				.align(egui::Align2::LEFT_CENTER)
				.hint_text(tr("settings-activity-search-programs"))
				.char_limit(64),
		);
		ui.add_space(4.0);
		let mut double_clicked_add = false;
		match &self.running_processes {
			None => {
				ui.horizontal(|ui| {
					ui.add(crate::design::Busy::new());
					ui.label(
						RichText::new(tr("settings-activity-reading-programs")).color(p.muted),
					);
				});
			}
			Some(paths) => {
				let query = picker.query.trim().to_lowercase();
				let registered = &self.registered_games;
				let candidates: Vec<&String> = paths
					.iter()
					.filter(|path| query.is_empty() || path.to_lowercase().contains(&query))
					.filter(|path| {
						let key = games::normalize(path);
						!registered
							.iter()
							.any(|g| !g.hidden && Some(&g.executable) == key.as_ref())
					})
					.take(MAX_PICKER_ROWS)
					.collect();
				if picker
					.selected
					.as_ref()
					.is_some_and(|selected| !candidates.contains(&selected))
				{
					picker.selected = None;
				}
				if candidates.is_empty() {
					design::hint(ui, "settings-activity-no-matching-programs");
				}
				egui::ScrollArea::vertical()
					.id_salt("registered-games-picker")
					.max_height(240.0)
					.auto_shrink([false, true])
					.show(ui, |ui| {
						ui.spacing_mut().item_spacing.y = 2.0;
						for path in candidates {
							let selected = picker.selected.as_ref() == Some(path);
							let response = process_row(ui, path, selected);
							if response.clicked() {
								picker.selected = Some(path.clone());
							}
							if response.double_clicked() {
								picker.selected = Some(path.clone());
								double_clicked_add = true;
							}
						}
					});
			}
		}
		ui.add_space(8.0);
		let mut add = double_clicked_add;
		let mut cancel = false;
		ui.horizontal(|ui| {
			ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
				ui.add_enabled_ui(
					self.running_processes.is_some() && picker.selected.is_some(),
					|ui| {
						add |= design::button(
							ui,
							"settings-activity-add-game",
							design::ButtonKind::Primary,
						)
						.clicked();
					},
				);
				cancel = design::button(ui, "dialog-module-cancel", design::ButtonKind::Neutral)
					.clicked();
			});
		});
		if add
			&& let Some(path) = picker.selected.take()
			&& let Some(executable) = games::normalize(&path)
		{
			let name = games::default_name(&path);
			self.registered_games.retain(|g| g.executable != executable);
			if self.registered_games.len() < games::MAX_GAMES {
				self.registered_games.push(RegisteredGame {
					executable,
					name,
					application: None,
					hidden: false,
					last_played: None,
				});
			}
			cancel = true;
		}
		if cancel {
			picker.adding = false;
			picker.query.clear();
			picker.selected = None;
			if !demo {
				self.running_processes = None;
			}
		}
	}
}

fn heading(ui: &mut egui::Ui, key: &str) {
	ui.label(design::section_title(ui, tr(key)));
}

/// How an entry got here and when it last ran: "Detected · Last played today".
fn game_detail(game: &RegisteredGame, today: time::Date) -> String {
	let source = if game.detected() {
		tr("settings-activity-detected")
	} else {
		game.executable.clone()
	};
	let played = game
		.last_played
		.and_then(|ms| time::OffsetDateTime::from_unix_timestamp((ms / 1000) as i64).ok())
		.map(|at| {
			let date = crate::local_time::local(at).date();
			if date == today {
				tr("settings-activity-last-played-today")
			} else if today.previous_day() == Some(date) {
				tr("settings-activity-last-played-yesterday")
			} else {
				crate::i18n::translate_args(
					"settings-activity-last-played",
					&[(
						"date",
						&format!(
							"{}-{:02}-{:02}",
							date.year(),
							u8::from(date.month()),
							date.day()
						),
					)],
				)
			}
		});
	match played {
		Some(played) => format!("{source} · {played}"),
		None => source,
	}
}

fn process_row(ui: &mut egui::Ui, path: &str, selected: bool) -> egui::Response {
	let p = design::palette(ui);
	let (rect, response) =
		ui.allocate_exact_size(egui::vec2(ui.available_width(), 40.0), egui::Sense::click());
	if ui.is_rect_visible(rect) {
		let fill = if selected {
			p.selected
		} else if response.hovered() {
			p.hover
		} else {
			egui::Color32::TRANSPARENT
		};
		ui.painter().rect_filled(rect, design::RADIUS_CONTROL, fill);
		let icon = egui::Rect::from_center_size(
			egui::pos2(rect.left() + 18.0, rect.center().y),
			egui::Vec2::splat(18.0),
		);
		icons::paint(ui.painter(), icons::Icon::GameController, icon, p.muted);
		let text = rect
			.shrink2(egui::vec2(0.0, 3.0))
			.with_min_x(rect.left() + 36.0);
		let mut child = ui.new_child(
			egui::UiBuilder::new()
				.max_rect(text)
				.layout(egui::Layout::top_down(egui::Align::Min)),
		);
		child.spacing_mut().item_spacing.y = 0.0;
		child.add(
			egui::Label::new(
				design::medium(&child, games::default_name(path), design::FONT_BODY)
					.color(p.text_strong),
			)
			.truncate()
			.selectable(false),
		);
		child.add(
			egui::Label::new(
				RichText::new(path)
					.size(design::FONT_CAPTION)
					.color(p.muted),
			)
			.truncate()
			.selectable(false),
		);
	}
	response.widget_info(|| {
		egui::WidgetInfo::selected(egui::Role::ListBoxOption, true, selected, path)
	});
	response
}

/// Round close control matching the saved-account rows.
fn remove_button(ui: &mut egui::Ui, hint: &str) -> egui::Response {
	let p = design::palette(ui);
	let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(28.0), egui::Sense::click());
	let over = response.hovered() || response.has_focus();
	if over {
		ui.painter()
			.circle_filled(rect.center(), 14.0, p.danger.gamma_multiply(0.16));
	}
	icons::paint(
		ui.painter(),
		icons::Icon::Close,
		rect.shrink(8.0),
		if over { p.danger } else { p.muted },
	);
	let hint = tr(hint);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &hint));
	response.on_hover_text(hint)
}

/// Trimmed and cut to the byte bound at a character boundary.
fn clamp(name: &str) -> String {
	let mut name = name.trim().to_owned();
	while name.len() > games::MAX_NAME {
		name.pop();
	}
	name.trim_end().to_owned()
}

fn rename(
	list: &mut Vec<RegisteredGame>,
	executable: &str,
	name: String,
	application: Option<model::Id>,
) {
	if let Some(game) = list.iter_mut().find(|g| g.executable == executable) {
		game.name = name;
	} else if list.len() < games::MAX_GAMES {
		list.push(RegisteredGame {
			executable: executable.to_owned(),
			name,
			application,
			hidden: false,
			last_played: None,
		});
	}
}

fn hide(list: &mut Vec<RegisteredGame>, game: &games::RunningGame) {
	if let Some(entry) = list.iter_mut().find(|g| g.executable == game.executable) {
		entry.hidden = true;
		entry.application = entry.application.or(game.application);
	} else if list.len() < games::MAX_GAMES {
		list.push(RegisteredGame {
			executable: game.executable.clone(),
			name: game.name.clone(),
			application: game.application,
			hidden: true,
			last_played: None,
		});
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn hiding_and_renaming_update_one_entry() {
		let running = games::RunningGame {
			executable: "lms.exe".into(),
			name: "Last Man Standing".into(),
			application: Some(model::Id(7)),
			renamed: false,
		};
		let mut list = Vec::new();
		rename(&mut list, "lms.exe", "Renamed".into(), running.application);
		hide(&mut list, &running);
		assert_eq!(list.len(), 1);
		assert!(list[0].hidden);
		assert_eq!(list[0].name, "Renamed");
		assert_eq!(clamp(&format!("  {}é ", "x".repeat(127))).len(), 127);
	}

	#[test]
	fn inline_rename_keeps_focus_when_listed_twice_and_syncs_running_game() {
		let ctx = egui::Context::default();
		crate::design::apply(&ctx);
		let mut view = MessagingUi {
			running_game: Some(games::RunningGame {
				executable: "opt/game".into(),
				name: "Old Name".into(),
				application: None,
				renamed: false,
			}),
			..Default::default()
		};
		view.registered_games.push(RegisteredGame {
			executable: "opt/game".into(),
			name: "Old Name".into(),
			application: None,
			hidden: false,
			last_played: None,
		});
		view.settings.games.editing =
			Some((EditSurface::Added, "opt/game".into(), "Old Name".into()));
		let frame = |view: &mut MessagingUi, events| {
			let mut labels = Vec::new();
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(720.0, 600.0),
					)),
					focused: true,
					events,
					..Default::default()
				},
				|ui| view.registered_games_settings(ui, false),
			);
			for shape in &output.shapes {
				crate::test_ui::visual_text(&shape.shape, &mut labels);
			}
			output.drop_without_applying_deltas();
			labels
		};
		for _ in 0..3 {
			frame(&mut view, vec![]);
		}
		assert!(
			view.settings.games.editing.is_some(),
			"duplicate executable must not steal focus and cancel editing"
		);
		frame(
			&mut view,
			vec![
				egui::Event::Key {
					key: egui::Key::A,
					physical_key: None,
					pressed: true,
					repeat: false,
					modifiers: egui::Modifiers::COMMAND,
				},
				egui::Event::Text("New Name".into()),
				egui::Event::Key {
					key: egui::Key::Enter,
					physical_key: None,
					pressed: true,
					repeat: false,
					modifiers: egui::Modifiers::NONE,
				},
			],
		);
		assert_eq!(view.registered_games[0].name, "New Name");
		assert_eq!(
			view.running_game.as_ref().map(|g| (&*g.name, g.renamed)),
			Some(("New Name", true))
		);
	}

	#[test]
	fn inline_rename_escape_keeps_settings_modal_open() {
		let ctx = egui::Context::default();
		crate::design::apply(&ctx);
		let mut state = test_support::demo_state();
		let mut view = MessagingUi::default();
		view.registered_games.push(RegisteredGame {
			executable: "opt/game".into(),
			name: "Old Name".into(),
			application: None,
			hidden: false,
			last_played: None,
		});
		view.preview_settings("registered");
		view.settings.games.editing =
			Some((EditSurface::Added, "opt/game".into(), "Draft Name".into()));
		let step = |view: &mut MessagingUi, state: &mut client_core::State, events| {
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
		for _ in 0..2 {
			step(&mut view, &mut state, vec![]);
		}
		assert!(view.settings.games.editing.is_some());
		step(
			&mut view,
			&mut state,
			vec![egui::Event::Key {
				key: egui::Key::Escape,
				physical_key: None,
				pressed: true,
				repeat: false,
				modifiers: egui::Modifiers::NONE,
			}],
		);
		assert!(view.settings.games.editing.is_none());
		assert_eq!(view.registered_games[0].name, "Old Name");
		assert!(
			view.settings.open,
			"cancelling inline game rename with Escape must not close Settings"
		);
	}
}
