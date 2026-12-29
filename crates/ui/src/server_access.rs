//! Native application review and explicit server security/access controls.
use crate::{design, dialog, local_time};
use client_core::{Command, State};
use model::{
	Id,
	server_access::{Action, Configuration, Incident, Status},
	server_admin,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
	Applications,
	Safety,
	Access,
}
#[derive(Clone)]
enum Confirmation {
	Decision { request: Id, status: Status },
	Incident { before: Incident, after: Incident },
	Mfa { before: u8, after: u8 },
	Transfer { owner: Id, recipient: Id },
}
#[derive(Default)]
pub(super) struct AccessUi {
	scope: Option<(u64, Id)>,
	status: Status,
	selected: Option<Id>,
	baseline: Option<Configuration>,
	draft: Option<Configuration>,
	revision: u64,
	reason: String,
	recipient: String,
	transfer_name: String,
	confirmation: Option<Confirmation>,
	submitted: bool,
	open_interview: Option<Id>,
	pub opened_channel: Option<Id>,
	invites: Option<bool>,
	dms: Option<bool>,
	pub open_safety_requirements: bool,
	preserve_configuration: bool,
	duration: u32,
	change_invite_expiry: bool,
	change_dm_expiry: bool,
	error: Option<&'static str>,
}
impl AccessUi {
	pub fn allowed(state: &State, guild: Id, page: Page) -> bool {
		match page {
			Page::Applications => state.can_review_guild_applications(guild),
			Page::Safety | Page::Access => state.can_manage_guild(guild),
		}
	}
	pub fn has_changes(&self) -> bool {
		self.confirmation.is_some()
			|| self.submitted
			|| self.open_interview.is_some()
			|| self.draft != self.baseline
	}
	pub fn overlay_open(&self) -> bool {
		self.confirmation.is_some()
	}
	fn scope(&mut self, state: &State, guild: Id) {
		if self.scope != Some((state.generation, guild)) {
			*self = Self {
				scope: Some((state.generation, guild)),
				duration: 3600,
				..Self::default()
			};
		}
	}
	pub fn load(&mut self, state: &mut State, guild: Id, page: Page) -> Option<Command> {
		self.scope(state, guild);
		if !Self::allowed(state, guild, page)
			|| (page == Page::Applications && self.open_interview.is_some())
			|| state.server_admin.pending
			|| state.server_admin.error.is_some()
		{
			return None;
		}
		let needed = state.server_admin.guild != Some(guild)
			|| match page {
				Page::Applications => state
					.server_admin
					.access
					.applications
					.as_ref()
					.is_none_or(|rows| rows.guild != guild || rows.status != self.status),
				Page::Safety | Page::Access => state.server_admin.access.settings.is_none(),
			};
		if !needed {
			return None;
		}
		state.request_server_admin(
			guild,
			server_admin::Action::Access(match page {
				Page::Applications => Action::Applications {
					status: self.status,
					before: None,
				},
				_ => Action::Settings,
			}),
		)
	}
	pub fn show(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		page: Page,
		commands: &mut Vec<Command>,
	) {
		self.scope(state, guild);
		if !Self::allowed(state, guild, page) {
			self.confirmation = None;
			self.reason.clear();
			self.transfer_name.clear();
			self.recipient.clear();
			dialog::notice(ui, dialog::Level::Warning, "server-access-no-permission");
			return;
		}
		if self.submitted && !state.server_admin.pending {
			self.submitted = false;
			if state.server_admin.error.is_none() {
				self.confirmation = None;
				self.reason.clear();
				if !self.preserve_configuration {
					self.baseline = None;
					self.draft = None;
				}
				self.transfer_name.clear();
			}
		}
		if page == Page::Applications
			&& !state.server_admin.pending
			&& let Some(request) = self.open_interview.take()
			&& state.server_admin.guild == Some(guild)
			&& state.server_admin.error.is_none()
			&& let Some(channel) = state.server_admin.access.interview
			&& state
				.server_admin
				.access
				.detail
				.as_ref()
				.is_some_and(|row| {
					row.guild == guild && row.id == request && row.interview == Some(channel)
				}) && state
			.channel(channel)
			.is_some_and(|row| row.guild.is_none() && row.kind == 3)
			&& state.can_view(channel)
		{
			self.opened_channel = Some(channel);
		}
		if matches!(self.confirmation,Some(Confirmation::Decision{request,..}) if state.server_admin.access.removed_application==Some(request))
			|| matches!(self.confirmation,Some(Confirmation::Transfer{..}) if !state.owns_guild(guild))
		{
			self.confirmation = None;
			self.reason.clear();
			self.transfer_name.clear();
		}
		let available = !state.server_admin.pending && (state.demo || state.gateway_connected);
		let mut action = None;
		if page == Page::Safety {
			ui.horizontal(|ui| {
				if ui
					.add_enabled_ui(available, |ui| {
						design::button(ui, "server-access-reload", design::ButtonKind::Outline)
					})
					.inner
					.clicked()
				{
					action = Some(Action::Settings);
				}
			});
		} else {
			design::page_header(
				ui,
				match page {
					Page::Applications => "server-access-heading-applications",
					Page::Safety => "server-access-heading-safety",
					Page::Access => "server-access-heading-access",
				},
				None,
				|ui| {
					if ui
						.add_enabled_ui(available, |ui| {
							design::button(ui, "server-access-reload", design::ButtonKind::Outline)
						})
						.inner
						.clicked()
					{
						action = Some(if page == Page::Applications {
							Action::Applications {
								status: self.status,
								before: None,
							}
						} else {
							Action::Settings
						});
					}
				},
			);
		}
		if state.server_admin.pending {
			ui.add(crate::design::Busy::new());
		}
		if let Some(error) = self.error.or(state.server_admin.error) {
			dialog::notice(ui, dialog::Level::Error, error);
		}
		match page {
			Page::Applications => self.applications(ui, state, guild, available, &mut action),
			Page::Safety => self.safety(ui, state, guild, available, &mut action),
			Page::Access => self.access(ui, state, guild, available, &mut action),
		}
		if let Some(action) = action {
			self.dispatch(state, guild, action, commands);
		}
	}
	fn dispatch(
		&mut self,
		state: &mut State,
		guild: Id,
		action: Action,
		commands: &mut Vec<Command>,
	) {
		let write = action.write();
		let preserve_configuration = !matches!(action, Action::Configure { .. });
		let interview = match &action {
			Action::Interview { request } => Some(*request),
			_ => None,
		};
		if let Some(command) =
			state.request_server_admin(guild, server_admin::Action::Access(action))
		{
			commands.push(command);
			self.submitted = write;
			self.preserve_configuration = preserve_configuration;
			self.open_interview = interview;
			self.error = None;
		} else {
			self.error = Some("server-access-action-unavailable");
		}
	}
	pub fn overlays(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		guild: Id,
		page: Page,
		commands: &mut Vec<Command>,
	) {
		if self.scope != Some((state.generation, guild)) || !Self::allowed(state, guild, page) {
			self.confirmation = None;
			self.reason.clear();
			self.transfer_name.clear();
			return;
		}
		let available = !state.server_admin.pending && (state.demo || state.gateway_connected);
		let mut action = None;
		self.confirm(ctx, state, guild, available, &mut action);
		if let Some(action) = action {
			self.dispatch(state, guild, action, commands);
		}
	}
	fn applications(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		guild: Id,
		available: bool,
		action: &mut Option<Action>,
	) {
		if state.server_admin.access.applications_changed {
			dialog::notice(
				ui,
				dialog::Level::Info,
				"server-access-applications-changed",
			);
		}
		if self.selected == state.server_admin.access.removed_application && self.selected.is_some()
		{
			ui.weak(crate::i18n::translate("server-access-application-removed"));
			self.selected = None;
		}
		let before = self.status;
		ui.add_enabled_ui(available, |ui| {
			ui.horizontal_wrapped(|ui| {
				for status in [Status::Pending, Status::Approved, Status::Rejected] {
					ui.selectable_value(&mut self.status, status, status_label(status));
				}
			});
		});
		if before != self.status {
			self.selected = None;
			self.reason.clear();
			*action = Some(Action::Applications {
				status: self.status,
				before: None,
			});
		}
		let Some(page) = state
			.server_admin
			.access
			.applications
			.as_ref()
			.filter(|v| v.guild == guild && v.status == self.status)
		else {
			if !state.server_admin.pending && action.is_none() {
				ui.weak(crate::i18n::translate(
					"server-access-applications-not-loaded",
				));
			}
			return;
		};
		if let Some(total) = page.total {
			let key = match page.status {
				Status::Pending => "server-access-applications-count-pending",
				Status::Approved => "server-access-applications-count-approved",
				Status::Rejected => "server-access-applications-count-rejected",
			};
			ui.weak(crate::i18n::translate_count(
				key,
				usize::try_from(total).unwrap_or(usize::MAX),
				&[],
			));
		}
		if page.items.is_empty() {
			ui.label(crate::i18n::translate("server-access-applications-empty"));
		}
		egui::ScrollArea::vertical()
			.id_salt("application-rows")
			.max_height(300.0)
			.show_rows(ui, 48.0, page.items.len(), |ui, range| {
				for row in &page.items[range] {
					let name = row
						.user
						.as_ref()
						.map(|u| u.name.clone())
						.unwrap_or_else(|| {
							crate::i18n::translate_args(
								"server-access-user-fallback",
								&[("id", &row.user_id.to_string())],
							)
						});
					let response = ui.add_enabled(
						available,
						egui::Button::new(())
							.left_text(format!("{name}\n{}", date(Some(row.created_at))))
							.selected(self.selected == Some(row.id))
							.frame_when_inactive(false)
							.corner_radius(8)
							.min_size(egui::vec2(ui.available_width(), 44.0)),
					);
					if response.clicked() {
						self.selected = Some(row.id);
						self.reason.clear();
						*action = Some(Action::Application(row.id));
					}
				}
			});
		if let Some(before) = page.next
			&& ui
				.add_enabled_ui(available, |ui| {
					design::button(
						ui,
						"server-access-older-applications",
						design::ButtonKind::Outline,
					)
				})
				.inner
				.clicked()
		{
			*action = Some(Action::Applications {
				status: self.status,
				before: Some(before),
			});
			self.selected = None;
		}
		let Some(row) = self.selected.and_then(|id| {
			state
				.server_admin
				.access
				.detail
				.as_ref()
				.filter(|v| v.id == id && v.guild == guild && v.status == self.status)
		}) else {
			return;
		};
		ui.separator();
		if let Some(user) = &row.user {
			ui.strong(&user.name);
			if let Some(username) = &user.username {
				ui.weak(format!("@{username}"));
			}
		}
		ui.label(crate::i18n::translate_args(
			"server-access-application-submitted",
			&[
				("status", &status_label(row.status)),
				("date", &date(Some(row.created_at))),
			],
		));
		ui.weak(crate::i18n::translate_args(
			"server-access-account-created",
			&[("date", &snowflake_date(row.user_id))],
		));
		if row.answers.is_empty() {
			ui.weak(crate::i18n::translate("server-access-no-answers"));
		}
		for answer in &row.answers {
			ui.strong(&answer.label);
			ui.label(&answer.answer);
			ui.add_space(8.0);
		}
		if let Some(reason) = &row.reason {
			ui.label(crate::i18n::translate_args(
				"server-access-rejection-reason",
				&[("reason", reason)],
			));
		}
		if let Some(moderator) = &row.moderator {
			ui.weak(crate::i18n::translate_args(
				"server-access-reviewed-by",
				&[
					("moderator", &moderator.name),
					("date", &date(row.reviewed_at)),
				],
			));
		}
		ui.add_enabled_ui(
			available
				&& !state.server_admin.needs_refresh
				&& !state.server_admin.access.applications_changed,
			|ui| {
				ui.horizontal_wrapped(|ui| {
					if row.status == Status::Pending {
						if design::button(ui, "server-access-approve", design::ButtonKind::Primary)
							.clicked()
						{
							self.confirmation = Some(Confirmation::Decision {
								request: row.id,
								status: Status::Approved,
							});
						}
						if design::button(ui, "server-access-reject", design::ButtonKind::Danger)
							.clicked()
						{
							self.confirmation = Some(Confirmation::Decision {
								request: row.id,
								status: Status::Rejected,
							});
						}
						if design::button(
							ui,
							if row.interview.is_some() {
								"server-access-open-interview"
							} else {
								"server-access-create-interview"
							},
							design::ButtonKind::Outline,
						)
						.clicked()
						{
							*action = Some(Action::Interview { request: row.id });
						}
					}
					if design::button(
						ui,
						"server-access-reload-application",
						design::ButtonKind::Outline,
					)
					.clicked()
					{
						*action = Some(Action::Application(row.id));
					}
				});
			},
		);
		ui.weak(crate::i18n::translate("server-access-interview-note"));
	}
	fn safety(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		guild: Id,
		available: bool,
		action: &mut Option<Action>,
	) {
		let Some(settings) = state
			.server_admin
			.access
			.settings
			.as_ref()
			.filter(|v| v.guild == guild)
		else {
			return;
		};
		let now = time::OffsetDateTime::now_utc().unix_timestamp_nanos();
		if self.revision != state.server_admin.access.revision {
			self.revision = state.server_admin.access.revision;
			self.change_invite_expiry = false;
			self.change_dm_expiry = false;
			self.invites = None;
			self.dms = None;
		}
		if settings
			.features
			.iter()
			.any(|v| v == model::server_invites::PAUSED_FEATURE)
		{
			dialog::notice(ui, dialog::Level::Info, "server-access-invites-also-paused");
		}
		let Some(before) = settings.incident else {
			ui.weak(crate::i18n::translate("server-access-incident-unavailable"));
			return;
		};
		if let Some(at) = settings.raid_detected_at {
			dialog::notice(
				ui,
				dialog::Level::Warning,
				&crate::i18n::translate_args(
					"server-access-raid-detected",
					&[("date", &date(Some(at)))],
				),
			);
		}
		if let Some(at) = settings.dm_spam_detected_at {
			dialog::notice(
				ui,
				dialog::Level::Warning,
				&crate::i18n::translate_args(
					"server-access-dm-spam-detected",
					&[("date", &date(Some(at)))],
				),
			);
		}
		for (label_key, until) in [
			("server-access-invitations", before.invites_until),
			("server-access-non-friend-dms-full", before.dms_until),
		] {
			let label = crate::i18n::translate(label_key);
			ui.label(match until.filter(|v| *v > now) {
				Some(v) => crate::i18n::translate_args(
					"server-access-status-paused-until",
					&[("label", &label), ("date", &date(Some(v)))],
				),
				None => crate::i18n::translate_args(
					"server-access-status-not-paused",
					&[("label", &label)],
				),
			});
		}
		ui.add_enabled_ui(available && !state.server_admin.needs_refresh, |ui| {
			let invites_active = before.invites_until.is_some_and(|at| at > now);
			let dms_active = before.dms_until.is_some_and(|at| at > now);
			let mut invites = self.invites.unwrap_or(invites_active);
			let mut dms = self.dms.unwrap_or(dms_active);
			if design::switch(ui, "server-access-pause-invitations", None, &mut invites).changed() {
				self.invites = (invites != invites_active).then_some(invites);
				self.change_invite_expiry = false;
			}
			if design::switch(ui, "server-access-pause-dms", None, &mut dms).changed() {
				self.dms = (dms != dms_active).then_some(dms);
				self.change_dm_expiry = false;
			}
			if invites && invites_active {
				design::switch(
					ui,
					"safety-change-invite-expiry",
					None,
					&mut self.change_invite_expiry,
				);
			}
			if dms && dms_active {
				design::switch(
					ui,
					"safety-change-dm-expiry",
					None,
					&mut self.change_dm_expiry,
				);
			}
			crate::design::hint(ui, "safety-duration-scope");
			egui::ComboBox::from_id_salt("incident-duration")
				.selected_text(duration(self.duration))
				.show_ui(ui, |ui| {
					for seconds in [900, 3600, 14400, 86400] {
						ui.selectable_value(&mut self.duration, seconds, duration(seconds));
					}
				});
			if design::button(
				ui,
				"server-access-apply-security-actions",
				design::ButtonKind::Primary,
			)
			.clicked()
			{
				let until = now + i128::from(self.duration) * 1_000_000_000;
				let after = Incident {
					invites_until: incident_choice(
						before.invites_until,
						self.invites,
						self.change_invite_expiry,
						now,
						until,
					),
					dms_until: incident_choice(
						before.dms_until,
						self.dms,
						self.change_dm_expiry,
						now,
						until,
					),
				};
				if after != active_incident(before, now) {
					self.confirmation = Some(Confirmation::Incident { before, after });
				}
			}
			ui.horizontal_wrapped(|ui| {
				if before.invites_until.is_some_and(|v| v > now)
					&& design::button(
						ui,
						"server-access-resume-invitations-now",
						design::ButtonKind::Outline,
					)
					.clicked()
				{
					self.confirmation = Some(Confirmation::Incident {
						before,
						after: resume_incident(before, true, false, now),
					});
				}
				if before.dms_until.is_some_and(|v| v > now)
					&& design::button(
						ui,
						"server-access-resume-dms-now",
						design::ButtonKind::Outline,
					)
					.clicked()
				{
					self.confirmation = Some(Confirmation::Incident {
						before,
						after: resume_incident(before, false, true, now),
					});
				}
				if before.active(now)
					&& design::button(
						ui,
						"server-access-resume-both-now",
						design::ButtonKind::Outline,
					)
					.clicked()
				{
					self.confirmation = Some(Confirmation::Incident {
						before,
						after: Incident::default(),
					});
				}
			});
		});
		ui.separator();
		ui.strong(crate::i18n::translate(
			"server-access-moderator-verification",
		));
		ui.label(crate::i18n::translate(if settings.mfa_level == 1 {
			"server-access-mfa-required-desc"
		} else {
			"server-access-mfa-not-required-desc"
		}));
		if state.owns_guild(guild) {
			if ui
				.add_enabled_ui(available && !state.server_admin.needs_refresh, |ui| {
					design::button(
						ui,
						if settings.mfa_level == 1 {
							"server-access-remove-mfa"
						} else {
							"server-access-require-mfa"
						},
						if settings.mfa_level == 1 {
							design::ButtonKind::Danger
						} else {
							design::ButtonKind::Outline
						},
					)
				})
				.inner
				.clicked()
			{
				self.confirmation = Some(Confirmation::Mfa {
					before: settings.mfa_level,
					after: 1 - settings.mfa_level,
				});
			}
		} else {
			ui.weak(crate::i18n::translate("server-access-owner-only-mfa"));
		}
		let _ = action;
	}
	fn access(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		guild: Id,
		available: bool,
		action: &mut Option<Action>,
	) {
		let Some(settings) = state
			.server_admin
			.access
			.settings
			.as_ref()
			.filter(|v| v.guild == guild)
		else {
			return;
		};
		if self.baseline.is_none() || self.draft == self.baseline {
			self.baseline = Some(settings.configuration);
			self.draft = self.baseline;
		}
		let before = self.baseline.unwrap_or_default();
		let mut after = self.draft.unwrap_or(before);
		let conflicted = settings.configuration != before;
		if conflicted {
			dialog::notice(ui, dialog::Level::Warning, "server-access-conflict-notice");
			ui.add_enabled_ui(available && !state.server_admin.needs_refresh, |ui| {
				ui.horizontal_wrapped(|ui| {
					if design::button(
						ui,
						"server-access-reapply-changes",
						design::ButtonKind::Outline,
					)
					.clicked()
					{
						self.baseline = Some(settings.configuration);
						self.draft =
							Some(reapply_configuration(before, after, settings.configuration));
					}
					if design::button(
						ui,
						"server-access-use-current-settings",
						design::ButtonKind::Neutral,
					)
					.clicked()
					{
						self.baseline = Some(settings.configuration);
						self.draft = self.baseline;
					}
				});
			});
		}
		ui.add_enabled_ui(available && !state.server_admin.needs_refresh, |ui| {
			design::switch(
				ui,
				"server-access-enable-community",
				None,
				&mut after.community,
			);
			channel_picker(
				ui,
				state,
				guild,
				"server-access-rules-channel",
				&mut after.rules,
			);
			channel_picker(
				ui,
				state,
				guild,
				"server-access-updates-channel",
				&mut after.updates,
			);
			channel_picker(
				ui,
				state,
				guild,
				"server-access-alerts-channel",
				&mut after.alerts,
			);
		});
		// Conflict choices above replace the draft; do not overwrite that choice
		// with this frame's old values.
		if self.baseline == Some(before) {
			self.draft = Some(after);
		}
		let prerequisites =
			!after.community || settings.verification_level >= 1 && settings.content_filter == 2;
		if !prerequisites {
			ui.colored_label(
				design::palette(ui).danger,
				crate::i18n::translate("server-access-community-prerequisites"),
			);
			if ui
				.add_enabled_ui(available, |ui| {
					design::button(ui, "access-fix-prerequisites", design::ButtonKind::Outline)
				})
				.inner
				.clicked()
			{
				self.open_safety_requirements = true;
			}
		}
		if before != after {
			ui.horizontal_wrapped(|ui| {
				if ui
					.add_enabled_ui(
						available
							&& !state.server_admin.needs_refresh
							&& !conflicted && after.valid()
							&& prerequisites && state.server_admin_action_allowed(
							guild,
							&server_admin::Action::Access(Action::Configure { before, after }),
						),
						|ui| {
							design::button(
								ui,
								"server-access-save-changes",
								design::ButtonKind::Primary,
							)
						},
					)
					.inner
					.clicked()
				{
					*action = Some(Action::Configure { before, after });
				}
				if ui
					.add_enabled_ui(available, |ui| {
						design::button(ui, "server-access-reset", design::ButtonKind::Neutral)
					})
					.inner
					.clicked()
				{
					self.draft = Some(before);
				}
			});
		}
		if !state.owns_guild(guild) {
			return;
		}
		ui.separator();
		ui.heading(crate::i18n::translate("server-access-transfer-heading"));
		ui.weak(crate::i18n::translate("server-access-transfer-warning"));
		ui.add_enabled_ui(available && !state.server_admin.needs_refresh, |ui| {
			ui.horizontal_wrapped(|ui| {
				ui.label(crate::i18n::translate("server-access-new-owner-id"));
				ui.add(
					egui::TextEdit::singleline(&mut self.recipient)
						.char_limit(20)
						.desired_width(190.0),
				);
				if ui
					.add_enabled_ui(self.recipient.parse::<Id>().is_ok(), |ui| {
						design::button(
							ui,
							"server-access-verify-member",
							design::ButtonKind::Outline,
						)
					})
					.inner
					.clicked()
				{
					*action = self.recipient.parse().ok().map(Action::Recipient);
				}
			});
			if let Some(members) = &state.server_admin.members {
				egui::ComboBox::from_id_salt("owner-member")
					.selected_text(crate::i18n::translate("server-access-choose-loaded-member"))
					.show_ui(ui, |ui| {
						for member in &members.items {
							if member.user.id != settings.owner
								&& member.user.kind == model::AccountKind::Human
								&& ui.selectable_label(false, &member.user.name).clicked()
							{
								self.recipient = member.user.id.to_string();
								*action = Some(Action::Recipient(member.user.id));
							}
						}
					});
			}
			if let Some(member) = state
				.server_admin
				.access
				.recipient
				.as_ref()
				.filter(|v| self.recipient.parse::<Id>() == Ok(v.user.id))
			{
				ui.strong(crate::i18n::translate_args(
					"server-access-verified-member",
					&[("name", &member.user.name)],
				));
				if let Some(username) = &member.user.username {
					ui.weak(format!("@{username}"));
				}
				if design::button(
					ui,
					"server-access-transfer-action",
					design::ButtonKind::Danger,
				)
				.clicked()
				{
					self.transfer_name.clear();
					self.confirmation = Some(Confirmation::Transfer {
						owner: settings.owner,
						recipient: member.user.id,
					});
				}
			}
		});
	}
	fn confirm(
		&mut self,
		ctx: &egui::Context,
		state: &State,
		guild: Id,
		available: bool,
		action: &mut Option<Action>,
	) {
		let Some(confirmation) = self.confirmation.clone() else {
			return;
		};
		let mut dismiss = false;
		let response = dialog::Dialog::new(
			"access-confirmation",
			crate::i18n::translate("server-access-confirm-title"),
		)
		.width(420.0)
		.show(ctx, |body| {
			body.content(|ui| match &confirmation {
				Confirmation::Decision { request, status } => {
					let detail = state
						.server_admin
						.access
						.detail
						.as_ref()
						.filter(|row| row.guild == guild && row.id == *request);
					if let Some(user) = detail.and_then(|row| row.user.as_ref()) {
						ui.strong(&user.name);
						if let Some(handle) = &user.username {
							ui.label(format!("@{handle}"));
						}
					}
					let target = detail.map_or_else(
						|| {
							crate::i18n::translate_args(
								"access-confirm-application-id",
								&[("id", &request.to_string())],
							)
						},
						|row| {
							crate::i18n::translate_args(
								"moderation-confirm-target",
								&[("id", &row.user_id.to_string())],
							)
						},
					);
					ui.weak(target);
					ui.label(crate::i18n::translate(if *status == Status::Approved {
						"server-access-confirm-approve"
					} else {
						"server-access-confirm-reject"
					}));
					if *status == Status::Rejected {
						ui.label(crate::i18n::translate("server-access-reason-optional"));
						ui.add(
							egui::TextEdit::multiline(&mut self.reason)
								.char_limit(160)
								.desired_rows(3),
						);
					}
				}
				Confirmation::Incident { before, after } => {
					let before = active_incident(
						*before,
						time::OffsetDateTime::now_utc().unix_timestamp_nanos(),
					);
					ui.label(crate::i18n::translate("server-access-confirm-incident"));
					ui.label(crate::i18n::translate_args(
						"server-access-confirm-invitations",
						&[(
							"change",
							&incident_change(before.invites_until, after.invites_until),
						)],
					));
					ui.label(crate::i18n::translate_args(
						"server-access-confirm-non-friend-dms",
						&[("change", &incident_change(before.dms_until, after.dms_until))],
					));
				}
				Confirmation::Mfa { after, .. } => {
					ui.label(crate::i18n::translate(if *after == 1 {
						"server-access-confirm-require-mfa"
					} else {
						"server-access-confirm-remove-mfa"
					}));
				}
				Confirmation::Transfer { recipient, .. } => {
					if let Some(server) = state.guild(guild) {
						ui.strong(&server.name);
					}
					if let Some(member) = state
						.server_admin
						.access
						.recipient
						.as_ref()
						.filter(|member| member.user.id == *recipient)
					{
						ui.label(&member.user.name);
						if let Some(handle) = &member.user.username {
							ui.label(format!("@{handle}"));
						}
					}
					ui.weak(crate::i18n::translate_args(
						"moderation-confirm-target",
						&[("id", &recipient.to_string())],
					));
					dialog::hint(ui, "access-confirm-transfer-impact");
					ui.label(crate::i18n::translate("server-access-confirm-type-name"));
					ui.add(egui::TextEdit::singleline(&mut self.transfer_name).char_limit(100));
				}
			});
			body.footer(|ui| {
				let ready = available
					&& !state.server_admin.needs_refresh
					&& !self.submitted
					&& (!matches!(confirmation, Confirmation::Decision { .. })
						|| !state.server_admin.access.applications_changed);
				let incident_ready = !matches!(confirmation, Confirmation::Incident { before, after }
					if !state.server_admin_action_allowed(guild, &server_admin::Action::Access(Action::Incident { before, after })));
				if !incident_ready {
					design::hint(ui, "access-incident-review-again");
				}
				let name_matches = !matches!(confirmation, Confirmation::Transfer { .. })
					|| state
						.guild(guild)
						.is_some_and(|g| g.name == self.transfer_name);
				let destructive = matches!(
					confirmation,
					Confirmation::Decision {
						status: Status::Rejected,
						..
					} | Confirmation::Mfa { after: 0, .. }
						| Confirmation::Transfer { .. }
				);
				let action_key = match &confirmation {
					Confirmation::Decision {
						status: Status::Approved,
						..
					} => "server-access-approve",
					Confirmation::Decision {
						status: Status::Rejected,
						..
					} => "server-access-reject",
					Confirmation::Mfa { after: 0, .. } => "server-access-remove-mfa",
					Confirmation::Mfa { .. } => "server-access-require-mfa",
					Confirmation::Transfer { .. } => "server-access-transfer-heading",
					Confirmation::Incident { .. } => "server-access-save-changes",
					_ => "server-access-confirm",
				};
				if ui
					.add_enabled_ui(ready && name_matches && incident_ready, |ui| {
						dialog::action(
							ui,
							action_key,
							if destructive {
								dialog::Action::Danger
							} else {
								dialog::Action::Primary
							},
						)
					})
					.inner
					.clicked()
				{
					*action = Some(match confirmation.clone() {
						Confirmation::Decision { request, status } => Action::Decide {
							request,
							status,
							reason: if status == Status::Rejected {
								self.reason.trim().to_owned()
							} else {
								String::new()
							},
						},
						Confirmation::Incident { before, after } => {
							Action::Incident { before, after }
						}
						Confirmation::Mfa { before, after } => Action::MfaLevel { before, after },
						Confirmation::Transfer { owner, recipient } => Action::Transfer {
							before_owner: owner,
							recipient,
						},
					});
				}
				if ui
					.add_enabled_ui(!self.submitted, |ui| {
						dialog::action(ui, "server-access-cancel", dialog::Action::Neutral)
					})
					.inner
					.clicked()
				{
					dismiss = true;
				}
			});
		});
		if response.close || dismiss {
			self.confirmation = None;
			self.reason.clear();
			self.transfer_name.clear();
		}
	}
	pub fn banner(ui: &mut egui::Ui, state: &State, guild: Id) -> bool {
		let Some(incident) = state.guild_incident(guild) else {
			return false;
		};
		let now = time::OffsetDateTime::now_utc().unix_timestamp_nanos();
		if !incident.active(now) {
			return false;
		}
		let mut review = false;
		egui::Frame::new()
			.fill(design::palette(ui).raised)
			.inner_margin(10)
			.corner_radius(design::RADIUS_OVERLAY)
			.show(ui, |ui| {
				ui.horizontal_wrapped(|ui| {
					for (key, until) in [
						(
							"server-access-banner-invitations-paused",
							incident.invites_until,
						),
						("server-access-banner-dms-paused", incident.dms_until),
					] {
						if let Some(until) = until.filter(|until| *until > now) {
							ui.label(crate::i18n::translate_args(
								key,
								&[("date", &date(Some(until)))],
							));
						}
					}
					if state.can_manage_guild(guild)
						&& design::button(
							ui,
							"server-access-review-security-actions",
							design::ButtonKind::Outline,
						)
						.clicked()
					{
						review = true;
					}
				});
			});
		if let Some(next) = [incident.invites_until, incident.dms_until]
			.into_iter()
			.flatten()
			.filter(|at| *at > now)
			.min()
		{
			ui.ctx()
				.request_repaint_after(std::time::Duration::from_nanos(
					(next - now).min(u64::MAX as i128) as u64,
				));
		}
		review
	}
}
fn active_incident(incident: Incident, now: i128) -> Incident {
	Incident {
		invites_until: incident.invites_until.filter(|at| *at > now),
		dms_until: incident.dms_until.filter(|at| *at > now),
	}
}

