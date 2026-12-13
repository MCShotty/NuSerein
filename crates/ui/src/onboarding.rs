//! Rules screening and onboarding questions a server asks before a new member can talk, and the
//! Channels & Roles → Customize page where members revisit those answers.
use crate::{
	design, dialog,
	i18n::{translate, translate_args},
};
use client_core::{Command, State};
use egui::RichText;
use model::{
	Id,
	onboarding::{
		Answer, Field, FieldKind, Form, Outcome, Prompt, PromptOption, Submission, Verification,
	},
};

#[derive(Default)]
pub struct OnboardingUi {
	/// Guild, session generation and whether this is the inline Customize page.
	key: Option<(Id, u64, bool)>,
	seeded: bool,
	chosen: Vec<Id>,
	answers: Vec<Answer>,
}

enum Footer {
	Finish,
	Retry,
	Close,
}

/// What the Customize page asked for this frame, applied once its borrows end.
enum Intent {
	Retry,
	Save(Submission),
	Browse,
}

impl OnboardingUi {
	fn seed(&mut self, form: &Form) {
		self.chosen = form
			.onboarding
			.as_ref()
			.map(|o| {
				o.responses
					.iter()
					.copied()
					.filter(|id| o.owns(*id))
					.collect()
			})
			.unwrap_or_default();
		self.answers = form
			.verification
			.as_ref()
			.map(|v| {
				v.fields
					.iter()
					.map(|f| match f.kind {
						FieldKind::Terms => Answer::Terms(false),
						FieldKind::MultipleChoice => Answer::Choice(None),
						_ => Answer::Text(String::new()),
					})
					.collect()
			})
			.unwrap_or_default();
		self.seeded = true;
	}
	fn submission(&self, form: &Form) -> Submission {
		Submission {
			onboarding: form.onboarding.as_ref().map(|_| self.chosen.clone()),
			verification: form.verification.as_ref().map(|_| self.answers.clone()),
		}
	}
	fn complete(&self, form: &Form) -> bool {
		form.onboarding
			.as_ref()
			.is_none_or(|o| o.complete(&self.chosen))
			&& form
				.verification
				.as_ref()
				.is_none_or(|v| v.complete(&self.answers))
	}

	pub(super) fn show(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		avatars: &mut crate::avatars::Avatars,
		commands: &mut Vec<Command>,
	) {
		let Some((guild, customize)) = state
			.onboarding
			.flow
			.as_ref()
			.map(|f| (f.guild, f.customize))
		else {
			*self = Self::default();
			return;
		};
		if customize {
			// Channels & Roles → Customize is an inline page in the main pane, never a dialog.
			return;
		}
		if self.key != Some((guild, state.generation, false)) {
			*self = Self {
				key: Some((guild, state.generation, false)),
				..Self::default()
			};
		}
		if let Some(command) = state.load_onboarding() {
			commands.push(command);
		}
		let Some(flow) = state.onboarding.flow.as_ref() else {
			return;
		};
		if !self.seeded
			&& let Some(form) = &flow.form
		{
			self.seed(form);
		}
		let demo = state.demo;
		let name = server_name(state, guild);
		let finished = flow.outcome.is_some() || flow.form.as_ref().is_some_and(Form::is_empty);
		let footer = if flow.error.is_some() {
			Footer::Retry
		} else if finished {
			Footer::Close
		} else {
			Footer::Finish
		};
		let ready = !flow.loading
			&& !flow.submitting
			&& flow.form.as_ref().is_some_and(|f| self.complete(f));
		let busy = flow.loading || flow.submitting;
		let mut action = None;
		let mut close = false;
		let response = dialog::Dialog::new(
			"server-onboarding",
			translate_args("onboarding-show-title", &[("server", &name)]),
		)
		.subtitle(translate("onboarding-show-subtitle"))
		.icon(crate::icons::Icon::Sparkle)
		.width(540.0)
		.show(ctx, |d| {
			d.scroll(190.0, |ui| self.body(ui, flow, Some(avatars), demo));
			d.footer(|ui| {
				let (label, enabled) = match footer {
					Footer::Retry => ("onboarding-show-try-again", !busy),
					Footer::Close => ("onboarding-show-close", true),
					Footer::Finish if busy => ("onboarding-show-please-wait", false),
					Footer::Finish => ("onboarding-show-finish", ready),
				};
				ui.add_enabled_ui(enabled, |ui| {
					if dialog::action(ui, label, dialog::Action::Primary).clicked() {
						action = Some(());
					}
				});
				if !finished
					&& dialog::action(ui, "onboarding-show-not-now", dialog::Action::Neutral)
						.clicked()
				{
					close = true;
				}
			});
		});
		if action.is_some() {
			match footer {
				Footer::Retry => state.retry_onboarding(),
				Footer::Close => close = true,
				Footer::Finish => {
					let submission = state
						.onboarding
						.flow
						.as_ref()
						.and_then(|f| f.form.as_ref())
						.map(|form| self.submission(form));
					if let Some(command) = submission.and_then(|s| state.submit_onboarding(s)) {
						commands.push(command);
					}
				}
			}
		}
		if close || response.close {
			state.close_onboarding();
		}
	}

