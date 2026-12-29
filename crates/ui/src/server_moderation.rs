use crate::{avatars::Avatars, design, dialog, i18n};
use client_core::{Command, State};
use model::{
	Id,
	moderation::{Action, Change},
	server_admin,
};

pub(super) const BAN_DELETE_PRESETS: [u32; 7] = [0, 3600, 21600, 43200, 86400, 259200, 604800];

#[derive(Clone, Copy)]
enum Confirmation {
	Change(Id, Change),
	Unban(Id),
}
#[derive(Default)]
pub(super) struct ModerationUi {
	bans_only: bool,
	actions_only: bool,
	ban_search: String,
	hackban_id: String,
	custom_minutes: String,
	scope: Option<(u64, Id)>,
	target: String,
	reason: String,
	confirmation: Option<Confirmation>,
	submitted: bool,
	ban_seconds: u32,
	timeout_seconds: u32,
}
impl ModerationUi {
	pub fn has_changes(&self) -> bool {
		self.confirmation.is_some()
	}
	pub fn overlay_open(&self) -> bool {
		self.confirmation.is_some()
	}
	pub(crate) fn show_confirmation_only(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		guild: Id,
		commands: &mut Vec<Command>,
	) {
		let available = !state.server_admin.pending && (state.demo || state.gateway_connected);
		if let Some(action) = self.show_confirmation(ctx, state, guild, available) {
			let write = action.write();
			if let Some(command) =
				state.request_server_admin(guild, server_admin::Action::Moderation(action))
			{
				self.submitted = write;
				commands.push(command);
			}
		}
	}
	pub fn load_bans(&mut self, state: &mut State, guild: Id) -> Option<Command> {
		if !state.can_view_guild_bans(guild)
			|| state.server_admin.pending
			|| state.server_admin.error.is_some()
			|| (state.server_admin.guild == Some(guild) && state.server_admin.bans.is_some())
		{
			return None;
		}
		state.request_server_admin(
			guild,
			server_admin::Action::Moderation(Action::Bans { after: None }),
		)
	}
	pub fn select(&mut self, generation: u64, guild: Id, user: Id) {
		*self = Self {
			scope: Some((generation, guild)),
			target: user.to_string(),
			timeout_seconds: 600,
			..Default::default()
		};
	}
	pub fn show_actions(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		user: Id,
		commands: &mut Vec<Command>,
	) {
		if self.scope != Some((state.generation, guild)) || self.target.parse::<Id>() != Ok(user) {
			self.select(state.generation, guild, user);
		}
		self.actions_only = true;
		self.show_inner(ui, state, guild, None, commands);
		self.actions_only = false;
	}
	pub fn show_bans(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		avatars: &mut Avatars,
		commands: &mut Vec<Command>,
	) {
		self.bans_only = true;
		self.show_inner(ui, state, guild, Some(avatars), commands);
		self.bans_only = false;
	}
	pub fn show(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		avatars: &mut Avatars,
		commands: &mut Vec<Command>,
	) {
		self.show_inner(ui, state, guild, Some(avatars), commands);
	}
	fn show_inner(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		mut avatars: Option<&mut Avatars>,
		commands: &mut Vec<Command>,
	) {
		let bans_only = self.bans_only;
		let actions_only = self.actions_only;
		if self.scope != Some((state.generation, guild)) {
			*self = Self {
				scope: Some((state.generation, guild)),
				timeout_seconds: 600,
				bans_only,
				actions_only,
				..Default::default()
			};
		}
		if !state.can_open_moderation(guild) {
			return;
		}
		if self.submitted && !state.server_admin.pending {
			self.submitted = false;
			if state.server_admin.error.is_none() {
				self.confirmation = None;
				self.reason.clear();
				self.hackban_id.clear();
			}
		}
		let available = !state.server_admin.pending && (state.demo || state.gateway_connected);
		let mut action = None;
		if !self.actions_only {
			design::page_header(
				ui,
				&i18n::translate(if self.bans_only {
					"moderation-bans"
				} else {
					"moderation-title"
				}),
				None,
				|_| {},
			);
		}
		if let Some(error) = state.server_admin.error {
			design::notice(ui, design::Level::Error, error);
			ui.add_space(6.0);
		}
		if state.server_admin.pending {
			ui.horizontal(|ui| {
				ui.add(crate::design::Busy::new().size(14.0));
			});
		}
		if !self.bans_only {
			if !self.actions_only {
				design::card(ui, |ui| {
					ui.spacing_mut().item_spacing.y = 8.0;
					ui.horizontal_wrapped(|ui| {
						ui.spacing_mut().item_spacing.x = 8.0;
						let label = ui.label(i18n::translate("moderation-user-id"));
						design::input(
							ui,
							egui::TextEdit::singleline(&mut self.target)
								.char_limit(20)
								.desired_width(200.0),
						)
						.labelled_by(label.id);
						let target = self.target.parse::<Id>().ok().filter(|user| user.0 != 0);
						if design::compact_button_enabled(
							ui,
							available && target.is_some(),
							&i18n::translate("moderation-lookup"),
							design::ButtonKind::Outline,
						)
						.clicked()
						{
							action = target.map(Action::Member);
						}
					});
					if let Some(channel) = state.selected.filter(|id| {
						state
							.channel(*id)
							.is_some_and(|row| row.guild == Some(guild))
					}) {
						ui.menu_button(
							i18n::translate("moderation-choose-conversation-member"),
							|ui| {
								egui::ScrollArea::vertical()
									.max_height(220.0)
									.show(ui, |ui| {
										for user in crate::mentions::known_users(state, channel)
											.into_iter()
											.filter(|user| {
												state
													.user
													.as_ref()
													.is_none_or(|actor| actor.id != user.id)
											}) {
											if ui
												.add_enabled(
													available,
													egui::Button::new(&user.name),
												)
												.clicked()
											{
												self.target = user.id.to_string();
												action = Some(Action::Member(user.id));
												ui.close();
											}
										}
									});
							},
						);
					}
					design::hint(ui, "moderation-lookup-help");
				});
			}
			if let Some(member) = state
				.server_admin
				.moderation_target
				.as_ref()
				.filter(|member| self.target.parse::<Id>() == Ok(member.user.id))
			{
				ui.add_space(8.0);
				design::card(ui, |ui| {
					let colors = design::palette(ui);
					ui.spacing_mut().item_spacing.y = 8.0;
					ui.label(
						design::semibold(ui, &member.user.name, 14.5).color(colors.text_strong),
					);
					if let Some(until) = member.timeout_until.and_then(|at| {
						crate::local_time::discord_timestamp((at / 1000) as i64, b'f')
					}) {
						ui.label(
							egui::RichText::new(format!(
								"{} {until}",
								i18n::translate("moderation-timeout-until")
							))
							.size(design::FONT_CAPTION)
							.color(colors.warning),
						);
					}
					ui.add_enabled_ui(available && !state.server_admin.needs_refresh, |ui| {
						ui.horizontal_wrapped(|ui| {
							ui.spacing_mut().item_spacing.x = 8.0;
							egui::ComboBox::from_id_salt("moderation-timeout")
								.selected_text(if self.timeout_seconds == 0 {
									"Custom duration".into()
								} else {
									duration(self.timeout_seconds)
								})
								.show_ui(ui, |ui| {
									ui.selectable_value(
										&mut self.timeout_seconds,
										0,
										"Custom duration",
									);
									for seconds in [60, 300, 600, 3600, 86400, 604800, 2_419_200] {
										ui.selectable_value(
											&mut self.timeout_seconds,
											seconds,
											duration(seconds),
										);
									}
								});
							if self.timeout_seconds == 0 {
								design::input(
									ui,
									egui::TextEdit::singleline(&mut self.custom_minutes)
										.char_limit(6)
										.desired_width(80.0)
										.hint_text("Minutes"),
								);
							}
							let timeout = if self.timeout_seconds == 0 {
								self.custom_minutes
									.parse::<u32>()
									.ok()
									.filter(|minutes| (1..=40320).contains(minutes))
									.map(|minutes| minutes * 60)
							} else {
								Some(self.timeout_seconds)
							};
							if design::compact_button_enabled(
								ui,
								state.can_timeout_guild_member(guild, member.user.id)
									&& timeout.is_some(),
								&i18n::translate("moderation-timeout"),
								design::ButtonKind::Danger,
							)
							.clicked()
							{
								let seconds = time::OffsetDateTime::now_utc().unix_timestamp()
									as i128 + i128::from(timeout.unwrap_or(600));
								self.confirmation = Some(Confirmation::Change(
									member.user.id,
									Change::Timeout {
										until: Some(seconds * 1_000_000_000),
									},
								));
							}
							if member.timeout_until.is_some()
								&& design::compact_button_enabled(
									ui,
									state.can_timeout_guild_member(guild, member.user.id),
									&i18n::translate("moderation-remove-timeout"),
									design::ButtonKind::Outline,
								)
								.clicked()
							{
								self.confirmation = Some(Confirmation::Change(
									member.user.id,
									Change::Timeout { until: None },
								));
							}
						});
						ui.horizontal_wrapped(|ui| {
							ui.spacing_mut().item_spacing.x = 8.0;
							egui::ComboBox::from_id_salt("moderation-ban-delete")
								.selected_text(if self.ban_seconds == 0 {
									i18n::translate("moderation-keep-messages")
								} else {
									duration(self.ban_seconds)
								})
								.show_ui(ui, |ui| {
									for seconds in BAN_DELETE_PRESETS {
										let label = if seconds == 0 {
											i18n::translate("moderation-keep-messages")
										} else {
											duration(seconds)
										};
										ui.selectable_value(&mut self.ban_seconds, seconds, label);
									}
								});
							if design::compact_button_enabled(
								ui,
								state.can_ban_guild_member(guild, member.user.id),
								&i18n::translate("moderation-ban"),
								design::ButtonKind::Danger,
							)
							.clicked()
							{
								self.confirmation = Some(Confirmation::Change(
									member.user.id,
									Change::Ban {
										delete_seconds: self.ban_seconds,
									},
								));
							}
							if design::compact_button_enabled(
								ui,
								state.can_kick_guild_member(guild, member.user.id),
								&i18n::translate("moderation-kick"),
								design::ButtonKind::Danger,
							)
							.clicked()
							{
								self.confirmation =
									Some(Confirmation::Change(member.user.id, Change::Kick));
							}
						});
					});
				});
			}
		}
		if !self.actions_only && state.can_view_guild_bans(guild) {
			if !self.bans_only {
				ui.add_space(12.0);
				design::section(ui, &i18n::translate("moderation-bans"), None);
			}
			if state.guild_permission(guild, model::permissions::BAN_MEMBERS) {
				ui.horizontal_wrapped(|ui| {
					ui.spacing_mut().item_spacing.x = 8.0;
					let label = ui.label(i18n::translate("moderation-hackban-label"));
					ui.allocate_ui(egui::vec2(190.0, 32.0), |ui| {
						design::input(
							ui,
							egui::TextEdit::singleline(&mut self.hackban_id)
								.char_limit(20)
								.hint_text(i18n::translate("moderation-hackban-hint")),
						)
						.labelled_by(label.id);
					});
					egui::ComboBox::from_id_salt("moderation-hackban-delete")
						.selected_text(if self.ban_seconds == 0 {
							i18n::translate("moderation-keep-messages")
						} else {
							duration(self.ban_seconds)
						})
						.show_ui(ui, |ui| {
							for seconds in BAN_DELETE_PRESETS {
								let label = if seconds == 0 {
									i18n::translate("moderation-keep-messages")
								} else {
									duration(seconds)
								};
								ui.selectable_value(&mut self.ban_seconds, seconds, label);
							}
						});
					let parsed = self
						.hackban_id
						.trim()
						.parse::<Id>()
						.ok()
						.filter(|id| state.can_hackban_user(guild, *id));
					if design::compact_button_enabled(
						ui,
						available && !state.server_admin.needs_refresh && parsed.is_some(),
						&i18n::translate("moderation-hackban-submit"),
						design::ButtonKind::Danger,
					)
					.clicked() && let Some(user_id) = parsed
					{
						self.confirmation = Some(Confirmation::Change(
							user_id,
							Change::Ban {
								delete_seconds: self.ban_seconds,
							},
						));
					}
				});
				ui.add_space(6.0);
			}
			ui.horizontal_wrapped(|ui| {
				ui.spacing_mut().item_spacing.x = 8.0;
				let field_width = (ui.available_width() - 180.0).clamp(160.0, 280.0);
				ui.allocate_ui(egui::vec2(field_width, 32.0), |ui| {
					design::search_input(
						ui,
						("moderation-ban-search", guild),
						&mut self.ban_search,
						"Search banned members",
					);
				});
				if design::compact_button_enabled(
					ui,
					available && !self.ban_search.trim().is_empty(),
					"Search",
					design::ButtonKind::Outline,
				)
				.clicked()
				{
					action = Some(Action::BanSearch {
						query: self.ban_search.clone(),
					});
				}
				if design::compact_button_enabled(
					ui,
					available,
					&i18n::translate("moderation-refresh-bans"),
					design::ButtonKind::Outline,
				)
				.clicked()
				{
					action = Some(Action::Bans { after: None });
				}
			});
			ui.add_space(6.0);
			let page = state
				.server_admin
				.bans
				.as_ref()
				.filter(|page| page.guild == guild);
			let query = page.and(state.server_admin.bans_query.as_deref());
			let loading = state.server_admin.ban_read_pending(guild);
			if loading {
				design::hint(ui, "moderation-bans-loading");
			} else if !state.demo && !state.gateway_connected {
				design::hint(ui, "moderation-bans-offline");
			} else if page.is_none() {
				let failed =
					state.server_admin.guild == Some(guild) && state.server_admin.error.is_some();
				design::hint(
					ui,
					if failed {
						"moderation-bans-unavailable"
					} else {
						"moderation-bans-unloaded"
					},
				);
			}
			if let Some(page) = page {
				if let Some(query) = query {
					design::hint(
						ui,
						&i18n::translate_args("moderation-bans-matches-for", &[("query", query)]),
					);
				}
				if !loading && page.items.is_empty() {
					design::hint(
						ui,
						if query.is_some() {
							"moderation-bans-no-matches"
						} else {
							"moderation-no-bans"
						},
					);
				}
				if !page.items.is_empty() {
					design::card(ui, |ui| {
						let colors = design::palette(ui);
						for (index, ban) in page.items.iter().enumerate() {
							if index > 0 {
								design::card_divider(ui);
							}
							ui.push_id(ban.user.id.0, |ui| {
								ui.horizontal(|ui| {
									ui.spacing_mut().item_spacing.x = 10.0;
									if let Some(avatars) = avatars.as_deref_mut() {
										avatars.show(ui, &ban.user, 28.0, state.demo);
									}
									ui.with_layout(
										egui::Layout::right_to_left(egui::Align::Center),
										|ui| {
											if design::compact_button_enabled(
												ui,
												available
													&& !state.server_admin.needs_refresh && state
													.guild_permission(
														guild,
														model::permissions::BAN_MEMBERS,
													),
												&i18n::translate("moderation-unban"),
												design::ButtonKind::Outline,
											)
											.clicked()
											{
												self.confirmation =
													Some(Confirmation::Unban(ban.user.id));
											}
											ui.with_layout(
												egui::Layout::top_down(egui::Align::Min),
												|ui| {
													ui.horizontal_wrapped(|ui| {
														ui.spacing_mut().item_spacing.x = 6.0;
														ui.label(
															design::semibold(
																ui,
																&ban.user.name,
																14.0,
															)
															.color(colors.text_strong),
														);
														ui.label(
															egui::RichText::new(
																ban.user.id.to_string(),
															)
															.size(12.0)
															.color(colors.muted),
														);
													});
													if let Some(reason) = &ban.reason {
														ui.label(
															egui::RichText::new(reason)
																.size(design::FONT_CAPTION)
																.color(colors.muted),
														);
													}
												},
											);
										},
									);
								});
							});
						}
					});
				}
				if let Some(after) = page.next
					&& query.is_none()
					&& design::compact_button_enabled(
						ui,
						available,
						&i18n::translate("moderation-next-bans"),
						design::ButtonKind::Outline,
					)
					.clicked()
				{
					action = Some(Action::Bans { after: Some(after) });
				}
			}
		}
		if let Some(next) = self.show_confirmation(ui.ctx(), state, guild, available) {
			action = Some(next);
		}
		if let Some(action) = action {
			let write = action.write();
			if let Some(command) =
				state.request_server_admin(guild, server_admin::Action::Moderation(action))
			{
				self.submitted = write;
				commands.push(command);
			}
		}
	}
	fn show_confirmation(
		&mut self,
		ctx: &egui::Context,
		state: &State,
		guild: Id,
		available: bool,
	) -> Option<Action> {
		let confirmation = self.confirmation?;
		let user = match confirmation {
			Confirmation::Change(user, _) | Confirmation::Unban(user) => user,
		};
		let name = state
			.server_admin
			.moderation_target
			.as_ref()
			.filter(|member| member.user.id == user)
			.map(|member| member.user.name.clone())
			.or_else(|| {
				state
					.server_admin
					.bans
					.as_ref()
					.and_then(|page| page.items.iter().find(|row| row.user.id == user))
					.map(|ban| ban.user.name.clone())
			})
			.unwrap_or_else(|| user.to_string());
		let (title, verb) = match confirmation {
			Confirmation::Unban(_) => ("moderation-confirm-unban", "moderation-unban"),
			Confirmation::Change(_, Change::Kick) => ("moderation-confirm-kick", "moderation-kick"),
			Confirmation::Change(_, Change::Ban { .. }) => {
				("moderation-confirm-ban", "moderation-ban")
			}
			Confirmation::Change(_, Change::Timeout { until: Some(_) }) => {
				("moderation-confirm-timeout", "moderation-timeout")
			}
			Confirmation::Change(_, Change::Timeout { until: None }) => (
				"moderation-confirm-remove-timeout",
				"moderation-remove-timeout",
			),
		};
		let request = match confirmation {
			Confirmation::Unban(user) => Action::Unban {
				user,
				reason: self.reason.clone(),
			},
			Confirmation::Change(user, change) => Action::Change {
				user,
				change,
				reason: self.reason.clone(),
			},
		};
		let allowed = available
			&& !state.server_admin.needs_refresh
			&& state.server_admin_action_allowed(
				guild,
				&server_admin::Action::Moderation(request.clone()),
			);
		let mut confirm = false;
		let mut cancel = false;
		let response = dialog::Dialog::new("moderation-confirm", i18n::translate(title))
			.danger()
			.width(440.0)
			.show(ctx, |body| {
				body.content(|ui| {
					ui.strong(&name);
					design::hint(
						ui,
						&i18n::translate_args(
							"moderation-confirm-target",
							&[("id", &user.to_string())],
						),
					);
					match confirmation {
						Confirmation::Change(_, Change::Ban { delete_seconds: 0 }) => {
							ui.label(i18n::translate("moderation-keep-messages"));
						}
						Confirmation::Change(_, Change::Ban { delete_seconds }) => {
							ui.label(i18n::translate_args(
								"moderation-confirm-delete-history",
								&[("duration", &duration(delete_seconds))],
							));
						}
						Confirmation::Change(_, Change::Timeout { until: Some(at) }) => {
							let until = i64::try_from(at / 1_000_000_000)
								.ok()
								.and_then(|s| crate::local_time::discord_timestamp(s, b'f'))
								.unwrap_or_else(|| {
									i18n::translate("moderation-confirm-expiry-unavailable")
								});
							ui.label(i18n::translate_args(
								"moderation-confirm-expires",
								&[("expiry", &until)],
							));
						}
						_ => {}
					}
					crate::server_automod::reason(ui, &mut self.reason);
				});
				body.footer(|ui| {
					confirm = ui
						.add_enabled_ui(allowed, |ui| {
							dialog::action(ui, verb, dialog::Action::Danger)
						})
						.inner
						.clicked();
					cancel = dialog::action(ui, "dialog-module-cancel", dialog::Action::Neutral)
						.clicked();
				});
			});
		if (response.close || cancel) && !state.server_admin.pending {
			self.confirmation = None;
		}
		confirm.then_some(request)
	}
}
fn duration(seconds: u32) -> String {
	let (count, key) = if seconds >= 86400 {
		(seconds / 86400, "moderation-days")
	} else if seconds >= 3600 {
		(seconds / 3600, "moderation-hours")
	} else {
		(seconds / 60, "moderation-minutes")
	};
	format!("{count} {}", i18n::translate(key))
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn bans_distinguish_unloaded_results_and_submitted_search() {
		let ctx = egui::Context::default();
		let mut state = test_support::community_state(false);
		let guild = state.guilds[0].id;
		let render = |state: &mut State, editor: &mut ModerationUi| {
			let output = ctx.run_ui(egui::RawInput::default(), |ui| {
				let mut commands = vec![];
				editor.show_bans(ui, state, guild, &mut Avatars::default(), &mut commands);
				assert!(commands.is_empty());
			});
			let mut text = Vec::new();
			for shape in &output.shapes {
				crate::test_ui::logical_text(&shape.shape, &mut text);
			}
			output.drop_without_applying_deltas();
			text
		};
		let contains = |text: &[(String, egui::Rect)], key| {
			let label = i18n::translate(key);
			text.iter().any(|(s, _)| s == &label)
		};
		let mut editor = ModerationUi::default();
		assert!(contains(
			&render(&mut state, &mut editor),
			"moderation-bans-unloaded"
		));
		let read = |state: &mut State, action| {
			let Some(Command::ServerAdmin { request, .. }) =
				state.request_server_admin(guild, server_admin::Action::Moderation(action))
			else {
				panic!("synthetic ban read should be admitted");
			};
			request
		};
		let finish = |state: &mut State, request| {
			state.apply(client_core::Envelope {
				generation: state.generation,
				event: client_core::Event::ServerAdmin(client_core::server_admin::Event {
					guild,
					request,
					result: Ok(server_admin::Result::Moderation(
						model::moderation::Outcome::Bans(model::moderation::Bans {
							guild,
							items: vec![],
							next: None,
						}),
					)),
				}),
			});
		};
		let unfiltered = read(&mut state, Action::Bans { after: None });
		assert!(contains(
			&render(&mut state, &mut editor),
			"moderation-bans-loading"
		));
		finish(&mut state, unfiltered);
		assert!(contains(
			&render(&mut state, &mut editor),
			"moderation-no-bans"
		));
		let filtered = read(
			&mut state,
			Action::BanSearch {
				query: "prior query".into(),
			},
		);
		editor.ban_search = "unsubmitted query".into();
		finish(&mut state, filtered);
		let text = render(&mut state, &mut editor);
		let label =
			i18n::translate_args("moderation-bans-matches-for", &[("query", "prior query")]);
		assert!(contains(&text, "moderation-bans-no-matches"));
		assert!(text.iter().any(|(s, _)| s == &label));
	}
	#[test]
	fn moderation_lookup_sends_only_the_entered_user_id() {
		let mut state = test_support::community_state(false);
		let guild = state.guilds[0].id;
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut editor = ModerationUi::default();
		let mut avatars = Avatars::default();
		let label = i18n::translate("moderation-lookup");
		for (input, expected) in [("Robin", None), ("0", None), ("77", Some(Id(77)))] {
			editor.scope = Some((state.generation, guild));
			editor.target = input.into();
			let mut commands = Vec::new();
			let mut frame = |events| {
				ctx.run_ui(
					egui::RawInput {
						events,
						focused: true,
						..Default::default()
					},
					|ui| editor.show(ui, &mut state, guild, &mut avatars, &mut commands),
				)
			};
			let output = frame(vec![]);
			let mut text = Vec::new();
			for shape in &output.shapes {
				crate::test_ui::logical_text(&shape.shape, &mut text);
			}
			let pos = text
				.iter()
				.find(|(text, _)| text == &label)
				.unwrap()
				.1
				.center();
			output.drop_without_applying_deltas();
			for pressed in [true, false] {
				frame(vec![
					egui::Event::PointerMoved(pos),
					egui::Event::PointerButton {
						pos,
						button: egui::PointerButton::Primary,
						pressed,
						modifiers: egui::Modifiers::NONE,
					},
				])
				.drop_without_applying_deltas();
			}
			if let Some(expected) = expected {
				assert!(
					matches!(commands.as_slice(), [Command::ServerAdmin { guild: target, action, .. }]
					if *target == guild && matches!(action.as_ref(), server_admin::Action::Moderation(Action::Member(id)) if *id == expected))
				);
			} else {
				assert!(commands.is_empty());
			}
		}
	}

	#[test]
	fn offline_moderation_confirmation_can_be_cancelled_without_a_write() {
		let mut state = test_support::demo_state();
		let guild = state.guilds[0].id;
		state.demo = false;
		state.auth = client_core::auth::AuthState::Authenticated;
		state.gateway_connected = false;
		state.permissions.guilds.insert(
			guild,
			model::permissions::Guild {
				id: guild,
				owner: state.user.as_ref().map(|user| user.id),
				roles: Some(Vec::new()),
				member: None,
			},
		);
		state.permissions.clear_cache();
		state.server_admin.guild = Some(guild);
		assert!(state.can_open_moderation(guild));
		let mut editor = ModerationUi {
			scope: Some((state.generation, guild)),
			confirmation: Some(Confirmation::Change(Id(77), Change::Kick)),
			..Default::default()
		};
		let mut avatars = Avatars::default();
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut commands = Vec::new();
		for pass in 0..4 {
			ctx.run_ui(
				egui::RawInput {
					focused: true,
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(700.0, 700.0),
					)),
					events: if pass == 3 {
						vec![egui::Event::Key {
							key: egui::Key::Escape,
							physical_key: None,
							pressed: true,
							repeat: false,
							modifiers: egui::Modifiers::NONE,
						}]
					} else {
						vec![]
					},
					..Default::default()
				},
				|ui| editor.show(ui, &mut state, guild, &mut avatars, &mut commands),
			)
			.drop_without_applying_deltas();
		}
		assert!(editor.confirmation.is_none() && commands.is_empty());
	}
}
