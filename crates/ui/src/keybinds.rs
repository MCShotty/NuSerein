//! Remappable application shortcuts and the device-local global push-to-talk binding.
use crate::design;
use egui::{Event, InputState, Key, Modifiers, RichText};
use model::{KeyChord, KeybindAction, Keybinds};

const NAVIGATION: &[KeybindAction] = &[
	KeybindAction::ShowShortcuts,
	KeybindAction::SwitchConversation,
	KeybindAction::SearchConversation,
	KeybindAction::NavigateBack,
	KeybindAction::NavigateForward,
	KeybindAction::NextChannel,
	KeybindAction::PreviousChannel,
	KeybindAction::NextServer,
	KeybindAction::PreviousServer,
	KeybindAction::NextUnreadConversation,
	KeybindAction::PreviousUnreadConversation,
	KeybindAction::NextUnreadMention,
	KeybindAction::PreviousUnreadMention,
	KeybindAction::JumpToUnread,
	KeybindAction::MarkChannelRead,
	KeybindAction::MarkServerRead,
	KeybindAction::ReturnToVoice,
	KeybindAction::TogglePins,
	KeybindAction::ToggleMembers,
	KeybindAction::ToggleInbox,
	KeybindAction::OpenSettings,
	KeybindAction::CloseOverlay,
];

fn action_label(action: KeybindAction) -> String {
	crate::i18n::translate_if_key(match action {
		KeybindAction::NextUnreadConversation => "qol-next-unread",
		KeybindAction::PreviousUnreadConversation => "qol-previous-unread",
		KeybindAction::JumpToUnread => "qol-jump-unread",
		KeybindAction::PushToTalkPriority => "keybinds-action-ptt-priority",
		_ => action.label(),
	})
}
const MESSAGES: &[KeybindAction] = &[
	KeybindAction::SendMessage,
	KeybindAction::InsertNewLine,
	KeybindAction::EditLastMessage,
];
const FORMATTING: &[KeybindAction] = &[
	KeybindAction::Bold,
	KeybindAction::Italic,
	KeybindAction::Underline,
	KeybindAction::Strikethrough,
	KeybindAction::InlineCode,
	KeybindAction::CodeBlock,
	KeybindAction::Spoiler,
];
const VOICE: &[KeybindAction] = &[
	KeybindAction::ToggleMute,
	KeybindAction::ToggleDeafen,
	KeybindAction::PushToTalk,
	KeybindAction::PushToTalkPriority,
	KeybindAction::PushToMute,
	KeybindAction::ToggleCamera,
	KeybindAction::ToggleScreenShare,
	KeybindAction::DisconnectVoice,
	KeybindAction::ToggleSoundboard,
];

const REFERENCE_NAVIGATION: &[KeybindAction] = &[
	KeybindAction::SwitchConversation,
	KeybindAction::SearchConversation,
	KeybindAction::NavigateBack,
	KeybindAction::NavigateForward,
	KeybindAction::NextChannel,
	KeybindAction::PreviousChannel,
	KeybindAction::NextServer,
	KeybindAction::PreviousServer,
	KeybindAction::NextUnreadConversation,
	KeybindAction::PreviousUnreadConversation,
	KeybindAction::NextUnreadMention,
	KeybindAction::PreviousUnreadMention,
	KeybindAction::JumpToUnread,
	KeybindAction::MarkChannelRead,
	KeybindAction::MarkServerRead,
	KeybindAction::ReturnToVoice,
	KeybindAction::TogglePins,
	KeybindAction::ToggleMembers,
	KeybindAction::ToggleInbox,
];
const REFERENCE_CHAT: &[KeybindAction] = &[
	KeybindAction::SendMessage,
	KeybindAction::InsertNewLine,
	KeybindAction::EditLastMessage,
	KeybindAction::Bold,
	KeybindAction::Italic,
	KeybindAction::Underline,
	KeybindAction::Strikethrough,
	KeybindAction::InlineCode,
	KeybindAction::CodeBlock,
	KeybindAction::Spoiler,
];
const REFERENCE_GENERAL: &[KeybindAction] = &[
	KeybindAction::ShowShortcuts,
	KeybindAction::OpenSettings,
	KeybindAction::CloseOverlay,
	KeybindAction::CopyIssueDiagnostics,
];

/// Dedicated `Ctrl+/` Keyboard Shortcuts reference modal grouped by section.
/// Returns `true` when the user clicks the button to open Settings -> Keybinds.
pub(super) fn show_shortcuts_modal(
	ctx: &egui::Context,
	bindings: &Keybinds,
	open: &mut bool,
) -> bool {
	if !*open {
		return false;
	}
	let colors = design::palette_for(ctx);
	let mut open_settings = false;
	let mut close = false;
	let response = crate::dialog::Dialog::new(
		"keyboard-shortcuts-reference",
		crate::i18n::translate("shortcuts-modal-title"),
	)
	.subtitle(crate::i18n::translate("shortcuts-modal-subtitle"))
	.width(crate::dialog::WIDTH_WIDE)
	.show(ctx, |dialog| {
		dialog.scroll(200.0, |ui| {
			let sections = [
				("shortcuts-modal-navigation", REFERENCE_NAVIGATION),
				("shortcuts-modal-chat", REFERENCE_CHAT),
				("shortcuts-modal-voice", VOICE),
				("shortcuts-modal-general", REFERENCE_GENERAL),
			];
			for (idx, (heading_key, actions)) in sections.into_iter().enumerate() {
				if idx > 0 {
					ui.add_space(10.0);
				}
				let heading = crate::i18n::translate(heading_key);
				design::group(ui, &heading, |ui| {
					for (row_idx, action) in actions.iter().copied().enumerate() {
						if row_idx > 0 {
							design::card_divider(ui);
						}
						let chord = bindings.chord(action);
						ui.horizontal(|ui| {
							ui.set_min_height(design::ROW_HEIGHT);
							ui.label(
								RichText::new(action_label(action))
									.size(design::FONT_BODY)
									.color(colors.text),
							);
							ui.with_layout(
								egui::Layout::right_to_left(egui::Align::Center),
								|ui| {
									if chord.is_empty() {
										ui.label(
											RichText::new(crate::i18n::translate(
												"keybinds-key-unassigned",
											))
											.size(design::FONT_CAPTION)
											.color(colors.muted),
										);
									} else {
										for part in chord_parts(chord).into_iter().rev() {
											egui::Frame::new()
												.fill(colors.raised)
												.stroke(egui::Stroke::new(1.0, colors.border))
												.corner_radius(design::RADIUS_MICRO)
												.inner_margin(egui::Margin::symmetric(6, 2))
												.show(ui, |ui| {
													ui.label(
														RichText::new(part)
															.size(design::FONT_CAPTION)
															.color(colors.text_strong)
															.family(design::medium_family(
																ui.ctx(),
															)),
													);
												});
										}
									}
								},
							);
						});
					}
				});
			}
		});
		dialog.footer(|ui| {
			if design::button(
				ui,
				&crate::i18n::translate("shortcuts-modal-customize"),
				design::ButtonKind::Primary,
			)
			.clicked()
			{
				open_settings = true;
				close = true;
			}
			if design::button(
				ui,
				&crate::i18n::translate("switcher-show-close"),
				design::ButtonKind::Outline,
			)
			.clicked()
			{
				close = true;
			}
		});
	});
	if close || response.close {
		*open = false;
	}
	open_settings
}

