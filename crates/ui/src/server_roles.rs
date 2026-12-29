//! One bounded role draft backed by the existing server administration request lane.
use crate::{avatars::Avatars, design, emoji_picker::Picker, icons};
use client_core::{Command, State};
use egui::{Color32, RichText};
use model::{
	Id, Patch, permissions as p, server_admin,
	server_roles::{Action, Colors, Edit, Role},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
	#[default]
	Display,
	Permissions,
	Members,
}
#[derive(Clone, Copy)]
struct DragRole {
	generation: u64,
	guild: Id,
	role: Id,
}

/// Computes target Discord role position (higher position = higher in list) for dropping `source_pos`
/// above or below `target_pos`. Returns `None` if the drop is a no-op or targets `@everyone` (0).
fn role_drop_position(source_pos: i32, target_pos: i32, below: bool) -> Option<i32> {
	if target_pos <= 0 || source_pos <= 0 {
		return None;
	}
	let position = if below {
		if source_pos > target_pos {
			target_pos
		} else {
			(target_pos - 1).max(1)
		}
	} else if source_pos < target_pos {
		target_pos
	} else {
		target_pos + 1
	};
	(position != source_pos && position > 0).then_some(position)
}

fn paint_drag_grip(painter: &egui::Painter, center: egui::Pos2, color: Color32) {
	for dx in [-2.0, 2.0] {
		for dy in [-4.0, 0.0, 4.0] {
			painter.circle_filled(center + egui::vec2(dx, dy), 1.1, color);
		}
	}
}

