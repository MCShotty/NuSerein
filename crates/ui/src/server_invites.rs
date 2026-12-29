//! Visible, bounded invite directory using the shared administration and creation lanes.
use crate::{avatars::Avatars, design, icons, server_invite::InviteDialog};
use client_core::{Command, State};
use egui::{RichText, Vec2};
use model::{
	Id, server_admin,
	server_invites::{Action, Invite},
};

#[derive(Default)]
pub(super) struct InvitesUi {
	scope: Option<Id>,
	create: Option<InviteDialog>,
	channel: Option<Id>,
	creation_pending: bool,
	refresh: bool,
	revoke: Option<String>,
	revoking: bool,
	copied: Option<(String, f64)>,
	search: String,
	matches: Vec<usize>,
	filter_key: Option<(Id, u64, usize, u64)>,
}

impl InvitesUi {
	pub fn for_channel(channel: Id) -> Self {
		Self {
			scope: Some(channel),
			..Self::default()
		}
	}
	pub fn busy(&self) -> bool {
		self.creation_pending
	}
	pub fn overlay_open(&self) -> bool {
		self.create.is_some()
	}
	pub fn sync(&mut self, state: &State, guild: Id) {
		if self.creation_pending && !state.server_action_pending() {
			self.creation_pending = false;
			self.refresh |= state.created_invite(guild).is_some();
		}
		if self.revoking && !state.server_admin.pending {
			self.revoking = false;
			if state.server_admin.error.is_none() {
				self.revoke = None;
			}
		}
	}
	pub fn load(&mut self, state: &mut State, guild: Id) -> Option<Command> {
		if state.server_admin.pending {
			return None;
		}
		let missing = state.server_admin.guild != Some(guild)
			|| state
				.server_admin
				.invites
				.as_ref()
				.is_none_or(|snapshot| snapshot.channel != self.scope);
		if !self.refresh && (!missing || state.server_admin.error.is_some()) {
			return None;
		}
		let command = state.request_server_admin(
			guild,
			server_admin::Action::Invites(Action::Load {
				channel: self.scope,
			}),
		);
		if command.is_some() {
			self.refresh = false;
		}
		command
	}
	pub fn show(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		avatars: &mut Avatars,
		commands: &mut Vec<Command>,
	) {
		let colors = design::palette(ui);
		let mut action = None;
		let paused = self.scope.is_none()
			&& state
				.server_admin
				.invites
				.as_ref()
				.is_some_and(|snapshot| snapshot.paused());
		let writable = !state.server_admin.pending
			&& !state.server_settings.saving
			&& !state.server_admin.needs_refresh
			&& !state.server_action_pending();
		let width = ui.available_width();
		let create_channel = self
			.scope
			.filter(|id| state.can_create_server_invite(guild, *id))
			.or_else(|| {
				(self.scope.is_none())
					.then(|| state.invite_channel(guild))
					.flatten()
			});
		let header_actions = |ui: &mut egui::Ui| {
			if create_channel.is_some()
				&& ui
					.add_enabled_ui(writable && !paused, |ui| {
						design::button(
							ui,
							"server-invites-show-create-invite-link",
							design::ButtonKind::Primary,
						)
					})
					.inner
					.clicked()
			{
				state.clear_server_action_result(guild);
				self.channel = create_channel;
				let mut dialog = InviteDialog::default();
				dialog.open();
				self.create = Some(dialog);
			}
			if self.scope.is_none()
				&& state.can_pause_guild_invites(guild)
				&& ui
					.add_enabled_ui(writable, |ui| {
						design::button(
							ui,
							if paused {
								"server-invites-show-resume-invites"
							} else {
								"server-invites-show-pause-invites"
							},
							design::ButtonKind::Outline,
						)
					})
					.inner
					.clicked()
			{
				action = Some(Action::SetPaused { paused: !paused });
			}
			ui.add_space(4.0);
			if ui
				.add_enabled_ui(!state.server_admin.pending, |ui| {
					design::text_action(ui, "server-invites-show-reload")
				})
				.inner
				.on_hover_text(crate::i18n::translate("server-invites-show-reload-invites"))
				.clicked()
			{
				action = Some(Action::Load {
					channel: self.scope,
				});
			}
		};
		// Three header actions only fit beside the title on wide pages; narrower pages give
		// them their own right-aligned row under it.
		if width >= 760.0 {
			design::page_header(
				ui,
				"server-invites-show-invites",
				Some(if self.scope.is_some() {
					"channel-invites-header-subtitle"
				} else {
					"server-invites-header-subtitle"
				}),
				header_actions,
			);
		} else {
			design::page_header(
				ui,
				"server-invites-show-invites",
				Some(if self.scope.is_some() {
					"channel-invites-header-subtitle"
				} else {
					"server-invites-header-subtitle"
				}),
				|_| {},
			);
			ui.add_space(-8.0);
			// Wraps onto further rows when even one line of actions is too wide.
			ui.allocate_ui_with_layout(
				Vec2::new(width, design::BUTTON_HEIGHT),
				egui::Layout::right_to_left(egui::Align::Min).with_main_wrap(true),
				header_actions,
			);
			ui.add_space(16.0);
		}
		ui.label(design::eyebrow(
			ui,
			crate::i18n::translate_if_key(if paused {
				"server-invites-show-invite-links-paused"
			} else {
				"server-invites-show-active-invite-links"
			}),
			colors.muted,
		));
		ui.add_space(18.0);
		if let Some(error) = state.server_admin.error {
			design::notice(ui, design::Level::Error, error);
			if design::button_enabled(
				ui,
				!state.server_admin.pending,
				"server-invites-show-reload-invites",
				design::ButtonKind::Outline,
			)
			.clicked()
			{
				action = Some(Action::Load {
					channel: self.scope,
				});
			}
		}
		if state.server_admin.pending {
			ui.horizontal(|ui| {
				ui.add(crate::design::Busy::new());
				ui.weak(crate::i18n::translate_if_key(
					if state.server_admin.saving {
						"server-invites-show-updating-invites"
					} else {
						"server-invites-show-loading-invites"
					},
				));
			});
		}
		if let Some(snapshot) = &state.server_admin.invites {
			let changed = ui
				.scope(|ui| {
					ui.set_max_width(width.min(420.0));
					design::search_input(
						ui,
						"invite-directory-search",
						&mut self.search,
						"server-invites-search",
					)
					.changed()
				})
				.inner;
			if self.search.chars().count() > 100 {
				self.search = self.search.chars().take(100).collect();
			}
			if changed {
				self.filter_key = None;
			}
			let key = (
				guild,
				state.server_admin.revision,
				snapshot.items.len(),
				state.channel_list_revision(),
			);
			if self.filter_key != Some(key) {
				let query = self.search.trim().to_lowercase();
				self.matches = snapshot
					.items
					.iter()
					.enumerate()
					.filter(|(_, row)| invite_matches(row, &query, state))
					.map(|(index, _)| index)
					.collect();
				self.filter_key = Some(key);
			}
			if let Some(code) = self.revoke.clone() {
				if !state.can_revoke_invite(guild, self.scope, &code) {
					self.revoke = None;
				} else {
					if let Some(error) = state.server_admin.error {
						design::notice(ui, design::Level::Error, error);
						ui.add_space(4.0);
					}
					let can_confirm =
						!state.server_admin.pending && !state.server_admin.needs_refresh;
					if let Some(confirmed) = crate::server_settings::inline_confirm_gated(
						ui,
						can_confirm,
						&crate::i18n::translate_args(
							"server-invites-revoke-message",
							&[("code", &code)],
						),
						"server-invites-show-revoke-invite",
						"dialog-module-cancel",
						true,
					) {
						if confirmed && can_confirm {
							action = Some(Action::Revoke {
								channel: self.scope,
								code,
							});
							self.revoking = true;
						} else if !confirmed && !state.server_admin.saving {
							self.revoke = None;
						}
					}
					ui.add_space(8.0);
				}
			}
			if !snapshot.items.is_empty() {
				ui.weak(crate::i18n::translate_args(
					"server-invites-match-count",
					&[
						("shown", &self.matches.len().to_string()),
						("total", &snapshot.items.len().to_string()),
					],
				));
				ui.add_space(8.0);
			}
			if snapshot.items.is_empty() {
				design::empty_state(
					ui,
					icons::Icon::Link,
					"server-invites-show-no-active-invite-links",
					if state.invite_channel(guild).is_some() {
						"server-invites-show-create-an-invite-link-to-welcome-people-to-this-server"
					} else {
						""
					},
				);
			} else if self.matches.is_empty() {
				design::empty_state(
					ui,
					icons::Icon::Search,
					"server-invites-no-matches",
					"server-invites-search-help",
				);
			} else {
				let rows = &self.matches;
				let now = time::OffsetDateTime::now_utc().unix_timestamp_nanos();
				let mut ticking = false;
				egui::ScrollArea::horizontal()
					.id_salt("invites-table-x")
					.scroll_bar_visibility(if width < 640.0 {
						egui::scroll_area::ScrollBarVisibility::AlwaysVisible
					} else {
						egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded
					})
					.auto_shrink([false, true])
					.show(ui, |ui| {
						let table_width = width.max(640.0);
						ui.set_width(table_width);
						let columns = [0.30, 0.24, 0.11, 0.18, 0.11, 0.06];
						let (header, _) = ui.allocate_exact_size(
							Vec2::new(table_width, 30.0),
							egui::Sense::hover(),
						);
						for (index, label) in ["Inviter", "Invite Code", "Uses", "Expires", "Roles"]
							.into_iter()
							.enumerate()
						{
							cell(ui, column(header, &columns, index), |ui| {
								ui.add(
									egui::Label::new(design::medium(ui, label, 14.0)).truncate(),
								);
							});
						}
						let height = design::list_height(ui, 0.0);
						ui.spacing_mut().item_spacing.y = 0.0;
						egui::ScrollArea::vertical()
							.id_salt("invites-table-y")
							.max_height(height)
							.auto_shrink([false, true])
							.show_rows(ui, 62.0, rows.len(), |ui, range| {
								for &index in &rows[range] {
									let invite = &snapshot.items[index];
									ui.push_id(&invite.code, |ui| {
										let (rect, _) = ui.allocate_exact_size(
											Vec2::new(table_width, 62.0),
											egui::Sense::hover(),
										);
										let hovered = ui.rect_contains_pointer(rect);
										if hovered {
											ui.painter().rect_filled(
												rect.shrink(1.0),
												6,
												colors.raised,
											);
										}
										ui.painter().hline(
											rect.x_range(),
											rect.bottom(),
											egui::Stroke::new(1.0, colors.border),
										);
										cell(ui, column(rect, &columns, 0), |ui| {
											ui.horizontal(|ui| {
												if let Some(user) = &invite.inviter {
													avatars.show(ui, user, 28.0, state.demo);
												} else {
													let (rect, _) = ui.allocate_exact_size(
														Vec2::splat(28.0),
														egui::Sense::hover(),
													);
													icons::paint(
														ui.painter(),
														icons::Icon::People,
														rect,
														colors.muted,
													);
												}
												let width = (ui.available_width() - 8.0).max(1.0);
												ui.allocate_ui_with_layout(
													Vec2::new(width, 40.0),
													egui::Layout::top_down(egui::Align::Min),
													|ui| {
														ui.set_width(width);
														ui.spacing_mut().item_spacing.y = 1.0;
														let name =
															invite.inviter.as_ref().map_or(
																"Unknown inviter",
																|user| user.name.as_str(),
															);
														ui.add(
															egui::Label::new(design::medium(
																ui, name, 14.0,
															))
															.truncate(),
														)
														.on_hover_text(name);
														let channel = invite
															.channel_name
															.as_deref()
															.or_else(|| {
																invite
																	.channel
																	.and_then(|id| {
																		state.channel(id)
																	})
																	.map(|channel| {
																		channel.name.as_str()
																	})
															});
														if let Some(channel) = channel {
															ui.add(
																egui::Label::new(
																	RichText::new(format!(
																		"#{channel}"
																	))
																	.size(design::FONT_CAPTION)
																	.color(colors.muted),
																)
																.truncate(),
															)
															.on_hover_text(channel);
														}
													},
												);
											});
										});
										cell(ui, column(rect, &columns, 1), |ui| {
											let hide_invites =
												crate::streamer_mode::hiding_invites(ui.ctx());
											let copied = !hide_invites
												&& self.copied.as_ref().is_some_and(
													|(code, until)| {
														code == &invite.code
															&& ui.input(|input| input.time) < *until
													},
												);
											let label_text = if hide_invites {
												model::streamer_mode::REDACTED_INVITE_CODE
													.to_owned()
											} else if copied {
												crate::i18n::translate("server-invites-show-copied")
											} else {
												invite.code.clone()
											};
											let response = ui
												.add(
													egui::Label::new(
														RichText::new(label_text)
															.monospace()
															.size(13.0),
													)
													.truncate()
													.sense(if hide_invites {
														egui::Sense::hover()
													} else {
														egui::Sense::click()
													}),
												)
												.on_hover_text(crate::i18n::translate(
													if hide_invites {
														"streamer-mode-hidden-invite"
													} else {
														"server-invites-show-copy-invite-link"
													},
												));
											if !hide_invites && response.clicked() {
												ui.ctx().copy_text(format!(
													"https://discord.gg/{}",
													invite.code
												));
												self.copied = Some((
													invite.code.clone(),
													ui.input(|input| input.time) + 2.0,
												));
												ui.ctx().request_repaint_after(
													std::time::Duration::from_secs(2),
												);
											}
										});
										cell(ui, column(rect, &columns, 2), |ui| {
											ui.allocate_ui_with_layout(
												ui.available_size(),
												egui::Layout::right_to_left(egui::Align::Center),
												|ui| {
													ui.add(
														egui::Label::new(
															RichText::new(uses(invite)).font(
																design::numeric_font(
																	design::FONT_BODY,
																),
															),
														)
														.truncate(),
													);
												},
											);
										});
										let (expiry, active) = expiry(invite, now);
										ticking |= active;
										cell(ui, column(rect, &columns, 3), |ui| {
											ui.allocate_ui_with_layout(
												ui.available_size(),
												egui::Layout::right_to_left(egui::Align::Center),
												|ui| {
													ui.add(
														egui::Label::new(
															RichText::new(&expiry).font(
																design::numeric_font(
																	design::FONT_BODY,
																),
															),
														)
														.truncate(),
													)
													.on_hover_text(
														invite_expiry_detail(invite, &expiry),
													);
												},
											);
										});
										if let Some(roles) = &invite.roles {
											let names = roles
												.iter()
												.map(|id| {
													state
														.permissions
														.guilds
														.get(&guild)
														.and_then(|guild| guild.roles.as_ref())
														.and_then(|roles| {
															roles.iter().find(|role| role.id == *id)
														})
														.map_or_else(
															|| id.to_string(),
															|role| role.name.clone(),
														)
												})
												.collect::<Vec<_>>()
												.join(", ");
											cell(ui, column(rect, &columns, 4), |ui| {
												ui.add(
													egui::Label::new(
														RichText::new(&names).size(12.0),
													)
													.truncate(),
												)
												.on_hover_text(names);
											});
										}
										if state.can_revoke_invite(guild, self.scope, &invite.code)
										{
											cell(ui, column(rect, &columns, 5), |ui| {
												let (rect, response) = ui.allocate_exact_size(
													Vec2::splat(24.0),
													egui::Sense::click(),
												);
												response.widget_info(|| {
													egui::WidgetInfo::labeled(
														egui::Role::Button,
														writable,
														crate::i18n::translate(
															"server-invites-show-revoke-invite",
														),
													)
												});
												if hovered
													|| response.has_focus() || response.hovered()
												{
													icons::paint(
														ui.painter(),
														icons::Icon::Close,
														rect.shrink(4.0),
														if writable {
															colors.text
														} else {
															colors.muted
														},
													);
												}
												if response
													.on_hover_text(crate::i18n::translate(
														"server-invites-show-revoke-invite",
													))
													.clicked() && writable
												{
													self.revoke = Some(invite.code.clone());
												}
											});
										}
									});
								}
							});
					});
				if ticking {
					ui.ctx()
						.request_repaint_after(std::time::Duration::from_secs(1));
				}
			}
		} else if !state.server_admin.pending
			&& state.server_admin.error.is_none()
			&& ui
				.button(crate::i18n::translate("server-invites-show-load-invites"))
				.clicked()
		{
			action = Some(Action::Load {
				channel: self.scope,
			});
		}
		if let Some(action) = action
			&& let Some(command) =
				state.request_server_admin(guild, server_admin::Action::Invites(action))
		{
			commands.push(command);
		}
	}
	pub fn overlays(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		guild: Id,
		avatars: &mut Avatars,
		commands: &mut Vec<Command>,
	) {
		if let Some(dialog) = &mut self.create {
			let name = state.guild(guild).map_or_else(
				|| crate::i18n::translate("switcher-kind-server"),
				|guild| guild.name.clone(),
			);
			let close = dialog.show(
				ctx,
				state,
				(guild, &name),
				&mut self.channel,
				avatars,
				commands,
			);
			self.creation_pending |= state.server_action_pending();
			if close {
				self.create = None;
				self.channel = None;
			}
		}
	}
}
fn invite_matches(invite: &Invite, query: &str, state: &State) -> bool {
	if query.is_empty() {
		return true;
	}
	invite.code.to_lowercase().contains(query)
		|| invite.inviter.as_ref().is_some_and(|user| {
			user.name.to_lowercase().contains(query)
				|| user
					.username
					.as_deref()
					.is_some_and(|name| name.to_lowercase().contains(query))
				|| user.id.to_string() == query
		}) || invite
		.channel_name
		.as_deref()
		.or_else(|| {
			invite
				.channel
				.and_then(|id| state.channel(id))
				.map(|row| row.name.as_str())
		})
		.is_some_and(|name| name.to_lowercase().contains(query.trim_start_matches('#')))
}
fn invite_expiry_detail(invite: &Invite, fallback: &str) -> String {
	let mut detail = Vec::with_capacity(3);
	for (label, at) in [
		("Created", invite.created_at),
		(
			"Expires",
			invite.expires_at.or_else(|| {
				invite
					.created_at
					.zip(invite.max_age.filter(|age| *age > 0))
					.and_then(|(at, age)| at.checked_add(i128::from(age) * 1_000_000_000))
			}),
		),
	] {
		if let Some(formatted) = at
			.and_then(|at| i64::try_from(at / 1_000_000_000).ok())
			.and_then(|at| crate::local_time::discord_timestamp(at, b'f'))
		{
			detail.push(format!("{label}: {formatted}"));
		}
	}
	if invite.temporary == Some(true) {
		detail.push("Temporary membership".into());
	}
	if detail.is_empty() {
		fallback.to_owned()
	} else {
		detail.join("\n")
	}
}