pub(super) fn show(
	ui: &mut egui::Ui,
	bindings: &mut Keybinds,
	capturing: &mut Option<KeybindAction>,
	global_status: &str,
) {
	section(
		ui,
		"keybinds-section-navigation",
		"keybinds-section-navigation-desc",
		NAVIGATION,
		bindings,
		capturing,
	);
	section(
		ui,
		"keybinds-section-messages",
		"keybinds-section-messages-desc",
		MESSAGES,
		bindings,
		capturing,
	);
	section(
		ui,
		"keybinds-section-formatting",
		"keybinds-section-formatting-desc",
		FORMATTING,
		bindings,
		capturing,
	);
	section(
		ui,
		"keybinds-section-development",
		"keybinds-section-development-desc",
		&[KeybindAction::CopyIssueDiagnostics],
		bindings,
		capturing,
	);
	show_voice(ui, bindings, capturing, global_status);
}

pub(super) fn show_voice(
	ui: &mut egui::Ui,
	bindings: &mut Keybinds,
	capturing: &mut Option<KeybindAction>,
	global_status: &str,
) {
	voice_section(ui, bindings, capturing);
	design::group(
		ui,
		&crate::i18n::translate("keybinds-show-voice-global-availability"),
		|ui| {
			design::switch(
				ui,
				"keybinds-show-voice-enable-global-keybinds",
				Some(
					"keybinds-show-voice-use-voice-shortcuts-while-another-app-is-focused-when-off",
				),
				&mut bindings.global_enabled,
			);
			if bindings.global_enabled {
				design::hint(ui, global_status);
			}
		},
	);
	capture(ui, bindings, capturing);
}

fn voice_section(
	ui: &mut egui::Ui,
	bindings: &mut Keybinds,
	capturing: &mut Option<KeybindAction>,
) {
	section(
		ui,
		"keybinds-section-voice",
		"keybinds-section-voice-desc",
		VOICE,
		bindings,
		capturing,
	);
}

#[derive(Clone, Copy)]
struct ConflictNotice {
	action: KeybindAction,
	conflicting_action: KeybindAction,
}

impl Default for ConflictNotice {
	fn default() -> Self {
		Self {
			action: KeybindAction::ShowShortcuts,
			conflicting_action: KeybindAction::ShowShortcuts,
		}
	}
}

/// Set on the frame a shortcut button starts capture, so the Enter or Space that
/// activated it from the keyboard is not recorded as the new binding.
#[derive(Clone, Copy, Default)]
struct CaptureStarted;

fn capture(ui: &mut egui::Ui, bindings: &mut Keybinds, capturing: &mut Option<KeybindAction>) {
	if let Some(action) = *capturing {
		if ui
			.data_mut(|data| data.remove_temp::<CaptureStarted>(capture_started_id()))
			.is_some()
		{
			return;
		}
		let mut captured = None;
		let mut cancelled = false;
		for event in ui.input(|input| input.events.clone()) {
			match event {
				Event::Key {
					key,
					pressed: true,
					repeat: false,
					modifiers,
					..
				} => {
					if key == Key::Escape && modifiers.is_none() {
						cancelled = true;
					} else if let Some(name) = key_name(key) {
						captured = Some(KeyChord::new(name, modifier_bits(modifiers)));
					}
					break;
				}
				// Left and right click stay reserved for pointing, so either one cancels.
				Event::PointerButton {
					button,
					pressed: true,
					modifiers,
					..
				} => {
					match button_name(button) {
						Some(name) => {
							captured = Some(KeyChord::new(name, modifier_bits(modifiers)))
						}
						None => cancelled = true,
					}
					break;
				}
				_ => {}
			}
		}
		if cancelled || captured.is_some() {
			// The press that ended capture must not also act on the rest of this frame.
			ui.input_mut(|input| {
				input.events.retain(|event| {
					!matches!(
						event,
						Event::PointerButton { pressed: true, .. }
							| Event::Key { pressed: true, .. }
					)
				});
			});
		}
		if cancelled {
			*capturing = None;
		} else if let Some(chord) = captured {
			apply_binding(ui, bindings, action, chord);
			*capturing = None;
		}
	}
}

fn binding_conflict(
	bindings: &Keybinds,
	action: KeybindAction,
	chord: &KeyChord,
) -> Option<KeybindAction> {
	if chord.is_empty() {
		return None;
	}
	KeybindAction::ALL.into_iter().find(|other| {
		*other != action
			&& !action.allows_shared_chord(*other)
			&& !bindings.chord(*other).is_empty()
			&& bindings.chord(*other) == chord
	})
}

fn apply_binding(ui: &egui::Ui, bindings: &mut Keybinds, action: KeybindAction, chord: KeyChord) {
	let id = egui::Id::unique("keybind_conflict");
	if let Some(conflicting_action) = binding_conflict(bindings, action, &chord) {
		ui.data_mut(|data| {
			data.insert_temp(
				id,
				ConflictNotice {
					action,
					conflicting_action,
				},
			)
		});
		ui.ctx().request_repaint();
	} else {
		*bindings.chord_mut(action) = chord;
		ui.data_mut(|data| data.remove_temp::<ConflictNotice>(id));
	}
}

