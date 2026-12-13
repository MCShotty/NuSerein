//! Permission-aware integration cards and a single bounded webhook draft.
use crate::{avatars::Avatars, design, dialog, icons};
use client_core::{Command, State};
use egui::{RichText, Vec2};
use model::{
	Id, server_admin,
	server_integrations::{Action, Integration, Snapshot, Webhook},
};

const HELP: &str =
	"https://support.discord.com/hc/en-us/articles/360045093012-Server-Integrations-Page";
const FOLLOW_HELP: &str =
	"https://support.discord.com/hc/en-us/articles/360028384531-Channel-Following-FAQ";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Page {
	#[default]
	Overview,
	Webhooks,
	Follows,
	App(Id),
	Editor,
}
/// List destinations shared with Server Settings search, not channel settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ServerTab {
	Overview,
	Webhooks,
	Follows,
}
impl ServerTab {
	pub(super) fn allowed(self, state: &State, guild: Id) -> bool {
		match self {
			Self::Overview => state.can_open_integration_settings(guild),
			Self::Webhooks | Self::Follows => state.can_manage_guild_webhooks(guild),
		}
	}
}

#[derive(Clone, PartialEq, Eq)]
struct Draft {
	id: Option<Id>,
	name: String,
	channel: Option<Id>,
}
struct Deletion {
	action: Action,
	name: String,
}
#[derive(Default)]
pub(super) struct IntegrationsUi {
	command_permissions: crate::command_permissions::PermissionsUi,
	command_action: Option<model::command_permissions::Action>,
	avatar: model::Patch<String>,
	avatar_texture: Option<egui::TextureHandle>,
	avatar_pending: bool,
	avatar_requested: bool,
	avatar_request: u64,
	avatar_submitted: bool,
	page: Page,
	channel: Option<Id>,
	draft: Option<Draft>,
	baseline: Option<Draft>,
	submitted: bool,
	delete: Option<Deletion>,
	deleting: bool,
	error: Option<&'static str>,
	copy_requested: Option<Id>,
	copied: Option<Id>,
}
impl IntegrationsUi {
	pub fn take_avatar_request(&mut self) -> Option<(Option<Id>, u64)> {
		if !std::mem::take(&mut self.avatar_requested) {
			return None;
		}
		Some((self.draft.as_ref()?.id, self.avatar_request))
	}
	pub fn avatar_active(&self, webhook: Option<Id>, request: u64) -> bool {
		self.page == Page::Editor
			&& self.avatar_pending
			&& self.avatar_request == request
			&& self.draft.as_ref().is_some_and(|draft| draft.id == webhook)
	}
	pub fn accept_avatar(
		&mut self,
		ctx: &egui::Context,
		webhook: Option<Id>,
		request: u64,
		result: Result<Option<(String, egui::ColorImage)>, &'static str>,
	) {
		if !self.avatar_active(webhook, request) {
			return;
		}
		self.avatar_pending = false;
		match result {
			Ok(Some((data, image)))
				if data.len() <= server_admin::MAX_IMAGE_URI
					&& data.starts_with("data:image/png;base64,")
					&& (1..=128).contains(&image.size[0])
					&& (1..=128).contains(&image.size[1])
					&& image.pixels.len() == image.size[0] * image.size[1] =>
			{
				self.avatar = model::Patch::Value(data);
				self.avatar_texture = Some(ctx.load_texture(
					"webhook-avatar-draft",
					image,
					egui::TextureOptions::LINEAR,
				));
			}
			Ok(None) => {}
			Ok(Some(_)) => self.error = Some("server-integrations-avatar-exceeds-limits"),
			Err(error) => self.error = Some(error),
		}
	}

	pub fn for_channel(channel: Id) -> Self {
		Self {
			channel: Some(channel),
			..Default::default()
		}
	}
	fn can_manage_webhooks(&self, state: &State, guild: Id) -> bool {
		self.channel.map_or_else(
			|| state.can_manage_guild_webhooks(guild),
			|channel| state.can_manage_webhook_channel(guild, channel),
		)
	}