fn column(rect: egui::Rect, columns: &[f32; 6], index: usize) -> egui::Rect {
	let x = rect.left() + rect.width() * columns[..index].iter().sum::<f32>();
	egui::Rect::from_min_size(
		egui::pos2(x, rect.top()),
		Vec2::new(rect.width() * columns[index], rect.height()),
	)
}
fn cell(ui: &mut egui::Ui, rect: egui::Rect, content: impl FnOnce(&mut egui::Ui)) {
	ui.scope_builder(
		egui::UiBuilder::new()
			.max_rect(rect.shrink2(Vec2::new(4.0, 0.0)))
			.layout(egui::Layout::left_to_right(egui::Align::Center)),
		|ui| {
			ui.set_width((rect.width() - 8.0).max(1.0));
			ui.set_clip_rect(ui.clip_rect().intersect(rect));
			content(ui);
		},
	);
}
fn uses(invite: &Invite) -> String {
	match (invite.uses, invite.max_uses) {
		(Some(used), Some(max)) if max > 0 => format!("{used}/{max}"),
		(Some(used), _) => used.to_string(),
		(None, _) => "Unknown".into(),
	}
}
fn expiry(invite: &Invite, now: i128) -> (String, bool) {
	let expires = invite.expires_at.or_else(|| {
		invite
			.created_at
			.zip(invite.max_age.filter(|age| *age > 0))
			.and_then(|(created, age)| created.checked_add(i128::from(age) * 1_000_000_000))
	});
	if let Some(expires) = expires {
		let seconds = expires
			.saturating_sub(now)
			.max(0)
			.saturating_add(999_999_999)
			/ 1_000_000_000;
		if seconds == 0 {
			return ("Expired".into(), false);
		}
		let clock = format!(
			"{:02}:{:02}:{:02}",
			seconds / 3600 % 24,
			seconds / 60 % 60,
			seconds % 60
		);
		return (
			if seconds >= 86400 {
				format!("{}:{clock}", seconds / 86400)
			} else {
				clock
			},
			true,
		);
	}
	(
		if invite.max_age == Some(0) {
			"Never"
		} else {
			"Unknown"
		}
		.into(),
		false,
	)
}