fn section(
	ui: &mut egui::Ui,
	title: &str,
	description: &str,
	actions: &[KeybindAction],
	bindings: &mut Keybinds,
	capturing: &mut Option<KeybindAction>,
) {
	let title = crate::i18n::translate(title);
	let description = crate::i18n::translate(description);
	design::group(ui, &title, |ui| {
		design::hint(ui, &description);
		ui.add_space(4.0);
		for (index, action) in actions.iter().copied().enumerate() {
			if index > 0 {
				design::card_divider(ui);
			}
			row(ui, action, bindings, capturing);
		}
	});
}

fn row(
	ui: &mut egui::Ui,
	action: KeybindAction,
	bindings: &mut Keybinds,
	capturing: &mut Option<KeybindAction>,
) {
	let colors = design::palette(ui);
	let active = *capturing == Some(action);
	let notice: Option<ConflictNotice> =
		ui.data(|data| data.get_temp(egui::Id::unique("keybind_conflict")));
	let conflict_text = notice.filter(|n| n.action == action).map(|n| {
		crate::i18n::translate_args(
			"keybinds-row-already-bound",
			&[("action", &action_label(n.conflicting_action))],
		)
	});

	let label = action_label(action);
	let controls_width = 260.0;
	let narrow = ui.available_width() < controls_width + 170.0;
	let show_global = action.is_global() && bindings.global_enabled;
	let show_meta = |ui: &mut egui::Ui| {
		ui.label(&label);
		if show_global {
			ui.label(
				RichText::new(crate::i18n::translate("keybinds-row-global"))
					.size(design::FONT_CAPTION)
					.color(colors.link),
			);
		}
		if let Some(ref msg) = conflict_text {
			ui.add_space(6.0);
			ui.label(
				RichText::new(msg)
					.size(design::FONT_CAPTION)
					.color(colors.danger),
			);
		}
	};
	let show_controls = |ui: &mut egui::Ui| {
		// Pin the keycap control rightmost so optional "Clear" never shifts the column.
		if shortcut_button(ui, &label, bindings.chord(action), active, 0.0).clicked() {
			*capturing = Some(action);
			ui.data_mut(|data| {
				data.remove_temp::<ConflictNotice>(egui::Id::unique("keybind_conflict"));
				data.insert_temp(capture_started_id(), CaptureStarted);
			});
		}
		if design::text_action(ui, &crate::i18n::translate("keybinds-row-reset")).clicked() {
			apply_binding(
				ui,
				bindings,
				action,
				Keybinds::default().chord(action).clone(),
			);
			if *capturing == Some(action) {
				*capturing = None;
			}
			ui.data_mut(|data| {
				data.remove_temp::<ConflictNotice>(egui::Id::unique("keybind_conflict"));
			});
		}
		if action.is_optional()
			&& !bindings.chord(action).is_empty()
			&& design::text_action(ui, &crate::i18n::translate("keybinds-row-clear")).clicked()
		{
			apply_binding(ui, bindings, action, KeyChord::empty());
			if *capturing == Some(action) {
				*capturing = None;
			}
			ui.data_mut(|data| {
				data.remove_temp::<ConflictNotice>(egui::Id::unique("keybind_conflict"));
			});
		}
	};

	if narrow {
		ui.vertical(|ui| {
			ui.spacing_mut().item_spacing.y = 6.0;
			ui.horizontal_wrapped(show_meta);
			ui.allocate_ui_with_layout(
				egui::vec2(ui.available_width(), 32.0),
				egui::Layout::right_to_left(egui::Align::Center),
				show_controls,
			);
		});
	} else {
		ui.horizontal(|ui| {
			ui.set_min_height(46.0);
			ui.allocate_ui_with_layout(
				egui::vec2((ui.available_width() - controls_width).max(0.0), 46.0),
				egui::Layout::left_to_right(egui::Align::Center),
				show_meta,
			);
			ui.allocate_ui_with_layout(
				egui::vec2(controls_width, 46.0),
				egui::Layout::right_to_left(egui::Align::Center),
				show_controls,
			);
		});
	}
}

fn modifier_bits(modifiers: Modifiers) -> u8 {
	let mut bits = 0;
	if modifiers.command {
		bits |= model::keybinds::PRIMARY;
	}
	if modifiers.shift {
		bits |= model::keybinds::SHIFT;
	}
	if modifiers.alt {
		bits |= model::keybinds::ALT;
	}
	if modifiers.ctrl && !modifiers.command {
		bits |= model::keybinds::CTRL;
	}
	bits
}

fn egui_modifiers(bits: u8) -> Modifiers {
	Modifiers {
		alt: bits & model::keybinds::ALT != 0,
		ctrl: bits & model::keybinds::CTRL != 0,
		shift: bits & model::keybinds::SHIFT != 0,
		mac_cmd: false,
		command: bits & model::keybinds::PRIMARY != 0,
	}
}

pub(crate) fn pressed(input: &mut InputState, chord: &KeyChord) -> bool {
	if chord.is_empty() {
		return false;
	}
	if let Some(button) = button_from_name(&chord.key) {
		let wanted = egui_modifiers(chord.modifiers);
		consume_button(input, button, |modifiers| {
			modifiers.matches_logically(wanted)
		})
	} else {
		key_name_to_egui(&chord.key)
			.is_some_and(|key| input.consume_key(egui_modifiers(chord.modifiers), key))
	}
}

pub(crate) fn pressed_exact(input: &mut InputState, chord: &KeyChord) -> bool {
	if chord.is_empty() {
		return false;
	}
	if let Some(button) = button_from_name(&chord.key) {
		return consume_button(input, button, |modifiers| {
			modifier_bits(modifiers) == chord.modifiers
		});
	}
	let Some(key) = key_name_to_egui(&chord.key) else {
		return false;
	};
	let matched = input.events.iter().any(|event| {
		matches!(event, Event::Key { key: event_key, pressed: true, repeat: false, modifiers, .. }
			if *event_key == key && modifier_bits(*modifiers) == chord.modifiers)
	});
	matched && input.consume_key(egui_modifiers(chord.modifiers), key)
}