	fn body(
		&mut self,
		ui: &mut egui::Ui,
		flow: &client_core::onboarding::Flow,
		mut avatars: Option<&mut crate::avatars::Avatars>,
		demo: bool,
	) {
		ui.spacing_mut().item_spacing.y = 8.0;
		if let Some(error) = flow.error {
			design::notice(ui, design::Level::Error, error);
			return;
		}
		match flow.outcome {
			Some(Outcome::Submitted) => {
				design::notice(ui, design::Level::Success, "onboarding-body-submitted");
				return;
			}
			Some(Outcome::Rejected) => {
				design::notice(ui, design::Level::Error, "onboarding-body-rejected");
				return;
			}
			_ => {}
		}
		let Some(form) = flow.form.as_ref().filter(|_| !flow.loading) else {
			ui.horizontal(|ui| {
				ui.add(crate::design::Busy::new());
				ui.label(translate("onboarding-body-loading"));
			});
			return;
		};
		if form.is_empty() {
			design::notice(ui, design::Level::Success, "onboarding-body-all-set");
			return;
		}
		ui.add_enabled_ui(!flow.submitting, |ui| {
			if let Some(onboarding) = &form.onboarding {
				for prompt in onboarding.shown(false) {
					self.prompt(ui, prompt, 1, avatars.as_deref_mut(), demo);
					ui.add_space(8.0);
				}
			}
			if let Some(verification) = &form.verification {
				self.verification(ui, verification);
			}
		});
	}

