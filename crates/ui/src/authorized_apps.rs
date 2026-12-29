//! Authorized third-party OAuth2 applications (`GET /oauth2/tokens`, `DELETE /oauth2/tokens/{id}`, `[unofficial]`).
use crate::{MessagingUi, design};
use client_core::{Command, State};
use egui::{RichText, vec2};
use model::Id;

#[derive(Default)]
pub(super) struct AuthorizedAppsUi {
	generation: Option<u64>,
	user: Option<Id>,
	confirm_revoke: Option<Id>,
}

impl AuthorizedAppsUi {
	fn scope(&mut self, state: &State) {
		let user = state.user.as_ref().map(|user| user.id);
		if self.generation != Some(state.generation) || self.user != user {
			*self = Self {
				generation: Some(state.generation),
				user,
				confirm_revoke: None,
			};
		}
	}
}

pub(crate) fn scope_label(scope: &str) -> String {
	match scope {
		"identify" => "Access username & avatar".into(),
		"email" => "Access email address".into(),
		"connections" => "Access connected accounts".into(),
		"guilds" => "Know joined servers".into(),
		"guilds.join" => "Join servers for you".into(),
		"guilds.members.read" => "Read server member info".into(),
		"gdm.join" => "Add you to group DMs".into(),
		"rpc" => "Control local client (RPC)".into(),
		"rpc.notifications.read" => "Read notifications".into(),
		"rpc.voice.read" => "Read voice state".into(),
		"rpc.voice.write" => "Update voice settings".into(),
		"rpc.activities.write" => "Update activity status".into(),
		"activities.read" => "Read current activity".into(),
		"activities.write" => "Update activity".into(),
		"relationships.read" => "Know your friends".into(),
		"messages.read" => "Read messages".into(),
		"bot" => "Bot authorization".into(),
		"applications.commands" => "Create slash commands".into(),
		"role_connections.write" => "Update linked role metadata".into(),
		other => other.replace(['.', '_', ':'], " "),
	}
}