/// Removes this frame's presses of `button` when one matches, like `consume_key`.
fn consume_button(
	input: &mut InputState,
	button: egui::PointerButton,
	matches: impl Fn(Modifiers) -> bool,
) -> bool {
	let matched = input.events.iter().any(|event| {
		matches!(event, Event::PointerButton { button: pressed_button, pressed: true, modifiers, .. }
			if *pressed_button == button && matches(*modifiers))
	});
	if matched {
		input.events.retain(|event| {
			!matches!(event, Event::PointerButton { button: pressed_button, pressed: true, .. }
				if *pressed_button == button)
		});
	}
	matched
}

pub(crate) fn down(input: &InputState, chord: &KeyChord) -> bool {
	if chord.is_empty() {
		return false;
	}
	let held = match button_from_name(&chord.key) {
		Some(button) => input.pointer.button_down(button),
		None => key_name_to_egui(&chord.key).is_some_and(|key| input.key_down(key)),
	};
	held && input
		.modifiers
		.matches_logically(egui_modifiers(chord.modifiers))
}

fn chord_parts(chord: &KeyChord) -> Vec<String> {
	let mut parts: Vec<String> = Vec::new();
	if chord.modifiers & model::keybinds::PRIMARY != 0 {
		parts.push(
			if cfg!(target_os = "macos") {
				"⌘"
			} else {
				"Ctrl"
			}
			.into(),
		);
	}
	if chord.modifiers & model::keybinds::CTRL != 0 {
		parts.push("Ctrl".into());
	}
	if chord.modifiers & model::keybinds::ALT != 0 {
		parts.push(
			if cfg!(target_os = "macos") {
				"⌥"
			} else {
				"Alt"
			}
			.into(),
		);
	}
	if chord.modifiers & model::keybinds::SHIFT != 0 {
		parts.push("Shift".into());
	}
	parts.push(display_key(&chord.key));
	parts
}

fn shortcut_button(
	ui: &mut egui::Ui,
	action_label: &str,
	chord: &KeyChord,
	active: bool,
	blink: f32,
) -> egui::Response {
	let colors = design::palette(ui);
	let enabled = ui.is_enabled();
	let width = 152.0_f32.min(ui.available_width().max(48.0));
	let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 34.0), egui::Sense::click());
	let labels = chord_parts(chord);
	let chord_summary = labels.join(" + ");
	let capture_prompt = active.then(|| crate::i18n::translate("keybinds-capture-press-keys"));
	response.widget_info(|| {
		let value = capture_prompt.as_deref().unwrap_or(&chord_summary);
		egui::WidgetInfo::labeled(
			egui::Role::Button,
			enabled,
			format!("{action_label}, {value}"),
		)
	});
	let fill = if active {
		colors.accent.gamma_multiply(0.18)
	} else if blink > 0.0 {
		colors.danger.gamma_multiply(0.12 + 0.18 * blink)
	} else if enabled && (response.hovered() || response.has_focus()) {
		colors.hover
	} else {
		colors.raised
	};
	let border_color = if active {
		colors.accent
	} else if blink > 0.0 {
		colors.danger.gamma_multiply(0.4 + 0.6 * blink)
	} else {
		colors.border
	};
	let stroke_width = if active || blink > 0.0 { 1.5 } else { 1.0 };
	ui.painter().rect(
		rect,
		design::RADIUS_CONTROL,
		fill,
		egui::Stroke::new(stroke_width, border_color),
		egui::StrokeKind::Inside,
	);
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	let clipped = ui
		.painter()
		.with_clip_rect(ui.clip_rect().intersect(rect.shrink(2.0)));
	let bounds = rect.shrink(4.0);
	let max_total = bounds.width().max(1.0);
	let mut truncated = false;
	if let Some(prompt) = &capture_prompt {
		let mut job = egui::text::LayoutJob::simple_singleline(
			prompt.clone(),
			egui::FontId::new(12.0, design::medium_family(ui.ctx())),
			colors.text_strong,
		);
		job.wrap = egui::text::TextWrapping::truncate_at_width(max_total);
		let galley = clipped.layout_job(job);
		clipped.galley(
			rect.center() - galley.size() * 0.5,
			galley,
			colors.text_strong,
		);
	} else {
		let normal_font = egui::FontId::new(design::FONT_CAPTION, design::medium_family(ui.ctx()));
		let natural_widths: Vec<f32> = labels
			.iter()
			.map(|part| {
				clipped
					.layout_no_wrap(part.clone(), normal_font.clone(), colors.text_strong)
					.size()
					.x + 14.0
			})
			.collect();
		let gaps = labels.len().saturating_sub(1) as f32;
		let natural_total = natural_widths.iter().sum::<f32>() + gaps * 4.0;
		let (font, gap, widths) = if natural_total <= max_total {
			(normal_font, 4.0, natural_widths)
		} else {
			let compact_font = egui::FontId::new(10.0, design::medium_family(ui.ctx()));
			let mut compact_widths: Vec<f32> = labels
				.iter()
				.map(|part| {
					clipped
						.layout_no_wrap(part.clone(), compact_font.clone(), colors.text_strong)
						.size()
						.x + 8.0
				})
				.collect();
			let compact_gap = 2.0;
			let compact_total = compact_widths.iter().sum::<f32>() + gaps * compact_gap;
			if compact_total > max_total {
				truncated = true;
				let available_caps = (max_total - gaps * compact_gap).max(labels.len() as f32);
				let sum = compact_widths.iter().sum::<f32>().max(1.0);
				let scale = available_caps / sum;
				for w in &mut compact_widths {
					*w = (*w * scale).max(1.0);
				}
			}
			(compact_font, compact_gap, compact_widths)
		};
		let total = (widths.iter().sum::<f32>() + gaps * gap).min(max_total);
		let mut x = (rect.center().x - total * 0.5).max(bounds.left());
		for (part, cap_width) in labels.iter().zip(widths) {
			let key_rect = egui::Rect::from_min_size(
				egui::pos2(x, rect.center().y - 12.0),
				egui::vec2(cap_width, 24.0),
			);
			clipped.rect_filled(
				egui::Rect::from_min_max(
					key_rect.left_top(),
					key_rect.right_bottom() + egui::vec2(0.0, 2.0),
				),
				4,
				colors.border,
			);
			let face = key_rect.translate(egui::vec2(0.0, -1.0));
			clipped.rect(
				face,
				4,
				colors.chat,
				egui::Stroke::new(1.0, colors.border),
				egui::StrokeKind::Inside,
			);
			let mut job = egui::text::LayoutJob::simple_singleline(
				part.clone(),
				font.clone(),
				colors.text_strong,
			);
			job.wrap = egui::text::TextWrapping::truncate_at_width((cap_width - 6.0).max(1.0));
			let galley = clipped.layout_job(job);
			clipped.galley(
				face.center() - galley.size() * 0.5,
				galley,
				colors.text_strong,
			);
			x += cap_width + gap;
		}
	}
	if truncated {
		response.on_hover_text(chord_summary)
	} else {
		response
	}
}