fn paint_drag_ghost(ctx: &egui::Context, pos: egui::Pos2, name: &str) {
	let colors = design::palette_for(ctx);
	egui::Area::new(egui::Id::unique("role-drag-ghost"))
		.order(egui::Order::Tooltip)
		.interactable(false)
		.fixed_pos(pos + egui::vec2(14.0, 12.0))
		.show(ctx, |ui| {
			egui::Frame::new()
				.fill(colors.raised.to_opaque())
				.stroke(egui::Stroke::new(1.0, colors.accent))
				.corner_radius(6)
				.inner_margin(egui::Margin::symmetric(10, 5))
				.show(ui, |ui| {
					ui.label(design::medium(ui, name, 13.0).color(colors.text_strong));
				});
		});
}
#[derive(Default)]
pub(super) struct RolesUi {
	role_preview: crate::role_preview::Preview,
	selected: Option<Id>,
	draft: Option<Role>,
	baseline: Option<Role>,
	latest: Option<Role>,
	revision: u64,
	search: String,
	permission_search: String,
	tab: Tab,
	submitted: bool,
	creating: bool,
	delete: Option<Id>,
	deleting: bool,
	switch_to: Option<Option<Id>>,
	error: Option<&'static str>,
	icon: Patch<String>,
	icon_texture: Option<egui::TextureHandle>,
	icon_pending: bool,
	icon_requested: bool,
	pub icon_request: u64,
	emoji_picker: Picker,
	member_query: server_admin::Query,
	member_search_changed: Option<f64>,
	members_requested: bool,
	adding_members: bool,
	selected_members: std::collections::BTreeSet<Id>,
	preview_tab: Option<Tab>,
}
impl RolesUi {
	pub fn preview_as_role(&mut self, state: &State, guild: Id, role: Id) {
		self.role_preview.open(state, guild, role);
	}
	pub fn preview_open(&self) -> bool {
		self.role_preview.active()
	}
	pub fn overlay_open(&self) -> bool {
		self.preview_open()
	}
	pub fn overlays(&mut self, ctx: &egui::Context, state: &State) {
		self.role_preview.show(ctx, state);
	}
	pub fn preview_editor(&mut self, permissions: bool) {
		self.preview_tab = Some(if permissions {
			Tab::Permissions
		} else {
			Tab::Display
		});
	}
	pub fn editing(&self) -> bool {
		self.selected.is_some()
	}
	pub fn has_changes(&self) -> bool {
		self.draft != self.baseline
			|| !matches!(self.icon, Patch::Absent)
			|| self.icon_pending
			|| self.submitted
	}
	pub fn select(&mut self, role: Option<Id>, guild: Id) {
		self.selected = role;
		self.draft = None;
		self.baseline = None;
		self.latest = None;
		self.tab = if role == Some(guild) {
			Tab::Permissions
		} else {
			Tab::Display
		};
		self.icon = Patch::Absent;
		self.icon_texture = None;
		self.icon_pending = false;
		self.icon_requested = false;
		self.error = None;
		self.member_query = server_admin::Query::default();
		self.members_requested = false;
		self.adding_members = false;
		self.selected_members.clear();
	}
	fn switch(&mut self, role: Option<Id>, guild: Id) {
		if role == self.selected {
			return;
		}
		if self.has_changes() {
			self.switch_to = Some(role);
		} else {
			self.select(role, guild);
		}
	}
	pub fn load(&mut self, state: &mut State, guild: Id) -> Option<Command> {
		if state.server_admin.pending
			|| (state.server_admin.guild == Some(guild)
				&& (state.server_admin.roles.is_some() || state.server_admin.error.is_some()))
		{
			return None;
		}
		state.request_server_admin(guild, server_admin::Action::Roles(Action::Load))
	}
	pub fn take_icon_request(&mut self) -> Option<Id> {
		if !std::mem::take(&mut self.icon_requested) {
			return None;
		}
		self.selected
	}
	pub fn accept_icon(
		&mut self,
		ctx: &egui::Context,
		role: Id,
		request: u64,
		result: Result<Option<(String, egui::ColorImage)>, &'static str>,
	) {
		if self.selected != Some(role) || self.icon_request != request || !self.icon_pending {
			return;
		}
		self.icon_pending = false;
		match result {
			Ok(Some((data, image)))
				if data.len() <= server_admin::MAX_IMAGE_URI
					&& (1..=128).contains(&image.size[0])
					&& (1..=128).contains(&image.size[1])
					&& image.pixels.len() == image.size[0] * image.size[1] =>
			{
				self.icon = Patch::Value(data);
				self.icon_texture =
					Some(ctx.load_texture("role-icon-draft", image, egui::TextureOptions::LINEAR));
				if let Some(draft) = &mut self.draft {
					draft.unicode_emoji = None;
				}
				self.error = None;
			}
			Ok(None) => {}
			Ok(Some(_)) => self.error = Some("server-roles-icon-exceeds-limits"),
			Err(error) => self.error = Some(error),
		}
	}
	fn dispatch(state: &mut State, guild: Id, action: Action, commands: &mut Vec<Command>) -> bool {
		if let Some(command) =
			state.request_server_admin(guild, server_admin::Action::Roles(action))
		{
			commands.push(command);
			true
		} else {
			false
		}
	}
	fn sync(&mut self, state: &State, guild: Id) {
		if let Some(tab) = self.preview_tab
			&& let Some(role) = state.server_admin.roles.as_ref().and_then(|catalog| {
				catalog
					.items
					.iter()
					.find(|role| role.id != guild && state.can_edit_guild_role(guild, role.id))
			}) {
			self.select(Some(role.id), guild);
			self.tab = tab;
			self.preview_tab = None;
		}
		if self.creating && !state.server_admin.pending {
			self.creating = false;
			if state.server_admin.error.is_none() {
				self.select(state.server_admin.selected_role, guild);
			}
		}
		if self.deleting && !state.server_admin.pending {
			self.deleting = false;
			if state.server_admin.error.is_none() {
				self.delete = None;
			}
		}
		if self.submitted && !state.server_admin.pending {
			self.submitted = false;
			if state.server_admin.error.is_none() {
				self.draft = None;
				self.baseline = None;
				self.icon = Patch::Absent;
				self.icon_texture = None;
			}
		}
		let Some(role) = self.selected else {
			return;
		};
		let Some(catalog) = &state.server_admin.roles else {
			return;
		};
		let Some(fresh) = catalog.items.iter().find(|entry| entry.id == role) else {
			self.select(None, guild);
			return;
		};
		// Losing access disables dispatch, but does not silently erase the user's draft.
		if !state.can_edit_guild_role(guild, role) || !state.can_edit_role_icon(guild, role) {
			if self.icon_pending || self.icon_requested {
				self.icon_request = self.icon_request.wrapping_add(1);
			}
			self.icon_pending = false;
			self.icon_requested = false;
		}
		if self.draft.is_none() || self.revision != state.server_admin.revision {
			let edit = self.current_edit();
			let conflict = self.latest.is_some()
				|| self
					.baseline
					.as_ref()
					.zip(edit.as_ref())
					.is_some_and(|(before, edit)| !edit.unchanged_since(before, fresh));
			if conflict {
				self.latest = Some(fresh.clone());
			} else {
				let mut draft = fresh.clone();
				if let Some(edit) = edit {
					edit.apply(&mut draft);
				}
				self.baseline = Some(fresh.clone());
				self.draft = Some(draft);
			}
			self.revision = state.server_admin.revision;
		}
	}
	fn current_edit(&self) -> Option<Edit> {
		let mut edit = Edit::between(self.baseline.as_ref()?, self.draft.as_ref()?);
		if !matches!(self.icon, Patch::Absent) {
			edit.icon = self.icon.clone();
		}
		Some(edit)
	}
	fn use_latest(&mut self, reapply: bool) {
		let Some(latest) = self.latest.take() else {
			return;
		};
		let mut draft = latest.clone();
		if reapply {
			if let Some(edit) = self.current_edit() {
				edit.apply(&mut draft);
			}
		} else {
			self.icon = Patch::Absent;
			self.icon_texture = None;
			self.icon_pending = false;
			self.icon_requested = false;
			self.icon_request = self.icon_request.wrapping_add(1);
		}
		self.baseline = Some(latest);
		self.draft = Some(draft);
		self.error = None;
	}
	pub fn navigation(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		commands: &mut Vec<Command>,
	) {
		ui.spacing_mut().item_spacing = egui::vec2(8.0, 5.0);
		let width = ui.available_width();
		ui.horizontal(|ui| {
			if ui
				.allocate_ui(egui::vec2((width - 36.0).max(1.0), 32.0), |ui| {
					design::text_action(ui, &crate::i18n::translate("server-roles-navigation-back"))
				})
				.inner
				.clicked()
			{
				self.switch(None, guild);
			}
			if state.can_create_guild_role(guild)
				&& ui
					.add_enabled_ui(
						!state.server_admin.pending
							&& !state.server_admin.needs_refresh
							&& !self.has_changes(),
						|ui| {
							icons::button(
								ui,
								icons::Icon::Plus,
								28.0,
								&crate::i18n::translate("server-roles-navigation-create-role"),
							)
						},
					)
					.inner
					.clicked()
			{
				self.creating = Self::dispatch(
					state,
					guild,
					Action::Create(Edit {
						name: Some(crate::i18n::translate("server-roles-default-new-role")),
						..Edit::default()
					}),
					commands,
				);
			}
		});
		ui.add_space(20.0);
		if let Some(catalog) = &state.server_admin.roles {
			let mut nav_move = None;
			let mut dragged_name: Option<String> = None;
			let dragging = egui::DragAndDrop::payload::<DragRole>(ui.ctx());
			let can_reorder = !state.server_admin.pending && !self.has_changes();
			egui::ScrollArea::vertical()
				.id_salt("role-navigation-scroll")
				.show(ui, |ui| {
					for role in &catalog.items {
						let is_dragged = dragging.as_deref().is_some_and(|d| {
							d.generation == state.generation
								&& d.guild == guild && d.role == role.id
						});
						if is_dragged {
							dragged_name = Some(role.name.clone());
						}
						let color = rgb(role.colors.primary);
						let response = ui
							.scope(|ui| {
								if is_dragged {
									ui.set_opacity(0.45);
								}
								ui.add_sized(
									[width, 36.0],
									egui::Button::new(())
										.sense(
											if role.id != guild
												&& can_reorder && state
												.can_edit_guild_role(guild, role.id)
											{
												egui::Sense::click_and_drag()
											} else {
												egui::Sense::click()
											},
										)
										.selected(self.selected == Some(role.id))
										.right_text(""),
								)
							})
							.inner;
						ui.painter().circle_filled(
							response.rect.left_center() + egui::vec2(14.0, 0.0),
							6.0,
							color,
						);
						let name = crate::role_names::galley(
							ui,
							&role.name,
							egui::FontId::proportional(14.0),
							Some(role.colors),
							if response.hovered() {
								design::palette(ui).hover
							} else {
								design::palette(ui).base
							},
							design::palette(ui).text,
							width - 34.0,
						);
						ui.painter().galley(
							response.rect.left_center() + egui::vec2(29.0, -name.size().y / 2.0),
							name,
							design::palette(ui).text,
						);
						response.widget_info(|| {
							egui::WidgetInfo::selected(
								egui::Role::Button,
								true,
								self.selected == Some(role.id),
								&role.name,
							)
						});
						if response.clicked() {
							self.switch(Some(role.id), guild);
						}
						if role.id != guild
							&& can_reorder && state.can_edit_guild_role(guild, role.id)
							&& response.drag_started_by(egui::PointerButton::Primary)
						{
							response.dnd_set_drag_payload(DragRole {
								generation: state.generation,
								guild,
								role: role.id,
							});
						}
						if role.id != guild && can_reorder {
							let below = ui
								.ctx()
								.pointer_hover_pos()
								.is_some_and(|p| p.y >= response.rect.center().y);
							if let Some(source) = response.dnd_hover_payload::<DragRole>()
								&& source.generation == state.generation
								&& source.guild == guild && source.role != role.id
								&& let Some(source_pos) = catalog
									.items
									.iter()
									.find(|r| r.id == source.role)
									.map(|r| r.position) && let Some(target_pos) =
								role_drop_position(source_pos, role.position, below)
								&& state.can_move_guild_role(guild, source.role, target_pos)
							{
								let y = if below {
									response.rect.bottom()
								} else {
									response.rect.top()
								};
								ui.painter().hline(
									response.rect.x_range(),
									y,
									egui::Stroke::new(2.0, design::palette(ui).accent),
								);
							}
							if let Some(source) = response.dnd_release_payload::<DragRole>()
								&& source.generation == state.generation
								&& source.guild == guild && source.role != role.id
								&& let Some(source_pos) = catalog
									.items
									.iter()
									.find(|r| r.id == source.role)
									.map(|r| r.position) && let Some(target_pos) =
								role_drop_position(source_pos, role.position, below)
								&& state.can_move_guild_role(guild, source.role, target_pos)
							{
								nav_move = Some(Action::Move {
									id: source.role,
									position: target_pos,
								});
							}
						}
					}
				});
			if let Some(name) = dragged_name
				&& let Some(pos) = ui.ctx().pointer_hover_pos()
			{
				paint_drag_ghost(ui.ctx(), pos, &name);
			}
			if let Some(action) = nav_move
				&& !Self::dispatch(state, guild, action, commands)
			{
				self.error = Some("server-roles-cannot-move");
			}
		}
	}
	pub fn show(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		avatars: &mut Avatars,
		commands: &mut Vec<Command>,
	) {
		self.sync(state, guild);
		if self.role_preview.active() {
			ui.weak(crate::i18n::translate("server-roles-preview-open-hint"));
			return;
		}
		ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
		if self.selected.is_none() {
			design::page_header(
				ui,
				"server-roles-list-roles",
				Some(
					"server-roles-list-use-roles-to-group-your-server-members-and-assign-permissions",
				),
				|ui| {
					if state.can_create_guild_role(guild)
						&& ui
							.add_enabled_ui(
								!state.server_admin.pending && !state.server_admin.needs_refresh,
								|ui| {
									design::button(
										ui,
										"server-roles-list-create-role",
										design::ButtonKind::Primary,
									)
								},
							)
							.inner
							.clicked()
					{
						self.creating = Self::dispatch(
							state,
							guild,
							Action::Create(Edit {
								name: Some(crate::i18n::translate("server-roles-default-new-role")),
								..Edit::default()
							}),
							commands,
						);
					}
				},
			);
		}
		if let Some(error) = state.server_admin.error.or(self.error) {
			design::notice(ui, design::Level::Error, error);
			if ui
				.add_enabled_ui(!state.server_admin.pending, |ui| {
					design::button(
						ui,
						&crate::i18n::translate("server-roles-show-reload-roles"),
						design::ButtonKind::Outline,
					)
				})
				.inner
				.clicked()
			{
				Self::dispatch(state, guild, Action::Load, commands);
				self.error = None;
				self.members_requested = false;
			}
		}
		if self.latest.is_some() {
			design::notice(
				ui,
				design::Level::Warning,
				&crate::i18n::translate("server-roles-conflict-warning"),
			);
			ui.horizontal_wrapped(|ui| {
				if ui
					.add_enabled_ui(!state.server_admin.pending, |ui| {
						design::button(
							ui,
							&crate::i18n::translate("server-roles-conflict-discard"),
							design::ButtonKind::Danger,
						)
					})
					.inner
					.clicked()
				{
					self.use_latest(false);
				}
				if ui
					.add_enabled_ui(
						!state.server_admin.pending
							&& self
								.selected
								.is_some_and(|id| state.can_edit_guild_role(guild, id)),
						|ui| {
							design::button(
								ui,
								&crate::i18n::translate("server-roles-conflict-reapply"),
								design::ButtonKind::Primary,
							)
						},
					)
					.inner
					.clicked()
				{
					self.use_latest(true);
				}
			});
		}
		if state.server_admin.pending {
			ui.horizontal(|ui| {
				ui.add(crate::design::Busy::new());
				ui.weak(crate::i18n::translate_if_key(
					if state.server_admin.saving {
						"server-roles-show-saving"
					} else {
						"server-roles-show-loading-roles"
					},
				));
			});
		}
		self.confirmations(ui, state, guild, commands);
		if self.selected.is_some() {
			self.editor(ui, state, guild, avatars, commands);
		} else {
			self.list(ui, state, guild, commands);
		}
	}
	fn list(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		commands: &mut Vec<Command>,
	) {
		let colors = design::palette(ui);
		let width = ui.available_width();
		if default_permissions_card(ui, width).clicked() {
			self.switch(Some(guild), guild);
		}
		ui.add_space(20.0);
		design::search_input(
			ui,
			("server-roles-search", guild),
			&mut self.search,
			"server-roles-list-search-roles",
		);
		ui.add_space(4.0);
		design::hint(
			ui,
			"server-roles-list-members-use-the-color-of-the-highest-role-they-have",
		);
		ui.add_space(20.0);
		let Some(catalog) = &state.server_admin.roles else {
			return;
		};
		let query = self.search.to_lowercase();
		let count = catalog.items.iter().filter(|role| role.id != guild).count();
		let count_w = (width * 0.48 - 116.0).max(48.0);
		ui.horizontal(|ui| {
			fixed_label(
				ui,
				&format!(
					"{} · {count}",
					crate::server_settings::sentence_case(&crate::i18n::translate(
						"server-roles-list-roles-2"
					))
				),
				width * 0.52,
				true,
			);
			ui.allocate_ui_with_layout(
				egui::vec2(count_w, 36.0),
				egui::Layout::right_to_left(egui::Align::Center),
				|ui| {
					ui.label(
						design::semibold(
							ui,
							crate::server_settings::sentence_case(&crate::i18n::translate(
								"server-roles-list-members",
							)),
							design::FONT_BODY,
						)
						.color(colors.muted),
					);
				},
			);
		});
		ui.separator();
		let mut action = None;
		let mut dragged_name: Option<String> = None;
		let dragging = egui::DragAndDrop::payload::<DragRole>(ui.ctx());
		for role in catalog.items.iter().filter(|role| {
			role.id != guild && (query.is_empty() || role.name.to_lowercase().contains(&query))
		}) {
			let is_dragged = dragging.as_deref().is_some_and(|d| {
				d.generation == state.generation && d.guild == guild && d.role == role.id
			});
			if is_dragged {
				dragged_name = Some(role.name.clone());
			}
			let can_drag = state.can_edit_guild_role(guild, role.id)
				&& !state.server_admin.pending
				&& self.search.is_empty();
			ui.push_id(role.id, |ui| {
				let row = ui
					.scope(|ui| {
						if is_dragged {
							ui.set_opacity(0.45);
						}
						let row_rect =
							egui::Rect::from_min_size(ui.cursor().min, egui::vec2(width, 58.0));
						let row_hot = ui.rect_contains_pointer(row_rect);
						if row_hot {
							ui.painter().rect_filled(
								row_rect,
								design::RADIUS_CONTROL,
								design::row_highlight(ui, colors.hover, 1.0),
							);
						}
						ui.horizontal(|ui| {
							let color = if role.colors.primary == 0 {
								colors.muted
							} else {
								rgb(role.colors.primary)
							};
							let name_width = width * 0.52;
							let (rect, response) = ui.allocate_exact_size(
								egui::vec2(name_width, 58.0),
								if can_drag {
									egui::Sense::click_and_drag()
								} else {
									egui::Sense::click()
								},
							);
							design::focus_outline(ui, &response, design::RADIUS_CONTROL);
							let grip_offset = if can_drag {
								paint_drag_grip(
									ui.painter(),
									rect.left_center() + egui::vec2(6.0, 0.0),
									if response.hovered() || row_hot || is_dragged {
										colors.text
									} else {
										colors.muted.gamma_multiply(0.6)
									},
								);
								14.0
							} else {
								0.0
							};
							let name = crate::role_names::galley(
								ui,
								&role.name,
								egui::FontId::proportional(design::FONT_CHAT),
								Some(role.colors),
								colors.chat,
								colors.text,
								(name_width - 32.0 - grip_offset).max(24.0),
							);
							ui.painter().circle_filled(
								rect.left_center() + egui::vec2(9.0 + grip_offset, 0.0),
								8.0,
								color,
							);
							ui.painter().galley(
								rect.left_center()
									+ egui::vec2(28.0 + grip_offset, -name.size().y / 2.0),
								name,
								colors.text,
							);
							if can_drag && response.hovered() {
								ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
							}
							response.widget_info(|| {
								egui::WidgetInfo::labeled(
									egui::Role::Button,
									true,
									format!(
										"{} {}",
										crate::i18n::translate("server-roles-list-edit-role"),
										role.name
									),
								)
							});
							if response.clicked() {
								self.switch(Some(role.id), guild);
							}
							if can_drag {
								response.dnd_set_drag_payload(DragRole {
									generation: state.generation,
									guild,
									role: role.id,
								});
							}
							let count_w = (width * 0.48 - 116.0).max(48.0);
							if design::numeric_cell(
								ui,
								count_w,
								role.member_count.map_or_else(
									|| crate::i18n::translate("server-roles-list-unknown"),
									|count| count.to_string(),
								),
								colors.muted,
							)
							.interact(egui::Sense::click())
							.clicked()
							{
								self.switch(Some(role.id), guild);
							}
							if boxed_icon(ui, icons::Icon::Pencil, "server-roles-list-edit-role-2")
								.clicked()
							{
								self.switch(Some(role.id), guild);
							}
							let menu =
								boxed_icon(ui, icons::Icon::More, "server-roles-list-role-actions");
							egui::Popup::menu(&menu)
								.frame(crate::server_menu::popup_frame(ui.ctx()))
								.show(|ui| {
									ui.set_min_width(180.0);
									if state.guild_permission(guild, p::ADMINISTRATOR)
										&& crate::server_menu::plain_menu_row(
											ui,
											"server-roles-list-view-as-role",
											false,
										)
										.clicked()
									{
										self.preview_as_role(state, guild, role.id);
										ui.close();
									}
									if !role.managed
										&& state.can_create_guild_role(guild)
										&& crate::server_menu::plain_menu_row(
											ui,
											"server-roles-list-duplicate-role",
											false,
										)
										.clicked()
									{
										let base: String = role.name.chars().take(95).collect();
										let name = crate::i18n::translate_args(
											"server-roles-duplicate-name",
											&[("name", &base)],
										)
										.replace(['\u{2068}', '\u{2069}'], "");
										action = Some(Action::Create(Edit {
											name: Some(name),
											colors: Some(role.colors),
											permissions: Some(role.permissions),
											permission_mask: role.permissions,
											hoist: Some(role.hoist),
											mentionable: Some(role.mentionable),
											unicode_emoji: role
												.unicode_emoji
												.clone()
												.map_or(Patch::Absent, Patch::Value),
											..Edit::default()
										}));
										ui.close();
									}

									if crate::server_menu::plain_menu_row(
										ui,
										"server-roles-list-edit-role-2",
										false,
									)
									.clicked()
									{
										self.switch(Some(role.id), guild);
										ui.close();
									}
									if state.can_move_guild_role(guild, role.id, role.position + 1)
										&& crate::server_menu::plain_menu_row(
											ui,
											"server-roles-list-move-up",
											false,
										)
										.clicked()
									{
										action = Some(Action::Move {
											id: role.id,
											position: role.position + 1,
										});
										ui.close();
									}
									if state.can_move_guild_role(guild, role.id, role.position - 1)
										&& crate::server_menu::plain_menu_row(
											ui,
											"server-roles-list-move-down",
											false,
										)
										.clicked()
									{
										action = Some(Action::Move {
											id: role.id,
											position: role.position - 1,
										});
										ui.close();
									}
									if state.can_delete_guild_role(guild, role.id) {
										crate::server_menu::menu_separator(ui);
										if crate::server_menu::menu_row(
											ui,
											icons::Icon::Trash,
											"server-roles-list-delete-role",
											colors.danger,
										)
										.clicked()
										{
											self.delete = Some(role.id);
											ui.close();
										}
									}
								});
						})
						.response
					})
					.inner;
				let below = ui
					.ctx()
					.pointer_hover_pos()
					.is_some_and(|p| p.y >= row.rect.center().y);
				if let Some(source) = row.dnd_hover_payload::<DragRole>()
					&& source.generation == state.generation
					&& source.guild == guild
					&& source.role != role.id
					&& self.search.is_empty()
					&& let Some(source_pos) = catalog
						.items
						.iter()
						.find(|r| r.id == source.role)
						.map(|r| r.position)
					&& let Some(target_pos) = role_drop_position(source_pos, role.position, below)
					&& state.can_move_guild_role(guild, source.role, target_pos)
				{
					let y = if below {
						row.rect.bottom()
					} else {
						row.rect.top()
					};
					ui.painter().hline(
						row.rect.x_range(),
						y,
						egui::Stroke::new(2.0, colors.accent),
					);
				}
				if let Some(source) = row.dnd_release_payload::<DragRole>()
					&& source.generation == state.generation
					&& source.guild == guild
					&& source.role != role.id
					&& self.search.is_empty()
					&& let Some(source_pos) = catalog
						.items
						.iter()
						.find(|r| r.id == source.role)
						.map(|r| r.position)
					&& let Some(target_pos) = role_drop_position(source_pos, role.position, below)
					&& state.can_move_guild_role(guild, source.role, target_pos)
				{
					action = Some(Action::Move {
						id: source.role,
						position: target_pos,
					});
				}
				ui.separator();
			});
		}
		if let Some(name) = dragged_name
			&& let Some(pos) = ui.ctx().pointer_hover_pos()
		{
			paint_drag_ghost(ui.ctx(), pos, &name);
		}
		if let Some(action) = action
			&& !Self::dispatch(state, guild, action, commands)
		{
			self.error = Some("server-roles-cannot-move");
		}
	}
	fn editor(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		avatars: &mut Avatars,
		commands: &mut Vec<Command>,
	) {
		if ui.ctx().content_rect().width() < 752.0 {
			let mut selected = self.selected;
			ui.horizontal_wrapped(|ui| {
				if design::button(
					ui,
					&crate::i18n::translate("server-roles-editor-back-to-roles"),
					design::ButtonKind::Neutral,
				)
				.clicked()
				{
					selected = None;
				}
				egui::ComboBox::from_id_salt("compact-role-navigation")
					.selected_text(crate::i18n::translate("server-roles-editor-choose-role"))
					.show_ui(ui, |ui| {
						if let Some(catalog) = &state.server_admin.roles {
							for role in &catalog.items {
								let name = crate::role_names::galley(
									ui,
									&role.name,
									egui::FontId::proportional(design::FONT_BODY),
									Some(role.colors),
									ui.visuals().extreme_bg_color,
									design::palette(ui).text,
									ui.available_width(),
								);
								ui.selectable_value(&mut selected, Some(role.id), name);
							}
						}
					});
			});
			if selected != self.selected {
				self.switch(selected, guild);
			}
		}
		let Some(draft) = &self.draft else {
			return;
		};
		let role = draft.id;
		let colors = design::palette(ui);
		let heading = format!(
			"{}: {}",
			crate::i18n::translate("server-roles-editor-edit-role"),
			draft.name
		);
		design::page_header(ui, &heading, None, |ui| {
			if state.can_delete_guild_role(guild, role) {
				let button = icons::button(
					ui,
					icons::Icon::More,
					28.0,
					&crate::i18n::translate("server-roles-editor-role-actions"),
				);
				egui::Popup::menu(&button)
					.frame(crate::server_menu::popup_frame(ui.ctx()))
					.show(|ui| {
						ui.set_min_width(180.0);
						if crate::server_menu::menu_row(
							ui,
							icons::Icon::Trash,
							"server-roles-editor-delete-role",
							colors.danger,
						)
						.clicked()
						{
							self.delete = Some(role);
							ui.close();
						}
					});
			}
		});
		let mut tabs: Vec<(Tab, String)> = Vec::with_capacity(3);
		if role != guild {
			tabs.push((
				Tab::Display,
				crate::i18n::translate("server-roles-editor-display"),
			));
		}
		tabs.push((
			Tab::Permissions,
			crate::i18n::translate("server-roles-editor-permissions"),
		));
		if role != guild
			&& (state.can_open_member_settings(guild) || state.can_edit_guild_role(guild, role))
		{
			let count = draft
				.member_count
				.map_or_else(|| "?".into(), |count| count.to_string());
			tabs.push((
				Tab::Members,
				crate::i18n::translate_args(
					"server-roles-editor-manage-members",
					&[("count", &count)],
				),
			));
		}
		let tab_labels: Vec<&str> = tabs.iter().map(|(_, label)| label.as_str()).collect();
		let selected_tab = tabs
			.iter()
			.position(|(value, _)| *value == self.tab)
			.unwrap_or(0);
		if let Some(index) = design::tab_bar(
			ui,
			("server-role-editor-tabs", guild, role),
			&tab_labels,
			&[],
			selected_tab,
		) && let Some((chosen, _)) = tabs.get(index)
		{
			self.tab = *chosen;
		}
		ui.add_space(16.0);
		if !state.can_edit_guild_role(guild, role) {
			design::notice(
				ui,
				design::Level::Info,
				if draft.managed {
					"server-roles-editor-this-role-is-managed-by-an-integration"
				} else {
					"server-roles-editor-this-role-is-above-your-highest-role-and-is-read"
				},
			);
			ui.add_space(10.0);
		}
		if self.tab == Tab::Members {
			if state.can_open_member_settings(guild) || state.can_edit_guild_role(guild, role) {
				self.members(ui, state, guild, role, avatars, commands);
			} else {
				self.tab = Tab::Display;
			}
			return;
		}
		let editable = state.can_edit_guild_role(guild, role)
			&& self.latest.is_none()
			&& !state.server_admin.pending
			&& !state.server_admin.needs_refresh;
		if self.tab == Tab::Display {
			ui.add_enabled_ui(editable, |ui| self.display(ui, state, guild, avatars));
		} else if let Some(draft) = &mut self.draft {
			permissions(
				ui,
				state,
				guild,
				draft,
				&mut self.permission_search,
				editable,
			);
		}
	}
	fn display(&mut self, ui: &mut egui::Ui, state: &State, guild: Id, avatars: &mut Avatars) {
		let Some(draft) = &mut self.draft else {
			return;
		};
		let colors = design::palette(ui);
		let label = design::label(
			ui,
			&crate::i18n::translate("server-roles-display-role-name"),
		);
		design::input(
			ui,
			egui::TextEdit::singleline(&mut draft.name)
				.align(egui::Align2::LEFT_CENTER)
				.char_limit(100),
		)
		.labelled_by(label.id);
		section(
			ui,
			&crate::i18n::translate("server-roles-display-role-style"),
		);
		let enhanced = state.can_use_enhanced_role_colors(guild);
		let style = if draft.colors.tertiary.is_some() {
			2
		} else if draft.colors.secondary.is_some() {
			1
		} else {
			0
		};
		let card_width = ((ui.available_width() - 16.0)
			/ if enhanced || style != 0 { 3.0 } else { 1.0 })
		.min(180.0);
		ui.horizontal(|ui| {
			for (choice, name_key) in [
				(0, "server-roles-style-solid"),
				(1, "server-roles-style-gradient"),
				(2, "server-roles-style-holographic"),
			] {
				if choice != 0 && !enhanced && choice != style {
					continue;
				}
				let name = crate::i18n::translate(name_key);
				let sample = match choice {
					1 => Colors {
						primary: if draft.colors.primary == 0 {
							design::DEFAULT_PRIMARY_RGB
						} else {
							draft.colors.primary
						},
						secondary: Some(0x9b59b6),
						tertiary: None,
					},
					2 => Colors {
						primary: 11127295,
						secondary: Some(16759788),
						tertiary: Some(16761760),
					},
					_ => Colors {
						primary: draft.colors.primary,
						secondary: None,
						tertiary: None,
					},
				};
				let response = ui
					.add_enabled_ui(choice == 0 || enhanced, |ui| {
						let frame = egui::Frame::new()
							.fill(colors.raised)
							.stroke(egui::Stroke::new(
								if style == choice { 2.0 } else { 1.0 },
								if style == choice {
									colors.accent
								} else {
									colors.border
								},
							))
							.corner_radius(8)
							.inner_margin(12)
							.show(ui, |ui| {
								ui.vertical(|ui| {
									ui.set_width((card_width - 24.0).max(30.0));
									ui.set_min_height(66.0);
									ui.horizontal(|ui| {
										let (rect, _) = ui.allocate_exact_size(
											egui::vec2(12.0, 12.0),
											egui::Sense::hover(),
										);
										ui.painter().circle_filled(
											rect.center(),
											5.0,
											rgb(sample.primary),
										);
										ui.add(
											egui::Label::new(design::semibold(
												ui,
												crate::i18n::translate(
													"server-roles-display-preview",
												),
												14.0,
											))
											.truncate(),
										);
									});
									ui.add(
										egui::Label::new(
											RichText::new(crate::i18n::translate(
												"server-roles-display-sample-message",
											))
											.small(),
										)
										.truncate(),
									);
									ui.add_space(8.0);
									ui.add(egui::Label::new(&name).truncate());
								});
							});
						ui.interact(
							frame.response.rect,
							ui.scope_id().with(("role-style", choice)),
							egui::Sense::click(),
						)
					})
					.inner;
				response.widget_info(|| {
					egui::WidgetInfo::selected(
						egui::Role::RadioButton,
						choice == 0 || enhanced,
						style == choice,
						&name,
					)
				});
				if response.clicked() {
					draft.colors = match choice {
						2 => Colors {
							primary: 11127295,
							secondary: Some(16759788),
							tertiary: Some(16761760),
						},
						1 => Colors {
							primary: if draft.colors.primary == 0 {
								design::DEFAULT_PRIMARY_RGB
							} else {
								draft.colors.primary
							},
							secondary: Some(0x9b59b6),
							tertiary: None,
						},
						_ => Colors {
							primary: draft.colors.primary,
							secondary: None,
							tertiary: None,
						},
					};
				}
			}
		});
		section(
			ui,
			&crate::i18n::translate("server-roles-display-role-color"),
		);
		ui.weak(crate::i18n::translate(
			"server-roles-display-members-use-the-color-of-their-highest-role-on-the",
		));
		let palette = [
			0x1abc9c, 0x2ecc71, 0x3498db, 0x9b59b6, 0xe91e63, 0xf1c40f, 0xe67e22, 0xe74c3c,
			0x95a5a6, 0x607d8b, 0x11806a, 0x1f8b4c, 0x206694, 0x71368a, 0xad1457, 0xc27c0e,
			0xa84300, 0x992d22, 0x979c9f, 0x546e7a,
		];
		let palette_columns = (((ui.available_width() - 208.0) / 32.0) as usize).clamp(1, 10);
		ui.add_enabled_ui(
			style != 2 && (enhanced || draft.colors.secondary.is_none()),
			|ui| {
				ui.horizontal_top(|ui| {
					let (rect, response) =
						ui.allocate_exact_size(egui::vec2(48.0, 48.0), egui::Sense::click());
					ui.painter().rect(
						rect,
						design::RADIUS_CONTROL,
						colors.muted,
						egui::Stroke::new(1.0, colors.border),
						egui::StrokeKind::Inside,
					);
					if draft.colors.primary == 0 {
						icons::paint(
							ui.painter(),
							icons::Icon::Check,
							rect.shrink(15.0),
							swatch_check_color(colors.muted),
						);
					}
					design::focus_outline(ui, &response, design::RADIUS_CONTROL);
					if response
						.on_hover_text(crate::i18n::translate(
							"server-roles-display-default-role-color",
						))
						.clicked()
					{
						draft.colors.primary = 0;
					}
					let mut color = [
						(draft.colors.primary >> 16) as u8,
						(draft.colors.primary >> 8) as u8,
						draft.colors.primary as u8,
					];
					if design::color_edit(ui, &mut color)
						.on_hover_text(crate::i18n::translate(
							"server-roles-display-custom-role-color",
						))
						.changed()
					{
						draft.colors.primary = (u32::from(color[0]) << 16)
							| (u32::from(color[1]) << 8)
							| u32::from(color[2]);
					}
					ui.vertical(|ui| {
						for row in palette.chunks(palette_columns) {
							ui.horizontal(|ui| {
								for &color in row {
									let (rect, response) = ui.allocate_exact_size(
										egui::vec2(24.0, 24.0),
										egui::Sense::click(),
									);
									let swatch = rgb(color);
									ui.painter().circle_filled(rect.center(), 12.0, swatch);
									if draft.colors.primary == color {
										icons::paint(
											ui.painter(),
											icons::Icon::Check,
											rect.shrink(5.0),
											swatch_check_color(swatch),
										);
									}
									design::focus_outline(ui, &response, 12);
									if response.on_hover_text(format!("#{color:06X}")).clicked() {
										draft.colors.primary = color;
									}
								}
							});
						}
					});
				});
			},
		);
		if enhanced
			&& draft.colors.tertiary.is_none()
			&& let Some(secondary) = &mut draft.colors.secondary
		{
			ui.horizontal(|ui| {
				ui.label(crate::i18n::translate(
					"server-roles-display-second-gradient-color",
				));
				let mut color = [
					(*secondary >> 16) as u8,
					(*secondary >> 8) as u8,
					*secondary as u8,
				];
				if design::color_edit(ui, &mut color).changed() {
					*secondary = (u32::from(color[0]) << 16)
						| (u32::from(color[1]) << 8)
						| u32::from(color[2]);
				}
			});
		}
		if state.can_edit_role_icon(guild, draft.id) {
			section(
				ui,
				&crate::i18n::translate("server-roles-display-role-icon"),
			);
			ui.weak(crate::i18n::translate(
				"server-roles-display-upload-an-image-under-256-kib-or-choose-a-unicode",
			));
			ui.horizontal(|ui| {
				if ui
					.add_enabled_ui(!self.icon_pending, |ui| {
						design::button(
							ui,
							&crate::i18n::translate(if self.icon_pending {
								"server-roles-display-preparing"
							} else {
								"server-roles-display-choose-image"
							}),
							design::ButtonKind::Outline,
						)
					})
					.inner
					.clicked()
				{
					self.icon_pending = true;
					self.icon_requested = true;
				}
				let before = draft.unicode_emoji.clone();
				self.emoji_picker
					.unicode_button(ui, &mut draft.unicode_emoji);
				if before != draft.unicode_emoji {
					self.icon = Patch::Null;
					self.icon_texture = None;
					self.icon_pending = false;
					self.icon_requested = false;
					draft.icon = None;
				}
				if (draft.icon.is_some()
					|| draft.unicode_emoji.is_some()
					|| !matches!(self.icon, Patch::Absent))
					&& design::button(
						ui,
						&crate::i18n::translate("server-roles-display-remove-icon"),
						design::ButtonKind::Neutral,
					)
					.clicked()
				{
					draft.icon = None;
					draft.unicode_emoji = None;
					self.icon = Patch::Null;
					self.icon_texture = None;
					self.icon_pending = false;
					self.icon_requested = false;
				}
			});
		}
		ui.add_space(20.0);
		for background in [colors.raised, colors.sidebar, colors.chat] {
			egui::Frame::new()
				.fill(background)
				.stroke(egui::Stroke::new(1.0, colors.border))
				.corner_radius(design::RADIUS_CONTROL)
				.inner_margin(14)
				.show(ui, |ui| {
					ui.set_width(ui.available_width());
					ui.horizontal_top(|ui| {
						if let Some(user) = &state.user {
							avatars.show(ui, user, 40.0, state.demo);
						}
						ui.vertical(|ui| {
							ui.horizontal(|ui| {
								let preview_name = state.user.as_ref().map_or_else(
									|| crate::i18n::translate("server-roles-display-preview"),
									|user| user.name.clone(),
								);
								colored_name(ui, &preview_name, draft.colors, background, 14.0);
								if let Some(texture) = &self.icon_texture {
									ui.add(
										egui::Image::from_texture(texture)
											.fit_to_exact_size(egui::Vec2::splat(18.0)),
									);
								} else if let Some(emoji) = &draft.unicode_emoji {
									if let Some(image) = crate::emoji::image(ui.ctx(), emoji, 18.0)
									{
										ui.add(image);
									}
								} else if let Some(hash) = draft
									.icon
									.as_ref()
									.filter(|_| !matches!(self.icon, Patch::Null))
								{
									avatars.show_icon(
										ui,
										Some(format!("role-icon-{}-{hash}", draft.id)),
										18.0,
										state.demo,
										&crate::i18n::translate("server-roles-display-role-icon"),
									);
								}
							});
							ui.label(crate::i18n::translate(
								"server-roles-display-this-is-how-members-with-this-role-appear",
							));
						});
					});
				});
		}
		ui.add_space(20.0);
		design::switch(
			ui,
			"server-roles-display-display-role-members-separately-from-online-members",
			None,
			&mut draft.hoist,
		);
		design::switch(
			ui,
			"server-roles-display-allow-anyone-to-mention-this-role",
			Some(
				"server-roles-display-members-with-permission-to-mention-all-roles-can-always-mention",
			),
			&mut draft.mentionable,
		);
	}
	pub fn save_bar(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		commands: &mut Vec<Command>,
	) {
		self.sync(state, guild);
		let role = self.selected;
		let editable = role.is_some_and(|id| state.can_edit_guild_role(guild, id))
			&& self.latest.is_none()
			&& (matches!(self.icon, Patch::Absent)
				|| role.is_some_and(|id| state.can_edit_role_icon(guild, id)));
		let (save, reset) = design::save_bar(
			ui,
			self.submitted
				.then_some("server-roles-save-bar-saving-role"),
			editable
				&& !state.server_admin.pending
				&& !state.server_admin.needs_refresh
				&& !self.icon_pending,
			!state.server_admin.pending,
		);
		if reset {
			self.use_latest(false);
			self.draft.clone_from(&self.baseline);
			self.icon = Patch::Absent;
			self.icon_texture = None;
			self.icon_pending = false;
			self.icon_requested = false;
			self.error = None;
		}
		if save && let (Some(before), Some(draft)) = (&self.baseline, &self.draft) {
			let mut edit = Edit::between(before, draft);
			if !matches!(self.icon, Patch::Absent) {
				edit.icon = self.icon.clone();
			}
			self.submitted = Self::dispatch(
				state,
				guild,
				Action::Edit {
					id: draft.id,
					before: Box::new(before.clone()),
					edit,
				},
				commands,
			);
			if !self.submitted {
				self.error = Some("server-roles-save-failed");
			}
		}
	}
	fn members(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		role: Id,
		avatars: &mut Avatars,
		commands: &mut Vec<Command>,
	) {
		if !state.can_open_member_settings(guild) {
			self.gateway_members(ui, state, guild, role, avatars, commands);
			return;
		}
		let filter = (!self.adding_members).then_some(role);
		let mut load = (!self.members_requested || state.server_admin.member_role_filter != filter)
			&& state.server_admin.error.is_none()
			&& self.error.is_none();
		ui.horizontal_wrapped(|ui| {
			let changed = ui
				.allocate_ui_with_layout(
					egui::vec2(220.0, design::BUTTON_HEIGHT),
					egui::Layout::left_to_right(egui::Align::Center),
					|ui| {
						ui.set_width(220.0);
						design::search_input(
							ui,
							("server-roles-member-search", guild, role),
							&mut self.member_query.search,
							"server-roles-members-search-members",
						)
						.changed()
					},
				)
				.inner;
			if changed {
				self.member_query.after = None;
				self.member_search_changed = Some(ui.input(|input| input.time));
			}
			if ui
				.add_enabled_ui(!state.server_admin.pending, |ui| {
					design::button(
						ui,
						&crate::i18n::translate(if self.adding_members {
							"server-roles-members-back-to-role-members"
						} else {
							"server-roles-members-add-members"
						}),
						if self.adding_members {
							design::ButtonKind::Neutral
						} else {
							design::ButtonKind::Primary
						},
					)
				})
				.inner
				.clicked()
			{
				self.adding_members = !self.adding_members;
				self.selected_members.clear();
				self.member_query.after = None;
				load = true;
			}
			if self.adding_members && !self.selected_members.is_empty() {
				let count = self.selected_members.len();
				let label = format!(
					"{} ({count})",
					crate::i18n::translate("server-roles-members-add-selected")
				);
				if ui
					.add_enabled_ui(
						!state.server_admin.pending && !state.server_admin.needs_refresh,
						|ui| design::button(ui, &label, design::ButtonKind::Primary),
					)
					.inner
					.clicked()
				{
					let users: Vec<Id> = self
						.selected_members
						.iter()
						.copied()
						.take(model::server_roles::MAX_BULK_ROLE_MEMBERS)
						.collect();
					if Self::dispatch(state, guild, Action::AddMembers { role, users }, commands) {
						self.selected_members.clear();
						self.error = None;
					} else {
						self.error = Some("server-roles-save-failed");
					}
				}
			}
		});
		if !state.server_admin.saving
			&& self
				.member_search_changed
				.is_some_and(|at| ui.input(|input| input.time) - at > 0.3)
		{
			self.member_search_changed = None;
			load = true;
		}
		if self.member_search_changed.is_some() {
			ui.ctx()
				.request_repaint_after(std::time::Duration::from_millis(300));
		}
		if load && !state.server_admin.saving {
			self.members_requested = true;
			if Self::dispatch(
				state,
				guild,
				Action::Members {
					role: (!self.adding_members).then_some(role),
					query: self.member_query.clone(),
				},
				commands,
			) {
				self.error = None;
			} else {
				self.error = Some("server-roles-members-load-failed");
			}
		}
		let mut action = None;
		if !state.server_admin.pending
			&& let Some(members) = &state.server_admin.members
		{
			for member in &members.items {
				if !self.adding_members && !member.roles.contains(&role) {
					continue;
				}
				let assigned = member.roles.contains(&role);
				if assigned {
					self.selected_members.remove(&member.user.id);
				}
				let editable_member = state.can_edit_member_role(guild, member.user.id, role);
				let width = ui.available_width();
				ui.horizontal(|ui| {
					if self.adding_members && !assigned && editable_member {
						let mut picked = self.selected_members.contains(&member.user.id);
						let can_pick = picked
							|| self.selected_members.len()
								< model::server_roles::MAX_BULK_ROLE_MEMBERS;
						if ui
							.add_enabled(can_pick, egui::Checkbox::without_text(&mut picked))
							.changed()
						{
							if picked {
								self.selected_members.insert(member.user.id);
							} else {
								self.selected_members.remove(&member.user.id);
							}
						}
					}
					avatars.show(ui, &member.user, 32.0, state.demo);
					fixed_label(
						ui,
						member.nick.as_deref().unwrap_or(&member.user.name),
						(width - if self.adding_members { 170.0 } else { 140.0 }).max(70.0),
						false,
					);
					if editable_member
						&& ui
							.add_enabled_ui(
								!state.server_admin.pending && !state.server_admin.needs_refresh,
								|ui| {
									design::button(
										ui,
										&crate::i18n::translate(if assigned {
											"server-roles-members-remove"
										} else {
											"server-roles-members-add"
										}),
										design::ButtonKind::Outline,
									)
								},
							)
							.inner
							.clicked()
					{
						action = Some(server_admin::Action::SetRole {
							user: member.user.id,
							role,
							assigned: !assigned,
						});
					}
				});
				ui.separator();
			}
			ui.horizontal(|ui| {
				ui.weak(format!(
					"{} {} {}",
					crate::i18n::translate("server-roles-members-showing"),
					members.items.len(),
					crate::i18n::translate("members")
				));
				if self.member_query.after.is_some()
					&& ui
						.add_enabled_ui(!state.server_admin.pending, |ui| {
							design::button(
								ui,
								&crate::i18n::translate("server-roles-members-first-page"),
								design::ButtonKind::Outline,
							)
						})
						.inner
						.clicked()
				{
					self.member_query.after = None;
					self.members_requested = false;
				}
				if let Some(next) = members.next
					&& ui
						.add_enabled_ui(!state.server_admin.pending, |ui| {
							design::button(
								ui,
								&crate::i18n::translate("server-roles-members-next-page"),
								design::ButtonKind::Outline,
							)
						})
						.inner
						.clicked()
				{
					self.member_query.after = Some(next);
					self.members_requested = false;
				}
			});
		}
		if let Some(action) = action
			&& let Some(command) = state.request_server_admin(guild, action)
		{
			commands.push(command);
		}
	}
	/// Role-only managers can use ordinary member lookup without requesting the
	/// privileged server-wide directory. Exact REST metadata fences every write.
	fn gateway_members(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		role: Id,
		avatars: &mut Avatars,
		commands: &mut Vec<Command>,
	) {
		ui.weak(crate::i18n::translate("server-roles-gateway-members-hint"));
		let Some(channel) = state.selected.filter(|id| {
			state.channel(*id).and_then(|row| row.guild) == Some(guild) && state.can_view(*id)
		}) else {
			ui.weak(crate::i18n::translate(
				"server-roles-gateway-members-no-channel",
			));
			return;
		};
		if design::search_input(
			ui,
			("server-roles-gateway-member-search", guild, role),
			&mut self.member_query.search,
			"server-roles-gateway-members-search-hint",
		)
		.changed()
		{
			self.member_search_changed = Some(ui.input(|input| input.time));
		}
		if let Some(at) = self.member_search_changed {
			if ui.input(|input| input.time) - at >= 0.3 {
				self.member_search_changed = None;
				if let Some(command) = state.search_members(channel, &self.member_query.search, 0) {
					commands.push(command);
				}
			} else {
				ui.ctx()
					.request_repaint_after(std::time::Duration::from_millis(300));
			}
		}
		let lookup = &state.member_search[0];
		if lookup.request.as_ref().is_some_and(|request| {
			request.guild == guild
				&& request.channel == channel
				&& request.query == self.member_query.search
		}) {
			if !lookup.finished {
				ui.add(crate::design::Busy::new());
			}
			if let Some(error) = lookup.error {
				ui.weak(error);
				if design::button(
					ui,
					&crate::i18n::translate("server-roles-gateway-members-retry"),
					design::ButtonKind::Outline,
				)
				.clicked()
				{
					self.member_search_changed = Some(0.0);
				}
			}
		}
		let query = self.member_query.search.to_lowercase();
		let candidates = role_member_candidates(state, channel, &query);
		if candidates.is_empty() {
			ui.weak(crate::i18n::translate("server-roles-gateway-members-empty"));
		}
		let mut action = None;
		egui::ScrollArea::vertical().max_height(360.0).show_rows(
			ui,
			56.0,
			candidates.len(),
			|ui, range| {
				for user in &candidates[range] {
					ui.push_id(user.id, |ui| {
						ui.horizontal(|ui| {
							avatars.show(ui, user, 32.0, state.demo);
							let name = state
								.display_member(channel, user.id)
								.and_then(|member| member.nick.as_deref())
								.unwrap_or(&user.name);
							ui.vertical(|ui| {
								fixed_label(
									ui,
									name,
									(ui.available_width() - 130.0).max(80.0),
									false,
								);
								ui.weak(format!(
									"@{}",
									user.username.as_deref().unwrap_or(&user.name)
								));
							});
							if let Some(member) = state
								.server_admin
								.moderation_target
								.as_ref()
								.filter(|member| member.user.id == user.id)
							{
								let assigned = member.roles.contains(&role);
								if ui
									.add_enabled_ui(
										!state.server_admin.pending
											&& !state.server_admin.needs_refresh
											&& state.can_edit_member_role(guild, user.id, role),
										|ui| {
											design::button(
												ui,
												&crate::i18n::translate(if assigned {
													"server-roles-gateway-members-remove-role"
												} else {
													"server-roles-gateway-members-add-role"
												}),
												design::ButtonKind::Outline,
											)
										},
									)
									.inner
									.clicked()
								{
									action = Some(server_admin::Action::SetRole {
										user: user.id,
										role,
										assigned: !assigned,
									});
								}
							} else if ui
								.add_enabled_ui(!state.server_admin.pending, |ui| {
									design::button(
										ui,
										&crate::i18n::translate(
											"server-roles-gateway-members-load-member",
										),
										design::ButtonKind::Outline,
									)
								})
								.inner
								.clicked()
							{
								action = Some(server_admin::Action::Moderation(
									model::moderation::Action::Member(user.id),
								));
							}
						})
					});
				}
			},
		);
		if let Some(action) = action {
			if let Some(command) = state.request_server_admin(guild, action) {
				commands.push(command);
			} else {
				self.error = Some("server-roles-member-action-unavailable");
			}
		}
	}
	fn confirmations(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		commands: &mut Vec<Command>,
	) {
		if let Some(target) = self.switch_to {
			ui.add_space(8.0);
			if let Some(confirmed) = crate::server_settings::inline_confirm_gated(
				ui,
				!state.server_admin.saving,
				"server-roles-discard-message",
				"server-roles-discard-confirm",
				"server-roles-discard-cancel",
				true,
			) {
				if confirmed && !state.server_admin.saving {
					self.switch_to = None;
					self.select(target, guild);
				} else if !confirmed {
					self.switch_to = None;
				}
			}
		}
		if let Some(role) = self.delete {
			let name = state
				.server_admin
				.roles
				.as_ref()
				.and_then(|catalog| catalog.items.iter().find(|known| known.id == role))
				.map_or_else(
					|| crate::i18n::translate("server-roles-delete-fallback-name"),
					|role| role.name.clone(),
				);
			ui.add_space(8.0);
			if let Some(error) = state.server_admin.error {
				design::notice(ui, design::Level::Error, error);
				ui.add_space(4.0);
			}
			let enabled = !state.server_admin.pending
				&& !state.server_admin.needs_refresh
				&& state.can_delete_guild_role(guild, role);
			if let Some(confirmed) = crate::server_settings::inline_confirm_gated(
				ui,
				enabled,
				&crate::i18n::translate_args("server-roles-delete-message", &[("name", &name)]),
				"server-roles-editor-delete-role",
				"dialog-module-cancel",
				true,
			) {
				if !confirmed && !state.server_admin.saving {
					self.delete = None;
				} else if confirmed && enabled {
					self.deleting = Self::dispatch(state, guild, Action::Delete(role), commands);
				}
			}
		}
	}
}
fn rgb(color: u32) -> Color32 {
	if color == 0 {
		Color32::from_rgb(153, 170, 181)
	} else {
		Color32::from_rgb((color >> 16) as u8, (color >> 8) as u8, color as u8)
	}
}
fn swatch_check_color(color: Color32) -> Color32 {
	let luma =
		(u32::from(color.r()) * 299 + u32::from(color.g()) * 587 + u32::from(color.b()) * 114)
			/ 1000;
	if luma > 155 {
		Color32::from_rgb(0x11, 0x13, 0x17)
	} else {
		Color32::WHITE
	}
}
fn boxed_icon(ui: &mut egui::Ui, icon: icons::Icon, label: &str) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let colors = design::palette(ui);
	let response = ui.add_sized(
		[34.0, 34.0],
		egui::Button::new(())
			.fill(egui::Color32::TRANSPARENT)
			.stroke(egui::Stroke::NONE)
			.corner_radius(design::RADIUS_CONTROL),
	);
	if response.hovered() || response.has_focus() {
		ui.painter()
			.rect_filled(response.rect, design::RADIUS_CONTROL, colors.hover);
	}
	icons::paint(
		ui.painter(),
		icon,
		response.rect.shrink(8.0),
		if response.hovered() {
			colors.text_strong
		} else {
			colors.muted
		},
	);
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
	response.on_hover_text(label)
}
fn colored_name(ui: &mut egui::Ui, text: &str, colors: Colors, background: Color32, size: f32) {
	let palette = design::palette(ui);
	let galley = crate::role_names::galley(
		ui,
		text,
		egui::FontId::new(size, design::semibold_family(ui.ctx())),
		Some(colors),
		background,
		palette.text,
		ui.available_width(),
	);
	ui.add(egui::Label::new(galley).truncate());
}
fn section(ui: &mut egui::Ui, title: &str) {
	design::divider(ui);
	design::section(ui, title, None);
}
fn fixed_label(ui: &mut egui::Ui, text: &str, width: f32, strong: bool) {
	ui.allocate_ui_with_layout(
		egui::vec2(width, 36.0),
		egui::Layout::left_to_right(egui::Align::Center),
		|ui| {
			ui.set_width(width);
			ui.add(
				egui::Label::new(if strong {
					design::semibold(ui, text, 14.0)
				} else {
					RichText::new(text).size(14.0)
				})
				.truncate(),
			)
			.on_hover_text(text);
		},
	);
}
fn role_member_candidates(state: &State, channel: Id, query: &str) -> Vec<model::User> {
	if !state.can_view(channel) {
		return vec![];
	}
	let query = query.to_lowercase();
	crate::mentions::known_users(state, channel)
		.into_iter()
		.filter(|user| {
			let nick = state
				.display_member(channel, user.id)
				.and_then(|member| member.nick.as_deref());
			nick.is_some_and(|nick| nick.to_lowercase().contains(&query))
				|| user.name.to_lowercase().contains(&query)
				|| user
					.username
					.as_deref()
					.is_some_and(|name| name.to_lowercase().contains(&query))
				|| user.id.to_string() == query
		})
		.take(client_core::member_search::LIMIT)
		.collect()
}