#[cfg(test)]
mod tests {
	use super::*;
	fn invite() -> Invite {
		Invite {
			code: "synthetic".into(),
			inviter: None,
			channel: None,
			channel_name: None,
			uses: Some(2),
			max_uses: Some(0),
			max_age: Some(0),
			created_at: None,
			expires_at: None,
			temporary: None,
			roles: None,
		}
	}
	#[test]
	fn expiration_distinguishes_unlimited_unknown_expired_and_day_countdowns() {
		let mut row = invite();
		assert_eq!(expiry(&row, 0), ("Never".into(), false));
		row.max_age = None;
		assert_eq!(expiry(&row, 0), ("Unknown".into(), false));
		row.created_at = Some(10_000_000_000);
		row.max_age = Some(90061);
		assert_eq!(expiry(&row, 10_000_000_000), ("1:01:01:01".into(), true));
		row.expires_at = Some(11_000_000_000);
		assert_eq!(expiry(&row, 10_000_000_001), ("00:00:01".into(), true));
		assert_eq!(expiry(&row, 11_000_000_000), ("Expired".into(), false));
		assert_eq!(uses(&row), "2");
		row.max_uses = Some(10);
		assert_eq!(uses(&row), "2/10");
	}
	#[test]
	fn invite_search_matches_username_inviter_channel_and_exact_invite_without_network() {
		let mut state = test_support::demo_state();
		let mut row = invite();
		let mut user = state.user.as_ref().unwrap().clone();
		user.name = "Public display".into();
		user.username = Some("real_username".into());
		row.inviter = Some(user);
		row.channel_name = Some("Moderation Desk".into());
		assert!(invite_matches(&row, "real_username", &state));
		assert!(invite_matches(&row, "public", &state));
		assert!(invite_matches(&row, "#moderation", &state));
		assert!(invite_matches(&row, "synthetic", &state));
		assert!(!invite_matches(&row, "missing", &state));
		row.channel_name = None;
		row.channel = Some(state.channels[0].id);
		state.channels[0].name = "New channel name".into();
		assert!(invite_matches(&row, "new channel", &state));
		row.created_at = Some(0);
		row.max_age = Some(3600);
		let detail = invite_expiry_detail(&row, "Unknown");
		assert!(detail.contains("Created:") && detail.contains("Expires:"));
	}