	/// Channels & Roles → Customize, drawn inline in the main pane instead of a dialog. Every
	/// prompt is shown (customization-only ones included) with the saved answers preselected.
	/// Returns `true` when the member asked to browse channels instead.
	pub(super) fn show_customize(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		avatars: &mut crate::avatars::Avatars,
		commands: &mut Vec<Command>,
	) -> bool {
		if !state
			.onboarding
			.flow
			.as_ref()
			.is_some_and(|f| f.guild == guild && f.customize)
		{
			state.open_channels_roles(guild);
		}
		let key = Some((guild, state.generation, true));
		if self.key != key {
			*self = Self {
				key,
				..Self::default()
			};
		}
		if let Some(command) = state.load_onboarding() {
			commands.push(command);
		}
		let online = state.onboarding_online();
		let demo = state.demo;
		let colors = design::palette(ui);
		ui.add(
			egui::Label::new(
				RichText::new(translate("channels-roles-description"))
					.size(14.0)
					.color(colors.muted),
			)
			.wrap(),
		);
		ui.add_space(16.0);
		let Some(flow) = state
			.onboarding
			.flow
			.as_ref()
			.filter(|f| f.guild == guild && f.customize)
		else {
			// Another server's answers are still being saved; this page opens once they land.
			customize_loading(ui);
			return false;
		};
		match &flow.form {
			None => self.seeded = false,
			Some(form) if !self.seeded => self.seed(form),
			Some(_) => {}
		}
		let mut intent = None;
		let Some(form) = flow.form.as_ref() else {
			if let Some(error) = flow.error {
				design::notice(ui, design::Level::Error, error);
				ui.add_space(8.0);
				if design::button(ui, "onboarding-show-try-again", design::ButtonKind::Outline)
					.clicked()
				{
					intent = Some(Intent::Retry);
				}
			} else if !online {
				design::notice(ui, design::Level::Warning, "channels-roles-offline");
			} else {
				customize_loading(ui);
			}
			return apply_intent(intent, state, commands);
		};
		let prompts = form.onboarding.as_ref().map_or(0, |o| o.prompts.len());
		if prompts == 0 && form.verification.is_none() {
			design::empty_state(
				ui,
				crate::icons::Icon::Sparkle,
				"channels-roles-empty-title",
				"channels-roles-empty-detail",
			);
			ui.vertical_centered(|ui| {
				if design::button(ui, "browse-channels-title", design::ButtonKind::Primary)
					.clicked()
				{
					intent = Some(Intent::Browse);
				}
			});
			return apply_intent(intent, state, commands);
		}
		let busy = flow.submitting;
		let changed = form.onboarding.as_ref().is_some_and(|o| {
			let saved = o.responses.iter().filter(|id| o.owns(**id)).count();
			saved != self.chosen.len() || self.chosen.iter().any(|id| !o.responses.contains(id))
		});
		let dirty = changed || form.verification.is_some();
		let valid = form
			.onboarding
			.as_ref()
			.is_none_or(|o| o.complete_for(&self.chosen, true))
			&& form
				.verification
				.as_ref()
				.is_none_or(|v| v.complete(&self.answers));
		let show_bar = dirty || busy;
		let bar_height = if show_bar {
			design::BUTTON_HEIGHT + 16.0 + 14.0
		} else {
			0.0
		};
		egui::ScrollArea::vertical()
			.id_salt(("channels-roles-customize", guild.0))
			.auto_shrink([false, false])
			.max_height((ui.available_height() - bar_height).max(96.0))
			.show(ui, |ui| {
				ui.spacing_mut().item_spacing.y = 8.0;
				if let Some(error) = flow.error {
					design::notice(ui, design::Level::Error, error);
				}
				match flow.outcome {
					Some(Outcome::Submitted) => {
						design::notice(ui, design::Level::Success, "onboarding-body-submitted");
					}
					Some(Outcome::Rejected) => {
						design::notice(ui, design::Level::Error, "onboarding-body-rejected");
					}
					_ => {}
				}
				let columns = if ui.available_width() >= 560.0 { 2 } else { 1 };
				ui.add_enabled_ui(!busy, |ui| {
					if let Some(onboarding) = &form.onboarding {
						for prompt in onboarding.shown(true) {
							ui.push_id(("channels-roles-prompt", prompt.id.0), |ui| {
								self.prompt(ui, prompt, columns, Some(avatars), demo);
							});
							ui.add_space(20.0);
						}
					}
					if let Some(verification) = &form.verification {
						self.verification(ui, verification);
					}
				});
			});
		if show_bar {
			ui.add_space(14.0);
			let label = if busy {
				Some("channels-roles-saving")
			} else if !valid {
				Some("channels-roles-required")
			} else {
				None
			};
			let (save, reset) = egui::Frame::new()
				.fill(colors.raised)
				.stroke(egui::Stroke::new(1.0, colors.border))
				.corner_radius(8)
				.inner_margin(egui::Margin::symmetric(14, 8))
				.show(ui, |ui| {
					design::save_bar(
						ui,
						label,
						dirty && valid && !busy && online,
						changed && !busy,
					)
				})
				.inner;
			if save {
				intent = Some(Intent::Save(self.submission(form)));
			} else if reset {
				self.seed(form);
			}
		}
		apply_intent(intent, state, commands)
	}