pub(crate) const ROLE_PERMISSION_GROUPS: &[(&str, &[(u128, &str)])] = &[
	(
		"server-roles-permissions-general-server",
		&[
			(p::VIEW_CHANNEL, "channel-permissions-add-view-channels"),
			(
				p::MANAGE_CHANNELS,
				"channel-permissions-add-manage-channels",
			),
			(p::MANAGE_ROLES, "server-roles-permissions-manage-roles"),
			(
				p::CREATE_GUILD_EXPRESSIONS,
				"server-roles-permissions-create-expressions",
			),
			(
				p::MANAGE_GUILD_EXPRESSIONS,
				"server-roles-permissions-manage-expressions",
			),
			(p::VIEW_AUDIT_LOG, "server-roles-permissions-view-audit-log"),
			(
				p::VIEW_GUILD_INSIGHTS,
				"server-roles-permissions-view-server-insights",
			),
			(
				p::MANAGE_WEBHOOKS,
				"channel-permissions-add-manage-webhooks",
			),
			(p::MANAGE_GUILD, "server-roles-permissions-manage-server"),
			(
				p::VIEW_CREATOR_MONETIZATION_ANALYTICS,
				"server-roles-permissions-view-creator-monetization-analytics",
			),
		],
	),
	(
		"channel-permissions-add-membership-permissions",
		&[
			(
				p::CREATE_INSTANT_INVITE,
				"channel-permissions-add-create-invite",
			),
			(
				p::CHANGE_NICKNAME,
				"server-admin-member-menu-change-nickname",
			),
			(
				p::MANAGE_NICKNAMES,
				"server-roles-permissions-manage-nicknames",
			),
			(p::KICK_MEMBERS, "server-roles-permissions-kick-members"),
			(p::BAN_MEMBERS, "server-roles-permissions-ban-members"),
			(
				p::MODERATE_MEMBERS,
				"server-roles-permissions-timeout-members",
			),
		],
	),
	(
		"channel-permissions-add-text-channel-permissions",
		&[
			(p::SEND_MESSAGES, "channel-permissions-add-send-messages"),
			(
				p::SEND_MESSAGES_IN_THREADS,
				"channel-permissions-add-send-messages-in-threads",
			),
			(
				p::CREATE_PUBLIC_THREADS,
				"channel-permissions-add-create-public-threads",
			),
			(
				p::CREATE_PRIVATE_THREADS,
				"channel-permissions-add-create-private-threads",
			),
			(p::EMBED_LINKS, "channel-permissions-add-embed-links"),
			(p::ATTACH_FILES, "channel-permissions-add-attach-files"),
			(p::ADD_REACTIONS, "channel-permissions-add-add-reactions"),
			(
				p::USE_EXTERNAL_EMOJIS,
				"channel-permissions-add-use-external-emoji",
			),
			(
				p::USE_EXTERNAL_STICKERS,
				"channel-permissions-add-use-external-stickers",
			),
			(
				p::MENTION_EVERYONE,
				"channel-permissions-add-mention-everyone-here-and-all-roles",
			),
			(
				p::MANAGE_MESSAGES,
				"channel-permissions-add-manage-messages",
			),
			(p::PIN_MESSAGES, "channel-permissions-add-pin-messages"),
			(
				p::BYPASS_SLOWMODE,
				"channel-permissions-add-bypass-slowmode",
			),
			(p::MANAGE_THREADS, "channel-permissions-add-manage-threads"),
			(
				p::READ_MESSAGE_HISTORY,
				"channel-permissions-add-read-message-history",
			),
			(
				p::SEND_TTS_MESSAGES,
				"channel-permissions-add-send-text-to-speech-messages",
			),
			(
				p::SEND_VOICE_MESSAGES,
				"channel-permissions-add-send-voice-messages",
			),
			(p::SEND_POLLS, "channel-permissions-add-create-polls"),
		],
	),
	(
		"server-roles-permissions-apps",
		&[
			(
				p::USE_APPLICATION_COMMANDS,
				"channel-permissions-add-use-application-commands",
			),
			(
				p::USE_EMBEDDED_ACTIVITIES,
				"channel-permissions-add-use-activities",
			),
			(
				p::USE_EXTERNAL_APPS,
				"channel-permissions-add-use-external-apps",
			),
		],
	),
	(
		"channel-permissions-add-voice-channel-permissions",
		&[
			(p::CONNECT, "channel-permissions-add-connect"),
			(p::SPEAK, "channel-permissions-add-speak"),
			(p::STREAM, "channel-permissions-add-video"),
			(p::USE_SOUNDBOARD, "channel-permissions-add-use-soundboard"),
			(
				p::USE_EXTERNAL_SOUNDS,
				"channel-permissions-add-use-external-sounds",
			),
			(p::USE_VAD, "channel-permissions-add-use-voice-activity"),
			(
				p::PRIORITY_SPEAKER,
				"channel-permissions-add-priority-speaker",
			),
			(p::MUTE_MEMBERS, "channel-permissions-add-mute-members"),
			(p::DEAFEN_MEMBERS, "channel-permissions-add-deafen-members"),
			(p::MOVE_MEMBERS, "channel-permissions-add-move-members"),
			(
				p::SET_VOICE_CHANNEL_STATUS,
				"channel-permissions-add-set-voice-channel-status",
			),
		],
	),
	(
		"server-roles-permissions-stage",
		&[(
			p::REQUEST_TO_SPEAK,
			"channel-permissions-add-request-to-speak",
		)],
	),
	(
		"server-roles-permissions-events",
		&[
			(p::CREATE_EVENTS, "channel-permissions-add-create-events"),
			(p::MANAGE_EVENTS, "channel-permissions-add-manage-events"),
		],
	),
	(
		"channel-permissions-show-advanced-permissions",
		&[(p::ADMINISTRATOR, "server-roles-permissions-administrator")],
	),
];

