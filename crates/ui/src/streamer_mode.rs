//! Streamer Mode settings page and persistent app-shell banner (`[local/UI]`).
use crate::{MessagingUi, design};
use egui::RichText;

const HIDE_PERSONAL_KEY: &str = "streamer-mode-hide-personal";
const HIDE_INVITES_KEY: &str = "streamer-mode-hide-invites";

pub(crate) fn sync_ctx(ctx: &egui::Context, hide_personal: bool, hide_invites: bool) {
	ctx.data_mut(|data| {
		data.insert_temp(egui::Id::unique(HIDE_PERSONAL_KEY), hide_personal);
		data.insert_temp(egui::Id::unique(HIDE_INVITES_KEY), hide_invites);
	});
}

pub(crate) fn hiding_personal(ctx: &egui::Context) -> bool {
	ctx.data(|data| data.get_temp::<bool>(egui::Id::unique(HIDE_PERSONAL_KEY))) == Some(true)
}

pub(crate) fn hiding_invites(ctx: &egui::Context) -> bool {
	ctx.data(|data| data.get_temp::<bool>(egui::Id::unique(HIDE_INVITES_KEY))) == Some(true)
}

impl MessagingUi {
	pub fn streamer_mode_active(&self) -> bool {
		self.streamer_mode.enabled
			|| (self.streamer_mode.auto_detect
				&& self.streamer_mode_detected.is_some()
				&& !self.streamer_mode_auto_dismissed)
	}

	pub fn streamer_mode_hides_personal_info(&self) -> bool {
		self.streamer_mode_active() && self.streamer_mode.hide_personal_info
	}

	pub fn streamer_mode_hides_invites(&self) -> bool {
		self.streamer_mode_active() && self.streamer_mode.hide_invite_links
	}

	pub fn streamer_mode_disables_sounds(&self) -> bool {
		self.streamer_mode_active() && self.streamer_mode.disable_sounds
	}

	pub fn streamer_mode_disables_notifications(&self) -> bool {
		self.streamer_mode_active() && self.streamer_mode.disable_notifications
	}

	pub fn disable_streamer_mode(&mut self) {
		self.streamer_mode.enabled = false;
		if self.streamer_mode_detected.is_some() {
			self.streamer_mode_auto_dismissed = true;
		}
	}

	pub fn set_streamer_mode_detected(&mut self, detected: Option<&'static str>) {
		if detected != self.streamer_mode_detected {
			// Clear one-shot dismissal once the broadcaster closes so a later broadcast re-arms it.
			if detected.is_none() {
				self.streamer_mode_auto_dismissed = false;
			}
			self.streamer_mode_detected = detected;
		}
	}

