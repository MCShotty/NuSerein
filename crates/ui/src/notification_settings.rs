//! Device notification sections; message alerts, sounds and badges are stored locally.
use crate::{MessagingUi, design};
use model::notification_preferences::Sound;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Tab {
	#[default]
	Overview,
	Sounds,
	Badges,
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn notification_controls_change_real_state_and_emit_preview_requests() {
		fn texts(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
			match shape {
				egui::Shape::Text(t) => {
					out.push((t.galley.job.text.clone(), t.visual_bounding_rect()))
				}
				egui::Shape::Vec(shapes) => {
					for shape in shapes {
						texts(shape, out);
					}
				}
				_ => {}
			}
		}
		for (width, dark) in [(320.0, true), (900.0, false)] {
			let ctx = egui::Context::default();
			ctx.enable_accesskit();
			ctx.set_visuals(if dark {
				egui::Visuals::dark()
			} else {
				egui::Visuals::light()
			});
			let mut view = MessagingUi::default();
			let render = |view: &mut MessagingUi, events| {
				let mut labels = vec![];
				let mut buttons = vec![];
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(width, 3600.0),
						)),
						events,
						focused: true,
						..Default::default()
					},
					|ui| {
						view.notification_settings(ui, true);
						assert!(
							ui.min_rect().width() <= width,
							"notification settings overflow"
						);
					},
				);
				for shape in &output.shapes {
					texts(&shape.shape, &mut labels);
				}
				if let Some(update) = &output.platform_output.accesskit_update {
					for (_, node) in &update.nodes {
						if node.role() == egui::Role::Button
							&& let Some(label) = node.label()
							&& let Some(bounds) = node.bounds()
						{
							buttons.push((
								label.to_owned(),
								egui::Rect::from_min_max(
									egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
									egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
								),
							));
						}
					}
				}
				output.drop_without_applying_deltas();
				(labels, buttons)
			};
			let (labels, buttons) = render(&mut view, vec![]);
			for label in [
				"Overview",
				"Sounds",
				"Badges",
				"Enable Unread Message Badge",
				"Incoming Ring",
				"Microphone Muted",
				"Microphone Unmuted",
				"Deafen",
				"Undeafen",
				"Sound Volume",
				"Disable All Notification Sounds",
			] {
				assert!(
					labels.iter().any(|(s, _)| s.eq_ignore_ascii_case(label)),
					"missing {label}"
				);
			}
			for label in ["Email", "Advanced"] {
				assert!(!labels.iter().any(|(s, _)| s == label), "stale {label}");
			}
			for (label, sound) in [
				("Outgoing ring", Sound::OutgoingRing),
				("Camera on", Sound::CameraOn),
				("Screen share started", Sound::ScreenShareOn),
				("Call joined", Sound::UserJoin),
				("User left call", Sound::UserLeave),
			] {
				let expected = format!("Preview Sound: {label}");
				let point = buttons
					.iter()
					.find(|(text, _)| text == &expected)
					.unwrap_or_else(|| panic!("missing preview for {label}"))
					.1
					.center();
				for pressed in [true, false] {
					render(
						&mut view,
						vec![
							egui::Event::PointerMoved(point),
							egui::Event::PointerButton {
								pos: point,
								button: egui::PointerButton::Primary,
								pressed,
								modifiers: egui::Modifiers::NONE,
							},
						],
					);
				}
				assert_eq!(view.notification_preview.take(), Some(sound));
			}
			let (_, buttons) = render(&mut view, vec![]);
			let point = buttons
				.iter()
				.find(|(text, _)| text == "Preview Sound: New message")
				.unwrap()
				.1
				.center();
			for pressed in [true, false] {
				render(
					&mut view,
					vec![
						egui::Event::PointerMoved(point),
						egui::Event::PointerButton {
							pos: point,
							button: egui::PointerButton::Primary,
							pressed,
							modifiers: egui::Modifiers::NONE,
						},
					],
				);
			}
			assert_eq!(view.notification_preview.take(), Some(Sound::Message));
		}
	}
}
impl Tab {
	pub const ALL: [Self; 3] = [Self::Overview, Self::Sounds, Self::Badges];
	pub fn label(self) -> &'static str {
		match self {
			Self::Overview => "notification-settings-tab-overview",
			Self::Sounds => "notification-settings-tab-sounds",
			Self::Badges => "notification-settings-tab-badges",
		}
	}
}
#[derive(Default)]
pub(super) struct Navigation {
	pub active: Tab,
	pub jump: Option<Tab>,
}
impl Navigation {
	fn heading(&mut self, ui: &mut egui::Ui, tab: Tab) {
		if tab != Tab::Overview {
			ui.add_space(12.0);
		}
		let heading = ui.label(design::eyebrow(ui, tab.label(), design::palette(ui).muted));
		if heading.rect.top() <= ui.clip_rect().top() + 28.0 {
			self.active = tab;
		}
		if self.jump == Some(tab) {
			ui.scroll_to_rect(heading.rect.expand(8.0), Some(egui::Align::Min));
			self.jump = None;
		}
	}
}
impl MessagingUi {
	pub(super) fn notification_settings(&mut self, ui: &mut egui::Ui, demo: bool) {
		if ui.available_width() < 500.0 {
			let labels: Vec<&str> = Tab::ALL.iter().map(|tab| tab.label()).collect();
			let selected = Tab::ALL
				.iter()
				.position(|tab| *tab == self.settings.notifications.active)
				.unwrap_or(0);
			if let Some(index) =
				design::tab_bar(ui, "notification-narrow-tabs", &labels, &[], selected)
				&& let Some(&tab) = Tab::ALL.get(index)
			{
				self.settings.notifications.jump = Some(tab);
			}
			ui.add_space(6.0);
		}
		self.settings.notifications.heading(ui, Tab::Overview);
		design::card(ui, |ui| {
			design::switch(
				ui,
				"notification-settings-notification-settings-enable-desktop-notifications",
				Some(
					"notification-settings-notification-settings-for-per-channel-or-per-server-notifications-right-click-the",
				),
				&mut self.notifications_enabled,
			);
			design::card_divider(ui);
			design::switch(
				ui,
				"notification-hide-preview",
				Some("notification-hide-preview-desc"),
				&mut self.notification_options.hide_message_preview,
			);
			design::card_divider(ui);
			design::switch(
				ui,
				"notification-taskbar-flash",
				Some("notification-taskbar-flash-desc"),
				&mut self.notification_options.taskbar_flash,
			);
			design::card_divider(ui);
			design::switch(
				ui,
				"notification-friend-online",
				Some("notification-friend-online-desc"),
				&mut self.notification_options.friend_online_notifications,
			);
			if !demo && !self.notification_status.is_empty() {
				design::hint(ui, self.notification_status);
			}
		});
		design::group(
			ui,
			&crate::i18n::translate("notification-tts-heading"),
			|ui| {
				design::slider_row(
					ui,
					"notification-tts-rate",
					Some("notification-tts-rate-desc"),
					&mut self.notification_options.tts_rate_percent,
					model::notification_preferences::MIN_TTS_RATE_PERCENT
						..=model::notification_preferences::MAX_TTS_RATE_PERCENT,
					"%",
				);
				design::card_divider(ui);
				design::row(
					ui,
					"notification-tts-scope",
					Some("notification-tts-scope-desc"),
					|ui| {
						egui::ComboBox::from_id_salt("notification-tts-scope")
							.width(ui.available_width().min(220.0))
							.selected_text(tts_scope_label(self.notification_options.tts_scope))
							.show_ui(ui, |ui| {
								for scope in model::notification_preferences::TtsScope::ALL {
									ui.selectable_value(
										&mut self.notification_options.tts_scope,
										scope,
										tts_scope_label(scope),
									);
								}
							});
					},
				);
			},
		);
		self.settings.notifications.heading(ui, Tab::Sounds);
		design::card(ui, |ui| {
			design::slider_row(
				ui,
				"notification-settings-notification-settings-sound-volume",
				Some(
					"notification-settings-notification-settings-adjusts-the-volume-of-all-notification-sounds-and-ringtones",
				),
				&mut self.notification_options.volume,
				0..=100,
				"%",
			);
			design::card_divider(ui);
			design::switch(
				ui,
				"notification-settings-notification-settings-disable-all-notification-sounds",
				Some(
					"notification-settings-notification-settings-disables-notification-sounds-your-individual-sound-preferences-are-saved",
				),
				&mut self.notification_options.disable_sounds,
			);
			design::card_divider(ui);
			let sounds = vec![
				(
					"notification-sound-message",
					&mut self.notification_options.new_message,
					Sound::Message,
				),
				(
					"notification-sound-current-channel",
					&mut self.notification_options.current_channel,
					Sound::CurrentChannel,
				),
				(
					"notification-sound-incoming-ring",
					&mut self.notification_options.incoming_ring,
					Sound::IncomingRing,
				),
				(
					"notification-sound-outgoing-ring",
					&mut self.notification_options.outgoing_ring,
					Sound::OutgoingRing,
				),
				(
					"notification-sound-mute",
					&mut self.notification_options.mute,
					Sound::Mute,
				),
				(
					"notification-sound-unmute",
					&mut self.notification_options.unmute,
					Sound::Unmute,
				),
				(
					"notification-sound-deafen",
					&mut self.notification_options.deafen,
					Sound::Deafen,
				),
				(
					"notification-sound-undeafen",
					&mut self.notification_options.undeafen,
					Sound::Undeafen,
				),
				(
					"notification-sound-camera-on",
					&mut self.notification_options.camera_on,
					Sound::CameraOn,
				),
				(
					"notification-sound-screen-share-on",
					&mut self.notification_options.screen_share_on,
					Sound::ScreenShareOn,
				),
				(
					"notification-sound-user-join",
					&mut self.notification_options.user_join,
					Sound::UserJoin,
				),
				(
					"notification-sound-user-leave",
					&mut self.notification_options.user_leave,
					Sound::UserLeave,
				),
				(
					"notification-sound-ptt-activate",
					&mut self.notification_options.ptt_activate,
					Sound::PttActivate,
				),
				(
					"notification-sound-ptt-deactivate",
					&mut self.notification_options.ptt_deactivate,
					Sound::PttDeactivate,
				),
				(
					"notification-sound-disconnect",
					&mut self.notification_options.disconnect,
					Sound::Disconnect,
				),
				(
					"notification-sound-stream-started",
					&mut self.notification_options.stream_started,
					Sound::StreamStarted,
				),
				(
					"notification-sound-stream-ended",
					&mut self.notification_options.stream_ended,
					Sound::StreamEnded,
				),
				(
					"notification-sound-viewer-join",
					&mut self.notification_options.viewer_join,
					Sound::ViewerJoin,
				),
				(
					"notification-sound-viewer-leave",
					&mut self.notification_options.viewer_leave,
					Sound::ViewerLeave,
				),
				(
					"notification-sound-moved",
					&mut self.notification_options.moved,
					Sound::Moved,
				),
				(
					"notification-sound-stage-invite",
					&mut self.notification_options.stage_invite,
					Sound::StageInvite,
				),
			];
			for (index, (label, value, sound)) in sounds.into_iter().enumerate() {
				if index > 0 {
					design::card_divider(ui);
				}
				let preview_label = format!(
					"{}: {}",
					crate::i18n::translate(
						"notification-settings-notification-settings-preview-sound",
					),
					crate::i18n::translate_if_key(label),
				);
				ui.horizontal(|ui| {
					ui.spacing_mut().item_spacing.x = 6.0;
					let switch_w = (ui.available_width() - 34.0).max(80.0);
					ui.allocate_ui_with_layout(
						egui::vec2(switch_w, 0.0),
						egui::Layout::top_down(egui::Align::Min),
						|ui| {
							ui.set_width(switch_w);
							design::switch(ui, label, None, value);
						},
					);
					if crate::icons::button(ui, crate::icons::Icon::Play, 28.0, &preview_label)
						.on_hover_text(preview_label)
						.clicked()
					{
						self.notification_preview = Some(sound);
					}
				});
			}
			if !self.notification_sound_status.is_empty() {
				design::card_divider(ui);
				design::notice(ui, design::Level::Warning, self.notification_sound_status);
			}
		});
		ui.add_space(4.0);
		design::card(ui, |ui| {
			if design::row(
				ui,
				"notification-settings-notification-settings-voice-video",
				Some(
					"notification-settings-notification-settings-ringtones-call-devices-and-microphone-processing",
				),
				|ui| {
					design::button(
						ui,
						&crate::i18n::translate("notification-settings-notification-settings-open"),
						design::ButtonKind::Outline,
					)
				},
			)
			.clicked()
			{
				self.open_voice_settings();
			}
		});
		self.settings.notifications.heading(ui, Tab::Badges);
		design::card(ui, |ui| {
			let supported = cfg!(any(target_os = "windows", target_os = "macos"));
			ui.add_enabled_ui(supported, |ui| {
				design::switch(
					ui,
					"notification-settings-notification-settings-enable-unread-message-badge",
					Some(if supported {
						"notification-settings-notification-settings-shows-a-red-badge-on-the-app-icon-when-you"
					} else {
						"notification-settings-notification-settings-app-icon-badges-are-not-available-on-this-platform-yet"
					}),
					&mut self.notification_options.unread_badge,
				);
			});
		});
	}
}

fn tts_scope_label(scope: model::notification_preferences::TtsScope) -> String {
	crate::i18n::translate(match scope {
		model::notification_preferences::TtsScope::AllChannels => "notification-tts-all",
		model::notification_preferences::TtsScope::CurrentChannel => "notification-tts-current",
		model::notification_preferences::TtsScope::Never => "notification-tts-never",
	})
}