fn permissions(
	ui: &mut egui::Ui,
	state: &State,
	guild: Id,
	role: &mut Role,
	search: &mut String,
	editable: bool,
) {
	ui.horizontal_wrapped(|ui| {
		ui.spacing_mut().item_spacing.x = 8.0;
		let clear_width = 148.0;
		let field_width = (ui.available_width() - clear_width - 8.0).max(120.0);
		ui.allocate_ui_with_layout(
			egui::vec2(field_width, design::BUTTON_HEIGHT),
			egui::Layout::left_to_right(egui::Align::Center),
			|ui| {
				ui.set_width(field_width);
				design::search_input(
					ui,
					("server-roles-permissions-search", guild, role.id),
					search,
					"server-roles-permissions-search-permissions",
				);
			},
		);
		if design::button_enabled(
			ui,
			editable && role.permissions != 0,
			&crate::i18n::translate("server-roles-permissions-clear-all"),
			design::ButtonKind::Outline,
		)
		.clicked()
		{
			role.permissions = 0;
		}
	});
	ui.add_space(6.0);
	let query = search.to_lowercase();
	for &(group, values) in ROLE_PERMISSION_GROUPS {
		if !values.iter().any(|(_, label)| {
			crate::i18n::translate(label)
				.to_lowercase()
				.contains(&query)
		}) {
			continue;
		}
		section(ui, group);
		for &(bit, label) in values.iter().filter(|(_, label)| {
			crate::i18n::translate(label)
				.to_lowercase()
				.contains(&query)
		}) {
			let mut enabled = role.permissions & bit != 0;
			ui.add_enabled_ui(
				editable && (enabled || state.can_grant_role_permission(guild, bit)),
				|ui| {
					let detail = (bit == p::ADMINISTRATOR)
						.then_some("server-roles-permissions-administrator-detail");
					if design::switch(ui, label, detail, &mut enabled).changed() {
						if enabled {
							role.permissions |= bit;
						} else {
							role.permissions &= !bit;
						}
					}
				},
			);
		}
	}
}