	fn text_position(shape: &egui::Shape, target: &str) -> Option<egui::Pos2> {
		match shape {
			egui::Shape::Text(text) if text.galley.job.text == target => {
				Some(text.pos + text.galley.rect.size() / 2.0)
			}
			egui::Shape::Vec(shapes) => {
				shapes.iter().find_map(|shape| text_position(shape, target))
			}
			_ => None,
		}
	}
	fn frame(
		ctx: &egui::Context,
		view: &mut InvitesUi,
		state: &mut State,
		commands: &mut Vec<Command>,
		events: Vec<egui::Event>,
		target: &str,
	) -> (Option<egui::Pos2>, Option<String>) {
		let guild = state.guilds[0].id;
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					Vec2::new(850.0, 900.0),
				)),
				events,
				..Default::default()
			},
			|ui| {
				ui.set_width(800.0);
				view.show(ui, state, guild, &mut Avatars::default(), commands);
				view.overlays(ui.ctx(), state, guild, &mut Avatars::default(), commands);
			},
		);
		let point = output
			.shapes
			.iter()
			.find_map(|shape| text_position(&shape.shape, target));
		let copied = output.platform_output.commands.iter().find_map(|command| {
			if let egui::OutputCommand::CopyText(text) = command {
				Some(text.clone())
			} else {
				None
			}
		});
		output.drop_without_applying_deltas();
		(point, copied)
	}
	fn click(pos: egui::Pos2) -> Vec<egui::Event> {
		vec![
			egui::Event::PointerMoved(pos),
			egui::Event::PointerButton {
				pos,
				button: egui::PointerButton::Primary,
				pressed: true,
				modifiers: Default::default(),
			},
			egui::Event::PointerButton {
				pos,
				button: egui::PointerButton::Primary,
				pressed: false,
				modifiers: Default::default(),
			},
		]
	}
	#[test]
	fn invite_copy_and_confirmed_revoke_use_existing_command_lane() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut state = test_support::demo_state();
		state.auth = client_core::auth::AuthState::Authenticated;
		state.gateway_connected = true;
		let guild = state.guilds[0].id;
		state.permissions.guilds.insert(
			guild,
			model::permissions::Guild {
				id: guild,
				owner: state.user.as_ref().map(|user| user.id),
				roles: Some(vec![]),
				member: Some(model::permissions::Member {
					roles: vec![],
					timeout_until: None,
				}),
			},
		);
		state.permissions.clear_cache();
		state.server_admin.guild = Some(guild);
		state.server_admin.invites = Some(model::server_invites::Snapshot {
			guild,
			channel: None,
			items: vec![invite()],
			features: vec![],
		});
		let mut view = InvitesUi {
			refresh: true,
			..Default::default()
		};
		state.server_settings.saving = true;
		assert!(view.load(&mut state, guild).is_none());
		assert!(
			view.refresh,
			"defer directory refresh until the other save finishes"
		);
		state.server_settings.saving = false;
		let mut commands = vec![];
		let point = frame(
			&ctx,
			&mut view,
			&mut state,
			&mut commands,
			vec![],
			"synthetic",
		)
		.0
		.unwrap();
		let copied = frame(&ctx, &mut view, &mut state, &mut commands, click(point), "").1;
		assert_eq!(copied.as_deref(), Some("https://discord.gg/synthetic"));
		assert!(commands.is_empty());
		assert!(state.can_revoke_guild_invite(guild, "synthetic"));
		view.revoke = Some("synthetic".into());
		// egui first measures a new modal before painting its centered controls.
		frame(&ctx, &mut view, &mut state, &mut commands, vec![], "");
		let point = frame(
			&ctx,
			&mut view,
			&mut state,
			&mut commands,
			vec![],
			&crate::i18n::translate("server-invites-show-revoke-invite"),
		)
		.0
		.unwrap();
		assert!(commands.is_empty());
		frame(&ctx, &mut view, &mut state, &mut commands, click(point), "");
		let Command::ServerAdmin { action, .. } = commands.pop().unwrap() else {
			panic!("expected administration command");
		};
		assert!(
			matches!(*action, server_admin::Action::Invites(Action::Revoke { channel: None, code }) if code == "synthetic")
		);
		state.server_admin.pending = false;
		state.permissions.guilds.get_mut(&guild).unwrap().owner = None;
		state.permissions.guilds.get_mut(&guild).unwrap().member = None;
		state.permissions.clear_cache();
		frame(&ctx, &mut view, &mut state, &mut commands, vec![], "");
		assert!(view.revoke.is_none());
		assert!(commands.is_empty());
	}
}