	fn prompt(
		&mut self,
		ui: &mut egui::Ui,
		prompt: &Prompt,
		columns: usize,
		mut avatars: Option<&mut crate::avatars::Avatars>,
		demo: bool,
	) {
		let colors = design::palette(ui);
		ui.horizontal_wrapped(|ui| {
			ui.label(design::semibold(ui, &prompt.title, 16.0).color(colors.text_strong));
			if prompt.required {
				ui.label(egui::RichText::new("*").color(colors.danger));
			}
		});
		ui.label(
			egui::RichText::new(translate(if prompt.single_select {
				"onboarding-prompt-pick-one"
			} else {
				"onboarding-prompt-pick-any"
			}))
			.size(12.5)
			.color(colors.muted),
		);
		ui.add_space(2.0);
		if prompt.kind == model::onboarding::PROMPT_TYPE_DROPDOWN {
			self.dropdown_prompt(ui, prompt, avatars, demo);
			return;
		}
		if columns <= 1 {
			for option in &prompt.options {
				self.option(ui, prompt, option, avatars.as_deref_mut(), demo);
			}
			return;
		}
		for row in prompt.options.chunks(columns) {
			ui.columns(columns, |cells| {
				for (cell, option) in cells.iter_mut().zip(row) {
					self.option(cell, prompt, option, avatars.as_deref_mut(), demo);
				}
			});
		}
	}

	/// Dropdown (`type: 1`) prompt widget supporting single-select and multi-select with custom emojis.
	fn dropdown_prompt(
		&mut self,
		ui: &mut egui::Ui,
		prompt: &Prompt,
		mut avatars: Option<&mut crate::avatars::Avatars>,
		demo: bool,
	) {
		let selected_options: Vec<&PromptOption> = prompt
			.options
			.iter()
			.filter(|o| self.chosen.contains(&o.id))
			.collect();
		let summary = if selected_options.is_empty() {
			translate("onboarding-dropdown-placeholder")
		} else if selected_options.len() == 1 {
			selected_options[0].title.clone()
		} else {
			selected_options
				.iter()
				.map(|o| o.title.as_str())
				.collect::<Vec<_>>()
				.join(", ")
		};
		let mut toggled = None;
		egui::ComboBox::from_id_salt(("onboarding-dropdown", prompt.id.0))
			.width(ui.available_width().min(380.0))
			.selected_text(summary)
			.show_ui(ui, |ui| {
				for option in &prompt.options {
					let selected = self.chosen.contains(&option.id);
					let clicked = ui
						.horizontal(|ui| {
							paint_option_emoji(ui, option, avatars.as_deref_mut(), demo, 18.0);
							let label = if let Some(desc) = &option.description {
								format!("{} — {desc}", option.title)
							} else {
								option.title.clone()
							};
							ui.selectable_label(selected, label).clicked()
						})
						.inner;
					if clicked {
						toggled = Some(option.id);
					}
				}
			});
		if let Some(option_id) = toggled {
			self.toggle_option(prompt, option_id);
		}
		if !prompt.single_select && !selected_options.is_empty() {
			ui.add_space(4.0);
			let mut remove = None;
			ui.horizontal_wrapped(|ui| {
				for option in selected_options {
					let colors = design::palette(ui);
					egui::Frame::new()
						.fill(colors.accent.gamma_multiply(0.14))
						.stroke(egui::Stroke::new(1.0, colors.accent))
						.corner_radius(6)
						.inner_margin(egui::Margin::symmetric(8, 3))
						.show(ui, |ui| {
							ui.horizontal(|ui| {
								paint_option_emoji(ui, option, avatars.as_deref_mut(), demo, 16.0);
								ui.label(
									design::medium(ui, &option.title, 12.5)
										.color(colors.text_strong),
								);
								if ui.small_button("×").clicked() {
									remove = Some(option.id);
								}
							});
						});
				}
			});
			if let Some(option_id) = remove {
				self.chosen.retain(|id| *id != option_id);
			}
		}
	}

	fn toggle_option(&mut self, prompt: &Prompt, option_id: Id) {
		if self.chosen.contains(&option_id) {
			self.chosen.retain(|id| *id != option_id);
		} else {
			if prompt.single_select {
				self.chosen
					.retain(|id| !prompt.options.iter().any(|o| o.id == *id));
			}
			self.chosen.push(option_id);
		}
	}

	/// One answer card; single-select prompts keep at most one of their options chosen.
	fn option(
		&mut self,
		ui: &mut egui::Ui,
		prompt: &Prompt,
		option: &PromptOption,
		avatars: Option<&mut crate::avatars::Avatars>,
		demo: bool,
	) {
		let selected = self.chosen.contains(&option.id);
		let clicked = ui
			.push_id(("onboarding-option", option.id.0), |ui| {
				option_card(
					ui,
					selected,
					prompt.single_select,
					option.emoji.as_deref(),
					option.emoji_id,
					option.emoji_animated,
					avatars,
					demo,
					&option.title,
					option.description.as_deref(),
				)
				.clicked()
			})
			.inner;
		if !clicked {
			return;
		}
		self.toggle_option(prompt, option.id);
	}