/// The @everyone entry above the role list: a raised card with a title, muted detail and a
/// chevron, clickable as one button.
fn default_permissions_card(ui: &mut egui::Ui, width: f32) -> egui::Response {
	let text = crate::i18n::translate(
		"server-roles-list-default-permissions-everyone-applies-to-all-server-members",
	);
	let (title, detail) = text
		.split_once('\n')
		.map_or((text.trim(), ""), |(title, detail)| {
			(title.trim(), detail.trim())
		});
	let p = design::palette(ui);
	let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 68.0), egui::Sense::click());
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &text));
	let hot = response.hovered() || response.has_focus();
	let painter = ui.painter();
	painter.rect(
		rect,
		8,
		if hot { p.hover } else { p.raised },
		egui::Stroke::new(1.0, if hot { p.accent } else { p.border }),
		egui::StrokeKind::Inside,
	);
	let icon = egui::Rect::from_center_size(
		rect.left_center() + egui::vec2(32.0, 0.0),
		egui::Vec2::splat(20.0),
	);
	icons::paint(painter, icons::Icon::People, icon, p.muted);
	let text_width = (width - 112.0).max(40.0);
	let title = painter.layout(
		title.to_owned(),
		egui::FontId::new(15.0, design::medium_family(ui.ctx())),
		p.text_strong,
		text_width,
	);
	let detail = painter.layout(
		detail.to_owned(),
		egui::FontId::proportional(13.0),
		p.muted,
		text_width,
	);
	let top = rect.center().y - (title.size().y + 2.0 + detail.size().y) / 2.0;
	let left = rect.left() + 60.0;
	let title_height = title.size().y;
	painter.galley(egui::pos2(left, top), title, p.text_strong);
	painter.galley(egui::pos2(left, top + title_height + 2.0), detail, p.muted);
	let chevron = egui::Rect::from_center_size(
		rect.right_center() - egui::vec2(28.0, 0.0),
		egui::Vec2::splat(16.0),
	);
	icons::paint(painter, icons::Icon::ChevronRight, chevron, p.muted);
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	response
}