fn incident_choice(
	before: Option<i128>,
	edit: Option<bool>,
	length: bool,
	now: i128,
	until: i128,
) -> Option<i128> {
	let active = before.filter(|at| *at > now);
	if edit.is_none() && (!length || active.is_none()) {
		return active;
	}
	edited_expiry(active, edit.unwrap_or(true), length, now, until)
}

#[test]
fn untouched_pause_never_renews_on_expiry() {
	assert_eq!(incident_choice(Some(110), None, false, 120, 200), None);
	assert_eq!(incident_choice(Some(110), None, true, 120, 200), None);
	assert_eq!(
		incident_choice(None, Some(true), false, 120, 200),
		Some(200)
	);
}

fn edited_expiry(
	before: Option<i128>,
	paused: bool,
	change_expiry: bool,
	now: i128,
	until: i128,
) -> Option<i128> {
	if !paused {
		return None;
	}
	Some(
		before
			.filter(|at| *at > now && !change_expiry)
			.unwrap_or(until),
	)
}

fn incident_change(before: Option<i128>, after: Option<i128>) -> String {
	use crate::i18n::{translate, translate_args};
	match (before, after) {
		(Some(old), Some(at)) if old == at => {
			translate_args("safety-unchanged-until", &[("expiry", &date(Some(at)))])
		}
		(Some(_), Some(at)) => {
			translate_args("safety-change-until", &[("expiry", &date(Some(at)))])
		}
		(None, Some(at)) => translate_args("safety-pause-until", &[("expiry", &date(Some(at)))]),
		(Some(_), None) => translate("safety-resume-now"),
		(None, None) => translate("safety-unchanged-open"),
	}
}

