//! Active authenticated sessions (`GET /auth/sessions`, `POST /auth/sessions/logout`, `[unofficial]`).
use crate::{MessagingUi, design, icons};
use client_core::{Command, State};
use egui::{RichText, vec2};
use model::{Id, account_settings::AuthSession};

#[derive(Default)]
pub(super) struct DevicesUi {
	generation: Option<u64>,
	user: Option<Id>,
	confirm_session: Option<String>,
	confirm_all: bool,
}

impl DevicesUi {
	fn scope(&mut self, state: &State) {
		let user = state.user.as_ref().map(|user| user.id);
		if self.generation != Some(state.generation) || self.user != user {
			*self = Self {
				generation: Some(state.generation),
				user,
				confirm_session: None,
				confirm_all: false,
			};
		}
	}
}

fn format_last_active(raw: &str) -> String {
	if let Ok(dt) = time::OffsetDateTime::parse(raw, &time::format_description::well_known::Rfc3339)
	{
		crate::local_time::calendar(dt)
	} else {
		raw.to_owned()
	}
}

fn device_title(session: &AuthSession) -> String {
	match (session.os.is_empty(), session.platform.is_empty()) {
		(false, false) => format!("{} · {}", session.os, session.platform),
		(false, true) => session.os.clone(),
		(true, false) => session.platform.clone(),
		(true, true) => crate::i18n::translate("devices-unknown-device"),
	}
}