	pub fn preview(&mut self, webhooks: bool) {
		self.page = if webhooks {
			Page::Webhooks
		} else {
			Page::Overview
		};
	}
	pub(super) fn open_server_tab(&mut self, state: &mut State, guild: Id, tab: ServerTab) -> bool {
		if self.channel.is_some()
			|| !tab.allowed(state, guild)
			|| self.has_changes()
			|| self.overlay_open()
			|| state.server_admin.saving
			|| state.server_settings.saving
		{
			return false;
		}
		let page = match tab {
			ServerTab::Overview => Page::Overview,
			ServerTab::Webhooks => Page::Webhooks,
			ServerTab::Follows => Page::Follows,
		};
		if self.page != page {
			self.page = page;
			self.draft = None;
			self.baseline = None;
			self.copy_requested = None;
			self.copied = None;
			state.clear_webhook_url();
		}
		true
	}
	pub fn has_changes(&self) -> bool {
		if self.command_permissions.has_changes()
			|| self.avatar_pending
			|| self.avatar_submitted
			|| !matches!(self.avatar, model::Patch::Absent)
		{
			return true;
		}
		self.draft != self.baseline || self.submitted
	}
	/// Overview and the webhook lists virtualize their own rows, so they own the page scroll.
	/// The editor form is short and scrolls with the settings content instead.
	pub fn scrolls_itself(&self) -> bool {
		matches!(self.page, Page::Overview | Page::Webhooks | Page::Follows)
	}
	pub fn overlay_open(&self) -> bool {
		self.delete.is_some()
	}
	pub fn sync(&mut self, state: &State, guild: Id) {
		if self.avatar_submitted && !state.server_admin.pending {
			self.avatar_submitted = false;
			if state.server_admin.error.is_none() {
				self.avatar = model::Patch::Absent;
				self.avatar_texture = None;
			}
		}
		if !self.channel.map_or_else(
			|| state.can_open_integration_settings(guild),
			|channel| state.can_manage_webhook_channel(guild, channel),
		) {
			*self = Self {
				channel: self.channel,
				..Default::default()
			};
			return;
		}
		if self.submitted && !state.server_admin.pending {
			self.submitted = false;
			if state.server_admin.error.is_none() {
				self.draft = None;
				self.baseline = None;
				self.avatar = model::Patch::Absent;
				self.avatar_texture = None;
				self.avatar_pending = false;
				self.page = Page::Webhooks;
			}
		}
		if self.deleting && !state.server_admin.pending {
			self.deleting = false;
			if state.server_admin.error.is_none() {
				if matches!(
					self.delete.as_ref().map(|d| &d.action),
					Some(Action::DeleteIntegration { .. })
				) {
					self.page = Page::Overview;
				}
				self.delete = None;
			}
		}
		if (!self.can_manage_webhooks(state, guild)
			&& matches!(self.page, Page::Webhooks | Page::Follows | Page::Editor))
			|| self
				.baseline
				.as_ref()
				.and_then(|draft| draft.channel)
				.is_some_and(|channel| !state.can_manage_webhook_channel(guild, channel))
		{
			self.page = Page::Overview;
			self.draft = None;
			self.baseline = None;
			self.delete = None;
		}
		if !state.can_manage_guild(guild) && matches!(self.page, Page::App(_)) {
			self.page = Page::Overview;
		}
		if self
			.delete
			.as_ref()
			.is_some_and(|d| !allowed(state, guild, &d.action))
		{
			self.delete = None;
		}
	}
	fn load_action(&self, state: &State, guild: Id) -> Action {
		Action::Load {
			channel: self.channel,
			integrations: self.channel.is_none() && state.can_manage_guild(guild),
			webhooks: self.can_manage_webhooks(state, guild),
		}
	}
	pub fn load(&mut self, state: &mut State, guild: Id) -> Option<Command> {
		if state.server_admin.pending || state.server_admin.error.is_some() {
			return None;
		}
		if state.server_admin.guild == Some(guild)
			&& state
				.server_admin
				.integrations
				.as_ref()
				.is_some_and(|snapshot| {
					snapshot.channel == self.channel
						&& (self.channel.is_some()
							|| !state.can_manage_guild(guild)
							|| snapshot.integrations.is_some())
						&& (!self.can_manage_webhooks(state, guild) || snapshot.webhooks.is_some())
				}) {
			return None;
		}
		state.request_server_admin(
			guild,
			server_admin::Action::Integrations(self.load_action(state, guild)),
		)
	}
	pub fn show(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		avatars: &mut Avatars,
		commands: &mut Vec<Command>,
	) {
		let previous_page = self.page;
		let mut action = None;
		ui.set_max_width(ui.available_width().min(720.0));
		if self.page != Page::Overview {
			let back = !self.has_changes();
			if ui
				.add_enabled_ui(back, |ui| {
					design::text_action(ui, "server-integrations-show-integrations")
				})
				.inner
				.clicked()
			{
				self.page = Page::Overview;
				self.draft = None;
				self.baseline = None;
			}
			ui.add_space(4.0);
		}
		let subtitle = match self.page {
			Page::Overview if self.channel.is_some() => Some(
				"server-integrations-overview-manage-webhooks-and-followed-channels-posting-to-this-channel",
			),
			Page::Overview => Some(
				"server-integrations-overview-customize-your-server-with-integrations-manage-webhooks-followed-channel",
			),
			Page::Webhooks => Some(
				"server-integrations-webhooks-send-updates-from-your-apps-and-services-to-a-channel",
			),
			Page::Follows => Some(
				"server-integrations-webhooks-posts-from-these-followed-channels-are-delivered-to-your-server",
			),
			Page::App(_) | Page::Editor => None,
		};
		let reload_enabled = !state.server_admin.pending && !self.submitted && !self.deleting;
		design::page_header(
			ui,
			match self.page {
				Page::Overview => "server-integrations-show-integrations-2",
				Page::Webhooks => "server-integrations-show-webhooks",
				Page::Follows => "server-integrations-show-channels-followed",
				Page::App(_) => "server-integrations-show-manage-integration",
				Page::Editor => {
					if self.draft.as_ref().is_some_and(|d| d.id.is_some()) {
						"server-integrations-show-edit-webhook"
					} else {
						"server-integrations-show-create-webhook"
					}
				}
			},
			subtitle,
			|ui| {
				if ui
					.add_enabled_ui(reload_enabled, |ui| {
						// Centred on the header buttons' baseline.
						egui::Frame::new()
							.inner_margin(egui::Margin {
								top: 5,
								..Default::default()
							})
							.show(ui, |ui| {
								design::text_action(ui, "server-integrations-show-reload")
							})
							.inner
					})
					.inner
					.on_hover_text(crate::i18n::translate(
						"server-integrations-show-reload-integrations",
					))
					.clicked()
				{
					action = Some(self.load_action(state, guild));
				}
			},
		);
		if let Some(error) = state.server_admin.error.or(self.error) {
			design::notice(ui, design::Level::Error, error);
		}
		if state.server_admin.needs_refresh {
			ui.weak(crate::i18n::translate(
				"server-integrations-show-reload-integrations-before-making-more-changes-your-draft-will-be",
			));
		}
		if state.server_admin.pending {
			ui.horizontal(|ui| {
				ui.add(crate::design::Busy::new());
				ui.weak(crate::i18n::translate_if_key(
					if state.server_admin.saving {
						"server-integrations-show-updating-integrations"
					} else {
						"server-integrations-show-loading-integrations"
					},
				));
			});
		}
		if self.page == Page::Editor {
			ui.add_enabled_ui(!state.server_admin.pending, |ui| {
				self.editor(ui, state, guild, avatars, &mut action);
			});
		} else if let Some(snapshot) = &state.server_admin.integrations
			&& snapshot.guild == guild
			&& snapshot.channel == self.channel
		{
			match self.page {
				Page::Overview => self.overview(ui, state, guild, snapshot, avatars),
				Page::Webhooks | Page::Follows => {
					self.webhooks(ui, state, guild, snapshot, avatars)
				}
				Page::App(id) => self.app(ui, state, guild, snapshot, id, avatars),
				Page::Editor => {}
			}
		}
		if self.page != previous_page {
			state.clear_webhook_url();
			self.copied = None;
		} else if let Some(url) = state.take_webhook_url(guild, self.channel) {
			self.copied = Some(url.webhook);
			ui.ctx().copy_text(url.expose().to_owned());
		}
		if let Some(webhook) = self.copy_requested.take()
			&& let Some(channel) = state
				.server_admin
				.integrations
				.as_ref()
				.and_then(|s| s.webhooks.as_ref())
				.and_then(|items| items.iter().find(|w| w.id == webhook))
				.and_then(|w| w.channel)
		{
			self.copied = None;
			action = Some(Action::CopyWebhookUrl {
				scope: self.channel,
				webhook,
				channel,
			});
		}
		if let Some(query) = self.command_permissions.take_member_search()
			&& let Some(channel) = state.selected.filter(|channel| {
				state.channel(*channel).and_then(|channel| channel.guild) == Some(guild)
			}) && let Some(command) = state.search_members(channel, &query, 0)
		{
			commands.push(command);
		}
		if let Some(action) = self.command_action.take() {
			if let Some(command) =
				state.request_server_admin(guild, server_admin::Action::CommandPermissions(action))
			{
				commands.push(command);
			} else {
				self.command_permissions.rejected();
			}
		}
		if let Some(action) = action {
			let avatar_write = matches!(action, Action::SetWebhookAvatar { .. });
			let saving = action.write();
			if let Some(command) =
				state.request_server_admin(guild, server_admin::Action::Integrations(action))
			{
				commands.push(command);
				if avatar_write {
					self.avatar_submitted = saving;
				} else {
					self.submitted = saving;
				}
				self.error = None;
			} else {
				self.error = Some("server-integrations-update-failed");
			}
		}
	}
	fn overview(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		guild: Id,
		snapshot: &Snapshot,
		avatars: &mut Avatars,
	) {
		ui.add_space(-12.0);
		ui.hyperlink_to(
			crate::i18n::translate(
				"server-integrations-overview-learn-more-about-managing-integrations",
			),
			HELP,
		);
		ui.add_space(20.0);
		if self.can_manage_webhooks(state, guild)
			&& let Some(webhooks) = &snapshot.webhooks
		{
			let followed = webhooks.iter().filter(|w| w.kind == 2).count();
			let webhook_count = webhooks.len() - followed;
			if summary_card(
				ui,
				icons::Icon::Link,
				&crate::i18n::translate("server-integrations-show-webhooks"),
				&crate::i18n::translate_args(
					if webhook_count == 1 {
						"server-integrations-count-one-webhook"
					} else {
						"server-integrations-count-many-webhooks"
					},
					&[("count", &webhook_count.to_string())],
				),
			) {
				self.page = Page::Webhooks;
			}
			ui.add_space(8.0);
			if summary_card(
				ui,
				icons::Icon::Threads,
				&crate::i18n::translate("server-integrations-show-channels-followed"),
				&crate::i18n::translate_args(
					if followed == 1 {
						"server-integrations-count-one-channel"
					} else {
						"server-integrations-count-many-channels"
					},
					&[("count", &followed.to_string())],
				),
			) {
				self.page = Page::Follows;
			}
			ui.add_space(24.0);
		}
		if self.channel.is_none()
			&& state.can_manage_guild(guild)
			&& let Some(integrations) = &snapshot.integrations
		{
			design::section(ui, "server-integrations-overview-bots-and-apps", None);
			if integrations.is_empty() {
				design::card(ui, |ui| {
					design::empty_state(
						ui,
						icons::Icon::Activities,
						"server-integrations-overview-no-integrations-in-this-server",
						"",
					);
				});
			}
			if integrations.len() == model::server_integrations::MAX_INTEGRATIONS {
				ui.weak(crate::i18n::translate(
					"server-integrations-overview-showing-the-first-50-integrations-returned-by-discord",
				));
			}
			let height = design::list_height(ui, 0.0);
			egui::ScrollArea::vertical()
				.id_salt("integration-apps")
				.max_height(height)
				.auto_shrink([false, true])
				.show_rows(ui, 112.0, integrations.len(), |ui, range| {
					for integration in &integrations[range] {
						let width = ui.available_width();
						let (rect, _) =
							ui.allocate_exact_size(Vec2::new(width, 112.0), egui::Sense::hover());
						ui.painter().rect_filled(
							rect.shrink2(Vec2::new(0.0, 6.0)),
							8,
							design::palette(ui).raised,
						);
						card_contents(
							ui,
							egui::UiBuilder::new()
								.id_salt(("integration-app", integration.id))
								.max_rect(rect.shrink2(Vec2::new(16.0, 18.0))),
							|ui| {
								ui.horizontal(|ui| {
									app_avatar(ui, integration, avatars, state.demo);
									let text_width = (ui.available_width() - 94.0).max(48.0);
									ui.allocate_ui_with_layout(
										Vec2::new(text_width, 76.0),
										egui::Layout::top_down(egui::Align::Min),
										|ui| {
											ui.set_width(text_width);
											ui.add(
												egui::Label::new(design::medium(
													ui,
													&integration.name,
													15.0,
												))
												.truncate(),
											)
											.on_hover_text(&integration.name);
											if let Some(user) = &integration.user {
												ui.add(
													egui::Label::new(
														RichText::new(format!(
															"{} {}",
															crate::i18n::translate(
																"server-integrations-overview-added-by"
															),
															user.name
														))
														.size(12.0),
													)
													.truncate(),
												);
											}
											ui.horizontal_wrapped(|ui| {
												chip(ui, &service_name(integration));
												if let Some(app) = &integration.application
													&& let Some(webhooks) = &snapshot.webhooks
												{
													let count = webhooks
														.iter()
														.filter(|w| {
															w.application_id == Some(app.id)
														})
														.count();
													if count > 0 {
														chip(
															ui,
															&crate::i18n::translate_args(
																if count == 1 {
																	"server-integrations-count-one-webhook"
																} else {
																	"server-integrations-count-many-webhooks"
																},
																&[("count", &count.to_string())],
															),
														);
													}
												}
											});
										},
									);
									if design::text_action(
										ui,
										&crate::i18n::translate(
											"server-integrations-overview-manage",
										),
									)
									.clicked()
									{
										self.page = Page::App(integration.id);
									}
								});
							},
						);
					}
				});
		}
	}
	fn webhooks(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		guild: Id,
		snapshot: &Snapshot,
		avatars: &mut Avatars,
	) {
		let follows = self.page == Page::Follows;
		if follows {
			ui.add_space(-12.0);
			ui.hyperlink_to(
				crate::i18n::translate(
					"server-integrations-webhooks-learn-more-about-following-channels",
				),
				FOLLOW_HELP,
			);
		} else {
			if let Some(channel) = self.channel.and_then(|id| state.channel(id)) {
				ui.label(format!(
					"{} #{}",
					crate::i18n::translate("server-integrations-webhooks-posting-to"),
					channel.name
				));
				ui.add_space(16.0);
			}
			if let Some(channel) = state.channels.iter().find(|c| {
				c.guild == Some(guild)
					&& self.channel.is_none_or(|id| c.id == id)
					&& matches!(c.kind, 0 | 5 | 15 | 16)
					&& state.can_manage_webhook_channel(guild, c.id)
			}) && primary(
				ui,
				"server-integrations-show-create-webhook",
				writable(state),
			)
			.clicked()
			{
				self.draft = Some(Draft {
					id: None,
					name: crate::i18n::translate("page-updates"),
					channel: Some(channel.id),
				});
				self.baseline = None;
				self.page = Page::Editor;
			}
		}
		ui.add_space(24.0);
		let Some(webhooks) = &snapshot.webhooks else {
			return;
		};
		let rows: Vec<_> = webhooks
			.iter()
			.filter(|w| (w.kind == 2) == follows)
			.collect();
		if rows.is_empty() {
			design::card(ui, |ui| {
				design::empty_state(
					ui,
					if follows {
						icons::Icon::Threads
					} else {
						icons::Icon::Link
					},
					if follows {
						"server-integrations-webhooks-no-channels-followed"
					} else {
						"server-integrations-webhooks-no-webhooks-yet"
					},
					"",
				);
			});
		}
		let row_height = if ui.available_width() < 460.0 {
			176.0
		} else {
			128.0
		};
		egui::ScrollArea::vertical()
			.id_salt(("integration-webhooks", follows))
			.max_height(design::list_height(ui, 0.0))
			.auto_shrink([false, true])
			.show_rows(ui, row_height, rows.len(), |ui, range| {
				for webhook in &rows[range] {
					let (rect, _) = ui.allocate_exact_size(
						Vec2::new(ui.available_width(), row_height),
						egui::Sense::hover(),
					);
					ui.painter().rect_filled(
						rect.shrink2(Vec2::new(0.0, 4.0)),
						8,
						design::palette(ui).raised,
					);
					card_contents(
						ui,
						egui::UiBuilder::new()
							.id_salt(("integration-webhook", webhook.id))
							.max_rect(rect.shrink2(Vec2::new(16.0, 16.0))),
						|ui| {
							webhook_identity(ui, state, webhook, avatars);
							ui.add_space(10.0);
							ui.horizontal_wrapped(|ui| {
								self.copy_button(ui, state, guild, webhook);
								if webhook.kind == 1
									&& webhook.channel.is_some_and(|id| {
										state.can_manage_webhook_channel(guild, id)
									}) && ui
									.add_enabled_ui(writable(state), |ui| {
										design::button(
											ui,
											&crate::i18n::translate(
												"server-integrations-webhooks-edit",
											),
											design::ButtonKind::Outline,
										)
									})
									.inner
									.clicked()
								{
									let draft = Draft {
										id: Some(webhook.id),
										name: webhook.name.clone().unwrap_or_default(),
										channel: webhook.channel,
									};
									self.baseline = Some(draft.clone());
									self.draft = Some(draft);
									self.page = Page::Editor;
								}
								let action = Action::DeleteWebhook {
									scope: self.channel,
									webhook: webhook.id,
								};
								if allowed(state, guild, &action)
									&& ui
										.add_enabled_ui(writable(state), |ui| {
											design::button(
												ui,
												&crate::i18n::translate(if follows {
													"server-integrations-webhooks-unfollow"
												} else {
													"server-integrations-webhooks-delete"
												}),
												design::ButtonKind::Danger,
											)
										})
										.inner
										.clicked()
								{
									self.delete = Some(Deletion {
										action,
										name: webhook_name(webhook),
									});
								}
							});
						},
					);
				}
			});
	}
	fn copy_button(&mut self, ui: &mut egui::Ui, state: &State, guild: Id, webhook: &Webhook) {
		let Some(channel) = webhook.channel else {
			return;
		};
		let action = Action::CopyWebhookUrl {
			scope: self.channel,
			webhook: webhook.id,
			channel,
		};
		let hide_personal = crate::streamer_mode::hiding_personal(ui.ctx());
		if webhook.kind == 1
			&& allowed(state, guild, &action)
			&& ui
				.add_enabled_ui(writable(state) && !hide_personal, |ui| {
					let button = design::button(
						ui,
						&crate::i18n::translate(if hide_personal {
							"streamer-mode-hidden-personal"
						} else if self.copied == Some(webhook.id) {
							"server-integrations-copy-button-copied"
						} else {
							"server-integrations-copy-button-copy-webhook-url"
						}),
						design::ButtonKind::Outline,
					);
					if hide_personal {
						button.on_disabled_hover_text(crate::i18n::translate(
							"streamer-mode-hidden-personal",
						))
					} else {
						button
					}
				})
				.inner
				.clicked()
		{
			self.copy_requested = Some(webhook.id);
		}
	}

