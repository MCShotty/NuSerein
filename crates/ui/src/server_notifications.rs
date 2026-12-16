//! Account notification controls save only touched fields through the shared debounce lane.
use crate::{design, dialog, i18n::translate, icons};
use client_core::{
	Command, State,
	channel_actions::{Action, Mute},
	server_actions::NotificationOptions,
};
use model::Id;

#[derive(Default)]
pub(super) struct Editor {
	edits: NotificationOptions,
	mute_duration: Option<Mute>,
	channel: Option<Id>,
	query: String,
}

pub(super) fn mute_label(mute: Mute) -> &'static str {
	match mute {
		Mute::For(900) => "channel-menu-report-capacity-for-15-minutes",
		Mute::For(3600) => "channel-menu-report-capacity-for-1-hour",
		Mute::For(10800) => "channel-menu-report-capacity-for-3-hours",
		Mute::For(28800) => "channel-menu-report-capacity-for-8-hours",
		Mute::For(86400) => "channel-menu-report-capacity-for-24-hours",
		_ => "channel-menu-context-until-i-turn-it-back-on",
	}
}

pub(super) fn mute_duration_items(ui: &mut egui::Ui) -> Option<Mute> {
	let colors = design::palette(ui);
	let mut selected = None;
	ui.set_width(design::clamped_popup_width(ui.ctx(), 184.0));
	ui.spacing_mut().interact_size.y = 26.0;
	ui.spacing_mut().item_spacing.y = 1.0;
	ui.spacing_mut().button_padding = egui::vec2(10.0, 3.0);
	ui.visuals_mut().widgets.hovered.bg_stroke = egui::Stroke::NONE;
	ui.visuals_mut().widgets.active.bg_stroke = egui::Stroke::NONE;
	for mute in Mute::DURATIONS
		.into_iter()
		.map(Mute::For)
		.chain([Mute::Forever])
	{
		let label = translate(mute_label(mute));
		let response = ui.add(
			egui::Button::new((
				design::medium(ui, &label, 13.5).color(colors.text),
				egui::Atom::grow(),
			))
			.wrap_mode(egui::TextWrapMode::Truncate)
			.min_size(egui::vec2(ui.available_width(), 26.0))
			.frame_when_inactive(false)
			.corner_radius(design::RADIUS_CONTROL),
		);
		if response.hovered() && ui.is_enabled() {
			ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
		}
		design::focus_outline(ui, &response, design::RADIUS_CONTROL);
		if response.clicked() {
			selected = Some(mute);
			ui.close();
		}
	}
	selected
}

