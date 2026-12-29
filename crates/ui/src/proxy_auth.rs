//! Host-owned proxy credentials; never added to plugin form values.
use crate::design;
use zeroize::{Zeroize, Zeroizing};

pub struct Request {
	pub endpoint: String,
	pub credentials: Option<(Zeroizing<String>, Zeroizing<String>)>,
}
#[derive(Default)]
pub struct Form {
	username: Zeroizing<String>,
	password: Zeroizing<String>,
	confirm_remove: bool,
	pub request: Option<Request>,
	pub status: String,
	pub busy: bool,
}
impl Form {
	pub fn clear_draft(&mut self) {
		self.username.zeroize();
		self.password.zeroize();
		self.confirm_remove = false;
	}
	pub(crate) fn overlay_open(&self) -> bool {
		false
	}
	fn queue_save(&mut self, endpoint: &str) {
		self.request = Some(Request {
			endpoint: endpoint.into(),
			credentials: Some((self.username.clone(), self.password.clone())),
		});
	}

	pub fn show(&mut self, ui: &mut egui::Ui, endpoint: &str, manual: bool) {
		ui.collapsing(crate::i18n::translate("proxy-auth-heading"), |ui| {
			design::card(ui, |ui| {
				design::hint(ui, &crate::i18n::translate("proxy-auth-description"));
				ui.add_space(6.0);
				ui.add_enabled_ui(manual && !self.busy, |ui| {
					if url::Url::parse(endpoint).is_ok_and(|url| url.scheme() == "http") {
						design::notice(
							ui,
							design::Level::Warning,
							&crate::i18n::translate("proxy-auth-http-warning"),
						);
						ui.add_space(6.0);
					}
					credential_input(
						ui,
						&crate::i18n::translate("proxy-auth-username"),
						&mut self.username,
						false,
						256,
					);
					ui.add_space(6.0);
					credential_input(
						ui,
						&crate::i18n::translate("proxy-auth-password"),
						&mut self.password,
						true,
						1024,
					);
					ui.add_space(8.0);
					ui.horizontal_wrapped(|ui| {
						if design::button(ui, "proxy-auth-save", design::ButtonKind::Primary)
							.clicked()
						{
							self.queue_save(endpoint);
						}
						if design::button(ui, "proxy-auth-remove", design::ButtonKind::Danger)
							.clicked()
						{
							self.confirm_remove = true;
						}
					});
				});
				if !manual {
					self.confirm_remove = false;
					ui.add_space(4.0);
					design::hint(ui, &crate::i18n::translate("proxy-auth-url-mode-required"));
				} else if self.confirm_remove {
					ui.add_space(6.0);
					if let Some(confirmed) = crate::server_settings::inline_confirm_gated(
						ui,
						!self.busy,
						"proxy-auth-remove-confirm-message",
						"proxy-auth-remove-confirm-action",
						"dialog-module-cancel",
						true,
					) {
						if confirmed && !self.busy {
							self.clear_draft();
							self.request = Some(Request {
								endpoint: endpoint.into(),
								credentials: None,
							});
						} else if !confirmed {
							self.confirm_remove = false;
						}
					}
				}
				if !self.status.is_empty() {
					ui.add_space(4.0);
					design::hint(ui, &crate::i18n::translate_if_key(&self.status));
				}
			});
		});
	}
}

