//! Vanity URL, Server Widget, and Server Templates pages inside Server Settings.
use crate::{design, dialog, icons};
use client_core::{Command, State};
use model::{
	Id, server_admin,
	server_extras::{
		Action, MAX_TEMPLATE_DESC_CHARS, MAX_TEMPLATE_NAME_CHARS, MAX_TEMPLATES,
		valid_template_name, valid_vanity_code,
	},
};

#[derive(Default)]
pub(super) struct ExtrasUi {
	scope: Option<(u64, Id)>,
	vanity_code: String,
	vanity_synced: Option<Option<String>>,
	widget_enabled: bool,
	widget_channel: Option<Id>,
	widget_synced: Option<(bool, Option<Id>)>,
	template_name: String,
	template_desc: String,
}

impl ExtrasUi {
	fn sync_scope(&mut self, state: &State, guild: Id) {
		if self.scope != Some((state.generation, guild)) {
			*self = Self {
				scope: Some((state.generation, guild)),
				..Self::default()
			};
		}
	}

	pub fn load_vanity(&mut self, state: &mut State, guild: Id) -> Option<Command> {
		self.sync_scope(state, guild);
		if !state.guild_has_feature(guild, model::GUILD_FEATURE_VANITY_URL)
			|| state.server_admin.pending
			|| (state.server_admin.guild == Some(guild)
				&& (state.server_admin.error.is_some() || state.server_admin.vanity.is_some()))
		{
			return None;
		}
		state.request_server_admin(guild, server_admin::Action::Extras(Action::LoadVanity))
	}

	pub fn load_widget(&mut self, state: &mut State, guild: Id) -> Option<Command> {
		self.sync_scope(state, guild);
		if state.server_admin.pending
			|| state.server_admin.error.is_some()
			|| (state.server_admin.guild == Some(guild) && state.server_admin.widget.is_some())
		{
			return None;
		}
		state.request_server_admin(guild, server_admin::Action::Extras(Action::LoadWidget))
	}

	pub fn load_templates(&mut self, state: &mut State, guild: Id) -> Option<Command> {
		self.sync_scope(state, guild);
		if state.server_admin.pending
			|| state.server_admin.error.is_some()
			|| (state.server_admin.guild == Some(guild) && state.server_admin.templates.is_some())
		{
			return None;
		}
		state.request_server_admin(guild, server_admin::Action::Extras(Action::LoadTemplates))
	}