pub(super) fn mute_menu(ui: &mut egui::Ui, label: &str) -> Option<Mute> {
	let mut selected = None;
	ui.menu_button(crate::i18n::translate_if_key(label), |ui| {
		selected = mute_duration_items(ui);
	});
	selected
}
impl Editor {
	pub fn show(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		guild: Id,
		name: &str,
		commands: &mut Vec<Command>,
	) -> bool {
		let current = state.server_notification_settings(guild);
		let known = current.level.is_some()
			&& current.muted.is_some()
			&& current.suppress_everyone.is_some()
			&& current.suppress_roles.is_some();
		let available = state.can_update_server_notifications(guild) && known;
		let mut close = false;
		let response = dialog::Dialog::new(
			"server-notification-settings",
			translate("server-notifications-title"),
		)
		.subtitle(name)
		.icon(icons::Icon::Bell)
		.width(440.0)
		.show(ctx, |d| {
			let max_height = (d.available_height() - 180.0).max(100.0);
			d.content(|ui| {
				egui::ScrollArea::vertical()
					.max_height(max_height)
					.show(ui, |ui| {
						ui.spacing_mut().item_spacing.y = 4.0;
						design::section(
							ui,
							&translate("server-notifications-personal-defaults"),
							Some("server-notifications-save-immediately"),
						);
						ui.add_enabled_ui(available, |ui| {
							let level = self.edits.level.or(current.level);
							let default = match state
								.guild(guild)
								.and_then(|g| g.default_message_notifications)
							{
								Some(0) => "server-notifications-default-all",
								Some(1) => "server-notifications-default-mentions",
								_ => "server-notifications-default-unknown",
							};
							for (value, label) in [
								(3, "server-notifications-default"),
								(0, "server-notifications-all"),
								(1, "server-notifications-mentions"),
								(2, "server-notifications-nothing"),
							] {
								if design::radio_row(
									ui,
									level == Some(value),
									label,
									(value == 3).then_some(default),
								)
								.clicked()
								{
									self.edits.level = Some(value);
								}
							}
							design::card_divider(ui);
							for (label, original, edit) in [
								(
									"server-notifications-mute",
									current.muted,
									&mut self.edits.muted,
								),
								(
									"server-notifications-mute-events",
									current.mute_scheduled_events,
									&mut self.edits.mute_scheduled_events,
								),
								(
									"server-notifications-mobile-push",
									current.mobile_push,
									&mut self.edits.mobile_push,
								),
							] {
								let mut value = edit.or(original).unwrap_or(false);
								if design::switch(ui, label, None, &mut value).changed() {
									*edit = Some(value);
								}
							}
							let mut suppress_highlights =
								self.edits.notify_highlights.or(current.notify_highlights)
									== Some(1);
							if design::switch(
								ui,
								"server-notifications-suppress-highlights",
								None,
								&mut suppress_highlights,
							)
							.changed()
							{
								self.edits.notify_highlights =
									Some(if suppress_highlights { 1 } else { 2 });
							}
							for (label, original, edit) in [
								(
									"server-notifications-everyone",
									current.suppress_everyone,
									&mut self.edits.suppress_everyone,
								),
								(
									"server-notifications-roles",
									current.suppress_roles,
									&mut self.edits.suppress_roles,
								),
							] {
								let mut value = edit.or(original).unwrap_or(false);
								if design::switch(ui, label, None, &mut value).changed() {
									*edit = Some(value);
								}
							}
						});
						if self.edits.muted.or(current.muted) == Some(true) {
							ui.add_enabled_ui(available, |ui| {
								ui.label(translate("qol-mute-duration"));
								let label = self.mute_duration.map(mute_label).unwrap_or(
									if current.mute_until.is_some() && self.edits.muted.is_none() {
										"qol-current-mute"
									} else {
										mute_label(Mute::Forever)
									},
								);
								egui::ComboBox::from_id_salt("server-mute-duration")
									.selected_text(translate(label))
									.show_ui(ui, |ui| {
										for mute in Mute::DURATIONS
											.into_iter()
											.map(Mute::For)
											.chain([Mute::Forever])
										{
											if ui
												.selectable_label(
													self.mute_duration == Some(mute),
													translate(mute_label(mute)),
												)
												.clicked()
											{
												self.mute_duration = Some(mute);
												self.edits.muted = Some(true);
												ui.close();
											}
										}
									});
							});
						}
						if !known {
							dialog::notice(
								ui,
								dialog::Level::Warning,
								"server-notifications-unknown",
							);
							ui.add_space(4.0);
							if design::compact_button(
								ui,
								"Refresh account preferences",
								design::ButtonKind::Outline,
							)
							.clicked()
							{
								commands.extend(state.refresh_channel_preferences(guild));
							}
						}
						if !state.can_update_server_notifications(guild) {
							dialog::notice(
								ui,
								dialog::Level::Warning,
								"server-notifications-offline",
							);
						}
						if let Some(status) = state.server_action_status(guild) {
							dialog::hint(ui, status);
						}
						crate::browse_channels::preference_feedback(
							ui, state, guild, None, commands,
						);
						self.override_controls(ui, state, guild, commands);
						if state.demo {
							dialog::hint(ui, "server-menu-show-offline-preview-no-server-changes");
						}
					});
			});
			d.footer(|ui| {
				close =
					dialog::action(ui, "server-menu-show-close", dialog::Action::Neutral).clicked();
			});
		});
		let options = if self.edits.muted == Some(true) {
			self.edits
				.with_mute(self.mute_duration.unwrap_or(Mute::Forever))
				.unwrap_or(self.edits)
		} else {
			self.edits
		};
		if available && self.edits != NotificationOptions::default() {
			commands.extend(state.update_server_notifications(guild, options));
			self.edits = NotificationOptions::default();
			self.mute_duration = None;
		}
		close || response.close
	}
	fn override_controls(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		commands: &mut Vec<Command>,
	) {
		design::card_divider(ui);
		design::section(
			ui,
			&translate("qol-notification-overrides"),
			Some("server-notifications-overrides-scope"),
		);
		let active_overrides: Vec<(Id, String, bool, u8)> = state
			.channels
			.iter()
			.filter(|c| {
				c.guild == Some(guild)
					&& matches!(c.kind, 0 | 2 | 4 | 5 | 13 | 15 | 16)
					&& state.can_view(c.id)
			})
			.filter_map(|c| {
				let muted = state.guild_channel_muted(c.id).unwrap_or(false);
				let level = state.channel_notification_level(c.id).unwrap_or(3);
				(muted || level < 3).then(|| (c.id, c.name.clone(), muted, level))
			})
			.take(50)
			.collect();
		if !active_overrides.is_empty() {
			let colors = design::palette(ui);
			ui.label(
				design::semibold(ui, translate("server-notifications-active-overrides"), 13.0)
					.color(colors.text_strong),
			);
			let mut reset_target = None;
			design::card(ui, |ui| {
				for (index, (id, channel_name, muted, level)) in active_overrides.iter().enumerate()
				{
					if index > 0 {
						design::card_divider(ui);
					}
					ui.push_id(id.0, |ui| {
						ui.horizontal(|ui| {
							let summary = if *muted {
								translate("server-notifications-override-muted")
							} else {
								translate(match *level {
									0 => "server-notifications-all",
									1 => "server-notifications-mentions",
									_ => "server-notifications-nothing",
								})
							};
							ui.with_layout(
								egui::Layout::right_to_left(egui::Align::Center),
								|ui| {
									if design::compact_button_enabled(
										ui,
										state.demo || state.gateway_connected,
										&translate("server-notifications-override-reset"),
										design::ButtonKind::Outline,
									)
									.clicked()
									{
										reset_target = Some((*id, *muted, *level));
									}
									ui.with_layout(
										egui::Layout::left_to_right(egui::Align::Center),
										|ui| {
											if ui
												.add(
													egui::Button::selectable(
														self.channel == Some(*id),
														format!("#{channel_name} · {summary}"),
													)
													.truncate(),
												)
												.clicked()
											{
												self.channel = Some(*id);
											}
										},
									);
								},
							);
						});
					});
				}
			});
			if let Some((id, muted, level)) = reset_target {
				if muted
					&& let Some(command) =
						state.request_channel_action(id, Action::Mute(Mute::Unmute))
				{
					commands.push(command);
				}
				if level != 3
					&& let Some(command) =
						state.request_channel_action(id, Action::Notifications(3))
				{
					commands.push(command);
				}
			}
			ui.add_space(6.0);
		}
		dialog::hint(ui, "qol-choose-channel-category");
		if self.channel.is_some_and(|id| {
			state.channel(id).is_none_or(|c| c.guild != Some(guild)) || !state.can_view(id)
		}) {
			self.channel = None;
		}
		let selected = self
			.channel
			.and_then(|id| state.channel(id))
			.map(|c| c.name.as_str())
			.unwrap_or("");
		egui::ComboBox::from_id_salt("notification-override-channel")
			.selected_text(if selected.is_empty() {
				translate("qol-select-channel")
			} else {
				selected.into()
			})
			.show_ui(ui, |ui| {
				ui.add(
					egui::TextEdit::singleline(&mut self.query)
						.char_limit(100)
						.hint_text(translate("qol-search-channels")),
				);
				let query = self.query.to_lowercase();
				let mut matches = state.channels.iter().filter(|c| {
					c.guild == Some(guild)
						&& matches!(c.kind, 0 | 2 | 4 | 5 | 13 | 15 | 16)
						&& state.can_view(c.id)
						&& c.name.to_lowercase().contains(&query)
				});
				for channel in matches.by_ref().take(50) {
					if ui
						.selectable_value(&mut self.channel, Some(channel.id), &channel.name)
						.clicked()
					{
						ui.close();
					}
				}
				if matches.next().is_some() {
					ui.small(translate("qol-more-channels"));
				}
			});
		let Some(channel) = self.channel else { return };
		let available = (state.demo || state.gateway_connected)
			&& state.can_view(channel)
			&& state.channel_notification_level(channel).is_some()
			&& state.guild_channel_muted(channel).is_some();
		let mut action = None;
		ui.add_enabled_ui(available, |ui| {
			ui.add_space(6.0);
			let level = state.channel_notification_level(channel).unwrap_or(3);
			for (value, label) in [
				(3, "qol-use-inherited"),
				(0, "server-notifications-all"),
				(1, "server-notifications-mentions"),
				(2, "server-notifications-nothing"),
			] {
				if design::radio_row(ui, level == value, label, None).clicked() {
					action = Some(Action::Notifications(value));
				}
			}
			ui.add_space(6.0);
			ui.horizontal_wrapped(|ui| {
				if state.guild_channel_muted(channel) == Some(true)
					&& design::compact_button(
						ui,
						&translate("qol-unmute-selection"),
						design::ButtonKind::Outline,
					)
					.clicked()
				{
					action = Some(Action::Mute(Mute::Unmute));
				}
				if let Some(mute) = mute_menu(ui, "qol-mute-selection") {
					action = Some(Action::Mute(mute));
				}
			});
		});
		if let Some(action) = action
			&& let Some(command) = state.request_channel_action(channel, action)
		{
			commands.push(command);
		}
		crate::browse_channels::preference_feedback(ui, state, guild, Some(channel), commands);
		if let Some(status) = state.channel_action_status(channel) {
			ui.small(crate::i18n::translate_if_key(status));
		}
	}
}