impl MessagingUi {
	pub(super) fn devices_settings(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		self.settings.devices.scope(state);
		if state.account_settings.auth_sessions.is_none()
			&& !state.account_settings.auth_sessions_pending
			&& state.account_settings.auth_sessions_error.is_none()
			&& let Some(command) = state.request_auth_sessions()
		{
			commands.push(command);
		}
		let pending = state.account_settings.auth_sessions_pending;
		let mut reload = false;
		let width = ui.available_width();
		if width < 400.0 {
			design::hint(ui, &crate::i18n::translate("devices-unofficial-hint"));
			if design::button_enabled(
				ui,
				!pending,
				&crate::i18n::translate("devices-reload"),
				design::ButtonKind::Outline,
			)
			.clicked()
			{
				reload = true;
			}
		} else {
			ui.horizontal(|ui| {
				ui.spacing_mut().item_spacing.x = 12.0;
				ui.allocate_ui_with_layout(
					vec2((width - 140.0).max(160.0), 0.0),
					egui::Layout::top_down(egui::Align::Min),
					|ui| {
						design::hint(ui, &crate::i18n::translate("devices-unofficial-hint"));
					},
				);
				ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
					if design::button_enabled(
						ui,
						!pending,
						&crate::i18n::translate("devices-reload"),
						design::ButtonKind::Outline,
					)
					.clicked()
					{
						reload = true;
					}
				});
			});
		}
		if pending {
			ui.horizontal(|ui| {
				ui.add(design::Busy::new().size(14.0));
				ui.label(crate::i18n::translate(
					if state.account_settings.auth_sessions_saving {
						"devices-logging-out"
					} else {
						"devices-loading"
					},
				));
			});
		}
		if let Some(error) = state.account_settings.auth_sessions_error {
			design::notice(ui, design::Level::Error, error);
		}
		if reload && let Some(command) = state.request_auth_sessions() {
			self.settings.devices.confirm_session = None;
			self.settings.devices.confirm_all = false;
			commands.push(command);
		}
		let Some(sessions) = state.account_settings.auth_sessions.clone() else {
			if pending {
				design::card(ui, |ui| {
					design::skeleton_rows(ui, 3, 56.0, true);
				});
			}
			return;
		};
		if sessions.items.is_empty() {
			design::card(ui, |ui| {
				ui.label(
					RichText::new(crate::i18n::translate("devices-empty"))
						.color(design::palette(ui).muted),
				);
			});
			return;
		}
		let hide_personal = self.streamer_mode_hides_personal_info();
		let current: Vec<&AuthSession> = sessions
			.items
			.iter()
			.filter(|item| item.is_current)
			.collect();
		let others: Vec<&AuthSession> = sessions
			.items
			.iter()
			.filter(|item| !item.is_current)
			.collect();
		if !current.is_empty() {
			design::group(
				ui,
				&crate::i18n::translate("devices-current-heading"),
				|ui| {
					for (index, session) in current.iter().enumerate() {
						if index > 0 {
							design::card_divider(ui);
						}
						self.device_row(ui, session, hide_personal, pending, None);
					}
				},
			);
		}
		let mut logout_one: Option<String> = None;
		let mut logout_all = false;
		if !others.is_empty() {
			design::group(ui, &crate::i18n::translate("devices-other-heading"), |ui| {
				for (index, session) in others.iter().enumerate() {
					if index > 0 {
						design::card_divider(ui);
					}
					self.device_row(ui, session, hide_personal, pending, Some(&mut logout_one));
				}
				design::card_divider(ui);
				if self.settings.devices.confirm_all {
					if let Some(confirmed) = crate::server_settings::inline_confirm_gated(
						ui,
						!pending,
						"devices-logout-all-hint",
						"devices-logout-all-confirm",
						"devices-logout-cancel",
						true,
					) {
						if confirmed && !pending {
							logout_all = true;
						}
						self.settings.devices.confirm_all = false;
						self.settings.devices.confirm_session = None;
					}
				} else {
					design::hint(ui, &crate::i18n::translate("devices-logout-all-hint"));
					ui.add_space(6.0);
					if design::button_enabled(
						ui,
						!pending,
						&crate::i18n::translate("devices-logout-all"),
						design::ButtonKind::Danger,
					)
					.clicked()
					{
						self.settings.devices.confirm_all = true;
						self.settings.devices.confirm_session = None;
					}
				}
			});
		}
		if let Some(hash) = logout_one
			&& let Some(command) = state.logout_auth_session(&hash)
		{
			commands.push(command);
		} else if logout_all && let Some(command) = state.logout_all_other_auth_sessions() {
			commands.push(command);
		}
	}

	fn device_row(
		&mut self,
		ui: &mut egui::Ui,
		session: &AuthSession,
		hide_personal: bool,
		pending: bool,
		logout_one: Option<&mut Option<String>>,
	) {
		let colors = design::palette(ui);
		ui.horizontal_top(|ui| {
			ui.spacing_mut().item_spacing.x = 12.0;
			let (icon_rect, _) = ui.allocate_exact_size(vec2(32.0, 32.0), egui::Sense::hover());
			ui.painter()
				.circle_filled(icon_rect.center(), 16.0, colors.base);
			let device_icon = {
				let os = session.os.to_ascii_lowercase();
				let platform = session.platform.to_ascii_lowercase();
				if os.contains("ios")
					|| os.contains("android")
					|| platform.contains("mobile")
					|| platform.contains("phone")
				{
					icons::Icon::DeviceMobile
				} else if platform.contains("web") || platform.contains("browser") {
					icons::Icon::Globe
				} else {
					icons::Icon::Television
				}
			};
			icons::paint(
				ui.painter(),
				device_icon,
				icon_rect.shrink(8.0),
				if session.is_current {
					colors.accent
				} else {
					colors.muted
				},
			);
			ui.vertical(|ui| {
				ui.set_width(ui.available_width());
				ui.horizontal_wrapped(|ui| {
					ui.label(
						design::semibold(ui, device_title(session), design::FONT_BODY)
							.color(colors.text_strong),
					);
					if !session.is_current
						&& let Some(target) = logout_one
					{
						ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
							let confirming = self.settings.devices.confirm_session.as_deref()
								== Some(session.id_hash.as_str());
							if confirming {
								if design::button_enabled(
									ui,
									!pending,
									&crate::i18n::translate("devices-logout-confirm"),
									design::ButtonKind::Danger,
								)
								.clicked()
								{
									*target = Some(session.id_hash.clone());
									self.settings.devices.confirm_session = None;
								}
								if design::button(
									ui,
									&crate::i18n::translate("devices-logout-cancel"),
									design::ButtonKind::Neutral,
								)
								.clicked()
								{
									self.settings.devices.confirm_session = None;
								}
							} else if design::button_enabled(
								ui,
								!pending,
								&crate::i18n::translate("devices-logout"),
								design::ButtonKind::Danger,
							)
							.clicked()
							{
								self.settings.devices.confirm_session =
									Some(session.id_hash.clone());
								self.settings.devices.confirm_all = false;
							}
						});
					}
				});
				let location = if hide_personal {
					crate::i18n::translate("devices-location-hidden")
				} else if session.location.is_empty() {
					crate::i18n::translate("devices-unknown-location")
				} else {
					session.location.clone()
				};
				let subtitle = match session.approx_last_used_time.as_deref() {
					Some(ts) if !ts.is_empty() => format!(
						"{location} · {}",
						crate::i18n::translate_args(
							"devices-last-active",
							&[("time", &format_last_active(ts))],
						)
					),
					_ => location,
				};
				ui.label(RichText::new(subtitle).size(12.0).color(colors.muted));
			});
		});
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

	fn render_devices(
		ctx: &egui::Context,
		view: &mut MessagingUi,
		state: &mut State,
	) -> Vec<String> {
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
					view.devices_settings(ui, state, &mut commands);
				},
			);
			for shape in &output.shapes {
				collect(&shape.shape, &mut labels);
			}
			output.drop_without_applying_deltas();
		}
		labels
	}

	#[test]
	fn devices_page_badges_current_session_masks_location_in_streamer_mode_and_logs_out_others() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut state = test_support::demo_state();
		let mut view = MessagingUi::default();
		view.settings.open = true;
		let normal = render_devices(&ctx, &mut view, &mut state);
		assert!(normal.iter().any(|t| t == "Current Device"));
		assert!(normal.iter().any(|t| t.contains("Synthetic City")));

		view.streamer_mode.enabled = true;
		view.streamer_mode.hide_personal_info = true;
		let masked = render_devices(&ctx, &mut view, &mut state);
		assert!(!masked.iter().any(|t| t.contains("Synthetic City")));
		assert!(masked.iter().any(|t| t.contains("Location hidden")));

		let sessions = state.account_settings.auth_sessions.as_ref().unwrap();
		let current_hash = sessions
			.items
			.iter()
			.find(|s| s.is_current)
			.unwrap()
			.id_hash
			.clone();
		assert!(sessions.items.len() >= 2);
		// Current session must remain protected from self-logout.
		assert!(state.logout_auth_session(&current_hash).is_none());
		assert!(
			state
				.account_settings
				.auth_sessions
				.as_ref()
				.unwrap()
				.items
				.iter()
				.any(|s| s.id_hash == current_hash)
		);
		let _ = state.logout_all_other_auth_sessions();
		let remaining = &state.account_settings.auth_sessions.as_ref().unwrap().items;
		assert_eq!(remaining.len(), 1);
		assert!(remaining[0].is_current);
	}
}