	/// Persistent top shell banner shown whenever Streamer Mode is active.
	pub(super) fn streamer_mode_banner(&mut self, ui: &mut egui::Ui) {
		if !self.streamer_mode_active() {
			return;
		}
		let colors = design::palette(ui);
		let inset = if !self.settings.open && self.shows_title_bar() {
			design::TRAFFIC_LIGHT_INSET
		} else {
			0.0
		};
		let fill = egui::Color32::from_rgb(0x58, 0x3b, 0xb8);
		let fill = design::desaturate(fill, design::color_saturation());
		let text_color = egui::Color32::WHITE;
		let label = match self.streamer_mode_detected {
			Some(app) if self.streamer_mode.auto_detect && !self.streamer_mode.enabled => {
				crate::i18n::translate_args("streamer-mode-banner-auto", &[("app", app)])
			}
			_ => crate::i18n::translate("streamer-mode-banner"),
		};
		let mut disable_clicked = false;
		let mut settings_clicked = false;
		egui::Panel::top("streamer-mode-banner")
			.exact_size(34.0)
			.frame(egui::Frame::new().fill(fill).inner_margin(egui::Margin {
				left: 12 + inset as i8,
				right: 12,
				top: 4,
				bottom: 4,
			}))
			.show(ui, |ui| {
				ui.horizontal_centered(|ui| {
					ui.label(design::semibold(ui, &label, 13.0).color(text_color));
					ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
						if ui
							.add(
								egui::Button::new(
									RichText::new(crate::i18n::translate(
										"streamer-mode-banner-disable",
									))
									.size(12.0)
									.strong()
									.color(text_color),
								)
								.fill(egui::Color32::from_rgba_unmultiplied(0, 0, 0, 72))
								.stroke(egui::Stroke::new(
									1.0,
									egui::Color32::from_rgba_unmultiplied(255, 255, 255, 90),
								))
								.corner_radius(4),
							)
							.clicked()
						{
							disable_clicked = true;
						}
						if !self.settings.open
							&& ui
								.add(
									egui::Button::new(
										RichText::new(crate::i18n::translate(
											"streamer-mode-banner-settings",
										))
										.size(12.0)
										.color(text_color),
									)
									.fill(egui::Color32::TRANSPARENT)
									.stroke(egui::Stroke::new(
										1.0,
										egui::Color32::from_rgba_unmultiplied(255, 255, 255, 70),
									))
									.corner_radius(4),
								)
								.clicked()
						{
							settings_clicked = true;
						}
						let _ = colors;
					});
				});
			});
		if disable_clicked {
			self.disable_streamer_mode();
		} else if settings_clicked {
			self.open_streamer_mode_settings();
		}
	}

	pub(super) fn streamer_mode_settings(&mut self, ui: &mut egui::Ui) {
		design::card(ui, |ui| {
			let before_manual = self.streamer_mode.enabled;
			design::switch(
				ui,
				"streamer-mode-enable",
				Some("streamer-mode-enable-desc"),
				&mut self.streamer_mode.enabled,
			);
			if !before_manual && self.streamer_mode.enabled {
				self.streamer_mode_auto_dismissed = false;
			}
			design::card_divider(ui);
			let before_auto = self.streamer_mode.auto_detect;
			design::switch(
				ui,
				"streamer-mode-auto-detect",
				Some("streamer-mode-auto-detect-desc"),
				&mut self.streamer_mode.auto_detect,
			);
			if !before_auto && self.streamer_mode.auto_detect {
				self.streamer_mode_auto_dismissed = false;
			}
			if let Some(app) = self.streamer_mode_detected {
				ui.add_space(6.0);
				design::notice(
					ui,
					design::Level::Info,
					&crate::i18n::translate_args("streamer-mode-detected", &[("app", app)]),
				);
			}
		});
		design::group(
			ui,
			&crate::i18n::translate("streamer-mode-options-heading"),
			|ui| {
				design::switch(
					ui,
					"streamer-mode-hide-personal",
					Some("streamer-mode-hide-personal-desc"),
					&mut self.streamer_mode.hide_personal_info,
				);
				design::card_divider(ui);
				design::switch(
					ui,
					"streamer-mode-hide-invites",
					Some("streamer-mode-hide-invites-desc"),
					&mut self.streamer_mode.hide_invite_links,
				);
				design::card_divider(ui);
				design::switch(
					ui,
					"streamer-mode-disable-sounds",
					Some("streamer-mode-disable-sounds-desc"),
					&mut self.streamer_mode.disable_sounds,
				);
				design::card_divider(ui);
				design::switch(
					ui,
					"streamer-mode-disable-notifications",
					Some("streamer-mode-disable-notifications-desc"),
					&mut self.streamer_mode.disable_notifications,
				);
			},
		);
	}
}

#[cfg(test)]
mod tests {
	use crate::MessagingUi;

	#[test]
	fn streamer_mode_manual_auto_detect_dismiss_and_granular_flags_work() {
		let mut view = MessagingUi::default();
		assert!(!view.streamer_mode_active());
		assert!(!view.streamer_mode_hides_personal_info());
		assert!(!view.streamer_mode_hides_invites());
		assert!(!view.streamer_mode_disables_sounds());
		assert!(!view.streamer_mode_disables_notifications());

		// Auto-detect activates Streamer Mode when OBS is spotted.
		view.streamer_mode.auto_detect = true;
		view.set_streamer_mode_detected(Some("OBS Studio"));
		assert!(view.streamer_mode_active());
		assert!(view.streamer_mode_hides_personal_info());
		assert!(view.streamer_mode_hides_invites());
		assert!(view.streamer_mode_disables_sounds());
		assert!(view.streamer_mode_disables_notifications());

		// Granular toggle disables invite redaction while keeping personal info hidden.
		view.streamer_mode.hide_invite_links = false;
		assert!(!view.streamer_mode_hides_invites());
		assert!(view.streamer_mode_hides_personal_info());

		// One-click Disable dismisses the active auto-detect session until OBS closes and restarts.
		view.disable_streamer_mode();
		assert!(!view.streamer_mode_active());
		view.set_streamer_mode_detected(Some("OBS Studio"));
		assert!(!view.streamer_mode_active());
		view.set_streamer_mode_detected(None);
		view.set_streamer_mode_detected(Some("OBS Studio"));
		assert!(view.streamer_mode_active());

		// Manual enable works independently of auto-detect.
		view.streamer_mode.auto_detect = false;
		view.set_streamer_mode_detected(None);
		assert!(!view.streamer_mode_active());
		view.streamer_mode.enabled = true;
		assert!(view.streamer_mode_active());
	}
}
