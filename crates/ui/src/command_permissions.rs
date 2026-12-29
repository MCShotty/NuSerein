//! Server-installed app permissions. All writes go through the shipping administration gate.
use client_core::State;
use model::{Id, command_permissions as m};
#[derive(Default)]
pub(super) struct PermissionsUi {
	scope: Option<(u64, Id, Id)>,
	selected: Option<Id>,
	baseline: Option<m::Permissions>,
	draft: Option<m::Permissions>,
	loaded: bool,
	submitted: bool,
	reset_defaults: bool,
	error: Option<&'static str>,
	reload_required: bool,
	reload_revision: Option<u64>,
	member_query: String,
	member_due: Option<f64>,
	member_intent: Option<String>,
	member_popup: bool,
	kind: u8,
	target: String,
	search: String,
}
impl PermissionsUi {
	pub fn take_member_search(&mut self) -> Option<String> {
		self.member_intent.take()
	}
	pub fn rejected(&mut self) {
		self.submitted = false;
		self.reload_required = true;
		self.error = Some("command-permissions-save-rejected");
	}
	pub fn has_changes(&self) -> bool {
		self.baseline != self.draft || self.submitted
	}
	pub fn show(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		guild: Id,
		app: Id,
	) -> Option<m::Action> {
		if self.scope != Some((state.generation, guild, app)) {
			*self = Self {
				scope: Some((state.generation, guild, app)),
				selected: Some(app),
				kind: 1,
				..Default::default()
			};
		}
		if !state.can_manage_command_permissions(guild) {
			ui.weak(crate::i18n::translate("command-permissions-no-permission"));
			return None;
		}
		self.member_popup = false;
		if self
			.reload_revision
			.is_some_and(|revision| revision != state.server_admin.revision)
			&& !state.server_admin.pending
			&& state.server_admin.error.is_none()
		{
			self.reload_required = false;
			self.reload_revision = None;
			self.error = None;
		}
		let mut action = None;
		let snapshot = state
			.server_admin
			.command_permissions
			.as_ref()
			.filter(|page| page.guild == guild && page.application == app);
		if self.submitted && !state.server_admin.pending {
			self.submitted = false;
			if state.server_admin.error.is_none() {
				self.baseline = snapshot.and_then(|page| page.get(self.selected.unwrap_or(app)));
				self.draft = self.baseline.clone();
			} else {
				self.reload_required = true;
			}
		}
		ui.separator();
		ui.heading(crate::i18n::translate("command-permissions-heading"));
		ui.weak(crate::i18n::translate("command-permissions-description"));
		if let Some(error) = self.error.or(state.server_admin.error) {
			ui.colored_label(
				crate::design::palette(ui).danger,
				crate::i18n::translate_if_key(error),
			);
		}
		if self.reload_required {
			ui.weak(crate::i18n::translate(
				"command-permissions-reload-required",
			));
		}
		ui.horizontal_wrapped(|ui| {
			if ui
				.add_enabled_ui(!state.server_admin.pending, |ui| {
					crate::design::button(
						ui,
						"command-permissions-reload",
						crate::design::ButtonKind::Outline,
					)
				})
				.inner
				.clicked()
			{
				action = Some(m::Action::Load { application: app });
				self.loaded = true;
				self.reload_revision = Some(state.server_admin.revision);
				self.error = None;
			}
			if state.server_admin.pending {
				ui.add(crate::design::Busy::new());
			}
		});
		if !self.loaded && snapshot.is_none() && !state.server_admin.pending {
			self.loaded = true;
			return Some(m::Action::Load { application: app });
		}
		let Some(snapshot) = snapshot else {
			if state.server_admin.pending {
				crate::design::skeleton_rows(ui, 3, 44.0, false);
			} else {
				ui.weak(crate::i18n::translate("command-permissions-not-loaded"));
			}
			return action;
		};
		let mut selected = self.selected.unwrap_or(app);
		egui::ComboBox::from_id_salt(("admin-command", app))
			.selected_text(if selected == app {
				crate::i18n::translate("command-permissions-all-commands")
			} else {
				snapshot
					.commands
					.iter()
					.find(|row| row.id == selected)
					.map_or_else(
						|| crate::i18n::translate("command-permissions-unavailable-command"),
						|row| row.name.clone(),
					)
			})
			.show_ui(ui, |ui| {
				ui.add(
					egui::TextEdit::singleline(&mut self.search)
						.hint_text(crate::i18n::translate(
							"command-permissions-search-commands",
						))
						.char_limit(100),
				);
				ui.add_enabled_ui(!self.has_changes(), |ui| {
					ui.selectable_value(
						&mut selected,
						app,
						crate::i18n::translate("command-permissions-all-commands"),
					);
					let query = self.search.to_lowercase();
					for command in snapshot
						.commands
						.iter()
						.filter(|row| row.name.to_lowercase().contains(&query))
					{
						ui.selectable_value(&mut selected, command.id, &command.name);
					}
				});
			});
		if self.selected != Some(selected) {
			self.selected = Some(selected);
			self.baseline = None;
			self.draft = None;
		}
		let actual = snapshot.get(selected);
		if self.baseline.is_none() {
			self.baseline = actual.clone();
			self.draft = actual.clone();
		}
		let Some(baseline) = &self.baseline else {
			ui.weak(crate::i18n::translate(
				"command-permissions-command-missing",
			));
			return action;
		};
		let Some(draft) = &mut self.draft else {
			return action;
		};
		let stale = actual
			.as_ref()
			.is_none_or(|actual| !baseline.equivalent(actual));
		let mut reapply = false;
		if stale {
			ui.colored_label(
				crate::design::palette(ui).warning,
				crate::i18n::translate("command-permissions-stale-notice"),
			);
			if ui
				.add_enabled_ui(!state.server_admin.pending, |ui| {
					crate::design::button(
						ui,
						"command-permissions-reapply",
						crate::design::ButtonKind::Outline,
					)
				})
				.inner
				.clicked()
			{
				reapply = true;
			}
		}
		let mut remove = None;
		for (index, row) in draft.overrides.iter_mut().enumerate() {
			ui.push_id((row.kind, row.id), |ui| {
				ui.horizontal_wrapped(|ui| {
					let label = match row.kind {
						1 => state
							.permissions
							.guilds
							.get(&guild)
							.and_then(|g| g.roles.as_ref())
							.and_then(|roles| roles.iter().find(|r| r.id == row.id))
							.map_or_else(
								|| {
									crate::i18n::translate_args(
										"command-permissions-role-fallback",
										&[("id", &row.id.to_string())],
									)
								},
								|r| r.name.clone(),
							),
						2 => state.user.as_ref().filter(|u| u.id == row.id).map_or_else(
							|| {
								crate::i18n::translate_args(
									"command-permissions-member-fallback",
									&[("id", &row.id.to_string())],
								)
							},
							|u| u.name.clone(),
						),
						3 => {
							if row.id == Id(guild.0.saturating_sub(1)) {
								crate::i18n::translate("command-permissions-all-channels")
							} else {
								state.channel(row.id).map_or_else(
									|| {
										crate::i18n::translate_args(
											"command-permissions-channel-fallback",
											&[("id", &row.id.to_string())],
										)
									},
									|c| c.name.clone(),
								)
							}
						}
						_ => crate::i18n::translate_args(
							"command-permissions-unsupported-target",
							&[("kind", &row.kind.to_string()), ("id", &row.id.to_string())],
						),
					};
					ui.label(label);
					ui.add_enabled_ui(
						(1..=3).contains(&row.kind) && !state.server_admin.pending,
						|ui| {
							ui.checkbox(
								&mut row.permission,
								crate::i18n::translate("command-permissions-allow"),
							);
							if crate::design::text_action(ui, "command-permissions-remove-override")
								.clicked()
							{
								remove = Some(index);
							}
						},
					);
				})
			});
		}
		if let Some(index) = remove {
			draft.overrides.remove(index);
		}
		if draft.overrides.is_empty() {
			ui.weak(crate::i18n::translate("command-permissions-no-overrides"));
		}
		ui.weak(crate::i18n::translate_args(
			if draft.overrides.len() >= m::MAX_OVERRIDES {
				"command-permissions-override-count-full"
			} else {
				"command-permissions-override-count"
			},
			&[
				("count", &draft.overrides.len().to_string()),
				("max", &m::MAX_OVERRIDES.to_string()),
			],
		));
		ui.add_enabled_ui(
			!state.server_admin.pending && draft.overrides.len() < m::MAX_OVERRIDES,
			|ui| {
				ui.horizontal_wrapped(|ui| {
					egui::ComboBox::from_id_salt("command-target-kind")
						.selected_text(crate::i18n::translate(match self.kind {
							2 => "command-permissions-target-member",
							3 => "command-permissions-target-channel",
							_ => "command-permissions-target-role",
						}))
						.show_ui(ui, |ui| {
							ui.selectable_value(
								&mut self.kind,
								1,
								crate::i18n::translate("command-permissions-target-role"),
							);
							ui.selectable_value(
								&mut self.kind,
								2,
								crate::i18n::translate("command-permissions-target-member"),
							);
							ui.selectable_value(
								&mut self.kind,
								3,
								crate::i18n::translate("command-permissions-target-channel"),
							);
						});
					ui.add(
						egui::TextEdit::singleline(&mut self.target)
							.hint_text(crate::i18n::translate("command-permissions-target-id-hint"))
							.char_limit(20)
							.desired_width(170.0),
					);
					let id = self.target.parse::<Id>().ok().filter(|id| id.0 != 0);
					let valid = id.is_some_and(|id| match self.kind {
						1 => state
							.permissions
							.guilds
							.get(&guild)
							.and_then(|g| g.roles.as_ref())
							.is_some_and(|roles| roles.iter().any(|role| role.id == id)),
						2 => true,
						3 => {
							id == Id(guild.0.saturating_sub(1))
								|| state.channel(id).is_some_and(|c| c.guild == Some(guild))
						}
						_ => false,
					});
					if ui
						.add_enabled_ui(valid, |ui| {
							crate::design::button(
								ui,
								"command-permissions-add-override",
								crate::design::ButtonKind::Outline,
							)
						})
						.inner
						.clicked() && let Some(id) = id
						&& !draft
							.overrides
							.iter()
							.any(|r| r.id == id && r.kind == self.kind)
					{
						draft.overrides.push(m::Override {
							id,
							kind: self.kind,
							permission: true,
						});
						self.target.clear();
					}
				});
				if self.kind == 2 {
					ui.menu_button(
						crate::i18n::translate("command-permissions-choose-member"),
						|ui| {
							self.member_popup = true;
							if ui
								.add(
									egui::TextEdit::singleline(&mut self.member_query)
										.hint_text(crate::i18n::translate(
											"command-permissions-search-member-hint",
										))
										.char_limit(64),
								)
								.changed()
							{
								self.member_due = Some(ui.input(|input| input.time));
							}
							let active = state.selected.filter(|id| {
								state.channel(*id).and_then(|channel| channel.guild) == Some(guild)
									&& state.can_view(*id)
							});
							if let Some(active) = active {
								let lookup = &state.member_search[0];
								if lookup.request.as_ref().is_some_and(|request| {
									request.guild == guild
										&& request.channel == active && request.query
										== self.member_query
								}) {
									if !lookup.finished {
										ui.add(crate::design::Busy::new());
									}
									if let Some(error) = lookup.error {
										ui.weak(crate::i18n::translate_if_key(error));
										if crate::design::button(
											ui,
											"command-permissions-retry-member-search",
											crate::design::ButtonKind::Outline,
										)
										.clicked()
										{
											self.member_due = Some(0.0);
										}
									}
								}
								egui::ScrollArea::vertical()
									.max_height(260.0)
									.show(ui, |ui| {
										let matches =
											member_matches(state, active, &self.member_query);
										if matches.is_empty() {
											ui.weak(crate::i18n::translate(
												"command-permissions-no-matching-members",
											));
										}
										for (id, name, username) in matches {
											if ui
												.selectable_label(
													false,
													format!("{name}  ·  @{username}"),
												)
												.clicked()
											{
												self.target = id.to_string();
												ui.close();
											}
										}
									});
							} else {
								ui.weak(crate::i18n::translate(
									"command-permissions-open-channel-to-search",
								));
							}
						},
					);
				}
				if self.kind == 1 {
					ui.menu_button(
						crate::i18n::translate("command-permissions-choose-role"),
						|ui| {
							if let Some(roles) = state
								.permissions
								.guilds
								.get(&guild)
								.and_then(|g| g.roles.as_ref())
							{
								for role in roles {
									if ui.selectable_label(false, &role.name).clicked() {
										self.target = role.id.to_string();
										ui.close();
									}
								}
							}
						},
					);
				}
				if self.kind == 3 {
					ui.menu_button(
						crate::i18n::translate("command-permissions-choose-channel"),
						|ui| {
							for channel in state
								.channels
								.iter()
								.filter(|c| c.guild == Some(guild) && state.can_view(c.id))
							{
								if ui.selectable_label(false, &channel.name).clicked() {
									self.target = channel.id.to_string();
									ui.close();
								}
							}
						},
					);
				}
			},
		);
		if self.reset_defaults {
			ui.group(|ui| {
				ui.label(crate::i18n::translate(
					"command-permissions-reset-defaults-prompt",
				));
				ui.horizontal_wrapped(|ui| {
					if crate::design::button(
						ui,
						"command-permissions-clear-overrides",
						crate::design::ButtonKind::Danger,
					)
					.clicked()
					{
						draft.overrides.clear();
						self.reset_defaults = false;
					}
					if crate::design::button(
						ui,
						"command-permissions-cancel-reset",
						crate::design::ButtonKind::Neutral,
					)
					.clicked()
					{
						self.reset_defaults = false;
					}
				});
			});
		}
		let mut reset = false;
		ui.horizontal_wrapped(|ui| {
			if ui
				.add_enabled_ui(
					!stale
						&& !self.reload_required
						&& !state.server_admin.needs_refresh
						&& (state.demo || state.gateway_connected)
						&& !state.server_admin.pending
						&& draft.valid() && !baseline.equivalent(draft),
					|ui| {
						crate::design::button(
							ui,
							"command-permissions-save-changes",
							crate::design::ButtonKind::Primary,
						)
					},
				)
				.inner
				.clicked()
			{
				action = Some(m::Action::Save {
					application: app,
					before: baseline.clone(),
					after: draft.clone(),
				});
				self.submitted = true;
			}
			if ui
				.add_enabled_ui(!state.server_admin.pending, |ui| {
					crate::design::button(
						ui,
						"command-permissions-reset-draft",
						crate::design::ButtonKind::Neutral,
					)
				})
				.inner
				.clicked()
			{
				reset = true;
			}
			if ui
				.add_enabled_ui(!state.server_admin.pending, |ui| {
					crate::design::button(
						ui,
						"command-permissions-reset-defaults",
						crate::design::ButtonKind::Outline,
					)
				})
				.inner
				.clicked()
			{
				self.reset_defaults = true;
			}
		});
		if reapply
			&& let Some(actual) = actual.as_ref()
			&& let Some(before) = self.baseline.as_ref()
			&& let Some(draft) = self.draft.as_ref()
			&& let Some(rebased) = m::Permissions::reapply(before, draft, actual)
		{
			self.baseline = Some(actual.clone());
			self.draft = Some(rebased);
			self.error = None;
		}
		if reset {
			self.baseline = actual.clone();
			self.draft = actual;
			self.error = None;
		}
		if !self.member_popup {
			self.member_due = None;
		}
		if self.member_popup
			&& !self.member_query.is_empty()
			&& let Some(at) = self.member_due
		{
			if ui.input(|input| input.time) - at >= 0.3 {
				self.member_intent = Some(self.member_query.clone());
				self.member_due = None;
			} else {
				ui.ctx()
					.request_repaint_after(std::time::Duration::from_millis(300));
			}
		}
		action
	}
}