fn display_key(name: &str) -> String {
	match name {
		"" => crate::i18n::translate("keybinds-key-unassigned"),
		"ArrowUp" => "↑".into(),
		"ArrowDown" => "↓".into(),
		"ArrowLeft" => "←".into(),
		"ArrowRight" => "→".into(),
		"Escape" => "Esc".into(),
		"Enter" => "↵".into(),
		"Slash" => "/".into(),
		"Comma" => ",".into(),
		"Period" => ".".into(),
		"PageDown" => "PgDn".into(),
		"PageUp" => "PgUp".into(),
		"Insert" => "Ins".into(),
		"MediaPlayPause" => crate::i18n::translate("keybinds-key-media-play-pause"),
		"MediaTrackNext" => crate::i18n::translate("keybinds-key-media-track-next"),
		"MediaTrackPrevious" => crate::i18n::translate("keybinds-key-media-track-previous"),
		"MediaStop" => crate::i18n::translate("keybinds-key-media-stop"),
		"AudioVolumeMute" => crate::i18n::translate("keybinds-key-volume-mute"),
		"AudioVolumeDown" => crate::i18n::translate("keybinds-key-volume-down"),
		"AudioVolumeUp" => crate::i18n::translate("keybinds-key-volume-up"),
		"CapsLock" => crate::i18n::translate("keybinds-key-caps-lock"),
		"NumLock" => crate::i18n::translate("keybinds-key-num-lock"),
		"ScrollLock" => crate::i18n::translate("keybinds-key-scroll-lock"),
		"PrintScreen" => "PrtSc".into(),
		"Menu" => crate::i18n::translate("keybinds-key-menu"),
		"Fn" => "Fn".into(),
		"MouseMiddle" => crate::i18n::translate("keybinds-key-mouse-3"),
		"MouseExtra1" => crate::i18n::translate("keybinds-key-mouse-4"),
		"MouseExtra2" => crate::i18n::translate("keybinds-key-mouse-5"),
		name if name
			.strip_prefix("Num")
			.is_some_and(|digit| digit.len() == 1) =>
		{
			name[3..].into()
		}
		other => other.to_uppercase(),
	}
}

fn capture_started_id() -> egui::Id {
	egui::Id::unique("keybind_capture_started")
}

/// Bindable mouse buttons, named for [`model::keybinds::is_mouse_button`].
const BUTTONS: &[(egui::PointerButton, &str)] = &[
	(egui::PointerButton::Middle, "MouseMiddle"),
	(egui::PointerButton::Extra1, "MouseExtra1"),
	(egui::PointerButton::Extra2, "MouseExtra2"),
];

fn button_name(button: egui::PointerButton) -> Option<&'static str> {
	BUTTONS
		.iter()
		.find(|(candidate, _)| *candidate == button)
		.map(|(_, name)| *name)
}

pub(crate) fn button_from_name(name: &str) -> Option<egui::PointerButton> {
	BUTTONS
		.iter()
		.find(|(_, candidate)| *candidate == name)
		.map(|(button, _)| *button)
}

fn key_name(key: Key) -> Option<&'static str> {
	KEYS.iter()
		.find(|(candidate, _)| *candidate == key)
		.map(|(_, name)| *name)
}

fn key_name_to_egui(name: &str) -> Option<Key> {
	KEYS.iter()
		.find(|(_, candidate)| *candidate == name)
		.map(|(key, _)| *key)
}