	fn app(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		guild: Id,
		snapshot: &Snapshot,
		id: Id,
		avatars: &mut Avatars,
	) {
		let Some(integration) = snapshot
			.integrations
			.as_ref()
			.and_then(|items| items.iter().find(|i| i.id == id))
		else {
			ui.weak(crate::i18n::translate(
				"server-integrations-app-this-integration-is-no-longer-available",
			));
			return;
		};
		ui.horizontal(|ui| {
			app_avatar(ui, integration, avatars, state.demo);
			ui.label(design::semibold(ui, &integration.name, 20.0));
		});
		ui.add_space(16.0);
		if let Some(app) = &integration.application
			&& !app.description.is_empty()
		{
			ui.label(&app.description);
		}
		ui.label(format!(
			"{}: {}",
			crate::i18n::translate("server-integrations-app-service"),
			service_name(integration)
		));
		ui.label(crate::i18n::translate_if_key(
			&(if integration.enabled {
				crate::i18n::translate("server-integrations-app-enabled")
			} else {
				crate::i18n::translate("server-integrations-app-disabled")
			}),
		));
		if let Some(user) = &integration.user {
			ui.horizontal(|ui| {
				avatars.show(ui, user, 24.0, state.demo);
				ui.label(format!(
					"{} {}",
					crate::i18n::translate("server-integrations-app-added-by"),
					user.name
				));
			});
		}
		if let Some(app) = &integration.application {
			self.command_action = self.command_permissions.show(ui, state, guild, app.id);
		}
		design::divider(ui);
		if let Some(app) = &integration.application
			&& let Some(webhooks) = &snapshot.webhooks
		{
			let count = webhooks
				.iter()
				.filter(|w| w.application_id == Some(app.id))
				.count();
			if count > 0
				&& summary_card(
					ui,
					icons::Icon::Link,
					&crate::i18n::translate("server-integrations-show-webhooks"),
					&crate::i18n::translate_args(
						if count == 1 {
							"server-integrations-count-one-linked-webhook"
						} else {
							"server-integrations-count-many-linked-webhooks"
						},
						&[("count", &count.to_string())],
					),
				) {
				self.page = Page::Webhooks;
			}
		}
		let action = Action::DeleteIntegration { integration: id };
		if allowed(state, guild, &action) {
			ui.add_space(24.0);
			if ui
				.add_enabled_ui(writable(state), |ui| {
					design::button(
						ui,
						&crate::i18n::translate("server-integrations-app-remove-integration"),
						design::ButtonKind::Danger,
					)
				})
				.inner
				.clicked()
			{
				self.delete = Some(Deletion {
					action,
					name: integration.name.clone(),
				});
			}
		}
	}
	fn editor(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		guild: Id,
		avatars: &mut Avatars,
		action: &mut Option<Action>,
	) {
		if let Some(webhook) = self.draft.as_ref().and_then(|d| d.id).and_then(|id| {
			state
				.server_admin
				.integrations
				.as_ref()?
				.webhooks
				.as_ref()?
				.iter()
				.find(|w| w.id == id)
		}) {
			webhook_identity(ui, state, webhook, avatars);
			ui.add_space(12.0);
			self.copy_button(ui, state, guild, webhook);
			design::divider(ui);
		}
		let editing_webhook = self.draft.as_ref().and_then(|draft| draft.id);
		if self.draft.is_some() {
			ui.horizontal_wrapped(|ui| {
				if let Some(texture) = &self.avatar_texture {
					ui.image((texture.id(), egui::vec2(48.0, 48.0)));
				}
				if ui
					.add_enabled_ui(!self.avatar_pending && writable(state), |ui| {
						design::button(
							ui,
							&crate::i18n::translate("server-integrations-editor-choose-avatar"),
							design::ButtonKind::Outline,
						)
					})
					.inner
					.clicked()
				{
					static NEXT: std::sync::atomic::AtomicU64 =
						std::sync::atomic::AtomicU64::new(1);
					self.avatar_request = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
					self.avatar_requested = true;
					self.avatar_pending = true;
				}
				if (editing_webhook.is_some() || matches!(self.avatar, model::Patch::Value(_)))
					&& ui
						.add_enabled_ui(!self.avatar_pending && writable(state), |ui| {
							design::button(
								ui,
								&crate::i18n::translate("server-integrations-editor-remove-avatar"),
								design::ButtonKind::Neutral,
							)
						})
						.inner
						.clicked()
				{
					self.avatar = if editing_webhook.is_some() {
						model::Patch::Null
					} else {
						model::Patch::Absent
					};
					self.avatar_texture = None;
				}
				if self.avatar_pending {
					ui.add(crate::design::Busy::new());
				}
			});
			if let Some(webhook) = editing_webhook
				&& !matches!(self.avatar, model::Patch::Absent)
			{
				ui.horizontal(|ui| {
					if ui
						.add_enabled_ui(writable(state) && !self.avatar_pending, |ui| {
							design::button(
								ui,
								&crate::i18n::translate("server-integrations-editor-save-avatar"),
								design::ButtonKind::Primary,
							)
						})
						.inner
						.clicked()
					{
						*action = Some(Action::SetWebhookAvatar {
							scope: self.channel,
							webhook,
							avatar: self.avatar.clone(),
						});
					}
					if design::button(
						ui,
						&crate::i18n::translate("server-integrations-editor-discard-avatar"),
						design::ButtonKind::Neutral,
					)
					.clicked()
					{
						self.avatar = model::Patch::Absent;
						self.avatar_texture = None;
					}
				});
			}
		}
		let Some(draft) = &mut self.draft else {
			return;
		};
		ui.add_space(12.0);
		let label = design::label(
			ui,
			&crate::i18n::translate("server-integrations-editor-name"),
		);
		design::input(
			ui,
			egui::TextEdit::singleline(&mut draft.name)
				.align(egui::Align2::LEFT_CENTER)
				.char_limit(80),
		)
		.labelled_by(label.id);
		if draft.name.capacity() > 320 {
			draft.name.shrink_to_fit();
		}
		if !model::server_integrations::valid_webhook_name(&draft.name) {
			design::notice(
				ui,
				design::Level::Error,
				&crate::i18n::translate(
					"server-integrations-editor-use-180-characters-without-control-characters-or-the-reserved-names",
				),
			);
		}
		ui.add_space(16.0);
		design::label(
			ui,
			&crate::i18n::translate("server-integrations-editor-channel"),
		);
		let muted = design::palette(ui).muted;
		let current = draft.channel.and_then(|id| state.channel(id));
		let label = current.map_or_else(
			|| crate::i18n::translate("server-integrations-editor-choose-a-channel"),
			|channel| channel.name.clone(),
		);
		let mut label = egui::Atoms::new(label);
		if let Some(channel) = current {
			label.push_left(crate::icons::atom(
				crate::icons::channel(channel.kind),
				16.0,
				muted,
			));
		}
		egui::ComboBox::from_id_salt("webhook-destination")
			.selected_text(label)
			.width(ui.available_width())
			.show_ui(ui, |ui| {
				for channel in state.channels.iter().filter(|c| {
					c.guild == Some(guild)
						&& matches!(c.kind, 0 | 5 | 15 | 16)
						&& (draft.id.is_some() || self.channel.is_none_or(|id| c.id == id))
						&& state.can_manage_webhook_channel(guild, c.id)
				}) {
					ui.selectable_value(
						&mut draft.channel,
						Some(channel.id),
						(
							crate::icons::atom(crate::icons::channel(channel.kind), 16.0, muted),
							channel.name.as_str(),
						),
					);
				}
			});
		ui.add_space(24.0);
		let creating = draft.id.is_none();
		let create_avatar = match &self.avatar {
			model::Patch::Value(data) if creating => Some(data.clone()),
			_ => None,
		};
		let save = draft.channel.map(|channel| match draft.id {
			Some(webhook) => Action::EditWebhook {
				scope: self.channel,
				webhook,
				channel,
				name: draft.name.clone(),
			},
			None => Action::CreateWebhook {
				scope: self.channel,
				channel,
				name: draft.name.clone(),
				avatar: create_avatar,
			},
		});
		let valid = save.as_ref().is_some_and(|a| allowed(state, guild, a));
		let avatar_blocks_save = !creating && !matches!(self.avatar, model::Patch::Absent);
		ui.horizontal(|ui| {
			if primary(
				ui,
				if self.submitted {
					"server-roles-show-saving"
				} else {
					"profile-edit-show-save-changes"
				},
				valid
					&& writable(state)
					&& !avatar_blocks_save
					&& !self.avatar_pending
					&& self.draft != self.baseline,
			)
			.clicked()
			{
				*action = save;
			}
			if ui
				.add_enabled_ui(!self.submitted, |ui| {
					design::button(
						ui,
						&crate::i18n::translate(if self.baseline.is_some() {
							"server-integrations-editor-reset"
						} else {
							"server-integrations-editor-cancel"
						}),
						design::ButtonKind::Neutral,
					)
				})
				.inner
				.clicked()
			{
				self.draft.clone_from(&self.baseline);
				if self.draft.is_none() {
					self.avatar = model::Patch::Absent;
					self.avatar_texture = None;
					self.avatar_pending = false;
					self.page = Page::Webhooks;
				}
			}
		});
	}
	pub fn overlays(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		guild: Id,
		commands: &mut Vec<Command>,
	) {
		let Some(deletion) = &self.delete else {
			return;
		};
		if !allowed(state, guild, &deletion.action) {
			self.delete = None;
			return;
		}
		let integration = matches!(deletion.action, Action::DeleteIntegration { .. });
		let mut confirm = dialog::Confirm::new(
			"delete-server-integration",
			crate::i18n::translate(if integration {
				"server-integrations-delete-integration-title"
			} else {
				"server-integrations-delete-webhook-title"
			}),
			crate::i18n::translate_args(
				if integration {
					"server-integrations-delete-integration-message"
				} else {
					"server-integrations-delete-webhook-message"
				},
				&[("name", &deletion.name)],
			),
		)
		.danger()
		.confirm_label(crate::i18n::translate(if integration {
			"server-integrations-delete-remove"
		} else {
			"server-integrations-webhooks-delete"
		}))
		.enabled(writable(state));
		if let Some(error) = state.server_admin.error {
			confirm = confirm.note(dialog::Level::Error, error);
		}
		let choice = confirm.show(ctx);
		if choice == Some(dialog::Choice::Confirmed)
			&& let Some(command) = state.request_server_admin(
				guild,
				server_admin::Action::Integrations(deletion.action.clone()),
			) {
			commands.push(command);
			self.deleting = true;
		}
		if choice == Some(dialog::Choice::Cancelled) && !self.deleting {
			self.delete = None;
		}
	}
}
fn allowed(state: &State, guild: Id, action: &Action) -> bool {
	state.server_admin_action_allowed(guild, &server_admin::Action::Integrations(action.clone()))
}
fn writable(state: &State) -> bool {
	!state.server_admin.pending
		&& !state.server_admin.needs_refresh
		&& !state.server_settings.saving
		&& (state.demo || state.gateway_connected)
}
fn webhook_name(webhook: &Webhook) -> String {
	webhook
		.source_channel
		.as_ref()
		.and_then(|s| s.name.as_deref())
		.or(webhook.name.as_deref())
		.map_or_else(
			|| crate::i18n::translate("server-integrations-webhook-fallback-name"),
			str::to_owned,
		)
}
fn webhook_identity(ui: &mut egui::Ui, state: &State, webhook: &Webhook, avatars: &mut Avatars) {
	ui.horizontal(|ui| {
		let name = webhook_name(webhook);
		let user = model::User {
			member_avatar: None,
			username: None,
			kind: model::AccountKind::Bot,
			webhook: true,
			id: webhook.id,
			name: name.clone(),
			avatar: webhook.avatar.clone(),
			discriminator: 0,
			primary_guild: None,
			cosmetics: None,
		};
		avatars.show_plain(ui, &user, 40.0, state.demo);
		ui.vertical(|ui| {
			ui.add(egui::Label::new(design::semibold(ui, &name, 15.0)).truncate())
				.on_hover_text(&name);
			let destination = webhook
				.channel
				.and_then(|id| state.channel(id))
				.map_or_else(
					|| crate::i18n::translate("server-integrations-unknown-channel"),
					|c| c.name.clone(),
				);
			ui.add(
				egui::Label::new(
					RichText::new(format!("#{destination}"))
						.size(12.0)
						.color(design::palette(ui).muted),
				)
				.truncate(),
			);
		});
	});
}
fn primary(ui: &mut egui::Ui, text: &str, enabled: bool) -> egui::Response {
	ui.add_enabled_ui(enabled, |ui| {
		design::button(ui, text, design::ButtonKind::Primary)
	})
	.inner
}
fn app_avatar(ui: &mut egui::Ui, integration: &Integration, avatars: &mut Avatars, demo: bool) {
	if let Some(bot) = integration
		.application
		.as_ref()
		.and_then(|a| a.bot.as_ref())
	{
		avatars.show(ui, bot, 44.0, demo);
	} else {
		icons::inline(ui, icons::Icon::Activities, 44.0, design::palette(ui).muted);
	}
}
fn chip(ui: &mut egui::Ui, text: &str) {
	ui.add(
		egui::Button::new(RichText::new(text).size(12.0))
			.sense(egui::Sense::hover())
			.corner_radius(3),
	);
}
// The card already reserves its full row; child contents must not move the parent cursor.
fn card_contents(
	ui: &mut egui::Ui,
	builder: egui::UiBuilder,
	contents: impl FnOnce(&mut egui::Ui),
) {
	let mut child = ui.new_child(builder);
	contents(&mut child);
}
fn summary_card(ui: &mut egui::Ui, glyph: icons::Icon, name: &str, subtitle: &str) -> bool {
	let colors = design::palette(ui);
	let (rect, response) =
		ui.allocate_exact_size(Vec2::new(ui.available_width(), 88.0), egui::Sense::click());
	let frame = design::interactive_card_frame(ui, &response);
	ui.painter().add(frame.paint(rect));
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name));
	icons::paint(
		ui.painter(),
		glyph,
		egui::Rect::from_center_size(
			egui::pos2(rect.left() + 36.0, rect.center().y),
			Vec2::splat(26.0),
		),
		colors.muted,
	);
	let text_rect = egui::Rect::from_min_max(
		rect.min + Vec2::new(72.0, 22.0),
		rect.max - Vec2::new(40.0, 12.0),
	);
	card_contents(
		ui,
		egui::UiBuilder::new()
			.id_salt(("integration-summary", name))
			.max_rect(text_rect),
		|ui| {
			ui.add(
				egui::Label::new(design::medium(ui, name, 15.0))
					.truncate()
					.selectable(false),
			);
			ui.add(
				egui::Label::new(RichText::new(subtitle).size(12.0))
					.truncate()
					.selectable(false),
			);
		},
	);
	icons::paint(
		ui.painter(),
		icons::Icon::ChevronRight,
		egui::Rect::from_center_size(
			egui::pos2(rect.right() - 22.0, rect.center().y),
			Vec2::splat(16.0),
		),
		colors.muted,
	);
	response.clicked()
}