	pub fn show_vanity(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		commands: &mut Vec<Command>,
	) {
		self.sync_scope(state, guild);
		let pending = state.server_admin.pending;
		let can_edit = state.can_edit_vanity_url(guild);
		let snapshot = state
			.server_admin
			.vanity
			.as_ref()
			.filter(|v| v.guild == guild)
			.cloned();
		design::page_header(
			ui,
			"server-settings-page-vanity",
			Some("server-settings-vanity-subtitle"),
			|ui| {
				if can_edit
					&& (snapshot.is_some() || pending)
					&& design::button_enabled(
						ui,
						!pending,
						"server-invites-show-reload",
						design::ButtonKind::Outline,
					)
					.clicked() && let Some(cmd) = state
					.request_server_admin(guild, server_admin::Action::Extras(Action::LoadVanity))
				{
					commands.push(cmd);
				}
			},
		);
		if !can_edit {
			design::card(ui, |ui| {
				design::notice(
					ui,
					dialog::Level::Info,
					"server-settings-vanity-tier-notice",
				);
			});
			return;
		}
		if let Some(error) = state.server_admin.error {
			dialog::notice(ui, dialog::Level::Error, error);
		}
		if let Some(vanity) = &snapshot
			&& self.vanity_synced.as_ref() != Some(&vanity.code)
		{
			self.vanity_code = vanity.code.clone().unwrap_or_default();
			self.vanity_synced = Some(vanity.code.clone());
		}
		if snapshot.is_none() {
			design::card(ui, |ui| {
				if pending {
					design::skeleton_rows(ui, 2, 40.0, false);
				} else if design::button_enabled(
					ui,
					state.demo || state.gateway_connected,
					"server-invites-show-reload",
					design::ButtonKind::Outline,
				)
				.clicked() && let Some(cmd) = state
					.request_server_admin(guild, server_admin::Action::Extras(Action::LoadVanity))
				{
					commands.push(cmd);
				}
			});
			return;
		}
		if pending {
			ui.add(design::Busy::new());
		}
		design::card(ui, |ui| {
			if let Some(vanity) = &snapshot
				&& let Some(code) = &vanity.code
			{
				let uses = vanity.uses.to_string();
				ui.label(crate::i18n::translate_args(
					"server-settings-vanity-uses",
					&[("uses", &uses)],
				));
				let url = format!("https://discord.gg/{code}");
				ui.horizontal_wrapped(|ui| {
					ui.monospace(&url);
					if design::button(ui, "server-settings-copy-link", design::ButtonKind::Outline)
						.clicked()
					{
						ui.ctx().copy_text(url);
					}
				});
				design::card_divider(ui);
			}
			dialog::label(ui, "server-settings-vanity-slug-label");
			ui.horizontal(|ui| {
				ui.monospace("discord.gg/");
				ui.add_enabled_ui(!pending, |ui| {
					design::input(
						ui,
						egui::TextEdit::singleline(&mut self.vanity_code)
							.hint_text("my-server")
							.char_limit(32),
					);
				});
			});
			let trimmed = self.vanity_code.trim().to_ascii_lowercase();
			let valid = trimmed.is_empty() || valid_vanity_code(&trimmed);
			if !valid {
				dialog::hint(ui, "server-settings-vanity-invalid");
			}
			ui.add_space(6.0);
			ui.horizontal_wrapped(|ui| {
				if design::button_enabled(
					ui,
					!pending && valid && (state.demo || state.gateway_connected),
					"server-settings-vanity-save",
					design::ButtonKind::Primary,
				)
				.clicked()
				{
					let code = (!trimmed.is_empty()).then_some(trimmed);
					if let Some(cmd) = state.request_server_admin(
						guild,
						server_admin::Action::Extras(Action::SaveVanity { code }),
					) {
						commands.push(cmd);
					}
				}
				if snapshot.as_ref().is_some_and(|v| v.code.is_some())
					&& design::button_enabled(
						ui,
						!pending && (state.demo || state.gateway_connected),
						"server-settings-vanity-clear",
						design::ButtonKind::Danger,
					)
					.clicked() && let Some(cmd) = state.request_server_admin(
					guild,
					server_admin::Action::Extras(Action::SaveVanity { code: None }),
				) {
					commands.push(cmd);
				}
			});
		});
	}