#[cfg(test)]
mod tests {
	use super::*;
	fn fixture() -> State {
		let mut state = test_support::demo_state();
		state.auth = client_core::auth::AuthState::Authenticated;
		state.gateway_connected = true;
		let guild = state.guilds[0].id;
		let roles = vec![
			Role {
				id: Id(900),
				name: "Manager".into(),
				position: 3,
				permissions: p::MANAGE_ROLES | p::VIEW_CHANNEL,
				..Default::default()
			},
			Role {
				id: Id(901),
				name: "Member".into(),
				position: 1,
				permissions: 1 << 110,
				..Default::default()
			},
			Role {
				id: guild,
				name: "@everyone".into(),
				..Default::default()
			},
		];
		state.permissions.guilds.insert(
			guild,
			p::Guild {
				id: guild,
				owner: Some(Id(9999)),
				roles: Some(roles.iter().map(Role::permission_role).collect()),
				member: Some(p::Member {
					roles: vec![Id(900)],
					timeout_until: None,
				}),
			},
		);
		state.permissions.clear_cache();
		state.server_admin.guild = Some(guild);
		state.server_admin.roles = Some(model::server_roles::Catalog {
			guild,
			items: roles,
			features: vec![],
		});
		state
	}
	fn find_text(shape: &egui::Shape, target: &str) -> Option<egui::Pos2> {
		match shape {
			egui::Shape::Text(text) if text.galley.job.text == target => {
				Some(text.pos + text.galley.rect.size() / 2.0)
			}
			egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find_text(shape, target)),
			_ => None,
		}
	}
	fn frame(
		ctx: &egui::Context,
		editor: &mut RolesUi,
		state: &mut State,
		commands: &mut Vec<Command>,
		events: Vec<egui::Event>,
		save: bool,
		target: &str,
	) -> Option<egui::Pos2> {
		let guild = state.guilds[0].id;
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(850.0, 1600.0),
				)),
				events,
				..Default::default()
			},
			|ui| {
				ui.set_width(800.0);
				if save {
					editor.save_bar(ui, state, guild, commands);
				} else {
					editor.show(ui, state, guild, &mut Avatars::default(), commands);
				}
			},
		);
		let point = output
			.shapes
			.iter()
			.find_map(|shape| find_text(&shape.shape, target));
		output.drop_without_applying_deltas();
		point
	}
	fn click(point: egui::Pos2) -> Vec<egui::Event> {
		vec![
			egui::Event::PointerMoved(point),
			egui::Event::PointerButton {
				pos: point,
				button: egui::PointerButton::Primary,
				pressed: true,
				modifiers: Default::default(),
			},
			egui::Event::PointerButton {
				pos: point,
				button: egui::PointerButton::Primary,
				pressed: false,
				modifiers: Default::default(),
			},
		]
	}
	#[test]
	fn role_list_selection_saves_guarded_partial_edit_and_revocation_retains_draft() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut state = fixture();
		let guild = state.guilds[0].id;
		let mut editor = RolesUi::default();
		let mut commands = vec![];
		let member = frame(
			&ctx,
			&mut editor,
			&mut state,
			&mut commands,
			vec![],
			false,
			"Member",
		)
		.unwrap();
		frame(
			&ctx,
			&mut editor,
			&mut state,
			&mut commands,
			click(member),
			false,
			"",
		);
		assert_eq!(editor.selected, Some(Id(901)));
		frame(
			&ctx,
			&mut editor,
			&mut state,
			&mut commands,
			vec![],
			false,
			"",
		);
		editor.draft.as_mut().unwrap().name = "Renamed".into();
		let save = frame(
			&ctx,
			&mut editor,
			&mut state,
			&mut commands,
			vec![],
			true,
			"Save Changes",
		)
		.unwrap();
		frame(
			&ctx,
			&mut editor,
			&mut state,
			&mut commands,
			click(save),
			true,
			"",
		);
		let Command::ServerAdmin { action, .. } = commands.pop().unwrap() else {
			panic!("expected role edit");
		};
		let server_admin::Action::Roles(Action::Edit { id, before, edit }) = *action else {
			panic!("expected role edit");
		};
		assert_eq!(id, Id(901));
		assert_eq!(before.name, "Member");
		assert_eq!(edit.name.as_deref(), Some("Renamed"));
		assert_eq!(edit.permissions, None);
		assert_eq!(edit.permission_mask, 0);
		assert!(matches!(edit.icon, Patch::Absent));
		state.server_admin.pending = false;
		state.server_admin.error = Some("synthetic failed save");
		editor.icon = Patch::Value("data:image/png;base64,kept-draft".into());
		editor.icon_pending = true;
		editor.icon_requested = true;
		editor.icon_request = 40;
		state.permissions.guilds.get_mut(&guild).unwrap().member = None;
		state.permissions.clear_cache();
		editor.sync(&state, guild);
		assert!(
			matches!(&editor.icon, Patch::Value(value) if value == "data:image/png;base64,kept-draft")
		);
		assert!(!editor.icon_pending && !editor.icon_requested);
		assert_eq!(editor.icon_request, 41);
		assert!(editor.has_changes());
		assert_eq!(editor.draft.as_ref().unwrap().name, "Renamed");
		assert_eq!(editor.draft.as_ref().unwrap().permissions, 1 << 110);
	}
	#[test]
	fn role_conflict_requires_explicit_discard_or_reapply() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut state = fixture();
		let guild = state.guilds[0].id;
		let mut editor = RolesUi::default();
		editor.select(Some(Id(901)), guild);
		editor.sync(&state, guild);
		editor.draft.as_mut().unwrap().name = "My local name".into();
		let latest = state
			.server_admin
			.roles
			.as_mut()
			.unwrap()
			.items
			.iter_mut()
			.find(|row| row.id == Id(901))
			.unwrap();
		latest.name = "Other client name".into();
		latest.hoist = true;
		latest.permissions |= 1 << 111;
		state.server_admin.revision += 1;
		editor.sync(&state, guild);
		assert_eq!(editor.draft.as_ref().unwrap().name, "My local name");
		assert_eq!(editor.baseline.as_ref().unwrap().name, "Member");
		assert!(editor.latest.is_some());
		let mut commands = vec![];
		let save = frame(
			&ctx,
			&mut editor,
			&mut state,
			&mut commands,
			vec![],
			true,
			"Save Changes",
		)
		.unwrap();
		frame(
			&ctx,
			&mut editor,
			&mut state,
			&mut commands,
			click(save),
			true,
			"",
		);
		assert!(commands.is_empty());
		let reapply = frame(
			&ctx,
			&mut editor,
			&mut state,
			&mut commands,
			vec![],
			false,
			"Reapply my edits to latest role",
		)
		.unwrap();
		frame(
			&ctx,
			&mut editor,
			&mut state,
			&mut commands,
			click(reapply),
			false,
			"",
		);
		assert!(editor.latest.is_none());
		assert_eq!(editor.baseline.as_ref().unwrap().name, "Other client name");
		let draft = editor.draft.as_ref().unwrap();
		assert_eq!(draft.name, "My local name");
		assert!(draft.hoist);
		assert_ne!(draft.permissions & (1 << 111), 0);
		state
			.server_admin
			.roles
			.as_mut()
			.unwrap()
			.items
			.iter_mut()
			.find(|row| row.id == Id(901))
			.unwrap()
			.name = "Newest name".into();
		state.server_admin.revision += 1;
		editor.sync(&state, guild);
		let discard = frame(
			&ctx,
			&mut editor,
			&mut state,
			&mut commands,
			vec![],
			false,
			"Discard edits and use latest role",
		)
		.unwrap();
		frame(
			&ctx,
			&mut editor,
			&mut state,
			&mut commands,
			click(discard),
			false,
			"",
		);
		assert!(!editor.has_changes());
		assert_eq!(editor.draft.as_ref().unwrap().name, "Newest name");
		assert!(commands.is_empty());
	}

	#[test]
	fn role_only_manager_loads_a_gateway_result_before_assigning_the_role() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut state = fixture();
		state.demo = false;
		let guild = state.guilds[0].id;
		let channel = state.selected.unwrap();
		assert!(!state.can_open_member_settings(guild));
		assert!(state.can_edit_guild_role(guild, Id(901)));
		let mut user = state.user.as_ref().unwrap().clone();
		user.id = Id(81234);
		user.name = "Remote display".into();
		user.username = Some("unique.remote".into());
		let Command::MemberSearch(request) =
			state.search_members(channel, "unique.remote", 0).unwrap()
		else {
			panic!()
		};
		state.apply(client_core::Envelope {
			generation: state.generation,
			event: client_core::Event::MemberSearch {
				request,
				result: Ok(vec![model::Member {
					user: user.clone(),
					roles: vec![],
					nick: Some("Server nickname".into()),
					status: None,
					custom_status: None,
					custom_status_emoji: None,
					activities: vec![],
					clients: Default::default(),
				}]),
			},
		});
		assert_eq!(
			role_member_candidates(&state, channel, "unique.remote")
				.iter()
				.map(|u| u.id)
				.collect::<Vec<_>>(),
			[user.id]
		);
		assert_eq!(
			role_member_candidates(&state, channel, "server nick").len(),
			1
		);
		assert!(
			!state.can_edit_member_role(guild, user.id, Id(901)),
			"Gateway labels alone cannot authorize a write"
		);
		let mut editor = RolesUi::default();
		editor.select(Some(Id(901)), guild);
		editor.sync(&state, guild);
		editor.tab = Tab::Members;
		editor.member_query.search = "unique.remote".into();
		let mut commands = vec![];
		let load = frame(
			&ctx,
			&mut editor,
			&mut state,
			&mut commands,
			vec![],
			false,
			"Load member",
		)
		.unwrap();
		frame(
			&ctx,
			&mut editor,
			&mut state,
			&mut commands,
			click(load),
			false,
			"",
		);
		let Command::ServerAdmin {
			guild,
			request,
			action,
		} = commands.pop().unwrap()
		else {
			panic!()
		};
		assert!(
			matches!(*action,server_admin::Action::Moderation(model::moderation::Action::Member(id))if id==user.id)
		);
		state.apply(client_core::Envelope {
			generation: state.generation,
			event: client_core::Event::ServerAdmin(client_core::server_admin::Event {
				guild,
				request,
				result: Ok(server_admin::Result::Moderation(
					model::moderation::Outcome::Member(Box::new(server_admin::Member {
						user: user.clone(),
						nick: Some("Server nickname".into()),
						roles: vec![],
						joined_at: None,
						join_source: None,
						invite_code: None,
						flags: None,
						unusual_dm_until: None,
						timeout_until: None,
					})),
				)),
			}),
		});
		assert!(state.can_edit_member_role(guild, user.id, Id(901)));
		let add = frame(
			&ctx,
			&mut editor,
			&mut state,
			&mut commands,
			vec![],
			false,
			"Add role",
		)
		.unwrap();
		frame(
			&ctx,
			&mut editor,
			&mut state,
			&mut commands,
			click(add),
			false,
			"",
		);
		assert!(
			matches!(commands.as_slice(),[Command::ServerAdmin{action,..}]if matches!(**action,server_admin::Action::SetRole{user:target,role:Id(901),assigned:true}if target==user.id))
		);
		state.permissions.guilds.get_mut(&guild).unwrap().member = None;
		state.permissions.clear_cache();
		assert!(!state.can_edit_member_role(guild, user.id, Id(901)));
	}

	#[test]
	fn wave_e_role_permission_table_covers_all_required_bits_and_bulk_member_bounds() {
		let bits: Vec<u128> = ROLE_PERMISSION_GROUPS
			.iter()
			.flat_map(|(_, items)| items.iter().map(|(bit, _)| *bit))
			.collect();
		for required in [
			p::CREATE_INSTANT_INVITE,
			p::VIEW_AUDIT_LOG,
			p::MANAGE_WEBHOOKS,
			p::USE_APPLICATION_COMMANDS,
			p::SEND_VOICE_MESSAGES,
			p::SEND_POLLS,
			p::USE_SOUNDBOARD,
			p::USE_EXTERNAL_SOUNDS,
			p::REQUEST_TO_SPEAK,
			p::SET_VOICE_CHANNEL_STATUS,
			p::CREATE_EVENTS,
			p::MANAGE_EVENTS,
			p::PRIORITY_SPEAKER,
			p::BYPASS_SLOWMODE,
			p::VIEW_GUILD_INSIGHTS,
			p::VIEW_CREATOR_MONETIZATION_ANALYTICS,
		] {
			assert!(
				bits.contains(&required),
				"missing role permission bit {required:#x}"
			);
		}
		assert!(
			model::server_roles::Action::AddMembers {
				role: Id(901),
				users: vec![Id(1), Id(2)],
			}
			.valid()
		);
		assert!(
			!model::server_roles::Action::AddMembers {
				role: Id(901),
				users: (1..=model::server_roles::MAX_BULK_ROLE_MEMBERS as u64 + 1)
					.map(Id)
					.collect(),
			}
			.valid()
		);
	}

	#[test]
	fn role_drop_position_computes_above_and_below_moves() {
		assert_eq!(role_drop_position(1, 3, false), Some(3));
		assert_eq!(role_drop_position(1, 3, true), Some(2));
		assert_eq!(role_drop_position(4, 2, true), Some(2));
		assert_eq!(role_drop_position(4, 2, false), Some(3));
		assert_eq!(role_drop_position(3, 2, false), None);
		assert_eq!(role_drop_position(2, 3, true), None);
		assert_eq!(role_drop_position(2, 0, false), None);
		assert_eq!(role_drop_position(0, 2, false), None);
	}
}