fn service_name(integration: &Integration) -> String {
	let known = match integration.kind.as_str() {
		"discord"
			if integration
				.application
				.as_ref()
				.and_then(|a| a.bot.as_ref())
				.is_some() =>
		{
			"server-integrations-summary-card-bot"
		}
		"discord" => "server-integrations-summary-card-app",
		"twitch" => "server-integrations-summary-card-twitch",
		"youtube" => "server-integrations-summary-card-youtube",
		_ => return integration.kind.clone(),
	};
	crate::i18n::translate_if_key(known)
}
#[cfg(test)]
mod tests {
	use super::*;
	fn state() -> State {
		let mut state = test_support::demo_state();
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
		state
	}
	#[test]
	fn server_tab_changes_keep_a_webhook_draft_and_retire_stale_copy_reads() {
		let mut state = state();
		let guild = state.guilds[0].id;
		let mut view = IntegrationsUi {
			page: Page::Editor,
			draft: Some(Draft {
				id: Some(Id(900)),
				name: "Unsaved webhook".into(),
				channel: None,
			}),
			..Default::default()
		};
		assert!(!view.open_server_tab(&mut state, guild, ServerTab::Follows));
		assert!(view.page == Page::Editor);
		assert_eq!(view.draft.as_ref().unwrap().name, "Unsaved webhook");

		view = IntegrationsUi {
			page: Page::Webhooks,
			..Default::default()
		};
		let channel = state
			.channels
			.iter()
			.find(|channel| channel.guild == Some(guild) && channel.kind == 0)
			.unwrap()
			.id;
		state.server_admin.guild = Some(guild);
		state.server_admin.integrations = Some(Snapshot {
			guild,
			channel: None,
			integrations: None,
			webhooks: Some(vec![Webhook {
				id: Id(900),
				guild,
				channel: Some(channel),
				kind: 1,
				name: None,
				avatar: None,
				application_id: None,
				user: None,
				source_guild: None,
				source_channel: None,
			}]),
		});
		let action = server_admin::Action::Integrations(Action::CopyWebhookUrl {
			scope: None,
			webhook: Id(900),
			channel,
		});
		let Some(Command::ServerAdmin { request, .. }) =
			state.request_server_admin(guild, action.clone())
		else {
			panic!("synthetic webhook copy read")
		};
		assert!(state.server_admin_command_allowed(guild, request, &action));
		assert!(view.open_server_tab(&mut state, guild, ServerTab::Follows));
		assert!(view.page == Page::Follows);
		assert!(!state.server_admin.pending);
		assert!(!state.server_admin_command_allowed(guild, request, &action));
		assert!(view.open_server_tab(&mut state, guild, ServerTab::Overview));
		assert!(view.page == Page::Overview);
	}