	pub fn show_widget(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		commands: &mut Vec<Command>,
	) {
		self.sync_scope(state, guild);
		let pending = state.server_admin.pending;
		design::page_header(
			ui,
			"server-settings-page-widget",
			Some("server-settings-widget-subtitle"),
			|ui| {
				if ui
					.add_enabled_ui(!pending, |ui| {
						design::button(
							ui,
							"server-invites-show-reload",
							design::ButtonKind::Outline,
						)
					})
					.inner
					.clicked() && let Some(cmd) = state
					.request_server_admin(guild, server_admin::Action::Extras(Action::LoadWidget))
				{
					commands.push(cmd);
				}
			},
		);
		if let Some(error) = state.server_admin.error {
			dialog::notice(ui, dialog::Level::Error, error);
		}
		if let Some(widget) = state.server_admin.widget.filter(|w| w.guild == guild)
			&& self.widget_synced != Some((widget.enabled, widget.channel_id))
		{
			self.widget_enabled = widget.enabled;
			self.widget_channel = widget.channel_id;
			self.widget_synced = Some((widget.enabled, widget.channel_id));
		}
		if pending {
			ui.add(design::Busy::new());
		}
		design::card(ui, |ui| {
			design::switch(
				ui,
				"server-settings-widget-enable",
				Some("server-settings-widget-enable-desc"),
				&mut self.widget_enabled,
			);
			design::card_divider(ui);
			let channels: Vec<_> = state
				.channels
				.iter()
				.filter(|c| c.guild == Some(guild) && matches!(c.kind, 0 | 2 | 5 | 13 | 15 | 16))
				.collect();
			let selected_name = self
				.widget_channel
				.and_then(|id| state.channel(id))
				.map_or_else(
					|| crate::i18n::translate("server-settings-widget-no-channel"),
					|c| format!("#{}", c.name),
				);
			design::row(
				ui,
				"server-settings-widget-invite-channel",
				Some("server-settings-widget-invite-channel-desc"),
				|ui| {
					egui::ComboBox::from_id_salt("server-widget-channel")
						.width(220.0)
						.selected_text(selected_name)
						.show_ui(ui, |ui| {
							ui.selectable_value(
								&mut self.widget_channel,
								None,
								crate::i18n::translate("server-settings-widget-no-channel"),
							);
							for ch in &channels {
								ui.selectable_value(
									&mut self.widget_channel,
									Some(ch.id),
									format!("#{}", ch.name),
								);
							}
						});
				},
			);
			let dirty = self.widget_synced != Some((self.widget_enabled, self.widget_channel));
			ui.add_space(6.0);
			if ui
				.add_enabled_ui(
					dirty && !pending && (state.demo || state.gateway_connected),
					|ui| {
						design::button(
							ui,
							"design-save-bar-save-changes",
							design::ButtonKind::Primary,
						)
					},
				)
				.inner
				.clicked() && let Some(cmd) = state.request_server_admin(
				guild,
				server_admin::Action::Extras(Action::SaveWidget {
					enabled: self.widget_enabled,
					channel_id: self.widget_channel,
				}),
			) {
				commands.push(cmd);
			}
		});
		ui.add_space(16.0);
		let json_url = format!("https://discord.com/api/guilds/{guild}/widget.json");
		let embed_html = format!(
			"<iframe src=\"https://discord.com/widget?id={guild}&theme=dark\" width=\"350\" height=\"500\" allowtransparency=\"true\" frameborder=\"0\" sandbox=\"allow-popups allow-popups-to-escape-sandbox allow-same-origin allow-scripts\"></iframe>"
		);
		design::card(ui, |ui| {
			design::row(
				ui,
				"server-settings-widget-json-url",
				Some(&json_url),
				|ui| {
					if design::button(ui, "server-settings-copy-link", design::ButtonKind::Outline)
						.clicked()
					{
						ui.ctx().copy_text(json_url.clone());
					}
				},
			);
			design::card_divider(ui);
			design::row(
				ui,
				"server-settings-widget-embed-html",
				Some("server-settings-widget-embed-html-desc"),
				|ui| {
					if design::button(
						ui,
						"server-settings-copy-embed",
						design::ButtonKind::Outline,
					)
					.clicked()
					{
						ui.ctx().copy_text(embed_html.clone());
					}
				},
			);
		});
	}

