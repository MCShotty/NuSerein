//! Group-only menus and one session-scoped editor. Selecting an image never sends it.
use crate::shortcuts::{Intent, ShortcutView};
use crate::{MessagingUi, avatars::Avatars, design, icons};
use client_core::{Command, State};
use model::{Channel, Id, Patch, Shortcut};

pub type IconRequest = (u64, Id, u64);
struct Dialog {
	channel: Id,
	edit: bool,
	name: String,
	original: String,
	icon: Patch<String>,
	preview: Option<egui::TextureHandle>,
	choosing: bool,
	focus_name: bool,
	error: Option<&'static str>,
	submitted: Option<u64>,
}
struct InviteDialog {
	channel: Id,
	max_age: u32,
	max_uses: u16,
	submitted: Option<u64>,
	error: Option<&'static str>,
	copied: bool,
}
#[derive(Default)]
pub(super) struct GroupMenu {
	members: crate::group_members::Dialog,
	dialog: Option<Dialog>,
	invite: Option<InviteDialog>,
	generation: u64,
	revision: u64,
	mute: Option<(u64, Id, client_core::channel_actions::Mute)>,
	pub pin_requested: Option<Intent>,
	pub icon_request: Option<IconRequest>,
}
impl GroupMenu {
	pub(super) fn open(&mut self, state: &State, channel: &Channel, edit: bool) {
		self.generation = state.generation;
		self.revision = self.revision.wrapping_add(1);
		self.icon_request = None;
		self.invite = None;
		self.dialog = Some(Dialog {
			channel: channel.id,
			edit,
			name: channel.name.clone(),
			original: channel.name.clone(),
			icon: Patch::Absent,
			preview: None,
			choosing: false,
			focus_name: edit,
			error: None,
			submitted: None,
		});
	}
	pub(super) fn open_invite(&mut self, state: &State, channel: Id) {
		self.generation = state.generation;
		self.dialog = None;
		self.icon_request = None;
		self.invite = Some(InviteDialog {
			channel,
			max_age: 86_400,
			max_uses: 0,
			submitted: None,
			error: None,
			copied: false,
		});
	}
	fn menu(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		channel: &Channel,
		view: ShortcutView<'_>,
	) {
		if channel.guild.is_some() || channel.kind != 3 {
			return;
		}
		crate::server_menu::menu_body(ui, |ui| {
			let colors = design::palette(ui);
			let enabled = (state.demo || state.gateway_connected)
				&& !state.group_action_pending()
				&& !state.user_action_pending();
			let pinned = view.contains(Shortcut::Pinned, channel.id);
			if ui
				.add_enabled_ui(view.available(), |ui| {
					crate::server_menu::menu_row(
						ui,
						icons::Icon::Pin,
						if pinned {
							"group-menu-menu-unpin-dm"
						} else {
							"group-menu-menu-pin-dm"
						},
						colors.text,
					)
				})
				.inner
				.on_hover_text(crate::i18n::translate(
					"group-menu-menu-pinned-direct-messages-are-saved-on-this-device",
				))
				.clicked()
			{
				self.pin_requested = Some(view.toggle(Shortcut::Pinned, channel.id));
				ui.close();
			}
			crate::server_menu::menu_separator(ui);
			ui.add_enabled_ui(enabled, |ui| {
				if crate::server_menu::menu_row(
					ui,
					icons::Icon::People,
					"group-members-title",
					colors.text,
				)
				.clicked()
				{
					self.members.open(state, channel.id);
					ui.close();
				}
				if crate::server_menu::menu_row(
					ui,
					icons::Icon::Link,
					"group-menu-menu-invite-link",
					colors.text,
				)
				.clicked()
				{
					self.open_invite(state, channel.id);
					ui.close();
				}
				if crate::server_menu::menu_row(
					ui,
					icons::Icon::Pencil,
					"group-menu-menu-edit-group",
					colors.text,
				)
				.clicked()
				{
					self.open(state, channel, true);
					ui.close();
				}
				crate::server_menu::menu_separator(ui);
				let muted = state.dm_muted(channel.id) == Some(true);
				if muted
					&& crate::server_menu::menu_row(
						ui,
						icons::Icon::Bell,
						"group-menu-menu-unmute-conversation",
						colors.text,
					)
					.clicked()
				{
					self.mute = Some((
						state.generation,
						channel.id,
						client_core::channel_actions::Mute::Unmute,
					));
					ui.close();
				}
				if let Some(mute) =
					crate::server_menu::mute_submenu_row(ui, "group-menu-menu-mute-conversation")
				{
					self.mute = Some((state.generation, channel.id, mute));
					ui.close();
				}
				crate::server_menu::menu_separator(ui);
				if crate::server_menu::menu_row(
					ui,
					icons::Icon::SignOut,
					"group-menu-menu-leave-group",
					colors.danger,
				)
				.clicked()
				{
					self.open(state, channel, false);
					ui.close();
				}
			});
			if !enabled {
				ui.small(crate::i18n::translate(
					"group-menu-menu-group-actions-unavailable-while-disconnected-or-busy",
				));
			}
		});
	}
	pub fn context(
		&mut self,
		response: &egui::Response,
		state: &State,
		channel: &Channel,
		view: ShortcutView<'_>,
	) {
		crate::user_menu::popup(response, response.id.with((state.generation, channel.id)))
			.frame(crate::server_menu::popup_frame(&response.ctx))
			.show(|ui| self.menu(ui, state, channel, view));
	}
	pub fn dropdown(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		channel: &Channel,
		view: ShortcutView<'_>,
	) {
		let response = icons::button(
			ui,
			icons::Icon::More,
			28.0,
			&crate::i18n::translate("group-menu-dropdown-group-menu"),
		);
		egui::Popup::menu(&response)
			.id(response.id.with((state.generation, channel.id)))
			.frame(crate::server_menu::popup_frame(ui.ctx()))
			.show(|ui| self.menu(ui, state, channel, view));
	}
	pub fn accept_icon(
		&mut self,
		ctx: &egui::Context,
		request: IconRequest,
		result: Result<Option<(String, egui::ColorImage)>, &'static str>,
	) {
		let Some(dialog) = self.dialog.as_mut().filter(|d| {
			d.edit && d.choosing && request == (self.generation, d.channel, self.revision)
		}) else {
			return;
		};
		dialog.choosing = false;
		match result {
			Ok(Some((data, image))) => {
				if data.len() > client_core::group_actions::MAX_ICON_DATA_URI
					|| image.size[0] > 256
					|| image.size[1] > 256
					|| image.pixels.len() > 256 * 256
				{
					dialog.error = Some("Group icon exceeds the size limit");
					return;
				}
				dialog.icon = Patch::Value(data);
				dialog.preview = Some(ctx.load_texture(
					"group-icon-preview",
					image,
					egui::TextureOptions::LINEAR,
				));
				dialog.error = None;
			}
			Ok(None) => {}
			Err(error) => dialog.error = Some(error),
		}
	}
	pub fn show(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		avatars: &mut Avatars,
		commands: &mut Vec<Command>,
	) {
		self.members.show(ctx, state, commands);
		self.show_invite(ctx, state, commands);
		if let Some((generation, channel, mute)) = self.mute.take()
			&& generation == state.generation
			&& let Some(command) = state.set_dm_mute(channel, mute)
		{
			commands.push(command);
		}
		let Some(dialog) = &mut self.dialog else {
			return;
		};
		if self.generation != state.generation
			|| state
				.channel(dialog.channel)
				.is_none_or(|c| c.kind != 3 || c.guild.is_some())
		{
			self.dialog = None;
			self.icon_request = None;
			return;
		}
		if let Some(request) = dialog.submitted
			&& let Some(success) = state.group_action_completed(dialog.channel, request)
		{
			if success {
				self.dialog = None;
				self.icon_request = None;
				return;
			}
			dialog.submitted = None;
			dialog.error = state.group_action_status(dialog.channel);
		}
		let colors = design::palette_for(ctx);
		let mut close = false;
		let busy = dialog.submitted.is_some() || state.group_action_pending();
		let mut builder = crate::dialog::Dialog::new(
			"group-editor",
			crate::i18n::translate_if_key(if dialog.edit {
				"group-menu-show-edit-group"
			} else {
				"group-menu-show-leave-group"
			}),
		)
		.width(440.0);
		builder = if dialog.edit {
			builder.subtitle(crate::i18n::translate(
				"group-menu-show-give-this-group-a-name-and-an-icon-everyone-will",
			))
		} else {
			builder.danger().subtitle(format!(
				"{} {}.",
				crate::i18n::translate("group-menu-show-you-will-need-an-invitation-to-rejoin"),
				dialog.name
			))
		};
		let response = builder.show(ctx, |d| {
			d.content(|ui| {
				ui.spacing_mut().item_spacing.y = 10.0;
				if dialog.edit {
					ui.add_space(6.0);
					ui.vertical_centered(|ui| {
						ui.add_enabled_ui(!busy && !dialog.choosing, |ui| {
							let (rect, mut response) = ui.allocate_exact_size(
								egui::Vec2::splat(120.0),
								egui::Sense::click(),
							);
							if let Some(preview) = &dialog.preview {
								egui::Image::new(preview)
									.corner_radius(60)
									.paint_at(ui, rect);
							} else {
								let mut channel = state.channel(dialog.channel).unwrap().clone();
								if matches!(dialog.icon, Patch::Null) {
									channel.icon = None;
								}
								let image = ui
									.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
										avatars.show_group(ui, &channel, 120.0, state.demo)
									})
									.inner;
								response = response.union(image);
							}
							let edit = egui::Rect::from_center_size(
								rect.right_top() + egui::vec2(-18.0, 18.0),
								egui::Vec2::splat(36.0),
							);
							ui.painter().circle_filled(edit.center(), 21.0, colors.chat);
							ui.painter()
								.circle_filled(edit.center(), 18.0, colors.raised);
							icons::paint(
								ui.painter(),
								icons::Icon::Pencil,
								edit.shrink(8.0),
								colors.text,
							);
							response.widget_info(|| {
								egui::WidgetInfo::labeled(
									egui::Role::Button,
									ui.is_enabled(),
									crate::i18n::translate("group-menu-show-change-group-icon"),
								)
							});
							if response
								.on_hover_text(crate::i18n::translate(
									"group-menu-show-change-group-icon",
								))
								.clicked()
							{
								dialog.choosing = true;
								dialog.error = None;
								self.icon_request =
									Some((self.generation, dialog.channel, self.revision));
							}
						});
						if dialog.choosing {
							ui.label(crate::i18n::translate("group-menu-show-choosing-image"));
						}
						if (dialog.preview.is_some()
							|| state
								.channel(dialog.channel)
								.is_some_and(|c| c.icon.is_some()))
							&& !matches!(dialog.icon, Patch::Null)
							&& ui
								.add_enabled_ui(!busy && !dialog.choosing, |ui| {
									crate::design::text_action(
										ui,
										&crate::i18n::translate("group-menu-show-remove-icon"),
									)
								})
								.inner
								.clicked()
						{
							dialog.icon = Patch::Null;
							dialog.preview = None;
						}
					});
					ui.add_space(10.0);
					ui.add_enabled_ui(!busy, |ui| {
						let label = crate::dialog::label(ui, "group-menu-show-group-name");
						let response = crate::dialog::input(
							ui,
							egui::TextEdit::singleline(&mut dialog.name)
								.align(egui::Align2::LEFT_CENTER)
								.char_limit(100)
								.hint_text(crate::i18n::translate("group-menu-show-group-name"))
								.id(egui::Id::unique(("group-name", self.revision))),
						)
						.labelled_by(label.id);
						if dialog.focus_name {
							response.request_focus();
							dialog.focus_name = false;
						}
					});
				} else if let Some(reason) = state.leave_group_reason(dialog.channel) {
					crate::dialog::notice(ui, crate::dialog::Level::Warning, reason);
				}
				if let Some(error) = dialog.error {
					crate::dialog::notice(ui, crate::dialog::Level::Error, error);
				}
				if state.demo {
					crate::dialog::hint(ui, "group-menu-show-offline-preview-no-group-changes");
				}
			});
			d.footer(|ui| {
				let changed =
					dialog.name != dialog.original || !matches!(dialog.icon, Patch::Absent);
				let valid = if dialog.edit {
					!dialog.name.trim().is_empty() && changed
				} else {
					state.leave_group_reason(dialog.channel).is_none()
				};
				let label = if busy {
					if dialog.edit {
						"group-menu-action-saving"
					} else {
						"group-menu-action-leaving"
					}
				} else if dialog.edit {
					"group-menu-action-save"
				} else {
					"group-menu-menu-leave-group"
				};
				let kind = if dialog.edit {
					crate::dialog::Action::Primary
				} else {
					crate::dialog::Action::Danger
				};
				ui.add_enabled_ui(!busy && !dialog.choosing && valid, |ui| {
					if crate::dialog::action(ui, label, kind).clicked() {
						let command = if dialog.edit {
							state.edit_group(
								dialog.channel,
								(dialog.name != dialog.original).then(|| dialog.name.clone()),
								dialog.icon.clone(),
							)
						} else {
							state.leave_group(dialog.channel)
						};
						if let Some(command) = command {
							if let Command::GroupAction { request, .. } = &command {
								dialog.submitted = Some(*request);
							}
							dialog.error = None;
							commands.push(command);
						} else {
							dialog.error = state.group_action_status(dialog.channel);
						}
					}
				});
				close |= crate::dialog::action(
					ui,
					"group-menu-show-cancel",
					crate::dialog::Action::Neutral,
				)
				.clicked();
			});
		});
		if close || response.close {
			self.dialog = None;
			self.icon_request = None;
		}
	}

	fn show_invite(&mut self, ctx: &egui::Context, state: &mut State, commands: &mut Vec<Command>) {
		let Some(invite) = &mut self.invite else {
			return;
		};
		if self.generation != state.generation || !state.is_group_dm(invite.channel) {
			self.invite = None;
			state.clear_group_invite();
			return;
		}
		if let Some(request) = invite.submitted
			&& let Some(success) = state.group_action_completed(invite.channel, request)
		{
			invite.submitted = None;
			if !success {
				invite.error = state.group_action_status(invite.channel);
			}
		}
		let channel = invite.channel;
		let busy = invite.submitted.is_some() || state.group_action_pending();
		let connected = state.demo
			|| (state.auth == client_core::auth::AuthState::Authenticated
				&& state.gateway_connected);
		let existing_code = state.group_invite(channel).map(str::to_owned);
		let mut close = false;
		let response = crate::dialog::Dialog::new(
			"group-invite-link",
			crate::i18n::translate("group-invite-title"),
		)
		.subtitle(crate::i18n::translate("group-invite-subtitle"))
		.width(440.0)
		.show(ctx, |d| {
			d.content(|ui| {
				ui.spacing_mut().item_spacing.y = 10.0;
				const AGES: [(u32, &str); 7] = [
					(1800, "group-invite-age-30m"),
					(3600, "group-invite-age-1h"),
					(21600, "group-invite-age-6h"),
					(43200, "group-invite-age-12h"),
					(86400, "group-invite-age-24h"),
					(604800, "group-invite-age-7d"),
					(0, "group-invite-age-never"),
				];
				const USES: [(u16, &str); 7] = [
					(0, "group-invite-uses-unlimited"),
					(1, "1"),
					(5, "5"),
					(10, "10"),
					(25, "25"),
					(50, "50"),
					(100, "100"),
				];
				ui.add_enabled_ui(!busy, |ui| {
					crate::dialog::label(ui, "group-invite-expiry");
					let age_text = AGES
						.iter()
						.find(|(sec, _)| *sec == invite.max_age)
						.map(|(_, k)| crate::i18n::translate(k))
						.unwrap_or_else(|| format!("{}s", invite.max_age));
					egui::ComboBox::from_id_salt("group-invite-age")
						.width(ui.available_width())
						.selected_text(age_text)
						.show_ui(ui, |ui| {
							for (sec, key) in AGES {
								ui.selectable_value(
									&mut invite.max_age,
									sec,
									crate::i18n::translate(key),
								);
							}
						});
					crate::dialog::label(ui, "group-invite-max-uses");
					let uses_text = USES
						.iter()
						.find(|(u, _)| *u == invite.max_uses)
						.map(|(_, k)| crate::i18n::translate_if_key(k))
						.unwrap_or_else(|| invite.max_uses.to_string());
					egui::ComboBox::from_id_salt("group-invite-uses")
						.width(ui.available_width())
						.selected_text(uses_text)
						.show_ui(ui, |ui| {
							for (u, key) in USES {
								ui.selectable_value(
									&mut invite.max_uses,
									u,
									crate::i18n::translate_if_key(key),
								);
							}
						});
				});
				if let Some(code) = &existing_code {
					let url = format!("https://discord.gg/{code}");
					ui.separator();
					crate::dialog::label(ui, "group-invite-url-label");
					ui.horizontal(|ui| {
						let mut readonly = url.clone();
						ui.add(
							egui::TextEdit::singleline(&mut readonly)
								.desired_width((ui.available_width() - 84.0).max(120.0)),
						);
						if ui
							.button(crate::i18n::translate(if invite.copied {
								"group-invite-copied"
							} else {
								"group-invite-copy"
							}))
							.clicked()
						{
							ui.ctx().copy_text(url);
							invite.copied = true;
						}
					});
				}
				if busy {
					ui.add(crate::design::Busy::new());
				}
				if let Some(error) = invite.error {
					crate::dialog::notice(ui, crate::dialog::Level::Error, error);
				}
			});
			d.footer(|ui| {
				ui.add_enabled_ui(!busy && connected, |ui| {
					if crate::dialog::action(
						ui,
						"group-invite-generate",
						crate::dialog::Action::Primary,
					)
					.clicked()
					{
						invite.copied = false;
						invite.error = None;
						if let Some(command) =
							state.create_group_invite(channel, invite.max_age, invite.max_uses)
						{
							if let Command::GroupAction { request, .. } = &command {
								invite.submitted = Some(*request);
							}
							commands.push(command);
						} else if state.group_invite(channel).is_none() {
							invite.error = state.group_action_status(channel);
						}
					}
				});
				close =
					crate::dialog::action(ui, "group-members-done", crate::dialog::Action::Neutral)
						.clicked();
			});
		});
		if close || response.close {
			self.invite = None;
			state.clear_group_invite();
		}
	}
}