	fn verification(&mut self, ui: &mut egui::Ui, form: &Verification) {
		let colors = design::palette(ui);
		ui.label(
			design::semibold(ui, translate("onboarding-rules-heading"), 16.0)
				.color(colors.text_strong),
		);
		if let Some(description) = &form.description {
			ui.label(egui::RichText::new(description).color(colors.muted));
		}
		if form.needs_review() {
			design::notice(ui, design::Level::Info, "onboarding-rules-review");
		}
		for (index, field) in form.fields.iter().enumerate() {
			let Some(answer) = self.answers.get_mut(index) else {
				break;
			};
			ui.add_space(4.0);
			ui.push_id(("onboarding-field", index), |ui| {
				field_ui(ui, field, answer)
			});
		}
	}
}

fn paint_option_emoji(
	ui: &mut egui::Ui,
	option: &PromptOption,
	avatars: Option<&mut crate::avatars::Avatars>,
	demo: bool,
	size: f32,
) {
	if let Some(id) = option.emoji_id
		&& let Some(image) =
			avatars.and_then(|a| a.custom_emoji(ui.ctx(), id, option.emoji_animated, size, demo))
	{
		ui.add(image);
		return;
	}
	if let Some(image) = option
		.emoji
		.as_deref()
		.and_then(|e| crate::emoji::image(ui.ctx(), e, size))
	{
		ui.add(image);
	}
}

fn field_ui(ui: &mut egui::Ui, field: &Field, answer: &mut Answer) {
	let colors = design::palette(ui);
	if field.kind == FieldKind::Unknown {
		if field.required {
			design::notice(ui, design::Level::Warning, "onboarding-field-unsupported");
		}
		return;
	}
	if !field.label.is_empty() {
		ui.horizontal_wrapped(|ui| {
			ui.label(design::medium(ui, &field.label, 14.5).color(colors.text_strong));
			if field.required && field.kind != FieldKind::Terms {
				ui.label(egui::RichText::new("*").color(colors.danger));
			}
		});
	}
	if let Some(description) = &field.description {
		ui.label(
			egui::RichText::new(description)
				.size(12.5)
				.color(colors.muted),
		);
	}
	match (&field.kind, answer) {
		(FieldKind::Terms, Answer::Terms(agreed)) => {
			design::card(ui, |ui| {
				for (index, rule) in field.rules.iter().enumerate() {
					ui.horizontal_top(|ui| {
						ui.label(
							egui::RichText::new(format!("{}.", index + 1))
								.strong()
								.color(colors.muted),
						);
						ui.add(
							egui::Label::new(egui::RichText::new(rule).color(colors.text)).wrap(),
						);
					});
				}
			});
			ui.checkbox(agreed, translate("onboarding-field-agree"));
		}
		(FieldKind::TextInput | FieldKind::Paragraph, Answer::Text(text)) => {
			let editor = if field.kind == FieldKind::Paragraph {
				egui::TextEdit::multiline(text).desired_rows(4)
			} else {
				egui::TextEdit::singleline(text).align(egui::Align2::LEFT_CENTER)
			};
			ui.add(
				editor
					.char_limit(field.max_chars())
					.hint_text(field.placeholder.as_deref().unwrap_or_default())
					.desired_width(f32::INFINITY),
			);
		}
		(FieldKind::MultipleChoice, Answer::Choice(choice)) => {
			for (index, label) in field.choices.iter().enumerate() {
				if design::radio_row(ui, *choice == Some(index), label, None).clicked() {
					*choice = Some(index);
				}
			}
		}
		_ => {}
	}
}