	pub fn show_templates(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		commands: &mut Vec<Command>,
	) {
		self.sync_scope(state, guild);
		let pending = state.server_admin.pending;
		design::page_header(
			ui,
			"server-settings-page-templates",
			Some("server-settings-templates-subtitle"),
			|ui| {
				if ui
					.add_enabled_ui(!pending, |ui| {
						design::button(
							ui,
							"server-invites-show-reload",
							design::ButtonKind::Outline,
						)
					})
					.inner
					.clicked() && let Some(cmd) = state.request_server_admin(
					guild,
					server_admin::Action::Extras(Action::LoadTemplates),
				) {
					commands.push(cmd);
				}
			},
		);
		if let Some(error) = state.server_admin.error {
			dialog::notice(ui, dialog::Level::Error, error);
		}
		if pending {
			ui.add(design::Busy::new());
		}
		let templates = state
			.server_admin
			.templates
			.as_ref()
			.filter(|t| t.guild == guild)
			.cloned();
		let count = templates.as_ref().map_or(0, |t| t.items.len());
		design::card(ui, |ui| {
			dialog::label(ui, "server-settings-template-name");
			design::input(
				ui,
				egui::TextEdit::singleline(&mut self.template_name)
					.hint_text(crate::i18n::translate("server-settings-template-name-hint"))
					.char_limit(MAX_TEMPLATE_NAME_CHARS),
			);
			ui.add_space(6.0);
			dialog::label(ui, "server-settings-template-description");
			design::input(
				ui,
				egui::TextEdit::multiline(&mut self.template_desc)
					.hint_text(crate::i18n::translate("server-settings-template-desc-hint"))
					.char_limit(MAX_TEMPLATE_DESC_CHARS)
					.desired_rows(2),
			);
			ui.add_space(8.0);
			let can_create = !pending
				&& count < MAX_TEMPLATES
				&& valid_template_name(&self.template_name)
				&& (state.demo || state.gateway_connected);
			if ui
				.add_enabled_ui(can_create, |ui| {
					design::button(
						ui,
						"server-settings-template-create",
						design::ButtonKind::Primary,
					)
				})
				.inner
				.clicked() && let Some(cmd) = state.request_server_admin(
				guild,
				server_admin::Action::Extras(Action::CreateTemplate {
					name: self.template_name.trim().to_owned(),
					description: self.template_desc.trim().to_owned(),
				}),
			) {
				commands.push(cmd);
				self.template_name.clear();
				self.template_desc.clear();
			}
		});
		ui.add_space(16.0);
		if let Some(snapshot) = templates {
			if snapshot.items.is_empty() {
				design::card(ui, |ui| {
					design::empty_state(
						ui,
						icons::Icon::FileText,
						"server-settings-templates-empty",
						"",
					);
				});
			}
			for template in &snapshot.items {
				ui.push_id(&template.code, |ui| {
					design::card(ui, |ui| {
						ui.horizontal_wrapped(|ui| {
							ui.label(design::semibold(ui, &template.name, 15.0));
							if template.is_dirty == Some(true) {
								ui.weak(crate::i18n::translate("server-settings-template-dirty"));
							}
						});
						if let Some(desc) = &template.description {
							ui.label(desc);
						}
						let url = format!("https://discord.new/{}", template.code);
						let uses = template.usage_count.to_string();
						ui.horizontal_wrapped(|ui| {
							ui.monospace(&url);
							ui.weak(crate::i18n::translate_args(
								"server-settings-vanity-uses",
								&[("uses", &uses)],
							));
						});
						ui.add_space(6.0);
						ui.horizontal_wrapped(|ui| {
							if design::button(
								ui,
								"server-settings-copy-link",
								design::ButtonKind::Outline,
							)
							.clicked()
							{
								ui.ctx().copy_text(url);
							}
							if ui
								.add_enabled_ui(
									!pending && (state.demo || state.gateway_connected),
									|ui| {
										design::button(
											ui,
											"server-settings-template-sync",
											design::ButtonKind::Outline,
										)
									},
								)
								.inner
								.clicked() && let Some(cmd) = state.request_server_admin(
								guild,
								server_admin::Action::Extras(Action::SyncTemplate {
									code: template.code.clone(),
								}),
							) {
								commands.push(cmd);
							}
							if ui
								.add_enabled_ui(
									!pending && (state.demo || state.gateway_connected),
									|ui| {
										design::button(
											ui,
											"server-settings-template-delete",
											design::ButtonKind::Danger,
										)
									},
								)
								.inner
								.clicked() && let Some(cmd) = state.request_server_admin(
								guild,
								server_admin::Action::Extras(Action::DeleteTemplate {
									code: template.code.clone(),
								}),
							) {
								commands.push(cmd);
							}
						});
					});
				});
				ui.add_space(8.0);
			}
		}
	}
}
