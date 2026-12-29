//! Explicit bounded selection; a submitted request never means every target was banned.
use client_core::State;
use model::{
	Id,
	moderation::{self as m, BanStatus},
	server_admin::{Action, Query},
};
use std::collections::BTreeSet;
#[derive(Default)]
pub(super) struct BulkUi {
	selected: BTreeSet<Id>,
	query: Option<Query>,
	pub(super) confirmation: Option<Vec<Id>>,
	reason: String,
	delete_seconds: u32,
}
impl BulkUi {
	pub fn select(&mut self, ui: &mut egui::Ui, state: &State, guild: Id, user: Id) {
		let mut selected = self.selected.contains(&user);
		if ui
			.add_enabled(
				state.can_ban_guild_member(guild, user)
					&& !state.server_admin.pending
					&& (selected || self.selected.len() < m::MAX_BULK),
				egui::Checkbox::without_text(&mut selected),
			)
			.on_hover_text(crate::i18n::translate("moderation-bulk-select-member"))
			.changed()
		{
			if selected {
				self.selected.insert(user);
			} else {
				self.selected.remove(&user);
			}
		}
	}
	pub fn header(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		query: &Query,
		action: &mut Option<Action>,
	) {
		if self.query.as_ref() != Some(query) {
			self.selected.clear();
			self.confirmation = None;
			self.query = Some(query.clone());
		}
		if state.server_admin.guild != Some(guild) {
			return;
		}
		let roster = state.server_admin.member_page(guild, query);
		let available = roster.is_some()
			&& !state.server_admin.pending
			&& !state.server_admin.needs_refresh
			&& !state.server_settings.saving;
		let previous_finished = state
			.server_admin
			.bulk_report
			.as_ref()
			.is_none_or(|report| {
				report
					.users
					.iter()
					.all(|(_, status)| matches!(status, BanStatus::Banned | BanStatus::Failed))
			});

		if !self.selected.is_empty()
			&& state.can_manage_guild(guild)
			&& state.guild_permission(guild, model::permissions::BAN_MEMBERS)
		{
			ui.horizontal_wrapped(|ui| {
				if ui
					.add_enabled_ui(available, |ui| {
						crate::design::button(
							ui,
							"moderation-bulk-select-page",
							crate::design::ButtonKind::Outline,
						)
					})
					.inner
					.clicked()
				{
					self.selected = roster
						.into_iter()
						.flat_map(|page| page.items.iter())
						.filter(|member| state.can_ban_guild_member(guild, member.user.id))
						.map(|member| member.user.id)
						.take(m::MAX_BULK)
						.collect();
				}
				if crate::design::button(
					ui,
					"moderation-bulk-clear-selection",
					crate::design::ButtonKind::Neutral,
				)
				.clicked()
				{
					self.selected.clear();
				}
				ui.label(crate::i18n::translate_count(
					"moderation-bulk-selected-count",
					self.selected.len(),
					&[],
				));
				let allowed = available
					&& previous_finished
					&& !self.selected.is_empty()
					&& self
						.selected
						.iter()
						.all(|id| state.can_ban_guild_member(guild, *id));
				if ui
					.add_enabled_ui(allowed, |ui| {
						crate::design::button(
							ui,
							"moderation-bulk-ban-selected",
							crate::design::ButtonKind::Danger,
						)
					})
					.inner
					.clicked()
				{
					self.confirmation = Some(self.selected.iter().copied().collect());
				}
			});
		}
		let mut dismiss = false;
		if let Some(report) = &state.server_admin.bulk_report {
			ui.separator();
			ui.strong(crate::i18n::translate(if report.accepted {
				"moderation-bulk-results-heading"
			} else {
				"moderation-bulk-results-pending-heading"
			}));
			ui.weak(crate::i18n::translate("moderation-bulk-results-hint"));
			egui::ScrollArea::vertical()
				.id_salt("bulk-results")
				.max_height(180.0)
				.show(ui, |ui| {
					for (user, status) in &report.users {
						let name = state
							.server_admin
							.members
							.as_ref()
							.and_then(|page| page.items.iter().find(|row| row.user.id == *user))
							.map(|row| row.nick.as_deref().unwrap_or(&row.user.name).to_owned())
							.unwrap_or_else(|| user.to_string());
						let status_text = crate::i18n::translate(match status {
							BanStatus::Pending => "moderation-bulk-status-pending",
							BanStatus::Banned => "moderation-bulk-status-banned",
							BanStatus::Failed => "moderation-bulk-status-failed",
							BanStatus::NotBanned => "moderation-bulk-status-not-banned",
							BanStatus::Unknown => "moderation-bulk-status-unknown",
						});
						ui.label(crate::i18n::translate_args(
							"moderation-bulk-result-row",
							&[("name", &name), ("status", &status_text)],
						));
					}
				});
			ui.horizontal_wrapped(|ui| {
				if ui
					.add_enabled_ui(
						!state.server_admin.pending && state.can_view_guild_bans(guild),
						|ui| {
							crate::design::button(
								ui,
								"moderation-bulk-refresh-results",
								crate::design::ButtonKind::Outline,
							)
						},
					)
					.inner
					.clicked()
				{
					*action = Some(Action::Moderation(m::Action::BulkRefresh {
						users: report.users.iter().map(|(id, _)| *id).collect(),
					}));
				}
				if !state.server_admin.pending
					&& report
						.users
						.iter()
						.all(|(_, status)| *status != BanStatus::Pending)
				{
					dismiss = crate::design::button(
						ui,
						"moderation-bulk-done",
						crate::design::ButtonKind::Neutral,
					)
					.clicked();
				}
			});
		}
		if dismiss {
			state.dismiss_bulk_moderation();
		}
		if let Some(users) = self.confirmation.clone() {
			let mut confirm = false;
			let mut cancel = false;
			let allowed = available
				&& previous_finished
				&& users
					.iter()
					.all(|user| state.can_ban_guild_member(guild, *user));
			let response = crate::dialog::Dialog::new(
				"bulk-ban-confirm",
				crate::i18n::translate("moderation-bulk-confirm-title"),
			)
			.danger()
			.width(470.0)
			.show(ui.ctx(), |body| {
				body.content(|ui| {
					ui.label(crate::i18n::translate_count(
						"moderation-bulk-confirm-body",
						users.len(),
						&[],
					));
					egui::ScrollArea::vertical()
						.max_height(180.0)
						.show(ui, |ui| {
							for user in &users {
								let member = state.server_admin.members.as_ref().and_then(|page| {
									page.items.iter().find(|row| row.user.id == *user)
								});
								ui.label(
									member
										.map(|member| {
											format!(
												"{} · {user}",
												member.nick.as_deref().unwrap_or(&member.user.name)
											)
										})
										.unwrap_or_else(|| user.to_string()),
								);
							}
						});
					egui::ComboBox::from_id_salt("bulk-delete-window")
						.selected_text(if self.delete_seconds == 0 {
							crate::i18n::translate("moderation-bulk-keep-history")
						} else {
							crate::i18n::translate_count(
								"moderation-bulk-delete-hours",
								(self.delete_seconds / 3600) as usize,
								&[],
							)
						})
						.show_ui(ui, |ui| {
							for (seconds, key) in [
								(0, "moderation-bulk-keep-history"),
								(3600, "moderation-bulk-previous-hour"),
								(21600, "moderation-bulk-previous-6-hours"),
								(43200, "moderation-bulk-previous-12-hours"),
								(86400, "moderation-bulk-previous-day"),
								(259200, "moderation-bulk-previous-3-days"),
								(604800, "moderation-bulk-previous-week"),
							] {
								ui.selectable_value(
									&mut self.delete_seconds,
									seconds,
									crate::i18n::translate(key),
								);
							}
						});
					crate::server_automod::reason(ui, &mut self.reason);
					if !allowed {
						ui.weak(crate::i18n::translate("moderation-bulk-confirm-changed"));
					}
				});
				body.footer(|ui| {
					confirm = ui
						.add_enabled_ui(allowed, |ui| {
							crate::dialog::action(
								ui,
								"moderation-bulk-ban-members",
								crate::dialog::Action::Danger,
							)
						})
						.inner
						.clicked();
					cancel = crate::dialog::action(
						ui,
						"moderation-bulk-cancel",
						crate::dialog::Action::Neutral,
					)
					.clicked();
				});
			});
			if response.close || cancel {
				self.confirmation = None;
			}
			if confirm {
				*action = Some(Action::Moderation(m::Action::BulkBan {
					users,
					delete_seconds: self.delete_seconds,
					reason: self.reason.clone(),
				}));
				self.confirmation = None;
				self.selected.clear();
			}
		}
	}
}