/// One selectable onboarding answer: emoji, title and optional detail in an outlined card. Used
/// by the join dialog and the inline Channels & Roles → Customize page.
#[allow(clippy::too_many_arguments)]
pub(super) fn option_card(
	ui: &mut egui::Ui,
	selected: bool,
	single_select: bool,
	emoji: Option<&str>,
	emoji_id: Option<Id>,
	emoji_animated: bool,
	avatars: Option<&mut crate::avatars::Avatars>,
	demo: bool,
	title: &str,
	detail: Option<&str>,
) -> egui::Response {
	let colors = design::palette(ui);
	let enabled = ui.is_enabled();
	let frame = egui::Frame::new()
		.fill(if selected {
			colors.accent.gamma_multiply(0.14)
		} else {
			colors.raised
		})
		.stroke(egui::Stroke::new(
			1.0,
			if selected {
				colors.accent
			} else {
				colors.border
			},
		))
		.corner_radius(design::RADIUS_CONTROL)
		.inner_margin(egui::Margin::symmetric(12, 10))
		.show(ui, |ui| {
			ui.set_width(ui.available_width());
			ui.horizontal(|ui| {
				ui.spacing_mut().item_spacing.x = 10.0;
				if let Some(id) = emoji_id
					&& let Some(image) = avatars
						.and_then(|a| a.custom_emoji(ui.ctx(), id, emoji_animated, 22.0, demo))
				{
					ui.add(image);
				} else if let Some(image) =
					emoji.and_then(|e| crate::emoji::image(ui.ctx(), e, 22.0))
				{
					ui.add(image);
				}
				ui.vertical(|ui| {
					// Leave room for the check mark so grid cells wrap instead of overflowing.
					ui.set_max_width((ui.available_width() - 28.0).max(48.0));
					ui.spacing_mut().item_spacing.y = 2.0;
					if detail.is_none() {
						ui.add_space(7.0);
					}
					ui.add(
						egui::Label::new(design::medium(ui, title, 14.5).color(colors.text_strong))
							.wrap(),
					);
					if let Some(detail) = detail {
						ui.add(
							egui::Label::new(
								egui::RichText::new(detail).size(12.5).color(colors.muted),
							)
							.wrap(),
						);
					} else {
						ui.add_space(7.0);
					}
				});
				ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
					if selected {
						crate::icons::inline(ui, crate::icons::Icon::Check, 16.0, colors.accent);
					}
				});
			});
		});
	let response = ui.interact(
		frame.response.rect,
		frame.response.id.with("option"),
		if enabled {
			egui::Sense::click()
		} else {
			egui::Sense::hover()
		},
	);
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	response.widget_info(|| {
		egui::WidgetInfo::selected(
			if single_select {
				egui::Role::RadioButton
			} else {
				egui::Role::CheckBox
			},
			enabled,
			selected,
			title,
		)
	});
	if enabled && response.hovered() && !selected {
		ui.painter().rect(
			response.rect,
			8,
			colors.text.gamma_multiply(0.04),
			egui::Stroke::new(1.0, colors.muted),
			egui::StrokeKind::Inside,
		);
	}
	if enabled && response.has_focus() {
		ui.painter().rect_stroke(
			response.rect.shrink(1.0),
			8,
			egui::Stroke::new(2.0, colors.accent),
			egui::StrokeKind::Inside,
		);
	}
	if response.hovered() && enabled {
		ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
	}
	response
}

fn customize_loading(ui: &mut egui::Ui) {
	ui.horizontal(|ui| {
		ui.add(design::Busy::new());
		ui.label(translate("channels-roles-loading"));
	});
}

/// Applies a Customize page request once the frame no longer borrows the flow.
/// Returns `true` when the member asked for Browse Channels.
fn apply_intent(intent: Option<Intent>, state: &mut State, commands: &mut Vec<Command>) -> bool {
	match intent {
		Some(Intent::Retry) => state.retry_onboarding(),
		Some(Intent::Save(submission)) => commands.extend(state.submit_onboarding(submission)),
		Some(Intent::Browse) => return true,
		None => {}
	}
	false
}

