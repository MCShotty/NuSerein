//! Private own-account details and explicit, service-confirmed connection changes.
use crate::{MessagingUi, design};
use client_core::{Command, State};
use model::{
	Id,
	account_settings::{ConnectionChange, ConnectionKey, ConnectionSetting},
};

#[derive(Default)]
pub(super) struct AccountUi {
	generation: Option<u64>,
	user: Option<Id>,
	email_revealed: bool,
	phone_revealed: bool,
	disconnect: Option<ConnectionKey>,
	opening: Option<String>,
}
impl AccountUi {
	pub(super) fn conceal(&mut self) {
		self.email_revealed = false;
		self.phone_revealed = false;
	}
	fn scope(&mut self, state: &State) {
		if !state.gateway_connected && !state.demo {
			self.conceal();
		}
		let user = state.user.as_ref().map(|user| user.id);
		if self.generation != Some(state.generation) || self.user != user {
			*self = Self {
				generation: Some(state.generation),
				user,
				..Self::default()
			};
		}
	}
}

impl MessagingUi {
	pub(super) fn account_overview_details(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		self.settings.account.scope(state);
		if state.account_settings.overview.is_none()
			&& !state.account_settings.overview_pending
			&& state.account_settings.overview_error.is_none()
			&& let Some(command) = state.request_account_overview()
		{
			commands.push(command);
		}
		if state.account_settings.overview_pending {
			ui.horizontal(|ui| {
				ui.add(crate::design::Busy::new().size(14.0));
				ui.label(crate::i18n::translate("account-settings-loading-overview"));
			});
		}
		let overview_pending = state.account_settings.overview_pending;
		if let Some(error) = state.account_settings.overview_error {
			design::notice(ui, design::Level::Error, error);
		}
		let mut reload_overview = false;
		crate::settings::reveal_search_target(ui, "account-settings-info-heading");
		ui.add_space(4.0);
		if ui.available_width() < 400.0 {
			ui.label(
				design::semibold(
					ui,
					crate::i18n::translate("account-settings-info-heading"),
					design::FONT_BODY,
				)
				.color(design::palette(ui).text_strong),
			);
			if design::button_enabled(
				ui,
				!overview_pending,
				&crate::i18n::translate("account-settings-reload-overview"),
				design::ButtonKind::Outline,
			)
			.clicked()
			{
				reload_overview = true;
			}
		} else {
			ui.horizontal(|ui| {
				ui.label(
					design::semibold(
						ui,
						crate::i18n::translate("account-settings-info-heading"),
						design::FONT_BODY,
					)
					.color(design::palette(ui).text_strong),
				);
				ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
					if design::button_enabled(
						ui,
						!overview_pending,
						&crate::i18n::translate("account-settings-reload-overview"),
						design::ButtonKind::Outline,
					)
					.clicked()
					{
						reload_overview = true;
					}
				});
			});
		}
		ui.add_space(6.0);
		if let Some(overview) = &state.account_settings.overview {
			design::card(ui, |ui| {
				detail_row(
					ui,
					&crate::i18n::translate("account-settings-username"),
					&overview.username,
				);
				let hide_personal = self.streamer_mode_hides_personal_info();
				if hide_personal {
					self.settings.account.conceal();
				}
				design::card_divider(ui);
				design::row(
					ui,
					&crate::i18n::translate("account-settings-user-id"),
					None,
					|ui| {
						let colors = design::palette(ui);
						if hide_personal {
							ui.add(
								egui::Label::new(
									egui::RichText::new(crate::i18n::translate(
										"streamer-mode-hidden-personal",
									))
									.color(colors.muted),
								)
								.wrap(),
							);
						} else {
							// design::row lays out right-to-left, so place the trailing action first
							// for crisp left-to-right reading: "<value>  Copy".
							ui.spacing_mut().item_spacing.x = 10.0;
							if design::text_action(
								ui,
								&crate::i18n::translate("account-settings-copy"),
							)
							.clicked()
							{
								ui.ctx().copy_text(overview.user.id.to_string());
							}
							ui.label(
								egui::RichText::new(overview.user.id.to_string())
									.color(colors.text_strong),
							);
						}
					},
				);
				design::card_divider(ui);
				private_row(
					ui,
					&crate::i18n::translate("account-settings-email"),
					overview.email.as_deref(),
					&mut self.settings.account.email_revealed,
					hide_personal,
				);
				design::card_divider(ui);
				private_row(
					ui,
					&crate::i18n::translate("account-settings-phone"),
					overview.phone.as_deref(),
					&mut self.settings.account.phone_revealed,
					hide_personal,
				);
				design::card_divider(ui);
				detail_row(
					ui,
					&crate::i18n::translate("account-settings-email-verification"),
					&crate::i18n::translate(match overview.verified {
						Some(true) => "account-settings-verified",
						Some(false) => "account-settings-not-verified",
						None => "account-settings-unavailable",
					}),
				);
				design::card_divider(ui);
				detail_row(
					ui,
					&crate::i18n::translate("account-settings-mfa"),
					&crate::i18n::translate(match overview.mfa_enabled {
						Some(true) => "account-settings-enabled",
						Some(false) => "account-settings-not-enabled",
						None => "account-settings-unavailable",
					}),
				);
			});
		} else if overview_pending {
			design::card(ui, |ui| {
				design::skeleton_rows(ui, 4, 36.0, false);
			});
		}
		if reload_overview && let Some(command) = state.request_account_overview() {
			commands.push(command);
		}
		if let Some(tier) = state
			.account_settings
			.overview
			.as_ref()
			.and_then(|overview| overview.premium_type)
		{
			design::group(ui, "account-subscription-heading", |ui| {
				detail_row(
					ui,
					&crate::i18n::translate("account-settings-subscription"),
					&crate::i18n::translate(match tier {
						0 => "account-settings-subscription-none",
						1 => "account-settings-subscription-nitro-classic",
						2 => "account-settings-subscription-nitro",
						3 => "account-settings-subscription-nitro-basic",
						_ => "account-settings-subscription-managed",
					}),
				);
				if matches!(tier, 1..=3) {
					design::hint(ui, "account-subscription-handoff-help");
					if design::button(
						ui,
						"account-subscription-handoff",
						design::ButtonKind::Outline,
					)
					.clicked()
					{
						self.settings.account.opening = Some("https://discord.com/app".into());
					}
				}
			});
		} else if state.account_settings.overview.is_some() {
			design::hint(ui, "account-subscription-unavailable");
		}
		design::group(
			ui,
			&crate::i18n::translate("account-settings-security-heading"),
			|ui| {
				design::hint(
					ui,
					&crate::i18n::translate("account-settings-security-hint"),
				);
				if design::button(
					ui,
					&crate::i18n::translate("account-settings-open-official-discord"),
					design::ButtonKind::Outline,
				)
				.clicked()
				{
					self.settings.account.opening = Some("https://discord.com/app".into());
				}
			},
		);
		crate::markdown::confirm_external_link(ui.ctx(), &mut self.settings.account.opening, true);
	}
	pub(super) fn connection_settings(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		self.settings.account.scope(state);
		if state.account_settings.connections.is_none()
			&& !state.account_settings.connections_pending
			&& state.account_settings.connections_error.is_none()
			&& let Some(command) = state.request_account_connections()
		{
			commands.push(command);
		}
		if state.account_settings.connections_pending {
			ui.horizontal(|ui| {
				ui.add(crate::design::Busy::new().size(14.0));
				ui.label(crate::i18n::translate(
					if state.account_settings.connections_saving {
						"account-settings-saving-connection"
					} else {
						"account-settings-loading-connections"
					},
				));
			});
		}
		let connections_pending = state.account_settings.connections_pending;
		if let Some(error) = state.account_settings.connections_error {
			design::notice(ui, design::Level::Error, error);
		}
		ui.horizontal(|ui| {
			ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
				if design::button_enabled(
					ui,
					!connections_pending,
					&crate::i18n::translate("account-settings-reload-connections"),
					design::ButtonKind::Outline,
				)
				.clicked() && let Some(command) = state.request_account_connections()
				{
					commands.push(command);
				}
			});
		});
		if state.account_settings.connections.is_none() && connections_pending {
			design::card(ui, |ui| {
				design::skeleton_rows(ui, 2, 64.0, false);
			});
		}
		let editable = !state.account_settings.connections_pending
			&& !state.account_settings.connections_reload_required;
		let mut change = None;
		if let Some(draft) = state
			.account_settings
			.connection_draft
			.as_ref()
			.filter(|_| !state.account_settings.connections_pending)
		{
			let change_label = connection_change_label(draft);
			design::notice(
				ui,
				design::Level::Warning,
				&crate::i18n::translate_args(
					"account-settings-unsaved-connection-change",
					&[("change", &change_label)],
				),
			);
			let draft = draft.clone();
			let supported = state
				.account_settings
				.connections
				.as_ref()
				.and_then(|connections| connections.find(&draft.key))
				.is_some_and(|connection| draft.supported(connection));
			if !supported && !state.account_settings.connections_reload_required {
				design::hint(
					ui,
					&crate::i18n::translate("account-settings-saved-change-unavailable"),
				);
			}
			ui.horizontal_wrapped(|ui| {
				if ui
					.add_enabled_ui(editable && supported, |ui| {
						design::button(
							ui,
							&crate::i18n::translate("account-settings-apply-saved-change"),
							design::ButtonKind::Primary,
						)
					})
					.inner
					.clicked()
				{
					if draft.setting == ConnectionSetting::Remove {
						self.settings.account.disconnect = Some(draft.key);
					} else {
						change = Some(draft);
					}
				}
				if design::text_action(
					ui,
					&crate::i18n::translate("account-settings-discard-saved-change"),
				)
				.clicked()
				{
					state.account_settings.connection_draft = None;
				}
			});
		}
		if let Some(connections) = &state.account_settings.connections {
			if connections.items.is_empty() {
				design::hint(
					ui,
					&crate::i18n::translate("account-settings-no-connections"),
				);
			}
			for connection in &connections.items {
				ui.push_id((&connection.key.kind, &connection.key.id), |ui| {
					design::card(ui, |ui| {
						ui.add(
							egui::Label::new(design::semibold(
								ui,
								provider_name(&connection.key.kind),
								16.0,
							))
							.wrap(),
						);
						ui.add(egui::Label::new(&connection.name).wrap());
						if connection.verified {
							ui.weak(crate::i18n::translate("account-settings-verified"));
						}
						if connection.revoked {
							design::notice(
								ui,
								design::Level::Warning,
								&crate::i18n::translate("account-settings-connection-revoked"),
							);
						}
						ui.add_enabled_ui(editable && !connection.revoked, |ui| {
							for (label_key, current, make) in [
								(
									"account-settings-display-on-profile",
									connection
										.visibility
										.filter(|value| *value <= 1)
										.map(|value| value == 1),
									ConnectionSetting::DisplayOnProfile
										as fn(bool) -> ConnectionSetting,
								),
								(
									"account-settings-display-metadata",
									connection
										.metadata_visibility
										.filter(|value| *value <= 1)
										.map(|value| value == 1),
									ConnectionSetting::DisplayMetadata,
								),
								(
									"account-settings-display-activity",
									connection.show_activity,
									ConnectionSetting::DisplayActivity,
								),
								(
									"account-settings-sync-friends",
									connection.friend_sync,
									ConnectionSetting::SyncFriends,
								),
							] {
								if let Some(mut value) = current
									&& design::switch(
										ui,
										&crate::i18n::translate(label_key),
										None,
										&mut value,
									)
									.changed()
								{
									change = Some(ConnectionChange {
										key: connection.key.clone(),
										setting: make(value),
									});
								}
							}
						});
						if ui
							.add_enabled_ui(editable, |ui| {
								design::button(
									ui,
									&crate::i18n::translate("account-settings-disconnect"),
									design::ButtonKind::Outline,
								)
							})
							.inner
							.clicked()
						{
							self.settings.account.disconnect = Some(connection.key.clone());
						}
						if self.settings.account.disconnect.as_ref() == Some(&connection.key) {
							design::notice(
								ui,
								design::Level::Warning,
								&crate::i18n::translate("account-settings-disconnect-warning"),
							);
							ui.horizontal_wrapped(|ui| {
								ui.add_enabled_ui(editable, |ui| {
									if design::button(
										ui,
										&crate::i18n::translate(
											"account-settings-confirm-disconnect",
										),
										design::ButtonKind::Danger,
									)
									.clicked()
									{
										change = Some(ConnectionChange {
											key: connection.key.clone(),
											setting: ConnectionSetting::Remove,
										});
										self.settings.account.disconnect = None;
									}
								});
								if design::button(
									ui,
									&crate::i18n::translate("account-settings-cancel"),
									design::ButtonKind::Neutral,
								)
								.clicked()
								{
									self.settings.account.disconnect = None;
								}
							});
						}
					});
				});
				ui.add_space(12.0);
			}
		}
		if let Some(change) = change
			&& let Some(command) = state.update_account_connection(change)
		{
			commands.push(command);
		}
		design::group(
			ui,
			&crate::i18n::translate("account-settings-connect-another-heading"),
			|ui| {
				design::hint(
					ui,
					&crate::i18n::translate("account-settings-connect-another-hint"),
				);
				if design::button(
					ui,
					&crate::i18n::translate("account-settings-open-official-discord"),
					design::ButtonKind::Outline,
				)
				.clicked()
				{
					self.settings.account.opening = Some("https://discord.com/app".into());
				}
			},
		);
		crate::markdown::confirm_external_link(ui.ctx(), &mut self.settings.account.opening, true);
	}
}
fn detail_row(ui: &mut egui::Ui, label: &str, value: &str) {
	design::row(ui, label, None, |ui| {
		ui.add(
			egui::Label::new(egui::RichText::new(value).color(design::palette(ui).text_strong))
				.wrap(),
		);
	});
}
fn private_row(
	ui: &mut egui::Ui,
	label: &str,
	value: Option<&str>,
	revealed: &mut bool,
	hide_personal: bool,
) {
	design::row(ui, label, None, |ui| {
		// design::row lays out right-to-left, so place the trailing action first
		// for crisp left-to-right reading: "Hidden  Reveal".
		ui.spacing_mut().item_spacing.x = 10.0;
		if value.is_some()
			&& !hide_personal
			&& design::text_action(
				ui,
				&crate::i18n::translate(if *revealed {
					"account-settings-hide"
				} else {
					"account-settings-reveal"
				}),
			)
			.clicked()
		{
			*revealed = !*revealed;
		}
		let colors = design::palette(ui);
		let (text, color) = match value {
			Some(_) if hide_personal => (
				crate::i18n::translate("streamer-mode-hidden-personal"),
				colors.muted,
			),
			Some(value) if *revealed => (value.to_owned(), colors.text_strong),
			Some(_) => (
				crate::i18n::translate("account-settings-hidden"),
				colors.muted,
			),
			None => (
				crate::i18n::translate("account-settings-not-added"),
				colors.muted,
			),
		};
		ui.add(egui::Label::new(egui::RichText::new(text).color(color)).wrap());
	});
}
fn provider_name(kind: &str) -> &str {
	match kind {
		"spotify" => "Spotify",
		"github" => "GitHub",
		"twitch" => "Twitch",
		"youtube" => "YouTube",
		"reddit" => "Reddit",
		"steam" => "Steam",
		"xbox" => "Xbox",
		"playstation" | "playstation-stg" => "PlayStation Network",
		"twitter" => "X",
		"battlenet" => "Battle.net",
		"crunchyroll" => "Crunchyroll",
		"epicgames" => "Epic Games",
		"tiktok" => "TikTok",
		"instagram" => "Instagram",
		kind => kind,
	}
}
fn connection_change_label(change: &ConnectionChange) -> String {
	let (setting_key, value) = match change.setting {
		ConnectionSetting::DisplayOnProfile(value) => {
			("account-settings-change-profile-visibility", Some(value))
		}
		ConnectionSetting::DisplayMetadata(value) => {
			("account-settings-change-profile-details", Some(value))
		}
		ConnectionSetting::DisplayActivity(value) => {
			("account-settings-change-activity-display", Some(value))
		}
		ConnectionSetting::SyncFriends(value) => {
			("account-settings-change-friend-sync", Some(value))
		}
		ConnectionSetting::Remove => ("account-settings-change-disconnect", None),
	};
	let provider = provider_name(&change.key.kind);
	let setting = crate::i18n::translate(setting_key);
	let key = match value {
		Some(true) => "account-settings-connection-change-enabled",
		Some(false) => "account-settings-connection-change-disabled",
		None => "account-settings-connection-change-action",
	};
	crate::i18n::translate_args(key, &[("provider", provider), ("setting", &setting)])
}