impl MessagingUi {
	pub(crate) fn preview_group_editor(
		&mut self,
		state: &State,
		channel: Id,
	) -> Result<(), String> {
		let channel = state
			.channel(channel)
			.filter(|channel| channel.guild.is_none() && channel.kind == 3)
			.cloned()
			.ok_or_else(|| "Group conversation is unavailable".to_owned())?;
		self.group_menu.open(state, &channel, true);
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use egui::{Event, Pos2, Rect};
	fn fixture() -> (State, Id) {
		let mut state = test_support::demo_state();
		let channel = state.channels.iter_mut().find(|c| c.kind == 1).unwrap();
		channel.kind = 3;
		channel.name = "Synthetic group".into();
		let id = channel.id;
		(state, id)
	}
	fn pointer(pos: Pos2, secondary: bool, pressed: bool) -> Vec<Event> {
		vec![
			Event::PointerMoved(pos),
			Event::PointerButton {
				pos,
				button: if secondary {
					egui::PointerButton::Secondary
				} else {
					egui::PointerButton::Primary
				},
				pressed,
				modifiers: egui::Modifiers::NONE,
			},
		]
	}
	fn frame(
		ctx: &egui::Context,
		width: f32,
		menu: &mut GroupMenu,
		state: &mut State,
		channel: Id,
		events: Vec<Event>,
		commands: &mut Vec<Command>,
	) -> Vec<(String, Rect)> {
		let mut avatars = Avatars::default();
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 600.0))),
				events,
				..Default::default()
			},
			|ui| {
				let row = ui.add_sized(
					[220.0, 40.0],
					egui::Button::new(crate::i18n::translate("group-menu-frame-synthetic-group")),
				);
				let known = state.channel(channel).unwrap().clone();
				let preferences = model::ChannelPreferences::default();
				menu.context(&row, state, &known, ShortcutView::new(&preferences, true));
				menu.show(ui.ctx(), state, &mut avatars, commands);
			},
		);
		fn labels(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
			match shape {
				egui::Shape::Text(t) => out.push((
					t.galley.job.text.clone(),
					t.galley.rect.translate(t.pos.to_vec2()),
				)),
				// Target the edit affordance, independent of the avatar artwork underneath.
				egui::Shape::Circle(c) if c.radius == 18.0 => out.push((
					"icon".into(),
					Rect::from_center_size(c.center, egui::Vec2::splat(36.0)),
				)),
				egui::Shape::Vec(shapes) => {
					for shape in shapes {
						labels(shape, out);
					}
				}
				_ => {}
			}
		}
		let mut text = vec![];
		for shape in &output.shapes {
			labels(&shape.shape, &mut text);
		}
		output.drop_without_applying_deltas();
		text
	}
	#[test]
	fn group_context_does_not_follow_a_reordered_row() {
		let ctx = egui::Context::default();
		let (mut state, channel) = fixture();
		let mut other = state.channel(channel).unwrap().clone();
		other.id = Id(999);
		state.channels.push(other);
		let mut menu = GroupMenu::default();
		let mut commands = vec![];
		frame(
			&ctx,
			640.0,
			&mut menu,
			&mut state,
			channel,
			vec![],
			&mut commands,
		);
		for pressed in [true, false] {
			frame(
				&ctx,
				640.0,
				&mut menu,
				&mut state,
				channel,
				pointer(egui::pos2(100.0, 20.0), true, pressed),
				&mut commands,
			);
		}
		let text = frame(
			&ctx,
			640.0,
			&mut menu,
			&mut state,
			Id(999),
			vec![],
			&mut commands,
		);
		assert!(!text.iter().any(|(text, _)| text == "Edit group"));
		assert!(commands.is_empty());
	}
	#[test]
	fn group_menu_edit_mute_leave_and_stale_picker() {
		for (light, width) in [(false, 640.0), (true, 320.0)] {
			for action in ["Edit group", "Mute conversation", "Leave group"] {
				let ctx = egui::Context::default();
				design::apply(&ctx);
				ctx.set_visuals(if light {
					egui::Visuals::light()
				} else {
					egui::Visuals::dark()
				});
				let (mut state, channel) = fixture();
				let mut menu = GroupMenu::default();
				let mut commands = vec![];
				frame(
					&ctx,
					width,
					&mut menu,
					&mut state,
					channel,
					vec![],
					&mut commands,
				);
				for pressed in [true, false] {
					frame(
						&ctx,
						width,
						&mut menu,
						&mut state,
						channel,
						pointer(egui::pos2(100.0, 20.0), true, pressed),
						&mut commands,
					);
				}
				let text = frame(
					&ctx,
					width,
					&mut menu,
					&mut state,
					channel,
					vec![],
					&mut commands,
				);
				for expected in ["Edit group", "Mute conversation", "Leave group"] {
					assert!(text.iter().any(|(s, _)| s == expected));
				}
				assert!(
					!text
						.iter()
						.any(|(s, _)| matches!(s.as_str(), "Profile" | "Close DM" | "Block"))
				);
				assert!(commands.is_empty());
				let position = text.iter().find(|(s, _)| s == action).unwrap().1.center();
				for pressed in [true, false] {
					frame(
						&ctx,
						width,
						&mut menu,
						&mut state,
						channel,
						pointer(position, false, pressed),
						&mut commands,
					);
				}
				let text = frame(
					&ctx,
					width,
					&mut menu,
					&mut state,
					channel,
					vec![],
					&mut commands,
				);
				if action == "Mute conversation" {
					assert!(commands.is_empty(), "opening mute choices does not write");
					let position = text
						.iter()
						.find(|(text, _)| text == "Until I turn it back on")
						.unwrap()
						.1
						.center();
					for pressed in [true, false] {
						frame(
							&ctx,
							width,
							&mut menu,
							&mut state,
							channel,
							pointer(position, false, pressed),
							&mut commands,
						);
					}
					assert_eq!(commands.len(), 1);
					assert_eq!(state.dm_muted(channel), Some(true));
					continue;
				}
				assert!(
					commands.is_empty(),
					"opening edit/leave must not send a write"
				);
				if action == "Edit group" {
					let icon = text.iter().find(|(s, _)| s == "icon").unwrap().1.center();
					for pressed in [true, false] {
						frame(
							&ctx,
							width,
							&mut menu,
							&mut state,
							channel,
							pointer(icon, false, pressed),
							&mut commands,
						);
					}
					let request = menu.icon_request.take().expect("icon opens picker");
					menu.accept_icon(&ctx, request, Ok(None));
					assert!(!menu.dialog.as_ref().unwrap().choosing);
					menu.dialog.as_mut().unwrap().name = "Renamed group".into();
					assert!(commands.is_empty(), "selecting an icon never saves");
				}
				let label = if action == "Edit group" {
					"Save"
				} else {
					"Leave group"
				};
				let text = frame(
					&ctx,
					width,
					&mut menu,
					&mut state,
					channel,
					vec![],
					&mut commands,
				);
				let position = text
					.iter()
					.rev()
					.find(|(s, _)| s == label)
					.unwrap()
					.1
					.center();
				for pressed in [true, false] {
					frame(
						&ctx,
						width,
						&mut menu,
						&mut state,
						channel,
						pointer(position, false, pressed),
						&mut commands,
					);
				}
				assert_eq!(commands.len(), 1);
				let request = match &commands[0] {
					Command::GroupAction { request, .. } => *request,
					_ => panic!("expected group action"),
				};
				state.apply(client_core::Envelope {
					generation: state.generation,
					event: client_core::Event::GroupAction(
						client_core::group_actions::Event::Written {
							channel,
							request,
							result: Err(client_core::auth::Failure::Forbidden),
						},
					),
				});
				frame(
					&ctx,
					width,
					&mut menu,
					&mut state,
					channel,
					vec![],
					&mut commands,
				);
				assert!(menu.dialog.as_ref().unwrap().error.is_some());
				if action == "Edit group" {
					assert_eq!(menu.dialog.as_ref().unwrap().name, "Renamed group");
				}
				let stale = (state.generation, channel, menu.revision);
				menu.open(&state, state.channel(channel).unwrap(), true);
				menu.dialog.as_mut().unwrap().choosing = true;
				menu.accept_icon(&ctx, stale, Err("stale picker error"));
				assert!(menu.dialog.as_ref().unwrap().error.is_none());
				state.generation += 1;
				frame(
					&ctx,
					width,
					&mut menu,
					&mut state,
					channel,
					vec![],
					&mut commands,
				);
				assert!(menu.dialog.is_none());
			}
		}
	}
}