#[cfg(test)]
#[test]
fn editing_one_pause_preserves_the_other_expiry() {
	assert_eq!(edited_expiry(Some(200), true, false, 100, 150), Some(200));
	assert_eq!(edited_expiry(Some(200), true, true, 100, 150), Some(150));
	assert_eq!(edited_expiry(None, true, false, 100, 150), Some(150));
	assert_eq!(edited_expiry(Some(200), false, false, 100, 150), None);
}

fn resume_incident(before: Incident, invitations: bool, dms: bool, now: i128) -> Incident {
	Incident {
		invites_until: before
			.invites_until
			.filter(|until| !invitations && *until > now),
		dms_until: before.dms_until.filter(|until| !dms && *until > now),
	}
}
fn reapply_configuration(
	before: Configuration,
	draft: Configuration,
	current: Configuration,
) -> Configuration {
	Configuration {
		community: if draft.community != before.community {
			draft.community
		} else {
			current.community
		},
		rules: if draft.rules != before.rules {
			draft.rules
		} else {
			current.rules
		},
		updates: if draft.updates != before.updates {
			draft.updates
		} else {
			current.updates
		},
		alerts: if draft.alerts != before.alerts {
			draft.alerts
		} else {
			current.alerts
		},
	}
}
fn channel_picker(
	ui: &mut egui::Ui,
	state: &State,
	guild: Id,
	label_key: &str,
	selected: &mut Option<Id>,
) {
	let name = selected
		.and_then(|id| state.channel(id))
		.map(|c| format!("#{}", c.name))
		.unwrap_or_else(|| {
			crate::i18n::translate(if selected.is_some() {
				"server-access-unavailable-channel"
			} else {
				"server-access-none"
			})
		});
	ui.label(crate::i18n::translate(label_key));
	egui::ComboBox::from_id_salt(("access-channel", label_key))
		.selected_text(name)
		.show_ui(ui, |ui| {
			ui.selectable_value(selected, None, crate::i18n::translate("server-access-none"));
			for channel in state.channels.iter().filter(|c| {
				c.guild == Some(guild) && matches!(c.kind, 0 | 5) && state.can_view(c.id)
			}) {
				ui.selectable_value(selected, Some(channel.id), format!("#{}", channel.name));
			}
		});
}
fn date(at: Option<i128>) -> String {
	at.and_then(|at| i64::try_from(at / 1_000_000_000).ok())
		.and_then(|at| local_time::discord_timestamp(at, b'f'))
		.unwrap_or_else(|| crate::i18n::translate("server-access-unknown"))
}
fn snowflake_date(id: Id) -> String {
	date(Some(
		i128::from((id.0 >> 22) + 1_420_070_400_000) * 1_000_000,
	))
}
fn status_label(status: Status) -> String {
	crate::i18n::translate(match status {
		Status::Pending => "server-access-status-pending",
		Status::Approved => "server-access-status-approved",
		Status::Rejected => "server-access-status-rejected",
	})
}
fn duration(seconds: u32) -> String {
	crate::i18n::translate(match seconds {
		900 => "server-access-duration-15m",
		14400 => "server-access-duration-4h",
		86400 => "server-access-duration-24h",
		_ => "server-access-duration-1h",
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn incident_resume_drops_expired_companion_without_renewing_it() {
		let before = Incident {
			invites_until: Some(200),
			dms_until: Some(50),
		};
		let after = resume_incident(before, true, false, 100);
		assert_eq!(after, Incident::default());
		assert!(after.writable(100));
		let before = Incident {
			invites_until: Some(50),
			dms_until: Some(200),
		};
		assert_eq!(
			resume_incident(before, false, true, 100),
			Incident::default()
		);
		let both_active = Incident {
			invites_until: Some(200),
			dms_until: Some(300),
		};
		assert_eq!(
			resume_incident(both_active, true, false, 100).dms_until,
			Some(300)
		);
	}
	#[test]
	fn explicit_draft_reapplication_keeps_unedited_remote_fields() {
		let before = Configuration {
			community: true,
			rules: Some(Id(1)),
			updates: Some(Id(2)),
			alerts: None,
		};
		let draft = Configuration {
			rules: Some(Id(3)),
			..before
		};
		let current = Configuration {
			updates: Some(Id(4)),
			alerts: Some(Id(5)),
			..before
		};
		assert_eq!(
			reapply_configuration(before, draft, current),
			Configuration {
				rules: Some(Id(3)),
				..current
			}
		);
	}
	#[test]
	fn applications_load_does_not_reuse_a_snapshot_from_another_tab() {
		let mut state = test_support::demo_state();
		let guild = state.guilds[0].id;
		let actor = state.user.as_ref().unwrap().id;
		let mut permissions = test_support::permission_snapshot(&state);
		permissions
			.guilds
			.iter_mut()
			.find(|row| row.id == guild)
			.unwrap()
			.owner = Some(actor);
		state.permissions.replace(permissions).unwrap();
		state.server_admin.guild = Some(guild);
		state.server_admin.access.applications = Some(model::server_access::Applications {
			guild,
			status: Status::Approved,
			items: vec![],
			total: Some(0),
			next: None,
		});
		let mut editor = AccessUi::default();
		assert!(matches!(editor.load(&mut state, guild, Page::Applications),
			Some(Command::ServerAdmin { guild: target, action, .. }) if target == guild
			&& matches!(*action, server_admin::Action::Access(Action::Applications { status: Status::Pending, before: None }))));
		assert!(editor.load(&mut state, guild, Page::Applications).is_none());
	}

	#[test]
	fn application_selection_and_confirmation_do_not_survive_an_account_generation_change() {
		let state = test_support::demo_state();
		let guild = state.guilds[0].id;
		let mut editor = AccessUi::default();
		editor.scope(&state, guild);
		editor.selected = Some(Id(10));
		editor.reason = "Private draft".into();
		editor.confirmation = Some(Confirmation::Decision {
			request: Id(10),
			status: Status::Rejected,
		});
		let mut next = state;
		next.generation = next.generation.wrapping_add(1);
		editor.scope(&next, guild);
		assert!(
			editor.selected.is_none() && editor.confirmation.is_none() && editor.reason.is_empty()
		);
	}
}