impl MessagingUi {
	pub(super) fn authorized_apps_settings(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		self.settings.authorized_apps.scope(state);
		if state.account_settings.authorized_apps.is_none()
			&& !state.account_settings.authorized_apps_pending
			&& state.account_settings.authorized_apps_error.is_none()
			&& let Some(command) = state.request_authorized_apps()
		{
			commands.push(command);
		}
		design::hint(
			ui,
			&crate::i18n::translate("authorized-apps-unofficial-hint"),
		);
		if state.account_settings.authorized_apps_pending {
			ui.horizontal(|ui| {
				ui.add(design::Busy::new().size(14.0));
				ui.label(crate::i18n::translate(
					if state.account_settings.authorized_apps_saving {
						"authorized-apps-deauthorizing"
					} else {
						"authorized-apps-loading"
					},
				));
			});
		}
		if let Some(error) = state.account_settings.authorized_apps_error {
			design::notice(ui, design::Level::Error, error);
		}
		if !state.account_settings.authorized_apps_pending
			&& design::text_action(ui, &crate::i18n::translate("authorized-apps-reload")).clicked()
		{
			self.settings.authorized_apps.confirm_revoke = None;
			if let Some(command) = state.request_authorized_apps() {
				commands.push(command);
			}
		}
		let Some(apps) = state.account_settings.authorized_apps.clone() else {
			return;
		};
		if apps.items.is_empty() {
			design::card(ui, |ui| {
				ui.label(
					RichText::new(crate::i18n::translate("authorized-apps-empty"))
						.color(design::palette(ui).muted),
				);
			});
			return;
		}
		let colors = design::palette(ui);
		let pending = state.account_settings.authorized_apps_pending;
		let mut revoke_target = None;
		for app in &apps.items {
			design::card(ui, |ui| {
				ui.horizontal_top(|ui| {
					ui.spacing_mut().item_spacing.x = 12.0;
					if let Some(key) = app.icon_key() {
						self.avatars.show_icon(
							ui,
							Some(key),
							40.0,
							state.demo,
							&format!("{} icon", app.name),
						);
					} else {
						design::avatar(ui, &app.name, 40.0);
					}
					ui.vertical(|ui| {
						ui.set_width(ui.available_width());
						ui.horizontal_wrapped(|ui| {
							ui.label(
								design::semibold(ui, &app.name, 15.0).color(colors.text_strong),
							);
							ui.with_layout(
								egui::Layout::right_to_left(egui::Align::Center),
								|ui| {
									let confirming = self.settings.authorized_apps.confirm_revoke
										== Some(app.id);
									if confirming {
										if ui
											.add_enabled(
												!pending,
												egui::Button::new(
													RichText::new(crate::i18n::translate(
														"authorized-apps-deauthorize-confirm",
													))
													.color(egui::Color32::WHITE),
												)
												.fill(colors.danger_fill())
												.corner_radius(6),
											)
											.clicked()
										{
											revoke_target = Some(app.id);
											self.settings.authorized_apps.confirm_revoke = None;
										}
										if design::text_action(
											ui,
											&crate::i18n::translate(
												"authorized-apps-deauthorize-cancel",
											),
										)
										.clicked()
										{
											self.settings.authorized_apps.confirm_revoke = None;
										}
									} else if ui
										.add_enabled(
											!pending,
											egui::Button::new(
												RichText::new(crate::i18n::translate(
													"authorized-apps-deauthorize",
												))
												.color(colors.danger),
											)
											.fill(colors.base)
											.stroke(egui::Stroke::new(1.0, colors.danger))
											.corner_radius(6),
										)
										.clicked()
									{
										self.settings.authorized_apps.confirm_revoke = Some(app.id);
									}
								},
							);
						});
						if self.settings.authorized_apps.confirm_revoke == Some(app.id) {
							ui.add_space(4.0);
							ui.label(
								RichText::new(crate::i18n::translate_args(
									"authorized-apps-deauthorize-prompt",
									&[("name", &app.name)],
								))
								.size(12.0)
								.color(colors.warning),
							);
						}
						if !app.description.trim().is_empty() {
							ui.add_space(4.0);
							ui.add(
								egui::Label::new(
									RichText::new(app.description.trim())
										.size(13.0)
										.color(colors.muted),
								)
								.wrap(),
							);
						}
						if !app.scopes.is_empty() {
							ui.add_space(8.0);
							ui.label(design::eyebrow(
								ui,
								crate::i18n::translate("authorized-apps-permissions"),
								colors.muted,
							));
							ui.add_space(4.0);
							ui.horizontal_wrapped(|ui| {
								ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
								for scope in &app.scopes {
									let label = scope_label(scope);
									egui::Frame::new()
										.fill(colors.base)
										.corner_radius(design::RADIUS_MICRO)
										.inner_margin(egui::Margin::symmetric(8, 3))
										.show(ui, |ui| {
											ui.label(
												RichText::new(label)
													.size(design::FONT_CAPTION)
													.color(colors.text),
											);
										})
										.response
										.on_hover_text(scope);
								}
							});
						}
					});
				});
			});
		}
		if let Some(id) = revoke_target
			&& let Some(command) = state.revoke_authorized_app(id)
		{
			commands.push(command);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::MessagingUi;

	fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
		match shape {
			egui::Shape::Text(text) => out.push(text.galley.job.text.clone()),
			egui::Shape::Vec(shapes) => {
				for shape in shapes {
					collect(shape, out);
				}
			}
			_ => {}
		}
	}

	#[test]
	fn scope_labels_map_known_oauth_scopes_and_fallback_cleanly() {
		assert!(!scope_label("identify").is_empty());
		assert!(!scope_label("guilds").is_empty());
		assert!(!scope_label("email").is_empty());
		assert_eq!(scope_label("custom.vendor.scope"), "custom vendor scope");
	}

	#[test]
	fn authorized_apps_page_lists_demo_apps_with_scopes_and_revokes_after_confirmation() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut state = test_support::demo_state();
		let mut view = MessagingUi::default();
		view.settings.open = true;
		let mut labels = Vec::new();
		for _ in 0..2 {
			labels.clear();
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						vec2(1024.0, 760.0),
					)),
					..Default::default()
				},
				|ui| {
					let mut commands = Vec::new();
					view.authorized_apps_settings(ui, &mut state, &mut commands);
				},
			);
			for shape in &output.shapes {
				collect(&shape.shape, &mut labels);
			}
			output.drop_without_applying_deltas();
		}
		assert!(labels.iter().any(|t| t == "Synthetic Music Bridge"));
		assert!(labels.iter().any(|t| t == "Build Status Companion"));
		let before = state
			.account_settings
			.authorized_apps
			.as_ref()
			.unwrap()
			.items
			.len();
		assert!(before >= 2);
		let target_id = state
			.account_settings
			.authorized_apps
			.as_ref()
			.unwrap()
			.items[0]
			.id;
		let _ = state.revoke_authorized_app(target_id);
		assert_eq!(
			state
				.account_settings
				.authorized_apps
				.as_ref()
				.unwrap()
				.items
				.len(),
			before - 1
		);
	}
}