const KEYS: &[(Key, &str)] = &[
	(Key::ArrowDown, "ArrowDown"),
	(Key::ArrowLeft, "ArrowLeft"),
	(Key::ArrowRight, "ArrowRight"),
	(Key::ArrowUp, "ArrowUp"),
	(Key::Escape, "Escape"),
	(Key::Tab, "Tab"),
	(Key::Backspace, "Backspace"),
	(Key::Enter, "Enter"),
	(Key::Space, "Space"),
	(Key::Insert, "Insert"),
	(Key::Delete, "Delete"),
	(Key::Home, "Home"),
	(Key::End, "End"),
	(Key::PageUp, "PageUp"),
	(Key::PageDown, "PageDown"),
	(Key::Slash, "Slash"),
	(Key::Backtick, "Backtick"),
	(Key::Minus, "Minus"),
	(Key::Equals, "Equals"),
	(Key::Comma, "Comma"),
	(Key::Period, "Period"),
	(Key::Num0, "Num0"),
	(Key::Num1, "Num1"),
	(Key::Num2, "Num2"),
	(Key::Num3, "Num3"),
	(Key::Num4, "Num4"),
	(Key::Num5, "Num5"),
	(Key::Num6, "Num6"),
	(Key::Num7, "Num7"),
	(Key::Num8, "Num8"),
	(Key::Num9, "Num9"),
	(Key::A, "A"),
	(Key::B, "B"),
	(Key::C, "C"),
	(Key::D, "D"),
	(Key::E, "E"),
	(Key::F, "F"),
	(Key::G, "G"),
	(Key::H, "H"),
	(Key::I, "I"),
	(Key::J, "J"),
	(Key::K, "K"),
	(Key::L, "L"),
	(Key::M, "M"),
	(Key::N, "N"),
	(Key::O, "O"),
	(Key::P, "P"),
	(Key::Q, "Q"),
	(Key::R, "R"),
	(Key::S, "S"),
	(Key::T, "T"),
	(Key::U, "U"),
	(Key::V, "V"),
	(Key::W, "W"),
	(Key::X, "X"),
	(Key::Y, "Y"),
	(Key::Z, "Z"),
	(Key::F1, "F1"),
	(Key::F2, "F2"),
	(Key::F3, "F3"),
	(Key::F4, "F4"),
	(Key::F5, "F5"),
	(Key::F6, "F6"),
	(Key::F7, "F7"),
	(Key::F8, "F8"),
	(Key::F9, "F9"),
	(Key::F10, "F10"),
	(Key::F11, "F11"),
	(Key::F12, "F12"),
	(Key::F13, "F13"),
	(Key::F14, "F14"),
	(Key::F15, "F15"),
	(Key::F16, "F16"),
	(Key::F17, "F17"),
	(Key::F18, "F18"),
	(Key::F19, "F19"),
	(Key::F20, "F20"),
	(Key::F21, "F21"),
	(Key::F22, "F22"),
	(Key::F23, "F23"),
	(Key::F24, "F24"),
	(Key::BrowserBack, "BrowserBack"),
	(Key::BrowserForward, "BrowserForward"),
	(Key::BrowserRefresh, "BrowserRefresh"),
	(Key::BrowserSearch, "BrowserSearch"),
	(Key::BrowserHome, "BrowserHome"),
	(Key::BrowserFavorites, "BrowserFavorites"),
	(Key::BrowserStop, "BrowserStop"),
	(Key::MediaPlayPause, "MediaPlayPause"),
	(Key::MediaTrackNext, "MediaTrackNext"),
	(Key::MediaTrackPrevious, "MediaTrackPrevious"),
	(Key::MediaStop, "MediaStop"),
	(Key::AudioVolumeMute, "AudioVolumeMute"),
	(Key::AudioVolumeDown, "AudioVolumeDown"),
	(Key::AudioVolumeUp, "AudioVolumeUp"),
	(Key::LaunchMail, "LaunchMail"),
	(Key::LaunchApp1, "LaunchApp1"),
	(Key::LaunchApp2, "LaunchApp2"),
	(Key::CapsLock, "CapsLock"),
	(Key::NumLock, "NumLock"),
	(Key::ScrollLock, "ScrollLock"),
	(Key::PrintScreen, "PrintScreen"),
	(Key::Pause, "Pause"),
	(Key::Menu, "Menu"),
	(Key::Fn, "Fn"),
	(Key::Eject, "Eject"),
	(Key::Help, "Help"),
	(Key::Power, "Power"),
	(Key::Sleep, "Sleep"),
	(Key::Clear, "Clear"),
];

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn default_push_to_talk_does_not_consume_typing() {
		let bindings = Keybinds::default();
		assert!(bindings.is_valid());
		assert_eq!(
			chord_parts(bindings.chord(KeybindAction::SwitchConversation)).join(" + "),
			if cfg!(target_os = "macos") {
				"⌘ + K"
			} else {
				"Ctrl + K"
			}
		);
		let ctx = egui::Context::default();
		let mut down_without_consuming = false;
		let mut output = ctx.run_ui(
			egui::RawInput {
				events: vec![Event::Key {
					key: Key::V,
					physical_key: None,
					pressed: true,
					repeat: false,
					modifiers: Modifiers::NONE,
				}],
				..Default::default()
			},
			|ui| {
				down_without_consuming = ui.input(|input| {
					down(input, bindings.chord(KeybindAction::PushToTalk))
						&& input.events.iter().any(|event| {
							matches!(
								event,
								Event::Key {
									key: Key::V,
									pressed: true,
									..
								}
							)
						})
				})
			},
		);
		output.textures_delta.clear();
		assert!(down_without_consuming);
	}

	#[test]
	fn page_down_and_navigation_keys_are_supported() {
		assert_eq!(key_name(Key::PageDown), Some("PageDown"));
		assert_eq!(key_name(Key::PageUp), Some("PageUp"));
		assert_eq!(key_name(Key::Insert), Some("Insert"));
		assert_eq!(display_key("PageDown"), "PgDn");
		assert_eq!(display_key("PageUp"), "PgUp");
		assert_eq!(display_key("Insert"), "Ins");
		assert_eq!(key_name_to_egui("PageDown"), Some(Key::PageDown));
		assert_eq!(key_name(Key::F13), Some("F13"));
		assert_eq!(key_name_to_egui("F24"), Some(Key::F24));
	}

	#[test]
	fn reset_rejects_a_default_chord_now_owned_by_another_action() {
		let mut bindings = Keybinds::default();
		let action = KeybindAction::ToggleMute;
		let reassigned = KeybindAction::ToggleDeafen;
		let old_default = bindings.chord(action).clone();
		let replacement = KeyChord::new("F11", 0);
		*bindings.chord_mut(action) = replacement.clone();
		*bindings.chord_mut(reassigned) = old_default.clone();
		assert_eq!(
			binding_conflict(&bindings, action, &old_default),
			Some(reassigned)
		);
		assert_eq!(bindings.chord(action), &replacement);
	}

	#[test]
	fn conflicting_keybind_leaves_binding_unchanged() {
		let mut bindings = Keybinds::default();
		let mut capturing = Some(KeybindAction::ToggleDeafen);
		let mute_chord = bindings.chord(KeybindAction::ToggleMute).clone();
		let deafen_before = bindings.chord(KeybindAction::ToggleDeafen).clone();

		let ctx = egui::Context::default();
		let mut output = ctx.run_ui(
			egui::RawInput {
				events: vec![Event::Key {
					key: Key::M,
					physical_key: None,
					pressed: true,
					repeat: false,
					modifiers: egui_modifiers(mute_chord.modifiers),
				}],
				..Default::default()
			},
			|ui| {
				capture(ui, &mut bindings, &mut capturing);
			},
		);
		output.textures_delta.clear();

		assert_eq!(capturing, None);
		assert_eq!(bindings.chord(KeybindAction::ToggleDeafen), &deafen_before);
	}

	fn press(button: egui::PointerButton) -> Event {
		Event::PointerButton {
			pos: egui::pos2(100.0, 100.0),
			button,
			pressed: true,
			modifiers: Modifiers::NONE,
		}
	}

	fn capture_frame(
		ctx: &egui::Context,
		events: Vec<Event>,
		bindings: &mut Keybinds,
		capturing: &mut Option<KeybindAction>,
	) {
		let mut output = ctx.run_ui(
			egui::RawInput {
				events,
				..Default::default()
			},
			|ui| capture(ui, bindings, capturing),
		);
		output.textures_delta.clear();
	}

	#[test]
	fn mouse_buttons_bind_and_hold() {
		assert_eq!(display_key("MouseMiddle"), "Mouse 3");
		assert_eq!(display_key("MouseExtra1"), "Mouse 4");
		assert_eq!(display_key("MouseExtra2"), "Mouse 5");
		for (button, name) in BUTTONS {
			assert!(model::keybinds::is_mouse_button(name));
			assert_eq!(button_from_name(name), Some(*button));
		}

		let mut bindings = Keybinds::default();
		let mut capturing = Some(KeybindAction::PushToTalk);
		let ctx = egui::Context::default();
		capture_frame(
			&ctx,
			vec![press(egui::PointerButton::Extra1)],
			&mut bindings,
			&mut capturing,
		);
		assert_eq!(capturing, None);
		assert_eq!(
			bindings.chord(KeybindAction::PushToTalk),
			&KeyChord::new("MouseExtra1", 0)
		);

		let mut held = false;
		let mut output = ctx.run_ui(
			egui::RawInput {
				events: vec![press(egui::PointerButton::Extra1)],
				..Default::default()
			},
			|ui| held = ui.input(|input| down(input, bindings.chord(KeybindAction::PushToTalk))),
		);
		output.textures_delta.clear();
		assert!(held);
	}

	#[test]
	fn push_to_mute_starts_unassigned() {
		let mut bindings = Keybinds::default();
		assert_eq!(
			chord_parts(bindings.chord(KeybindAction::PushToMute)),
			vec!["Unassigned"]
		);
		let ctx = egui::Context::default();
		let mut pressed_unassigned = true;
		let mut output = ctx.run_ui(
			egui::RawInput {
				events: vec![press(egui::PointerButton::Middle)],
				..Default::default()
			},
			|ui| {
				pressed_unassigned = ui.input_mut(|input| {
					pressed(input, bindings.chord(KeybindAction::PushToMute))
						|| down(input, bindings.chord(KeybindAction::PushToMute))
				});
			},
		);
		output.textures_delta.clear();
		assert!(!pressed_unassigned);

		let mut capturing = Some(KeybindAction::PushToMute);
		capture_frame(
			&ctx,
			vec![press(egui::PointerButton::Extra2)],
			&mut bindings,
			&mut capturing,
		);
		assert_eq!(
			chord_parts(bindings.chord(KeybindAction::PushToMute)),
			vec!["Mouse 5"]
		);
	}

	#[test]
	fn pointing_buttons_cancel_capture() {
		let mut bindings = Keybinds::default();
		let ctx = egui::Context::default();
		for button in [egui::PointerButton::Primary, egui::PointerButton::Secondary] {
			let mut capturing = Some(KeybindAction::ToggleMute);
			capture_frame(&ctx, vec![press(button)], &mut bindings, &mut capturing);
			assert_eq!(capturing, None);
		}
		assert_eq!(bindings, Keybinds::default());
	}

	#[test]
	fn activating_key_is_not_captured() {
		let mut bindings = Keybinds::default();
		let mut capturing = Some(KeybindAction::PushToTalk);
		let enter = Event::Key {
			key: Key::Enter,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: Modifiers::NONE,
		};
		let ctx = egui::Context::default();
		ctx.data_mut(|data| data.insert_temp(capture_started_id(), CaptureStarted));
		capture_frame(&ctx, vec![enter], &mut bindings, &mut capturing);
		assert_eq!(capturing, Some(KeybindAction::PushToTalk));
		assert_eq!(bindings, Keybinds::default());
	}

	#[test]
	fn escape_and_recorded_key_are_consumed_when_capture_ends() {
		let ctx = egui::Context::default();
		let mut bindings = Keybinds::default();
		let mut capturing = Some(KeybindAction::ToggleMute);
		let escape = Event::Key {
			key: Key::Escape,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: Modifiers::NONE,
		};
		let mut escape_remaining = true;
		let output = ctx.run_ui(
			egui::RawInput {
				events: vec![escape],
				..Default::default()
			},
			|ui| {
				capture(ui, &mut bindings, &mut capturing);
				escape_remaining = ui.input(|input| input.key_pressed(Key::Escape));
			},
		);
		output.drop_without_applying_deltas();
		assert_eq!(capturing, None);
		assert!(!escape_remaining, "cancelling capture must consume Escape");

		let mut capturing = Some(KeybindAction::PushToTalk);
		let recorded = Event::Key {
			key: Key::F8,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: Modifiers::NONE,
		};
		let mut recorded_remaining = true;
		let output = ctx.run_ui(
			egui::RawInput {
				events: vec![recorded],
				..Default::default()
			},
			|ui| {
				capture(ui, &mut bindings, &mut capturing);
				recorded_remaining = ui.input(|input| input.key_pressed(Key::F8));
			},
		);
		output.drop_without_applying_deltas();
		assert_eq!(capturing, None);
		assert_eq!(
			bindings.chord(KeybindAction::PushToTalk),
			&KeyChord::new("F8", 0)
		);
		assert!(
			!recorded_remaining,
			"recording a key must consume its press event"
		);
	}

	#[test]
	fn shortcut_button_exposes_widget_info_focus_outline_and_clips_wide_chords() {
		let ctx = egui::Context::default();
		ctx.enable_accesskit();
		design::apply(&ctx);
		let link_color = design::palette_for(&ctx).link;
		let wide = KeyChord::new(
			"MediaPlayPause",
			model::keybinds::PRIMARY
				| model::keybinds::CTRL
				| model::keybinds::ALT
				| model::keybinds::SHIFT,
		);
		let slot = egui::Rect::from_min_size(egui::pos2(100.0, 20.0), egui::vec2(152.0, 34.0));
		let render = |events: Vec<Event>, active: bool, enabled: bool| {
			let mut btn_rect = egui::Rect::NOTHING;
			let mut focused = false;
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(400.0, 100.0),
					)),
					focused: true,
					events,
					..Default::default()
				},
				|ui| {
					ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
						let response = ui
							.add_enabled_ui(enabled, |ui| {
								shortcut_button(ui, "Toggle Mute", &wide, active, 0.0)
							})
							.inner;
						btn_rect = response.rect;
						focused = response.has_focus();
					});
				},
			);
			let nodes = output
				.platform_output
				.accesskit_update
				.as_ref()
				.map(|u| u.nodes.clone())
				.unwrap_or_default();
			let shapes = output.shapes.clone();
			output.drop_without_applying_deltas();
			(btn_rect, focused, nodes, shapes)
		};

		let (btn_rect, _, nodes, shapes) = render(vec![], false, true);
		assert!(
			nodes.iter().any(|(_, node)| {
				node.role() == egui::Role::Button
					&& !node.is_disabled()
					&& node.label().is_some_and(|l| {
						l.starts_with("Toggle Mute, ") && l.contains("Play / Pause")
					})
			}),
			"missing accessible shortcut button label: {nodes:?}"
		);
		for clipped in &shapes {
			match &clipped.shape {
				egui::Shape::Rect(rect) => {
					let vis = clipped.clip_rect.intersect(rect.rect);
					if vis.is_positive() {
						assert!(
							vis.left() >= btn_rect.left() - 0.5
								&& vis.right() <= btn_rect.right() + 0.5,
							"keycap rect overflowed shortcut button: {vis:?} vs {btn_rect:?}"
						);
					}
				}
				egui::Shape::Text(text) => {
					let vis = clipped
						.clip_rect
						.intersect(egui::Rect::from_min_size(text.pos, text.galley.size()));
					if vis.is_positive() {
						assert!(
							vis.left() >= btn_rect.left() - 0.5
								&& vis.right() <= btn_rect.right() + 0.5,
							"keycap text overflowed shortcut button: {vis:?} vs {btn_rect:?}"
						);
					}
				}
				_ => {}
			}
		}

		let (_, focused, _, focused_shapes) = render(
			vec![Event::Key {
				key: Key::Tab,
				physical_key: None,
				pressed: true,
				repeat: false,
				modifiers: Modifiers::NONE,
			}],
			false,
			true,
		);
		assert!(focused, "Tab should focus shortcut_button");
		assert!(
			focused_shapes.iter().any(|clipped| {
				matches!(
					&clipped.shape,
					egui::Shape::Rect(r)
						if r.stroke.width == 2.0 && r.stroke.color == link_color
				)
			}),
			"focused shortcut_button must draw design::focus_outline"
		);

		let (_, _, disabled_nodes, _) = render(vec![], true, false);
		assert!(
			disabled_nodes.iter().any(|(_, node)| {
				node.role() == egui::Role::Button
					&& node.is_disabled()
					&& node.label() == Some("Toggle Mute, Press keys…")
			}),
			"capturing disabled button must report disabled state and capture prompt"
		);
	}

	#[test]
	fn shortcuts_modal_displays_grouped_sections_and_unbound_state() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut bindings = Keybinds::default();
		// Clear optional bindings to verify Unassigned rendering and validation.
		*bindings.chord_mut(KeybindAction::NavigateBack) = KeyChord::empty();
		*bindings.chord_mut(KeybindAction::ToggleSoundboard) = KeyChord::empty();
		assert!(bindings.is_valid());
		assert!(!REFERENCE_NAVIGATION.is_empty());
		assert!(!REFERENCE_CHAT.is_empty());
		assert!(!VOICE.is_empty());
		assert!(!REFERENCE_GENERAL.is_empty());
		let mut open = true;
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(900.0, 900.0),
				)),
				..Default::default()
			},
			|ui| {
				let _ = show_shortcuts_modal(ui.ctx(), &bindings, &mut open);
			},
		);
		let mut labels = Vec::new();
		for shape in &output.shapes {
			crate::test_ui::visual_text(&shape.shape, &mut labels);
		}
		output.drop_without_applying_deltas();
		let joined: String = labels
			.iter()
			.map(|(t, _)| t.as_str())
			.collect::<Vec<_>>()
			.join(" | ");
		assert!(joined.contains("Keyboard Shortcuts"), "{joined}");
		assert!(joined.contains("Navigation"), "{joined}");
		assert!(joined.contains("Navigate Back"), "{joined}");
		assert!(joined.contains("Unassigned"), "{joined}");
		assert!(joined.contains("Customize Keybinds"), "{joined}");
		assert!(open);
	}

	#[test]
	fn narrow_mode_rows_stay_bounded_and_do_not_consume_scroll_height() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut bindings = Keybinds::default();
		let mut capturing = None;
		let mut max_scroll_content_h = 0.0f32;
		for _ in 0..5 {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(320.0, 900.0),
					)),
					..Default::default()
				},
				|ui| {
					let resp = egui::ScrollArea::vertical()
						.max_height(600.0)
						.show(ui, |ui| {
							row(
								ui,
								KeybindAction::NavigateBack,
								&mut bindings,
								&mut capturing,
							);
							row(ui, KeybindAction::ToggleMute, &mut bindings, &mut capturing);
						});
					max_scroll_content_h = resp.content_size.y;
				},
			);
			output.drop_without_applying_deltas();
		}
		assert!(
			max_scroll_content_h < 220.0,
			"narrow keybinds rows expanded to {max_scroll_content_h}px"
		);
	}

	#[test]
	fn shift_escape_is_captured_while_bare_escape_cancels() {
		let ctx = egui::Context::default();
		let mut bindings = Keybinds::default();
		let mut capturing = Some(KeybindAction::MarkServerRead);
		let output = ctx.run_ui(
			egui::RawInput {
				events: vec![Event::Key {
					key: Key::Escape,
					physical_key: None,
					pressed: true,
					repeat: false,
					modifiers: Modifiers::SHIFT,
				}],
				..Default::default()
			},
			|ui| capture(ui, &mut bindings, &mut capturing),
		);
		output.drop_without_applying_deltas();
		assert_eq!(capturing, None);
		assert_eq!(
			bindings.chord(KeybindAction::MarkServerRead),
			&KeyChord::new("Escape", model::keybinds::SHIFT)
		);

		let ctx2 = egui::Context::default();
		let mut capturing = Some(KeybindAction::ToggleMute);
		let before = bindings.chord(KeybindAction::ToggleMute).clone();
		let output = ctx2.run_ui(
			egui::RawInput {
				events: vec![Event::Key {
					key: Key::Escape,
					physical_key: None,
					pressed: true,
					repeat: false,
					modifiers: Modifiers::NONE,
				}],
				..Default::default()
			},
			|ui| capture(ui, &mut bindings, &mut capturing),
		);
		output.drop_without_applying_deltas();
		assert_eq!(capturing, None);
		assert_eq!(bindings.chord(KeybindAction::ToggleMute), &before);
	}
}