fn credential_input(
	ui: &mut egui::Ui,
	label: &str,
	value: &mut Zeroizing<String>,
	password: bool,
	limit: usize,
) -> egui::Id {
	let label = ui.label(label);
	let response = design::input(
		ui,
		egui::TextEdit::singleline(&mut **value)
			.align(egui::Align2::LEFT_CENTER)
			.id_salt(("host-proxy-credential", password))
			.password(password)
			.char_limit(limit),
	);
	let id = response.id;
	// Password masking still records raw text in egui's persistent undo history.
	if let Some(mut state) = egui::text_edit::TextEditState::load(ui.ctx(), id) {
		state.clear_undoer();
		state.store(ui.ctx(), id);
	}
	response.labelled_by(label.id);
	id
}
#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn rejected_save_keeps_the_draft_until_host_acceptance() {
		let mut form = Form {
			username: Zeroizing::new("owner".into()),
			password: Zeroizing::new("synthetic-password".into()),
			..Default::default()
		};
		form.queue_save("http://not-yet-applied.invalid/");
		// The host rejects the request without starting credential IO.
		drop(form.request.take());
		assert_eq!(form.username.as_str(), "owner");
		assert_eq!(form.password.as_str(), "synthetic-password");
		form.queue_save("http://applied.invalid/");
		form.clear_draft();
		assert!(form.username.is_empty() && form.password.is_empty());
		let (username, password) = form.request.take().unwrap().credentials.unwrap();
		assert_eq!(username.as_str(), "owner");
		assert_eq!(password.as_str(), "synthetic-password");
	}

	#[test]
	fn clearing_password_cannot_restore_it_from_widget_undo_history() {
		let ctx = egui::Context::default();
		let mut password = Zeroizing::new("synthetic-password".into());
		let mut id = None;
		let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
			id = Some(credential_input(ui, "Password", &mut password, true, 1024));
		});
		output.textures_delta.clear();
		password.zeroize();
		let state = egui::text_edit::TextEditState::load(&ctx, id.unwrap()).unwrap();
		let current = (
			egui::text::CCursorRange::one(egui::text::CCursor::new(0)),
			String::new(),
		);
		assert!(!state.undoer().has_undo(&current));
		assert!(password.is_empty());
	}

	#[test]
	fn removing_saved_proxy_credentials_requires_confirmation_and_cancels_cleanly() {
		let ctx = egui::Context::default();
		crate::design::apply(&ctx);
		ctx.all_styles_mut(|style| style.animation_time = 0.0);
		let mut form = Form {
			username: Zeroizing::new("owner".into()),
			password: Zeroizing::new("synthetic-password".into()),
			..Default::default()
		};
		let step = |form: &mut Form, events| {
			let mut labels = Vec::new();
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(800.0, 600.0),
					)),
					focused: true,
					events,
					..Default::default()
				},
				|ui| form.show(ui, "https://proxy.invalid/", true),
			);
			for shape in &output.shapes {
				crate::test_ui::visual_text(&shape.shape, &mut labels);
			}
			output.drop_without_applying_deltas();
			labels
		};
		let click = |form: &mut Form, labels: &[(String, egui::Rect)], label: &str| {
			let pos = labels
				.iter()
				.rfind(|(text, _)| text == label)
				.unwrap_or_else(|| panic!("missing {label}: {labels:?}"))
				.1
				.center();
			for pressed in [true, false] {
				step(
					form,
					vec![
						egui::Event::PointerMoved(pos),
						egui::Event::PointerButton {
							pos,
							button: egui::PointerButton::Primary,
							pressed,
							modifiers: egui::Modifiers::NONE,
						},
					],
				);
			}
		};

		let labels = step(&mut form, vec![]);
		click(&mut form, &labels, "Proxy authentication");
		let labels = step(&mut form, vec![]);
		click(&mut form, &labels, "Remove saved credentials");
		assert!(form.request.is_none());
		assert_eq!(form.username.as_str(), "owner");
		let _ = step(&mut form, vec![]);
		let labels = step(&mut form, vec![]);
		click(&mut form, &labels, "Cancel");
		assert!(form.request.is_none());
		assert_eq!(form.username.as_str(), "owner");

		let labels = step(&mut form, vec![]);
		click(&mut form, &labels, "Remove saved credentials");
		let _ = step(&mut form, vec![]);
		let labels = step(&mut form, vec![]);
		click(&mut form, &labels, "Remove saved proxy login");
		let removed = form.request.take().expect("confirmed credential removal");
		assert_eq!(removed.endpoint, "https://proxy.invalid/");
		assert!(removed.credentials.is_none());
		assert!(form.username.is_empty() && form.password.is_empty());
	}
}
