//! Read-only audit events, filtered on demand and rendered only near the viewport.
use crate::{avatars::Avatars, design, icons};
use client_core::{Command, State};
use egui::{RichText, Vec2};
use model::{
	Id, Patch, server_admin,
	server_audit_log::{Change, Entry, Page, Query},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
	User(Id),
	Channel(Id),
	Role(Id),
}
#[derive(Default)]
pub(super) struct AuditLogUi {
	query: Query,
	expanded: Option<Id>,
	preview_expand: bool,
	actor_search: String,
	action_search: String,
	search: String,
	member_filter: Option<Id>,
	filtered: Vec<usize>,
	filter_key: Option<(u64, usize, u64, crate::i18n::Language)>,
	pub target: Option<Target>,
}
impl AuditLogUi {
	pub fn filter_member(&mut self, user: Id) {
		self.member_filter = Some(user);
		self.filter_key = None;
	}
	pub fn preview(&mut self, expanded: bool) {
		self.preview_expand = expanded;
	}
	pub fn load(&mut self, state: &mut State, guild: Id) -> Option<Command> {
		if state.server_admin.pending
			|| state.server_admin.error.is_some()
			|| (state.server_admin.guild == Some(guild) && state.server_admin.audit_log.is_some())
		{
			return None;
		}
		state.request_server_admin(guild, server_admin::Action::AuditLog(self.query.clone()))
	}
	pub fn show(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		avatars: &mut Avatars,
		commands: &mut Vec<Command>,
	) {
		let available = !state.server_admin.saving && !state.server_settings.saving;
		let mut query = self.query.clone();
		query.before = None;
		let mut reload = false;
		design::page_header(
			ui,
			"server-audit-log-show-audit-log",
			Some("server-audit-log-header-subtitle"),
			|ui| {
				if design::button_enabled(
					ui,
					available,
					"server-audit-log-show-reload",
					design::ButtonKind::Outline,
				)
				.clicked()
				{
					reload = true;
				}
			},
		);
		design::card(ui, |ui| {
			let card_width = ui.available_width();
			let stacked = card_width < 320.0;
			let picker_width = if stacked {
				card_width
			} else {
				((card_width - 12.0) / 2.0).max(100.0)
			};
			let mut user_filter = |ui: &mut egui::Ui, width: f32, query: &mut Query| {
				ui.set_width(width);
				if !available {
					ui.disable();
				}
				design::label(ui, "server-audit-log-show-filter-by-user");
				let selected = query
					.user
					.map(|id| user_name(state.server_admin.audit_log.as_ref(), id))
					.unwrap_or_else(|| crate::i18n::translate("server-audit-log-show-all-users"));
				egui::ComboBox::from_id_salt("audit-user")
					.selected_text(selected)
					.width(width)
					.truncate()
					.show_ui(ui, |ui| {
						design::search_input(
							ui,
							"audit-actor-search",
							&mut self.actor_search,
							"server-audit-search-actors",
						);
						if self.actor_search.chars().count() > 100 {
							self.actor_search = self.actor_search.chars().take(100).collect();
						}
						ui.add_space(4.0);
						let actor_query = self.actor_search.trim().to_lowercase();
						if let Ok(id) = actor_query.parse::<Id>() {
							ui.selectable_value(&mut query.user, Some(id), format!("ID {id}"));
						}
						ui.selectable_value(
							&mut query.user,
							None,
							crate::i18n::translate("server-audit-log-show-all-users"),
						);
						if let Some(page) = &state.server_admin.audit_log {
							for user in page.users.iter().filter(|user| {
								page.entries
									.iter()
									.any(|entry| entry.user_id == Some(user.id))
									&& (actor_query.is_empty()
										|| user.name.to_lowercase().contains(&actor_query)
										|| user.username.as_deref().is_some_and(|name| {
											name.to_lowercase().contains(&actor_query)
										}))
							}) {
								ui.selectable_value(&mut query.user, Some(user.id), &user.name);
							}
						}
					});
			};
			let mut action_filter = |ui: &mut egui::Ui, width: f32, query: &mut Query| {
				ui.set_width(width);
				if !available {
					ui.disable();
				}
				design::label(ui, "server-audit-log-show-filter-by-action");
				let selected = query
					.action
					.map(|action| crate::i18n::translate_if_key(action_text(action)))
					.unwrap_or_else(|| crate::i18n::translate("server-audit-log-show-all-actions"));
				egui::ComboBox::from_id_salt("audit-action")
					.selected_text(selected)
					.width(width)
					.truncate()
					.show_ui(ui, |ui| {
						design::search_input(
							ui,
							"audit-action-search",
							&mut self.action_search,
							"server-audit-search-actions",
						);
						if self.action_search.chars().count() > 100 {
							self.action_search = self.action_search.chars().take(100).collect();
						}
						ui.add_space(4.0);
						let action_query = self.action_search.trim().to_lowercase();
						ui.selectable_value(
							&mut query.action,
							None,
							crate::i18n::translate("server-audit-log-show-all-actions"),
						);
						for &(action, label) in ACTIONS {
							if !crate::i18n::translate_if_key(label)
								.to_lowercase()
								.contains(&action_query)
							{
								continue;
							}
							ui.selectable_value(
								&mut query.action,
								Some(action),
								crate::i18n::translate_if_key(label),
							);
						}
					});
			};
			if stacked {
				ui.vertical(|ui| {
					ui.push_id("audit-user-filter", |ui| {
						user_filter(ui, picker_width, &mut query)
					});
					ui.add_space(10.0);
					ui.push_id("audit-action-filter", |ui| {
						action_filter(ui, picker_width, &mut query)
					});
				});
			} else {
				let filter_start = ui.cursor().min;
				ui.allocate_exact_size(Vec2::new(card_width, 58.0), egui::Sense::hover());
				let mut user_ui = ui.new_child(
					egui::UiBuilder::new()
						.id_salt("audit-user-filter")
						.max_rect(egui::Rect::from_min_size(
							filter_start,
							Vec2::new(picker_width, 58.0),
						)),
				);
				user_filter(&mut user_ui, picker_width, &mut query);
				let mut action_ui = ui.new_child(
					egui::UiBuilder::new()
						.id_salt("audit-action-filter")
						.max_rect(egui::Rect::from_min_size(
							filter_start + Vec2::new(picker_width + 12.0, 0.0),
							Vec2::new(picker_width, 58.0),
						)),
				);
				action_filter(&mut action_ui, picker_width, &mut query);
			}
			if let Some(page) = &state.server_admin.audit_log {
				ui.add_space(12.0);
				if let Some(member) = self.member_filter {
					ui.horizontal_wrapped(|ui| {
						ui.spacing_mut().item_spacing.x = 8.0;
						design::status_pill(
							ui,
							&crate::i18n::translate_args(
								"server-audit-member-filter",
								&[("member", &member.to_string())],
							),
							design::StatusTone::Accent,
						);
						if design::compact_button(
							ui,
							"server-audit-clear-member-filter",
							design::ButtonKind::Outline,
						)
						.clicked()
						{
							self.member_filter = None;
							self.filter_key = None;
						}
					});
					ui.add_space(8.0);
				}
				if design::search_input(
					ui,
					"audit-loaded-search",
					&mut self.search,
					"server-audit-search-loaded",
				)
				.changed()
				{
					self.filter_key = None;
				}
				if self.search.chars().count() > 100 {
					self.search = self.search.chars().take(100).collect();
				}
				if self.filter_key
					!= Some((
						state.server_admin.revision,
						page.entries.len(),
						state.channel_list_revision(),
						crate::i18n::current(),
					)) {
					let text = self.search.trim().to_lowercase();
					self.filtered = page
						.entries
						.iter()
						.enumerate()
						.filter(|(_, entry)| {
							member_target_matches(entry, self.member_filter)
								&& audit_matches(entry, page, state, &text)
						})
						.map(|(index, _)| index)
						.collect();
					self.filter_key = Some((
						state.server_admin.revision,
						page.entries.len(),
						state.channel_list_revision(),
						crate::i18n::current(),
					));
				}
				ui.add_space(8.0);
				ui.weak(crate::i18n::translate_args(
					"server-audit-loaded-range",
					&[
						("shown", &self.filtered.len().to_string()),
						("total", &page.entries.len().to_string()),
					],
				));
				if let Some((oldest, newest)) = page.entries.last().zip(page.entries.first()) {
					ui.weak(format!(
						"{} – {}",
						timestamp(oldest.id),
						timestamp(newest.id)
					));
				}
			}
		});
		ui.add_space(12.0);
		let mut requested = if query != self.query || reload {
			Some(query.clone())
		} else {
			None
		};
		if state.server_admin.pending {
			ui.horizontal(|ui| {
				ui.add(crate::design::Busy::new());
				ui.weak(crate::i18n::translate(
					"server-audit-log-show-loading-audit-log",
				));
			});
			ui.add_space(6.0);
			design::skeleton_rows(ui, 4, 72.0, true);
			ui.add_space(6.0);
		}
		if let Some(error) = state.server_admin.error {
			crate::dialog::notice(ui, crate::dialog::Level::Error, error);
		}
		if let Some(page) = &state.server_admin.audit_log {
			if self.preview_expand {
				self.expanded = page
					.entries
					.iter()
					.find(|entry| entry.action_type == 40 && !entry.changes.is_empty())
					.map(|entry| entry.id);
				self.preview_expand = false;
			}
			if self.filtered.is_empty() && !state.server_admin.pending {
				design::empty_state(
					ui,
					crate::icons::Icon::Search,
					"server-audit-log-show-no-audit-log-entries-match-these-filters",
					"server-audit-log-empty-detail",
				);
			}
			// The list is the page's only scroller: it takes the remaining height and keeps
			// the paging controls pinned below it.
			let paging = state.server_admin.audit_limit_reached || page.has_more;
			let height = design::list_height(ui, if paging { 60.0 } else { 0.0 });
			let rows = std::mem::take(&mut self.filtered);
			self.entries(ui, state, page, avatars, height, &rows);
			self.filtered = rows;
			if paging {
				ui.add_space(12.0);
			}
			if state.server_admin.audit_limit_reached {
				ui.weak(crate::i18n::translate(
					"server-audit-log-show-the-audit-log-reached-its-local-entry-or-memory-limit",
				));
			} else if page.has_more
				&& let Some(last) = page.entries.last()
				&& design::button_enabled(
					ui,
					available,
					"server-audit-log-show-load-more",
					design::ButtonKind::Outline,
				)
				.clicked()
			{
				query.before = Some(last.id);
				requested = Some(query);
			}
		}
		if let Some(query) = requested
			&& let Some(command) =
				state.request_server_admin(guild, server_admin::Action::AuditLog(query.clone()))
		{
			commands.push(command);
			if query.before.is_none() {
				self.expanded = None;
			}
			self.query = Query {
				before: None,
				..query
			};
		}
	}
	fn entries(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		page: &Page,
		avatars: &mut Avatars,
		height: f32,
		rows: &[usize],
	) {
		let expanded_index = self
			.expanded
			.and_then(|id| rows.iter().position(|&index| page.entries[index].id == id));
		let width = ui.available_width();
		let extra = expanded_index.map_or(0.0, |i| {
			details_height_in_ui(ui, &page.entries[rows[i]], state, (width - 40.0).max(120.0))
		});
		let total_height = rows.len() as f32 * 80.0 + extra;
		egui::ScrollArea::vertical()
			.id_salt("audit-log-entries")
			.max_height(height)
			.auto_shrink([false, true])
			.show_viewport(ui, |ui, viewport| {
				ui.set_min_height(total_height);
				let origin = ui.cursor().min;
				let first = ((viewport.min.y - extra).max(0.0) / 80.0).floor() as usize;
				let end = ((viewport.max.y / 80.0).ceil() as usize + 1).min(rows.len());
				for (index, &row) in rows.iter().enumerate().take(end).skip(first) {
					let entry = &page.entries[row];
					let expanded = expanded_index == Some(index);
					let y = index as f32 * 80.0
						+ if expanded_index.is_some_and(|open| index > open) {
							extra
						} else {
							0.0
						};
					let rect = egui::Rect::from_min_size(
						origin + Vec2::new(0.0, y),
						Vec2::new(width, 72.0 + if expanded { extra } else { 0.0 }),
					);
					if !ui.is_rect_visible(rect) {
						continue;
					}
					let colors = design::palette(ui);
					ui.painter().rect_filled(rect, 8, colors.raised);
					ui.painter().rect_stroke(
						rect,
						8,
						egui::Stroke::new(1.0, colors.border),
						egui::StrokeKind::Inside,
					);
					let header = egui::Rect::from_min_size(
						rect.min + Vec2::splat(4.0),
						Vec2::new(rect.width() - 8.0, 64.0),
					);
					let response = ui.interact(
						header,
						ui.scope_id().with(("audit-entry", entry.id)),
						egui::Sense::click(),
					);
					let summary = summary(entry, page, state);
					response.widget_info(|| {
						egui::WidgetInfo::selected(
							egui::Role::Button,
							ui.is_enabled(),
							expanded,
							&summary,
						)
					});
					let header_radius = design::inner_radius(design::RADIUS_CONTROL, 4);
					if expanded {
						ui.painter()
							.rect_filled(header, header_radius, colors.selected);
					} else if response.hovered() || response.has_focus() {
						ui.painter()
							.rect_filled(header, header_radius, colors.hover);
					}
					if response.clicked() {
						self.expanded = if expanded { None } else { Some(entry.id) };
					}
					response.on_hover_text(&summary);
					let kind_rect = egui::Rect::from_center_size(
						egui::pos2(header.left() + 22.0, header.center().y),
						Vec2::splat(22.0),
					);
					icons::paint(
						ui.painter(),
						event_icon(entry.action_type),
						kind_rect,
						colors.muted,
					);
					let avatar = egui::Rect::from_center_size(
						egui::pos2(header.left() + 60.0, header.center().y),
						Vec2::splat(36.0),
					);
					{
						let mut child = ui.new_child(
							egui::UiBuilder::new()
								.id_salt(("audit-avatar", entry.id))
								.max_rect(avatar),
						);
						let ui = &mut child;

						if let Some(user) = entry
							.user_id
							.and_then(|id| page.users.iter().find(|user| user.id == id))
						{
							avatars.show(ui, user, 36.0, state.demo);
						} else {
							icons::paint(ui.painter(), icons::Icon::Profile, avatar, colors.muted);
						}
					}
					let text_rect = egui::Rect::from_min_max(
						header.min + Vec2::new(88.0, 12.0),
						header.max - Vec2::new(36.0, 8.0),
					);
					{
						let mut child = ui.new_child(
							egui::UiBuilder::new()
								.id_salt(("audit-text", entry.id))
								.max_rect(text_rect),
						);
						let ui = &mut child;

						ui.spacing_mut().item_spacing.y = 1.0;
						ui.add(egui::Label::new(design::medium(ui, summary, 14.0)).truncate());
						ui.add(
							egui::Label::new(
								RichText::new(timestamp(entry.id))
									.color(colors.muted)
									.size(12.0),
							)
							.truncate(),
						);
					}
					icons::paint(
						ui.painter(),
						if expanded {
							icons::Icon::ChevronDown
						} else {
							icons::Icon::ChevronRight
						},
						egui::Rect::from_center_size(
							egui::pos2(header.right() - 22.0, header.center().y),
							Vec2::splat(18.0),
						),
						colors.muted,
					);
					if expanded {
						let body = egui::Rect::from_min_max(
							rect.min + Vec2::new(24.0, 78.0),
							rect.max - Vec2::new(16.0, 12.0),
						);
						{
							let mut child = ui.new_child(
								egui::UiBuilder::new()
									.id_salt(("audit-details", entry.id))
									.max_rect(body),
							);
							let ui = &mut child;

							egui::ScrollArea::vertical()
								.id_salt(("audit-details", entry.id))
								.max_height(body.height())
								.auto_shrink([false, true])
								.show(ui, |ui| {
									if let Some(target) = details(ui, entry, state, page) {
										self.target = Some(target);
									}
								});
						}
					}
				}
			});
	}
}
#[cfg(test)]
fn details_height(entry: &Entry) -> f32 {
	let estimate_lines = |len: usize| len.max(1).div_ceil(48) as f32;
	let mut total = 0.0;
	for change in &entry.changes {
		total += estimate_lines(change.key.len() + 24) * 20.0 + 8.0;
	}
	for option in &entry.options {
		total += estimate_lines(option.key.len() + option.value.len() + 2) * 20.0 + 8.0;
	}
	if let Some(reason) = &entry.reason {
		total += estimate_lines(reason.len() + 8) * 20.0 + 8.0;
	}
	(total.max(28.0) + 68.0).min(420.0)
}
fn details_height_in_ui(ui: &egui::Ui, entry: &Entry, state: &State, body_width: f32) -> f32 {
	let wrap_width = (body_width - 18.0).max(80.0);
	let font = egui::TextStyle::Body.resolve(ui.style());
	let color = design::palette(ui).text;
	let measure = |text: String| -> f32 {
		let job = egui::text::LayoutJob::simple(text, font.clone(), color, wrap_width);
		ui.painter().layout_job(job).size().y.max(20.0) + 6.0
	};
	let mut total = 0.0;
	for change in &entry.changes {
		total += measure(change_text(change, state));
	}
	for option in &entry.options {
		total += measure(format!("{}: {}", field_name(&option.key), option.value));
	}
	if let Some(reason) = &entry.reason {
		total += measure(crate::i18n::translate_args(
			"server-audit-reason",
			&[("reason", reason)],
		));
	}
	if total == 0.0 {
		total = 28.0;
	}
	(total + 60.0).min(420.0)
}
fn user_name(page: Option<&Page>, id: Id) -> String {
	page.and_then(|page| page.users.iter().find(|user| user.id == id))
		.map_or_else(|| id.to_string(), |user| user.name.clone())
}
fn summary(entry: &Entry, page: &Page, state: &State) -> String {
	let actor = entry
		.user_id
		.map(|id| user_name(Some(page), id))
		.unwrap_or_else(|| crate::i18n::translate("server-audit-log-summary-unknown-user"));
	let action = if action_text(entry.action_type) == "server-audit-log-event-icon-unknown-action" {
		format!(
			"{} {}",
			crate::i18n::translate("server-audit-log-summary-performed-action"),
			entry.action_type
		)
	} else {
		crate::i18n::translate_if_key(action_text(entry.action_type)).to_lowercase()
	};
	let name = entry
		.changes
		.iter()
		.find(|change| matches!(change.key.as_str(), "name" | "code"))
		.and_then(|change| match (&change.new, &change.old) {
			(Patch::Value(value), _) | (_, Patch::Value(value)) => Some(value.as_str()),
			_ => None,
		});
	let target = name
		.or_else(|| {
			entry
				.target_id
				.as_deref()
				.and_then(|target| target.parse::<Id>().ok())
				.and_then(|id| state.channel(id))
				.map(|channel| channel.name.as_str())
		})
		.or(entry.target_id.as_deref());
	if let Some(target) = target {
		format!("{actor} {action} {target}")
	} else {
		format!("{actor} {action}")
	}
}
fn timestamp(id: Id) -> String {
	let seconds = ((id.0 >> 22) + 1_420_070_400_000) / 1000;
	let Ok(utc) = time::OffsetDateTime::from_unix_timestamp(seconds as i64) else {
		return crate::i18n::translate("server-audit-unknown-time");
	};
	crate::local_time::calendar(utc)
}
fn details(ui: &mut egui::Ui, entry: &Entry, state: &State, page: &Page) -> Option<Target> {
	let colors = design::palette(ui);
	let mut any = false;
	let mut line = |ui: &mut egui::Ui, text: String| {
		ui.horizontal_top(|ui| {
			ui.label(
				RichText::new("·")
					.size(design::FONT_BODY)
					.color(colors.muted),
			);
			ui.add(egui::Label::new(text).wrap());
		});
		any = true;
	};
	for change in &entry.changes {
		line(ui, change_text(change, state));
	}
	for option in &entry.options {
		line(ui, format!("{}: {}", field_name(&option.key), option.value));
	}
	if let Some(reason) = &entry.reason {
		line(
			ui,
			crate::i18n::translate_args("server-audit-reason", &[("reason", reason)]),
		);
	}
	if !any {
		ui.weak(crate::i18n::translate(
			"server-audit-log-details-no-additional-details-were-provided-for-this-event",
		));
	}
	let mut target = None;
	ui.horizontal_wrapped(|ui| {
		if let Some(actor) = entry
			.user_id
			.filter(|id| page.users.iter().any(|user| user.id == *id))
			&& ui
				.link(crate::i18n::translate("server-audit-view-actor"))
				.clicked()
		{
			target = Some(Target::User(actor));
		}
		if let Some(id) = entry
			.target_id
			.as_deref()
			.and_then(|id| id.parse::<Id>().ok())
		{
			let destination = match entry.action_type {
				10..=15 | 110..=112 if state.can_view(id) => {
					Some(("server-audit-view-channel", Target::Channel(id)))
				}
				30..=32
					if state.can_open_role_settings(page.guild)
						&& state
							.guild_roles(page.guild)
							.is_some_and(|roles| roles.iter().any(|role| role.id == id)) =>
				{
					Some(("server-audit-view-role", Target::Role(id)))
				}
				20..=28 if page.users.iter().any(|user| user.id == id) => {
					Some(("server-audit-view-member", Target::User(id)))
				}
				_ => None,
			};
			if let Some((label, destination)) = destination
				&& ui.link(crate::i18n::translate(label)).clicked()
			{
				target = Some(destination);
			}
			if ui
				.link(crate::i18n::translate("server-audit-copy-target-id"))
				.clicked()
			{
				ui.ctx().copy_text(id.to_string());
			}
		}
	});
	target
}
fn member_target_matches(entry: &Entry, member: Option<Id>) -> bool {
	member.is_none_or(|member| {
		entry
			.target_id
			.as_deref()
			.and_then(|id| id.parse::<Id>().ok())
			== Some(member)
	})
}
fn audit_matches(entry: &Entry, page: &Page, state: &State, query: &str) -> bool {
	query.is_empty()
		|| summary(entry, page, state).to_lowercase().contains(query)
		|| entry
			.reason
			.as_deref()
			.is_some_and(|reason| reason.to_lowercase().contains(query))
		|| entry
			.target_id
			.as_deref()
			.is_some_and(|target| target == query)
		|| entry
			.changes
			.iter()
			.any(|change| change_text(change, state).to_lowercase().contains(query))
}
fn change_text(change: &Change, state: &State) -> String {
	if matches!(change.old, Patch::Absent)
		&& let Patch::Value(value) = &change.new
	{
		match change.key.as_str() {
			"code" => return format!("With code {value}"),
			"channel_id" => {
				if let Some(channel) = value.parse::<Id>().ok().and_then(|id| state.channel(id)) {
					return format!("For channel #{}", channel.name);
				}
			}
			"max_uses" if value == "0" => return "With unlimited uses".into(),
			"max_uses" => return format!("With a limit of {value} uses"),
			"max_age" if value == "0" => return "Which never expires".into(),
			"max_age" => {
				if let Ok(seconds) = value.parse::<u64>() {
					return if seconds % 86400 == 0 {
						format!("Which expires after {} days", seconds / 86400)
					} else if seconds % 3600 == 0 {
						format!("Which expires after {} hours", seconds / 3600)
					} else {
						format!("Which expires after {seconds} seconds")
					};
				}
			}
			"temporary" if value == "true" || value == "false" => {
				return format!(
					"With temporary membership {}",
					if value == "true" { "on" } else { "off" }
				);
			}
			_ => {}
		}
	}
	let field = field_name(&change.key);
	match (&change.old, &change.new) {
		(Patch::Absent, Patch::Value(value)) => format!("{field}: {value}"),
		(Patch::Value(value), Patch::Absent) => {
			format!("Removed {}: {value}", change.key.replace('_', " "))
		}
		(old, new) => format!("{field}: {} → {}", patch_text(old), patch_text(new)),
	}
}
fn patch_text(value: &Patch<String>) -> String {
	match value {
		Patch::Absent => crate::i18n::translate("server-audit-not-provided"),
		Patch::Null => crate::i18n::translate("server-audit-none"),
		Patch::Value(value) => value.clone(),
	}
}
fn field_name(key: &str) -> String {
	let text = key.replace('_', " ");
	let mut chars = text.chars();
	match chars.next() {
		Some(first) => first.to_uppercase().chain(chars).collect(),
		None => text,
	}
}
fn event_icon(action: u16) -> icons::Icon {
	match action {
		10..=15 => icons::Icon::Hash,
		20..=28 | 72..=74 => icons::Icon::People,
		30..=32 => icons::Icon::ShieldWarning,
		40..=42 => icons::Icon::Link,
		50..=52 | 80..=82 => icons::Icon::Activities,
		60..=62 => icons::Icon::Smile,
		110..=112 => icons::Icon::Thread,
		_ => icons::Icon::Gear,
	}
}
pub(super) fn action_text(action: u16) -> &'static str {
	ACTIONS.iter().find(|(value, _)| *value == action).map_or(
		"server-audit-log-event-icon-unknown-action",
		|(_, label)| *label,
	)
}
const ACTIONS: &[(u16, &str)] = &[
	(1, "server-audit-log-action-text-updated-server-settings"),
	(10, "server-audit-log-action-text-created-channel"),
	(11, "server-audit-log-action-text-updated-channel"),
	(12, "server-audit-log-action-text-deleted-channel"),
	(
		13,
		"server-audit-log-action-text-created-channel-permission-overwrite",
	),
	(
		14,
		"server-audit-log-action-text-updated-channel-permission-overwrite",
	),
	(
		15,
		"server-audit-log-action-text-deleted-channel-permission-overwrite",
	),
	(20, "server-audit-log-action-text-kicked-member"),
	(21, "server-audit-log-action-text-pruned-members"),
	(22, "server-audit-log-action-text-banned-member"),
	(23, "server-audit-log-action-text-unbanned-member"),
	(24, "server-audit-log-action-text-updated-member"),
	(25, "server-audit-log-action-text-updated-member-roles"),
	(26, "server-audit-log-action-text-moved-member"),
	(27, "server-audit-log-action-text-disconnected-member"),
	(28, "server-audit-log-action-text-added-bot"),
	(30, "server-audit-log-action-text-created-role"),
	(31, "server-audit-log-action-text-updated-role"),
	(32, "server-audit-log-action-text-deleted-role"),
	(40, "server-audit-log-action-text-created-invite"),
	(41, "server-audit-log-action-text-updated-invite"),
	(42, "server-audit-log-action-text-deleted-invite"),
	(50, "server-audit-log-action-text-created-webhook"),
	(51, "server-audit-log-action-text-updated-webhook"),
	(52, "server-audit-log-action-text-deleted-webhook"),
	(60, "server-audit-log-action-text-created-emoji"),
	(61, "server-audit-log-action-text-updated-emoji"),
	(62, "server-audit-log-action-text-deleted-emoji"),
	(72, "server-audit-log-action-text-deleted-message"),
	(73, "server-audit-log-action-text-deleted-messages"),
	(74, "server-audit-log-action-text-pinned-message"),
	(75, "server-audit-log-action-text-unpinned-message"),
	(80, "server-audit-log-action-text-created-integration"),
	(81, "server-audit-log-action-text-updated-integration"),
	(82, "server-audit-log-action-text-deleted-integration"),
	(83, "server-audit-log-action-text-created-stage"),
	(84, "server-audit-log-action-text-updated-stage"),
	(85, "server-audit-log-action-text-deleted-stage"),
	(90, "server-audit-log-action-text-created-sticker"),
	(91, "server-audit-log-action-text-updated-sticker"),
	(92, "server-audit-log-action-text-deleted-sticker"),
	(100, "server-audit-log-action-text-created-scheduled-event"),
	(101, "server-audit-log-action-text-updated-scheduled-event"),
	(102, "server-audit-log-action-text-deleted-scheduled-event"),
	(110, "server-audit-log-action-text-created-thread"),
	(111, "server-audit-log-action-text-updated-thread"),
	(112, "server-audit-log-action-text-deleted-thread"),
	(
		121,
		"server-audit-log-action-text-updated-application-command-permissions",
	),
	(130, "server-audit-log-action-text-created-soundboard-sound"),
	(131, "server-audit-log-action-text-updated-soundboard-sound"),
	(132, "server-audit-log-action-text-deleted-soundboard-sound"),
	(140, "server-audit-log-action-text-created-automod-rule"),
	(141, "server-audit-log-action-text-updated-automod-rule"),
	(142, "server-audit-log-action-text-deleted-automod-rule"),
	(
		143,
		"server-audit-log-action-text-blocked-message-with-automod",
	),
	(
		144,
		"server-audit-log-action-text-flagged-message-with-automod",
	),
	(
		145,
		"server-audit-log-action-text-timed-out-member-with-automod",
	),
	(
		146,
		"server-audit-log-action-text-quarantined-member-with-automod",
	),
	(
		150,
		"server-audit-log-action-text-created-creator-monetization-request",
	),
	(
		151,
		"server-audit-log-action-text-accepted-creator-monetization-terms",
	),
	(
		163,
		"server-audit-log-action-text-created-onboarding-prompt",
	),
	(
		164,
		"server-audit-log-action-text-updated-onboarding-prompt",
	),
	(
		165,
		"server-audit-log-action-text-deleted-onboarding-prompt",
	),
	(166, "server-audit-log-action-text-created-onboarding"),
	(167, "server-audit-log-action-text-updated-onboarding"),
	(190, "server-audit-log-action-text-created-home-settings"),
	(191, "server-audit-log-action-text-updated-home-settings"),
	(
		192,
		"server-audit-log-action-text-created-voice-channel-status",
	),
	(
		193,
		"server-audit-log-action-text-deleted-voice-channel-status",
	),
];
#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn member_context_filters_the_affected_target_without_impersonating_the_actor_filter() {
		let mut view = AuditLogUi::default();
		view.filter_member(Id(7));
		let mut entry = Entry {
			id: Id(100),
			user_id: Some(Id(8)),
			target_id: Some("7".into()),
			action_type: 24,
			reason: None,
			options: vec![],
			changes: vec![],
		};
		assert!(member_target_matches(&entry, view.member_filter));
		entry.user_id = Some(Id(7));
		entry.target_id = Some("8".into());
		assert!(!member_target_matches(&entry, view.member_filter));
		assert_eq!(
			view.query.user, None,
			"a member target is not the acting moderator"
		);
		assert!(view.filter_key.is_none());
	}
	#[test]
	fn audit_loaded_filter_keeps_exact_targets_and_reasons_without_changing_server_query() {
		let state = State::default();
		let entry = Entry {
			id: Id(123),
			user_id: None,
			target_id: Some("456".into()),
			action_type: 22,
			reason: Some("Repeated spam".into()),
			options: vec![],
			changes: vec![],
		};
		let page = Page {
			guild: Id(1),
			entries: vec![entry],
			users: vec![],
			has_more: true,
		};
		assert!(audit_matches(&page.entries[0], &page, &state, "spam"));
		assert!(audit_matches(&page.entries[0], &page, &state, "456"));
		assert!(!audit_matches(
			&page.entries[0],
			&page,
			&state,
			"unknown target"
		));
		let query = Query {
			user: Some(Id(3)),
			action: Some(22),
			before: None,
		};
		let view = AuditLogUi {
			query: query.clone(),
			search: "spam".into(),
			..Default::default()
		};
		assert_eq!(view.query, query);
		assert!(
			page.has_more,
			"local filtering does not claim the archive is exhausted"
		);
	}

	#[test]
	fn audit_layout_fits_and_entry_expansion_is_bounded() {
		for width in [280.0, 360.0, 800.0] {
			let ctx = egui::Context::default();
			design::apply(&ctx);
			let mut state = test_support::demo_state();
			let guild = state.guilds[0].id;
			state.server_admin.guild = Some(guild);
			state.server_admin.audit_log = Some(Page {
				guild,
				users: vec![],
				has_more: false,
				entries: vec![Entry {
					id: Id(123),
					user_id: None,
					target_id: None,
					action_type: 40,
					reason: Some("A long synthetic audit reason that wraps. ".repeat(20)),
					options: vec![],
					changes: vec![Change {
						key: "code".into(),
						old: Patch::Absent,
						new: Patch::Value("synthetic".into()),
					}],
				}],
			});
			let mut view = AuditLogUi {
				expanded: Some(Id(123)),
				..Default::default()
			};
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						Vec2::new(width, 900.0),
					)),
					..Default::default()
				},
				|ui| {
					ui.set_width(width);
					ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
					let right = ui.max_rect().right();
					let mut commands = vec![];
					view.show(
						ui,
						&mut state,
						guild,
						&mut Avatars::default(),
						&mut commands,
					);
					assert!(commands.is_empty());
					assert!(
						ui.min_rect().right() <= right + 1.0,
						"audit overflow at {width}: {:?}",
						ui.min_rect()
					);
				},
			);
			output.drop_without_applying_deltas();
			assert!(
				details_height(&state.server_admin.audit_log.as_ref().unwrap().entries[0]) <= 420.0
			);
		}
	}

	#[test]
	fn audit_details_preserve_absent_null_and_invite_values() {
		let state = State::default();
		let mut change = Change {
			key: "max_age".into(),
			old: Patch::Absent,
			new: Patch::Value("2592000".into()),
		};
		assert_eq!(change_text(&change, &state), "Which expires after 30 days");
		change.new = Patch::Null;
		assert_eq!(change_text(&change, &state), "Max age: Not provided → None");
		change.old = Patch::Value("3600".into());
		change.new = Patch::Absent;
		assert_eq!(change_text(&change, &state), "Removed max age: 3600");
		assert_eq!(
			crate::i18n::Language::English.text(action_text(65535)),
			"Unknown Action"
		);
	}

	#[test]
	fn timestamp_and_range_avoid_raw_iso_and_em_dash() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut state = test_support::demo_state();
		let guild = state.guilds[0].id;
		let older_secs: u64 = 1_700_000_000;
		let newer_secs: u64 = 1_700_086_400;
		let older = Id(((older_secs * 1000) - 1_420_070_400_000) << 22);
		let newer = Id(((newer_secs * 1000) - 1_420_070_400_000) << 22);
		let rendered = timestamp(older);
		assert!(
			!rendered.contains("2023-11-"),
			"unexpected raw ISO date in audit timestamp: {rendered}"
		);
		state.server_admin.guild = Some(guild);
		state.server_admin.audit_log = Some(Page {
			guild,
			users: vec![],
			has_more: false,
			entries: vec![
				Entry {
					id: newer,
					user_id: None,
					target_id: None,
					action_type: 1,
					reason: None,
					options: vec![],
					changes: vec![],
				},
				Entry {
					id: older,
					user_id: None,
					target_id: None,
					action_type: 1,
					reason: None,
					options: vec![],
					changes: vec![],
				},
			],
		});
		let mut view = AuditLogUi::default();
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					Vec2::new(800.0, 600.0),
				)),
				..Default::default()
			},
			|ui| {
				let mut commands = vec![];
				view.show(
					ui,
					&mut state,
					guild,
					&mut Avatars::default(),
					&mut commands,
				);
			},
		);
		let mut text = Vec::new();
		for shape in &output.shapes {
			crate::test_ui::logical_text(&shape.shape, &mut text);
		}
		output.drop_without_applying_deltas();
		let range = text
			.iter()
			.map(|(s, _)| s.as_str())
			.find(|s| s.contains('–') || s.contains('—'))
			.expect("audit range summary should be rendered");
		assert!(!range.contains('—'), "range should use en-dash: {range}");
		assert!(range.contains('–'), "range should use en-dash: {range}");
		assert!(
			!range.contains("2023-11-"),
			"range should not contain raw ISO dates: {range}"
		);
	}
}