fn member_matches(state: &State, channel: Id, query: &str) -> Vec<(Id, String, String)> {
	if !state.can_view(channel) {
		return vec![];
	}
	let query = query.to_lowercase();
	let mut rows = crate::mentions::known_users(state, channel)
		.into_iter()
		.filter_map(|user| {
			let name = state
				.display_member(channel, user.id)
				.and_then(|member| member.nick.as_deref())
				.unwrap_or(&user.name);
			let username = user.username.as_deref().unwrap_or(&user.name);
			(name.to_lowercase().contains(&query)
				|| user.name.to_lowercase().contains(&query)
				|| username.to_lowercase().contains(&query)
				|| user.id.to_string() == query)
				.then(|| (user.id, name.to_owned(), username.to_owned()))
		})
		.take(client_core::member_search::LIMIT)
		.collect::<Vec<_>>();
	rows.sort_by(|a, b| {
		a.1.to_lowercase()
			.cmp(&b.1.to_lowercase())
			.then(a.2.cmp(&b.2))
			.then(a.0.cmp(&b.0))
	});
	rows
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn command_member_selector_uses_scoped_gateway_nicknames_and_usernames() {
		let mut state = test_support::demo_state();
		state.demo = false;
		state.auth = client_core::auth::AuthState::Authenticated;
		state.gateway_connected = true;
		let channel = state.selected.unwrap();
		let target = Id(900_001);
		assert!(member_matches(&state, channel, "unique.account").is_empty());
		let client_core::Command::MemberSearch(request) =
			state.search_members(channel, "unique.account", 0).unwrap()
		else {
			panic!("production member lookup");
		};
		state.apply(client_core::Envelope {
			generation: state.generation,
			event: client_core::Event::MemberSearch {
				request,
				result: Ok(vec![model::Member {
					user: model::User {
						member_avatar: None,
						id: target,
						name: "Global display".into(),
						username: Some("unique.account".into()),
						avatar: None,
						webhook: false,
						kind: Default::default(),
						discriminator: 0,
						primary_guild: None,
						cosmetics: None,
					},
					roles: vec![],
					nick: Some("Shared nickname".into()),
					status: None,
					custom_status: None,
					custom_status_emoji: None,
					activities: vec![],
					clients: Default::default(),
				}]),
			},
		});
		let expected = vec![(target, "Shared nickname".into(), "unique.account".into())];
		for query in ["unique.account", "shared nick", "global display", "900001"] {
			assert_eq!(member_matches(&state, channel, query), expected);
		}
		assert!(
			state
				.members
				.as_ref()
				.is_none_or(|members| members.slots.iter().flatten().all(
					|row| !matches!(row, model::MemberSlot::Person(member) if member.user.id == target)
				))
		);
		let _ = state.search_members(channel, "another query", 0).unwrap();
		assert_eq!(member_matches(&state, channel, "unique.account"), expected);
		state.member_search[0].request.as_mut().unwrap().guild = Id(999_999);
		let mut injected = state.member_search[0].retained[0].clone();
		injected.user.id = Id(900_002);
		state.member_search[0].rows.push(injected);
		assert_eq!(
			member_matches(&state, channel, "unique.account"),
			expected,
			"an invalid new scope cannot remove a valid cached identity or introduce another member"
		);
		state.channels.retain(|row| row.id != channel);
		assert!(member_matches(&state, channel, "unique.account").is_empty());
	}
}