	#[test]
	fn webhook_cards_copy_once_in_both_settings_scopes_and_fit_small_widths() {
		fn labels(shape: &egui::epaint::Shape, found: &mut Vec<(String, egui::Rect)>) {
			match shape {
				egui::epaint::Shape::Text(text) => found.push((
					text.galley.text().to_owned(),
					egui::Rect::from_min_size(text.pos, text.galley.size()),
				)),
				egui::epaint::Shape::Vec(shapes) => {
					for shape in shapes {
						labels(shape, found);
					}
				}
				_ => {}
			}
		}
		for width in [280.0, 360.0, 800.0] {
			for scoped in [false, true] {
				let ctx = egui::Context::default();
				design::apply(&ctx);
				let mut state = state();
				let guild = state.guilds[0].id;
				let channel = state
					.channels
					.iter()
					.find(|c| c.guild == Some(guild) && c.kind == 0)
					.unwrap()
					.id;
				let scope = scoped.then_some(channel);
				state.server_admin.guild = Some(guild);
				state.server_admin.integrations = Some(Snapshot {
					guild,
					channel: scope,
					integrations: None,
					webhooks: Some(vec![Webhook {
						id: Id(900),
						guild,
						channel: Some(channel),
						kind: 1,
						name: Some("A long synthetic webhook name ".repeat(2)),
						avatar: None,
						application_id: None,
						user: None,
						source_guild: None,
						source_channel: None,
					}]),
				});
				let mut view = IntegrationsUi {
					page: Page::Webhooks,
					channel: scope,
					..Default::default()
				};
				let mut commands = vec![];
				let mut avatars = Avatars::default();
				{
					let mut render = |state: &mut State, events| {
						ctx.run_ui(
							egui::RawInput {
								screen_rect: Some(egui::Rect::from_min_size(
									egui::Pos2::ZERO,
									Vec2::new(width, 900.0),
								)),
								events,
								..Default::default()
							},
							|ui| {
								view.show(ui, state, guild, &mut avatars, &mut commands);
								assert!(
									ui.min_rect().right() <= width + 1.0,
									"overflow at {width}: {:?}",
									ui.min_rect()
								);
							},
						)
					};
					let output = render(&mut state, vec![]);
					let mut text = vec![];
					for shape in &output.shapes {
						labels(&shape.shape, &mut text);
					}
					let copy = text
						.iter()
						.find(|(text, _)| text == "Copy Webhook URL")
						.expect("visible copy button")
						.1;
					assert!(copy.right() <= width);
					output.drop_without_applying_deltas();
					for pressed in [true, false] {
						render(
							&mut state,
							vec![
								egui::Event::PointerMoved(copy.center()),
								egui::Event::PointerButton {
									pos: copy.center(),
									button: egui::PointerButton::Primary,
									pressed,
									modifiers: egui::Modifiers::NONE,
								},
							],
						)
						.drop_without_applying_deltas();
					}
				}
				let Some(Command::ServerAdmin {
					request, action, ..
				}) = commands.pop()
				else {
					panic!("copy command missing")
				};
				assert!(
					matches!(*action, server_admin::Action::Integrations(Action::CopyWebhookUrl { scope: actual, .. }) if actual == scope)
				);
				state.apply(client_core::Envelope {
					generation: state.generation,
					event: client_core::Event::ServerAdmin(client_core::server_admin::Event {
						guild,
						request,
						result: Ok(server_admin::Result::WebhookUrl(
							model::server_integrations::WebhookUrl::new(
								guild,
								Id(900),
								channel,
								"SYNTHETIC_TOKEN",
							)
							.unwrap(),
						)),
					}),
				});
				for expected in [1, 0] {
					let output = ctx.run_ui(egui::RawInput::default(), |ui| {
						view.show(ui, &mut state, guild, &mut avatars, &mut commands)
					});
					assert_eq!(output.platform_output.commands.iter().filter(|c| matches!(c, egui::OutputCommand::CopyText(text) if text == "https://discord.com/api/webhooks/900/SYNTHETIC_TOKEN")).count(), expected);
					output.drop_without_applying_deltas();
				}
			}
		}
	}

	#[test]
	fn draft_survives_failed_save_and_refresh_but_is_cleared_on_permission_loss() {
		let mut state = state();
		let guild = state.guilds[0].id;
		let draft = Draft {
			id: None,
			name: "Updates".into(),
			channel: None,
		};
		let mut view = IntegrationsUi {
			page: Page::Editor,
			draft: Some(draft.clone()),
			submitted: true,
			..Default::default()
		};
		state.server_admin.guild = Some(guild);
		state.server_admin.error = Some("Synthetic request failure");
		view.sync(&state, guild);
		assert!(view.has_changes());
		assert!(view.draft.as_ref() == Some(&draft));
		state.server_admin.error = None;
		view.sync(&state, guild);
		assert!(view.draft.as_ref() == Some(&draft));
		state.guilds.clear();
		view.sync(&state, guild);
		assert!(!view.has_changes());
		assert!(view.draft.is_none());
	}
}