fn server_name(state: &State, guild: Id) -> String {
	state
		.guild(guild)
		.map(|g| g.name.clone())
		.or_else(|| {
			state
				.invites
				.values()
				.filter_map(|(_, preview)| preview.as_ref()?.as_ref().ok())
				.find(|preview| preview.guild == guild)
				.and_then(|preview| preview.embed.title.clone())
		})
		.unwrap_or_else(|| translate("onboarding-show-this-server"))
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::cell::Cell;

	fn input(events: Vec<egui::Event>) -> egui::RawInput {
		egui::RawInput {
			screen_rect: Some(egui::Rect::from_min_size(
				egui::Pos2::ZERO,
				egui::vec2(480.0, 400.0),
			)),
			focused: true,
			events,
			..Default::default()
		}
	}

	#[test]
	fn onboarding_options_expose_selection_role_and_visible_keyboard_focus() {
		for single in [true, false] {
			let ctx = egui::Context::default();
			ctx.enable_accesskit();
			let id = Cell::new(egui::Id::NULL);
			let rect = Cell::new(egui::Rect::NOTHING);
			let selected = Cell::new(false);
			let render = |events| {
				ctx.run_ui(input(events), |ui| {
					let response = option_card(
						ui,
						selected.get(),
						single,
						None,
						None,
						false,
						None,
						false,
						"Synthetic answer",
						None,
					);
					id.set(response.id);
					rect.set(response.rect);
					if response.clicked() {
						selected.set(!selected.get());
					}
				})
			};
			let output = render(vec![]);
			let node = output
				.platform_output
				.accesskit_update
				.as_ref()
				.unwrap()
				.nodes
				.iter()
				.find(|(_, node)| {
					node.label() == Some("Synthetic answer")
						&& matches!(node.role(), egui::Role::RadioButton | egui::Role::CheckBox)
				})
				.unwrap();
			assert_eq!(
				node.1.role(),
				if single {
					egui::Role::RadioButton
				} else {
					egui::Role::CheckBox
				}
			);
			output.drop_without_applying_deltas();
			ctx.memory_mut(|memory| memory.request_focus(id.get()));
			let output = render(vec![]);
			assert!(output.shapes.iter().any(|shape| matches!(
				&shape.shape,
				egui::Shape::Rect(border)
					if border.rect == rect.get().shrink(1.0) && border.stroke.width == 2.0
			)));
			output.drop_without_applying_deltas();
			let output = render(vec![egui::Event::Key {
				key: egui::Key::Space,
				physical_key: None,
				pressed: true,
				repeat: false,
				modifiers: egui::Modifiers::NONE,
			}]);
			output.drop_without_applying_deltas();
			assert!(selected.get(), "Space activates the focused answer");
		}
	}

	#[test]
	fn onboarding_prompt_keeps_single_and_multiple_selection_behavior() {
		for single in [true, false] {
			let ctx = egui::Context::default();
			ctx.enable_accesskit();
			let mut view = OnboardingUi::default();
			let prompt = Prompt {
				id: Id(1),
				title: "Question".into(),
				kind: 0,
				single_select: single,
				required: false,
				in_onboarding: true,
				options: ["First answer", "Second answer"]
					.into_iter()
					.enumerate()
					.map(|(index, title)| PromptOption {
						id: Id(index as u64 + 10),
						title: title.into(),
						description: None,
						emoji: None,
						emoji_id: None,
						emoji_animated: false,
					})
					.collect(),
			};
			let frame = |view: &mut OnboardingUi, events| {
				ctx.run_ui(input(events), |ui| view.prompt(ui, &prompt, 1, None, false))
			};
			let output = frame(&mut view, vec![]);
			let nodes = &output
				.platform_output
				.accesskit_update
				.as_ref()
				.unwrap()
				.nodes;
			let positions = ["First answer", "Second answer"].map(|label| {
				let node = &nodes
					.iter()
					.find(|(_, node)| {
						node.label() == Some(label)
							&& matches!(node.role(), egui::Role::RadioButton | egui::Role::CheckBox)
					})
					.unwrap()
					.1;
				let bounds = node.bounds().unwrap();
				egui::pos2(
					((bounds.x0 + bounds.x1) / 2.0) as f32,
					((bounds.y0 + bounds.y1) / 2.0) as f32,
				)
			});
			output.drop_without_applying_deltas();
			for pos in [positions[0], positions[1], positions[1]] {
				for pressed in [true, false] {
					frame(
						&mut view,
						vec![
							egui::Event::PointerMoved(pos),
							egui::Event::PointerButton {
								pos,
								button: egui::PointerButton::Primary,
								pressed,
								modifiers: egui::Modifiers::NONE,
							},
						],
					)
					.drop_without_applying_deltas();
				}
			}
			assert_eq!(view.chosen, if single { vec![] } else { vec![Id(10)] });
		}
	}

	fn texts(output: &egui::FullOutput) -> Vec<String> {
		fn walk(shape: &egui::Shape, found: &mut Vec<String>) {
			match shape {
				egui::Shape::Text(text) => found.push(text.galley.text().to_owned()),
				egui::Shape::Vec(shapes) => {
					for shape in shapes {
						walk(shape, found);
					}
				}
				_ => {}
			}
		}
		let mut found = Vec::new();
		for clipped in &output.shapes {
			walk(&clipped.shape, &mut found);
		}
		found
	}

	fn page(width: f32) -> egui::RawInput {
		egui::RawInput {
			screen_rect: Some(egui::Rect::from_min_size(
				egui::Pos2::ZERO,
				egui::vec2(width, 1400.0),
			)),
			focused: true,
			..Default::default()
		}
	}

	#[test]
	fn channels_and_roles_customize_never_opens_the_join_dialog() {
		let ctx = egui::Context::default();
		let mut state = test_support::demo_state();
		test_support::seed_onboarding(&mut state);
		state.open_channels_roles(test_support::ONBOARDING_GUILD);
		let mut view = OnboardingUi::default();
		let mut avatars = crate::avatars::Avatars::default();
		let mut commands = Vec::new();
		let output = ctx.run_ui(input(vec![]), |ui| {
			view.show(ui.ctx(), &mut state, &mut avatars, &mut commands);
		});
		output.drop_without_applying_deltas();
		assert!(commands.is_empty(), "the inline page owns the form load");
		assert!(view.key.is_none());
		assert!(state.onboarding.flow.as_ref().is_some_and(|f| f.customize));
	}

	#[test]
	fn customize_page_preselects_saved_answers_and_offers_save_only_after_a_change() {
		let guild = test_support::ONBOARDING_GUILD;
		for width in [480.0, 900.0] {
			let ctx = egui::Context::default();
			let mut state = test_support::demo_state();
			test_support::seed_onboarding(&mut state);
			let mut view = OnboardingUi::default();
			let mut avatars = crate::avatars::Avatars::default();
			let mut commands = Vec::new();
			let output = ctx.run_ui(page(width), |ui| {
				assert!(!view.show_customize(ui, &mut state, guild, &mut avatars, &mut commands));
			});
			output.drop_without_applying_deltas();
			let [
				Command::Onboarding {
					guild: loaded,
					request,
					action: client_core::onboarding::Action::Load { onboarding, .. },
				},
			] = commands.as_slice()
			else {
				panic!("one Customize form load");
			};
			assert_eq!((*loaded, *onboarding), (guild, true));
			let request = *request;
			state.apply(client_core::Envelope {
				generation: state.generation,
				event: client_core::Event::Onboarding(client_core::onboarding::Event::Loaded {
					guild,
					request,
					result: Ok(Box::new(test_support::onboarding_form())),
				}),
			});
			commands.clear();
			let output = ctx.run_ui(page(width), |ui| {
				view.show_customize(ui, &mut state, guild, &mut avatars, &mut commands);
			});
			let shown = texts(&output);
			output.drop_without_applying_deltas();
			assert!(commands.is_empty());
			for title in [
				"What brings you here?",
				"Pick your topics",
				"Notification style",
			] {
				assert!(shown.iter().any(|t| t == title), "{title} in {shown:?}");
			}
			assert_eq!(view.chosen, vec![Id(9102), Id(9201), Id(9202)]);
			assert!(
				!shown
					.iter()
					.any(|t| t == "Careful — you have unsaved changes!")
			);
			view.chosen.push(Id(9203));
			let output = ctx.run_ui(page(width), |ui| {
				view.show_customize(ui, &mut state, guild, &mut avatars, &mut commands);
			});
			let shown = texts(&output);
			output.drop_without_applying_deltas();
			assert!(
				shown
					.iter()
					.any(|t| t == "Careful — you have unsaved changes!")
			);
			assert!(state.onboarding.flow.as_ref().is_some_and(|f| f.customize));
		}
	}
}
