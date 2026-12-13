//! Composer command discovery and session-only inline application arguments.
use crate::{avatars::Avatars, design, icons, mentions, slash_builtin};
use client_core::{Command, State};
use model::{
	Id,
	application_commands::{CommandOption, OptionProblem, Value},
};

fn option_problem_text(problem: &OptionProblem) -> String {
	let translate = crate::i18n::translate_args;
	match problem {
		OptionProblem::CharactersBetween(min, max) => translate(
			"slash-option-chars-between",
			&[("min", &min.to_string()), ("max", &max.to_string())],
		),
		OptionProblem::CharactersMinimum(min) => {
			translate("slash-option-chars-min", &[("min", &min.to_string())])
		}
		OptionProblem::CharactersMaximum(max) => {
			translate("slash-option-chars-max", &[("max", &max.to_string())])
		}
		OptionProblem::NumberBetween(min, max) => {
			translate("slash-option-number-between", &[("min", min), ("max", max)])
		}
		OptionProblem::NumberMinimum(min) => translate("slash-option-number-min", &[("min", min)]),
		OptionProblem::NumberMaximum(max) => translate("slash-option-number-max", &[("max", max)]),
		OptionProblem::WholeNumber => crate::i18n::translate("action-app-whole-number"),
		OptionProblem::Boolean => crate::i18n::translate("action-app-boolean"),
		OptionProblem::Number => crate::i18n::translate("action-app-number"),
		OptionProblem::Unsupported => crate::i18n::translate("action-app-unsupported"),
		OptionProblem::ChooseId => crate::i18n::translate("action-app-choose-id"),
		OptionProblem::Limits => crate::i18n::translate("action-app-option-limits"),
		OptionProblem::Choices => crate::i18n::translate("action-app-choose-option"),
	}
}

const RESULTS: usize = 64;
const ROW: f32 = 56.0;
const RAIL: f32 = 56.0;
const HEADING: f32 = 30.0;
const FOOTER: f32 = 26.0;
const HELP: f32 = 44.0;
const DROPDOWN_ROW: f32 = 34.0;
const CHIP: f32 = 32.0;
const NO_PERMISSION: &str = "You don't have permission to use this command in this channel.";

#[derive(Clone)]
pub(super) struct Pick {
	id: Option<Id>,
	path: Vec<String>,
	name: String,
	description: String,
	application: String,
	application_id: Option<Id>,
	icon: Option<String>,
	nsfw: bool,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Filter {
	#[default]
	All,
	Builtins,
	Application(Id),
}

pub(super) struct Active {
	pub id: Id,
	pub path: Vec<String>,
	pub values: Vec<(String, String)>,
	pub active_optional: Vec<String>,
	name: String,
}

#[derive(Clone, PartialEq)]
pub(super) struct CompletionInput {
	pub id: Id,
	pub path: Vec<String>,
	pub values: Vec<(String, String)>,
	pub focused: String,
}

#[derive(Default)]
pub(super) struct Menu {
	pub completion_request: Option<CompletionInput>,
	completion_wait: Option<(std::time::Instant, CompletionInput)>,
	last_completion: Option<CompletionInput>,
	channel: Option<Id>,
	generation: u64,
	query: Option<String>,
	stamp: (u64, bool, usize, bool, bool, bool),
	language: Option<crate::i18n::Language>,
	filter: Filter,
	items: Vec<Pick>,
	applications: std::collections::BTreeSet<Id>,
	selected: usize,
	dismissed: bool,
	enabled: bool,
	follow: bool,
	rect: Option<egui::Rect>,
	argument_rect: Option<egui::Rect>,
	focus_argument: bool,
	pending_focus_option: Option<String>,
	pending_focus_command: bool,
	focused_option: usize,
	option_dropdown_index: usize,
	option_dropdown_follow: bool,
	option_dropdown_dismissed: bool,
	option_dropdown_open: bool,
	entity_queries: std::collections::BTreeMap<String, String>,
	active_member_query: String,
	pub active: Option<Active>,
	pub error: Option<&'static str>,
	pub run: bool,
	pub retry: bool,
	pub file_request: Option<String>,
	file_remove: Option<String>,
	files: Vec<(String, usize, String)>,
	files_busy: bool,
	upload_slot_busy: bool,
	submitted: Option<String>,
}

impl Menu {
	pub fn member_query(&self) -> &str {
		&self.active_member_query
	}
	pub fn suspend(&mut self, state: &State, channel: Id) {
		if self.channel != Some(channel) || self.generation != state.generation {
			*self = Self::default();
		}
		self.enabled = false;
		self.completion_request = None;
		self.completion_wait = None;
		self.last_completion = None;
		self.rect = None;
		self.argument_rect = None;
		self.option_dropdown_open = false;
		self.active_member_query.clear();
		self.run = false;
		self.retry = false;
	}
	pub fn pointer_interacting(&self, ctx: &egui::Context, channel: Id) -> bool {
		self.channel == Some(channel)
			&& self.rect.is_some_and(|rect| {
				ctx.input(|i| {
					i.pointer
						.interact_pos()
						.is_some_and(|point| rect.contains(point))
				})
			})
	}
	pub fn form_has_focus(&self, ctx: &egui::Context) -> bool {
		self.active.is_some()
			&& ctx
				.memory(|memory| memory.focused())
				.and_then(|id| ctx.read_response(id))
				.is_some_and(|response| {
					self.rect
						.is_some_and(|rect| rect.contains(response.rect.center()))
						|| self
							.argument_rect
							.is_some_and(|rect| rect.contains(response.rect.center()))
				})
	}
	pub fn refresh(&mut self, state: &State, channel: Id, draft: &str, enabled: bool) {
		if self.channel != Some(channel) || self.generation != state.generation {
			*self = Self {
				channel: Some(channel),
				generation: state.generation,
				..Self::default()
			};
		}
		self.enabled = enabled;
		if self
			.active
			.as_ref()
			.is_some_and(|active| draft.trim_end() != format!("/{}", active.name))
		{
			self.active = None;
			self.error = None;
			self.entity_queries.clear();
			self.active_member_query.clear();
			self.option_dropdown_open = false;
			self.option_dropdown_dismissed = false;
		}
		let query = draft
			.strip_prefix('/')
			.filter(|query| {
				enabled
					&& query.len() <= 128
					&& !query.contains('\n')
					&& (slash_builtin::query(draft).is_some()
						|| slash_builtin::parse(draft).is_none())
			})
			.map(|query| query.trim_end().to_lowercase());
		let catalog = &state.application_commands;
		let stamp = (
			catalog.request,
			catalog.loading,
			catalog.commands.len(),
			state.can_compose(channel),
			state.can_request_application_commands(channel),
			state.can_view(channel),
		);
		if self.query == query
			&& self.stamp == stamp
			&& self.language == Some(crate::i18n::current())
		{
			return;
		}
		if self.query != query {
			self.dismissed = false;
			self.selected = 0;
			self.follow = true;
		}
		self.query = query;
		self.stamp = stamp;
		self.language = Some(crate::i18n::current());
		self.rebuild(state);
	}
	fn rebuild(&mut self, state: &State) {
		self.items.clear();
		self.applications.clear();
		let Some(query) = self.query.as_deref() else {
			return;
		};
		let Some(channel) = self.channel else {
			return;
		};
		if matches!(self.filter, Filter::All | Filter::Builtins) {
			for entry in slash_builtin::ALL {
				let description = entry.command.description();
				if entry.command.available(state, channel)
					&& (entry.name.contains(query) || description.to_lowercase().contains(query))
				{
					self.items.push(Pick {
						id: None,
						path: Vec::new(),
						name: entry.name.into(),
						description,
						application: crate::i18n::translate("slash-builtin-name"),
						application_id: None,
						icon: None,
						nsfw: false,
					});
				}
			}
		}
		for command in &state.application_commands.commands {
			if command.kind != 1 || !state.can_use_application_command(channel, command) {
				continue;
			}
			self.applications.insert(command.application_id);
			if self.filter != Filter::Builtins {
				if self.items.len() >= RESULTS
					|| matches!(self.filter, Filter::Application(id) if id != command.application_id)
				{
					continue;
				}
				let mut leaves = Vec::new();
				if command
					.options
					.iter()
					.any(|option| matches!(option.kind, 1 | 2))
				{
					for option in &command.options {
						if option.kind == 1 {
							leaves.push((vec![option.name.clone()], option.description.as_str()));
						} else if option.kind == 2 {
							for child in &option.options {
								leaves.push((
									vec![option.name.clone(), child.name.clone()],
									child.description.as_str(),
								));
							}
						}
					}
				} else {
					leaves.push((Vec::new(), command.description.as_str()));
				}
				for (path, description) in leaves {
					let name = if path.is_empty() {
						command.name.clone()
					} else {
						format!("{} {}", command.name, path.join(" "))
					};
					if [name.as_str(), description, &command.application_name]
						.iter()
						.any(|text| text.to_lowercase().contains(query))
					{
						self.items.push(Pick {
							id: Some(command.id),
							path,
							name,
							description: description.into(),
							application: command.application_name.clone(),
							application_id: Some(command.application_id),
							icon: command.application_icon.clone(),
							nsfw: command.nsfw,
						});
						if self.items.len() >= RESULTS {
							break;
						}
					}
				}
			}
		}
		self.items.sort_by(|a, b| {
			(
				a.application_id.is_none(),
				&a.application,
				a.application_id,
				&a.name,
			)
				.cmp(&(
					b.application_id.is_none(),
					&b.application,
					b.application_id,
					&b.name,
				))
		});
		self.selected = self.selected.min(self.items.len().saturating_sub(1));
	}
	pub fn visible(&self) -> bool {
		self.enabled && !self.dismissed && (self.query.is_some() || self.active.is_some())
	}
	/// Whether [`Self::keys`] accepts Tab, so the composer must keep it from focus navigation.
	pub fn claims_tab(&self, ctx: &egui::Context) -> bool {
		self.visible()
			&& self.active.is_none()
			&& !self.items.is_empty()
			&& !egui::Popup::is_any_open(ctx)
	}
	pub fn keys(&mut self, ctx: &egui::Context) -> Option<Pick> {
		if !self.visible() || egui::Popup::is_any_open(ctx) {
			return None;
		}
		ctx.input_mut(|input| {
			input.events.retain(|event| {
				!matches!(
					event,
					egui::Event::Key {
						key: egui::Key::Enter | egui::Key::Tab,
						repeat: true,
						..
					}
				)
			});
			if input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
				if self.active.is_some() && self.option_dropdown_open {
					self.option_dropdown_dismissed = true;
					self.option_dropdown_open = false;
				} else {
					self.dismissed = true;
				}
				return None;
			}
			if self.active.is_some() {
				// Inline fields own Enter; choice controls must open their dropdown first.
				return None;
			}
			if self.items.is_empty() {
				return None;
			}
			if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
				self.selected = (self.selected + 1) % self.items.len();
				self.follow = true;
			}
			if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
				self.selected = (self.selected + self.items.len() - 1) % self.items.len();
				self.follow = true;
			}
			if input.consume_key(egui::Modifiers::NONE, egui::Key::Tab)
				|| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
			{
				return self.items.get(self.selected).cloned();
			}
			None
		})
	}
	pub fn accept(&mut self, pick: Pick, draft: &mut String, remaining: usize) -> Option<usize> {
		let completion = format!("/{} ", pick.name);
		if completion.capacity() > remaining.saturating_add(draft.capacity()) {
			self.error = Some("Free some draft space before choosing a command.");
			return None;
		}
		*draft = completion;
		self.active = pick.id.map(|id| Active {
			id,
			path: pick.path,
			values: Vec::new(),
			active_optional: Vec::new(),
			name: pick.name,
		});
		self.error = None;
		self.dismissed = false;
		self.focus_argument = self.active.is_some();
		self.pending_focus_option = None;
		self.pending_focus_command = false;
		self.focused_option = 0;
		self.option_dropdown_index = 0;
		self.option_dropdown_follow = false;
		self.option_dropdown_dismissed = false;
		self.option_dropdown_open = false;
		self.entity_queries.clear();
		self.active_member_query.clear();
		Some(draft.chars().count())
	}
	pub fn show(
		&mut self,
		ui: &egui::Ui,
		anchor: egui::Rect,
		state: &State,
		channel: Id,
		avatars: &mut Avatars,
	) -> Option<Pick> {
		self.rect = None;
		if !self.visible() {
			return None;
		}
		let colors = design::palette(ui);
		let bounds = ui.ctx().content_rect().shrink(8.0);
		let width = anchor.width().min(bounds.width());
		// Discord parity: a bare "/" browses by application beside an icon rail; once the
		// user types a name, one flat "commands matching" list with per-row icons takes over.
		let flat = self.query.as_deref().is_some_and(|query| !query.is_empty());
		let footer = state.application_commands.loading
			|| self.error.is_some()
			|| state.application_commands.error.is_some();
		let footer_height = if footer { FOOTER } else { 0.0 };
		let groups = self
			.items
			.iter()
			.map(|item| item.application_id)
			.collect::<std::collections::BTreeSet<_>>()
			.len();
		let active_dropdown = self.active_option_dropdown(ui.ctx(), state, channel);
		self.option_dropdown_open = active_dropdown.is_some();
		let dropdown_height = active_dropdown
			.as_ref()
			.map_or(0.0, OptionDropdown::desired_height);
		let height = if self.active.is_some() {
			if dropdown_height > 0.0 {
				(dropdown_height + HELP + 1.0).min(360.0)
			} else {
				HELP
			}
		} else if flat {
			(HEADING + (self.items.len().clamp(1, 6) as f32) * ROW + 10.0 + footer_height)
				.min(420.0)
		} else {
			((self.items.len().clamp(2, 6) as f32) * ROW
				+ groups.min(3) as f32 * HEADING
				+ 16.0 + footer_height)
				.min(420.0)
		};
		let height = height
			.min((anchor.top() - bounds.top() - 8.0).max(HELP))
			.min(bounds.height());
		let position = egui::pos2(
			anchor
				.left()
				.clamp(bounds.left(), (bounds.right() - width).max(bounds.left())),
			(anchor.top() - height - 8.0).max(bounds.top()),
		);
		let mut picked = None;
		let response = egui::Area::new(egui::Id::unique(("slash-commands", channel)))
			.kind(egui::UiKind::Popup)
			.order(egui::Order::Foreground)
			.fixed_pos(position)
			.constrain_to(bounds)
			.show(ui.ctx(), |ui| {
				let (rect, _) =
					ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
				ui.painter().rect_filled(
					rect.translate(egui::vec2(0.0, 3.0)).expand(1.0),
					10,
					egui::Color32::from_black_alpha(if ui.visuals().dark_mode { 70 } else { 28 }),
				);
				ui.painter().rect_filled(rect, 8, colors.sidebar);
				ui.painter().rect_stroke(
					rect,
					8,
					egui::Stroke::new(1.0, colors.border),
					egui::StrokeKind::Inside,
				);
				if self.active.is_some() {
					let help_rect = if let Some(dropdown) = active_dropdown {
						let list_bottom = (rect.bottom() - HELP - 1.0).max(rect.top());
						let list_rect = egui::Rect::from_min_max(
							rect.min + egui::vec2(6.0, 6.0),
							egui::pos2(rect.right() - 6.0, list_bottom - 4.0),
						);
						if list_rect.height() > 16.0 {
							self.show_option_dropdown(
								ui, list_rect, state, channel, avatars, &dropdown,
							);
							ui.painter().hline(
								(rect.left() + 1.0)..=(rect.right() - 1.0),
								list_bottom,
								egui::Stroke::new(1.0, colors.border),
							);
						}
						egui::Rect::from_min_max(
							egui::pos2(rect.left(), list_bottom + 1.0),
							rect.max,
						)
					} else {
						rect
					};
					let mut body = ui.new_child(
						egui::UiBuilder::new()
							.max_rect(help_rect.shrink2(egui::vec2(14.0, 0.0)))
							.layout(egui::Layout::left_to_right(egui::Align::Center)),
					);
					body.set_clip_rect(help_rect.shrink(1.0));
					body.spacing_mut().item_spacing.x = 8.0;
					self.help(&mut body, state, channel);
					return;
				}
				if flat {
					let content_rect = egui::Rect::from_min_max(
						rect.min + egui::vec2(6.0, 6.0),
						rect.max - egui::vec2(6.0, 4.0 + footer_height),
					);
					let mut body = ui.new_child(
						egui::UiBuilder::new()
							.id_salt("command-content")
							.max_rect(content_rect),
					);
					body.set_clip_rect(content_rect);
					body.spacing_mut().item_spacing.y = 0.0;
					let (heading, _) = body.allocate_exact_size(
						egui::vec2(body.available_width(), HEADING),
						egui::Sense::hover(),
					);
					let title = crate::i18n::translate_args(
						"slash-commands-matching",
						&[("query", self.query.as_deref().unwrap_or_default())],
					)
					.to_uppercase();
					let mut label = body.new_child(egui::UiBuilder::new().max_rect(
						egui::Rect::from_min_max(heading.min + egui::vec2(10.0, 0.0), heading.max),
					));
					label.add(
						egui::Label::new(design::semibold(ui, title, 12.0).color(colors.muted))
							.truncate(),
					);
					let follow = std::mem::take(&mut self.follow);
					egui::ScrollArea::vertical()
						.id_salt("command-results")
						.max_height(content_rect.height() - HEADING)
						.auto_shrink([false, false])
						.show(&mut body, |ui| {
							for (index, item) in self.items.iter().enumerate() {
								let response = command_row(
									ui,
									item,
									index == self.selected,
									Some((avatars, state.demo)),
								);
								if follow && index == self.selected {
									response.scroll_to_me(None);
								}
								if response.clicked() {
									picked = Some(item.clone());
								}
							}
							if self.items.is_empty() {
								empty_row(ui);
							}
						});
					if footer {
						self.footer(ui, rect, state, channel);
					}
					return;
				}
				let rail_rect =
					egui::Rect::from_min_size(rect.min, egui::vec2(RAIL, height - footer_height));
				ui.painter().rect_filled(
					rail_rect.shrink(1.0),
					egui::CornerRadius {
						nw: 7,
						sw: if footer { 0 } else { 7 },
						..Default::default()
					},
					colors.base,
				);
				let mut rail = ui.new_child(
					egui::UiBuilder::new()
						.id_salt("command-rail")
						.max_rect(rail_rect.shrink2(egui::vec2(8.0, 8.0))),
				);
				rail.set_clip_rect(rail_rect.shrink(1.0));
				rail.spacing_mut().item_spacing.y = 6.0;
				let mut filter = self.filter;
				if rail_button(
					&mut rail,
					Filter::All,
					filter,
					None,
					"All commands",
					avatars,
					state.demo,
				)
				.clicked()
				{
					filter = Filter::All;
				}
				egui::ScrollArea::vertical()
					.id_salt("command-apps")
					.max_height((rail_rect.height() - 62.0).max(24.0))
					.auto_shrink([false, true])
					.scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
					.show(&mut rail, |ui| {
						let mut seen = std::collections::BTreeSet::new();
						for command in &state.application_commands.commands {
							if !self.applications.contains(&command.application_id)
								|| !seen.insert(command.application_id)
							{
								continue;
							}
							let target = Filter::Application(command.application_id);
							if rail_button(
								ui,
								target,
								filter,
								command.application_icon.as_deref(),
								&command.application_name,
								avatars,
								state.demo,
							)
							.clicked()
							{
								filter = target;
							}
						}
						ui.separator();
						if rail_button(
							ui,
							Filter::Builtins,
							filter,
							None,
							"Built-In",
							avatars,
							state.demo,
						)
						.clicked()
						{
							filter = Filter::Builtins;
						}
					});
				if filter != self.filter {
					self.filter = filter;
					self.selected = 0;
					self.follow = true;
					self.rebuild(state);
				}
				let content_rect = egui::Rect::from_min_max(
					rect.min + egui::vec2(RAIL + 6.0, 6.0),
					rect.max - egui::vec2(6.0, 4.0 + footer_height),
				);
				let mut body = ui.new_child(
					egui::UiBuilder::new()
						.id_salt("command-content")
						.max_rect(content_rect),
				);
				body.set_clip_rect(content_rect);
				body.spacing_mut().item_spacing.y = 0.0;
				let follow = std::mem::take(&mut self.follow);
				egui::ScrollArea::vertical()
					.id_salt("command-results")
					.max_height(content_rect.height())
					.auto_shrink([false, false])
					.show(&mut body, |ui| {
						let mut previous = None;
						for (index, item) in self.items.iter().enumerate() {
							if previous != Some(item.application_id) {
								if index > 0 {
									ui.add_space(6.0);
								}
								let (heading, _) = ui.allocate_exact_size(
									egui::vec2(ui.available_width(), HEADING),
									egui::Sense::hover(),
								);
								let icon_rect = egui::Rect::from_min_size(
									heading.min + egui::vec2(10.0, 7.0),
									egui::Vec2::splat(16.0),
								);
								command_icon(
									ui,
									icon_rect,
									item.application_id
										.map_or(Filter::Builtins, Filter::Application),
									item.icon.as_deref(),
									avatars,
									state.demo,
									&item.application,
								);
								let mut label = ui.new_child(
									egui::UiBuilder::new()
										.max_rect(egui::Rect::from_min_max(
											heading.min + egui::vec2(34.0, 0.0),
											heading.max,
										))
										.layout(egui::Layout::left_to_right(egui::Align::Center)),
								);
								label.add(
									egui::Label::new(
										design::semibold(ui, item.application.to_uppercase(), 12.0)
											.color(colors.muted),
									)
									.truncate(),
								);
								previous = Some(item.application_id);
							}
							let response = command_row(ui, item, index == self.selected, None);
							if follow && index == self.selected {
								response.scroll_to_me(None);
							}
							if response.clicked() {
								picked = Some(item.clone());
							}
						}
						if self.items.is_empty() {
							empty_row(ui);
						}
					});
				if footer {
					self.footer(ui, rect, state, channel);
				}
			});
		self.rect = Some(response.response.rect);
		picked
	}
	/// Loading and failure states only; a healthy list needs no chrome below it.
	fn footer(&mut self, ui: &mut egui::Ui, rect: egui::Rect, state: &State, channel: Id) {
		let colors = design::palette(ui);
		let footer_rect = egui::Rect::from_min_max(
			egui::pos2(rect.left() + 1.0, rect.bottom() - FOOTER),
			rect.max - egui::vec2(1.0, 1.0),
		);
		ui.painter().rect_filled(
			footer_rect,
			egui::CornerRadius {
				sw: 7,
				se: 7,
				..Default::default()
			},
			colors.base,
		);
		let mut body = ui.new_child(
			egui::UiBuilder::new()
				.id_salt("command-footer")
				.max_rect(footer_rect.shrink2(egui::vec2(12.0, 0.0)))
				.layout(egui::Layout::left_to_right(egui::Align::Center)),
		);
		body.set_clip_rect(footer_rect);
		body.spacing_mut().item_spacing.x = 8.0;
		let (hint, color) = if state.application_commands.loading {
			(crate::i18n::translate("action-app-loading"), colors.muted)
		} else if let Some(error) = self.error.or(state.application_commands.error) {
			(crate::slash_builtin::status_text(error), colors.danger)
		} else {
			return;
		};
		if !state.application_commands.loading
			&& state.can_request_application_commands(channel)
			&& icons::button(
				&mut body,
				icons::Icon::Reload,
				18.0,
				&crate::i18n::translate("slash-commands-footer-refresh-application-commands"),
			)
			.clicked()
		{
			self.retry = true;
		}
		body.add(egui::Label::new(egui::RichText::new(&hint).size(12.0).color(color)).truncate())
			.on_hover_text(hint);
	}
	/// The active application's icon replaces the attach button, as in the official client.
	pub fn composer_badge(&self, ui: &mut egui::Ui, state: &State, avatars: &mut Avatars) -> bool {
		let Some(active) = self.active.as_ref() else {
			return false;
		};
		let Some(command) = state
			.application_commands
			.commands
			.iter()
			.find(|command| command.id == active.id)
		else {
			return false;
		};
		let (rect, response) =
			ui.allocate_exact_size(egui::Vec2::splat(28.0), egui::Sense::hover());
		command_icon(
			ui,
			rect,
			Filter::Application(command.application_id),
			command.application_icon.as_deref(),
			avatars,
			state.demo,
			&command.application_name,
		);
		response.on_hover_text(&command.application_name);
		true
	}
	pub fn can_submit(&self, state: &State, channel: Id) -> bool {
		self.active.as_ref().is_some_and(|active| {
			!self.files_busy
				&& (!self.upload_slot_busy || self.files.is_empty())
				&& self.submitted.is_none()
				&& !state.interactions.busy()
				&& state.interactions.modal.is_none()
				&& state.application_commands_cover(channel)
				&& !state.application_commands.loading
				&& state.application_commands.error.is_none()
				&& state.application_commands.commands.iter().any(|command| {
					command.id == active.id
						&& state.can_use_application_command(channel, command)
						&& command.options_at(&active.path).is_ok()
				})
		})
	}
	/// Replace the draft editor with a command token and compact, wrapping argument chips.
	pub fn composer(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		channel: Id,
		send_chord: &model::KeyChord,
		avatars: &mut Avatars,
	) -> bool {
		self.argument_rect = None;
		self.active_member_query.clear();
		let submit_failed = self.error.is_some();
		if self.active.is_none() {
			return false;
		}
		let active_id = self.active.as_ref().unwrap().id;
		let command = state
			.application_commands
			.commands
			.iter()
			.find(|command| command.id == active_id);
		let allowed = self.submitted.is_none()
			&& !state.interactions.busy()
			&& command.is_some_and(|command| state.can_use_application_command(channel, command));
		let options = command
			.and_then(|command| command.options_at(&self.active.as_ref().unwrap().path).ok());
		if allowed && let Some(options) = options {
			let active = self.active.as_mut().unwrap();
			active
				.values
				.retain(|(name, _)| options.iter().any(|option| option.name == *name));
			active.active_optional.retain(|name| {
				options
					.iter()
					.any(|option| !option.required && option.name == *name)
			});
			self.entity_queries
				.retain(|name, _| options.iter().any(|option| option.name == *name));
		}

		let all_options = options.unwrap_or_default();
		let visible_indices: Vec<usize> = {
			let active = self.active.as_ref().unwrap();
			all_options
				.iter()
				.enumerate()
				.filter_map(|(index, option)| {
					is_option_visible(active, option, &self.files).then_some(index)
				})
				.collect()
		};

		// Keep focused_option pointing at a visible option when possible.
		if !visible_indices.is_empty() && !visible_indices.contains(&self.focused_option) {
			self.focused_option = visible_indices[0];
		}

		// Handle keyboard navigation (ArrowUp/ArrowDown/Enter on open dropdown, Tab/Shift+Tab/Backspace between chips)
		// before widgets run so Enter picks a suggestion instead of submitting the command.
		let mut dismiss_option: Option<String> = None;
		let mut focus_visible_pos: Option<usize> = None;
		let mut dropdown_selected_now = false;
		let name_id = egui::Id::unique(("slash-command", channel, active_id));
		let no_popup = !egui::Popup::is_any_open(ui.ctx());
		let ime_active = ui.input(|input| {
			input
				.events
				.iter()
				.any(|event| matches!(event, egui::Event::Ime(_)))
		});

		if allowed && no_popup {
			let focused_visible_pos = visible_indices.iter().position(|&idx| {
				let id = option_chip_id(channel, active_id, &all_options[idx].name);
				ui.memory(|m| m.has_focus(id))
			});
			if let Some(pos) = focused_visible_pos {
				let opt_idx = visible_indices[pos];
				self.focused_option = opt_idx;
				let option = &all_options[opt_idx];
				let chip_id = option_chip_id(channel, active_id, &option.name);
				ui.memory_mut(|m| {
					m.set_focus_lock_filter(
						chip_id,
						egui::EventFilter {
							tab: true,
							horizontal_arrows: false,
							vertical_arrows: true,
							escape: false,
						},
					);
				});

				// Dropdown navigation for autocomplete or entity options.
				if let Some(dropdown) = self.active_option_dropdown(ui.ctx(), state, channel) {
					let count = dropdown.item_count();
					if count > 0 {
						self.option_dropdown_index =
							self.option_dropdown_index.min(count.saturating_sub(1));
						let down = ui.input_mut(|i| {
							i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
						});
						let up = ui.input_mut(|i| {
							i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
						});
						if down {
							self.option_dropdown_index = (self.option_dropdown_index + 1) % count;
							self.option_dropdown_follow = true;
						}
						if up {
							self.option_dropdown_index =
								(self.option_dropdown_index + count - 1) % count;
							self.option_dropdown_follow = true;
						}
						let pick_enter = !ime_active
							&& ui.input_mut(|i| {
								i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
							});
						if pick_enter
							&& let Some(chosen) = dropdown.value_at(self.option_dropdown_index)
						{
							self.apply_dropdown_pick(
								&option.name,
								chosen,
								option.autocomplete,
								&visible_indices,
								all_options,
								pos,
							);
							dropdown_selected_now = true;
						}
					} else if matches!(option.kind, 6..=9) && !ime_active {
						let raw = self
							.entity_queries
							.get(&option.name)
							.map(|s| s.trim())
							.unwrap_or_default();
						if raw.parse::<Id>().is_ok()
							&& ui.input_mut(|i| {
								i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
							}) {
							let chosen = raw.to_owned();
							self.apply_dropdown_pick(
								&option.name,
								chosen,
								false,
								&visible_indices,
								all_options,
								pos,
							);
							dropdown_selected_now = true;
						}
					}
				}

				if !dropdown_selected_now {
					let shift_tab =
						ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab));
					let plain_tab = !shift_tab
						&& ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab));
					if shift_tab {
						if visible_indices.len() > 1 {
							focus_visible_pos =
								Some((pos + visible_indices.len() - 1) % visible_indices.len());
						} else {
							self.pending_focus_command = true;
						}
					} else if plain_tab {
						if let Some(dropdown) =
							self.active_option_dropdown(ui.ctx(), state, channel)
							&& let Some(chosen) = dropdown.value_at(self.option_dropdown_index)
						{
							self.apply_dropdown_pick(
								&option.name,
								chosen,
								option.autocomplete,
								&visible_indices,
								all_options,
								pos,
							);
							dropdown_selected_now = true;
						} else if visible_indices.len() > 1 {
							focus_visible_pos = Some((pos + 1) % visible_indices.len());
						}
					} else if !ime_active {
						let active = self.active.as_ref().unwrap();
						let current_val = active
							.values
							.iter()
							.find(|(n, _)| n == &option.name)
							.map(|(_, v)| v.as_str())
							.unwrap_or("");
						let entity_query_empty = self
							.entity_queries
							.get(&option.name)
							.is_none_or(String::is_empty);
						let entity_has_pill =
							matches!(option.kind, 6..=9) && current_val.parse::<Id>().is_ok();
						if entity_has_pill {
							if ui.input_mut(|i| {
								i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)
							}) {
								if let Some((_, val)) = self
									.active
									.as_mut()
									.unwrap()
									.values
									.iter_mut()
									.find(|(n, _)| n == &option.name)
								{
									val.clear();
								}
								self.entity_queries.remove(&option.name);
								self.option_dropdown_dismissed = false;
								self.option_dropdown_index = 0;
								self.pending_focus_option = Some(option.name.clone());
							}
						} else {
							let input_empty = if matches!(option.kind, 6..=9) {
								current_val.is_empty() && entity_query_empty
							} else if option.kind == 11 {
								!self.files.iter().any(|(n, _, _)| n == &option.name)
							} else {
								current_val.is_empty()
							};
							if input_empty
								&& (!option.required || pos > 0)
								&& ui.input_mut(|i| {
									i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)
								}) {
								if !option.required {
									dismiss_option = Some(option.name.clone());
								}
								if pos > 0 {
									focus_visible_pos = Some(pos - 1);
								} else {
									self.pending_focus_command = true;
								}
							}
						}
					}
				}
			} else if ui.memory(|m| m.has_focus(name_id)) && !visible_indices.is_empty() {
				ui.memory_mut(|m| {
					m.set_focus_lock_filter(
						name_id,
						egui::EventFilter {
							tab: true,
							horizontal_arrows: false,
							vertical_arrows: false,
							escape: false,
						},
					);
				});
				if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab)) {
					focus_visible_pos = Some(0);
				}
			}
		}

		if let Some(target_pos) = focus_visible_pos
			&& let Some(&opt_idx) = visible_indices.get(target_pos)
		{
			self.pending_focus_option = Some(all_options[opt_idx].name.clone());
			self.focused_option = opt_idx;
			self.option_dropdown_dismissed = false;
			self.option_dropdown_index = 0;
		}
		if let Some(name) = dismiss_option {
			self.remove_optional_option(&name);
		}

		// Recompute visible/hidden after any keyboard-driven optional dismissal.
		let (visible_indices, hidden_indices): (Vec<usize>, Vec<usize>) = {
			let active = self.active.as_ref().unwrap();
			let mut visible = Vec::new();
			let mut hidden = Vec::new();
			for (index, option) in all_options.iter().enumerate() {
				if is_option_visible(active, option, &self.files) {
					visible.push(index);
				} else {
					hidden.push(index);
				}
			}
			(visible, hidden)
		};

		let colors = design::palette(ui);
		let width = ui.available_width();
		let focus_first = allowed && std::mem::take(&mut self.focus_argument);
		let focus_command = allowed && std::mem::take(&mut self.pending_focus_command);
		let mut focus_option_name = if allowed {
			self.pending_focus_option.take()
		} else {
			self.pending_focus_option = None;
			None
		};
		let active = self.active.as_mut().unwrap();
		let mut completion_current =
			state.autocomplete_matches_form(channel, active.id, &active.path, &active.values);
		let mut back = false;
		let mut clicked_dismiss: Option<(String, usize)> = None;
		let mut clicked_add_optional: Option<String> = None;

		let response = egui::ScrollArea::vertical()
			.id_salt(("inline-arguments", channel, active.id))
			.max_height(112.0)
			// Request room from the bottom panel; auto-shrink keeps short commands compact.
			.min_scrolled_height(112.0)
			.auto_shrink([false, true])
			.show(ui, |ui| {
				ui.horizontal_wrapped(|ui| {
					// Discord separates the command token and its argument chips by 12px.
					ui.spacing_mut().item_spacing = egui::vec2(12.0, 6.0);
					let no_visible_options = visible_indices.is_empty();
					let name_submit = no_visible_options
						&& allowed && ui.memory(|memory| memory.has_focus(name_id))
						&& inline_submit(ui, send_chord);
					let mut name_job = egui::text::LayoutJob::simple_singleline(
						format!("/{}", active.name),
						egui::FontId::new(15.0, design::semibold_family(ui.ctx())),
						colors.text_strong,
					);
					name_job.wrap.max_width = (width - 12.0).max(1.0);
					name_job.wrap.max_rows = 1;
					let galley = ui.fonts_mut(|fonts| fonts.layout_job(name_job));
					let (rect, _) = ui.allocate_exact_size(
						egui::vec2((galley.size().x + 12.0).min(width), CHIP),
						egui::Sense::hover(),
					);
					let name = ui.interact(rect, name_id, egui::Sense::click());
					if name.hovered() || name.has_focus() {
						ui.painter().rect_filled(rect, 6, colors.hover);
					}
					ui.painter().galley(
						rect.min + egui::vec2(6.0, (rect.height() - galley.size().y) * 0.5),
						galley,
						colors.text_strong,
					);
					if allowed {
						if focus_command || (no_visible_options && focus_first) {
							name.request_focus();
						}
						if no_visible_options {
							self.run |= name_submit;
						}
					}
					back = name.clicked() && !name_submit && self.submitted.is_none();
					name.widget_info(|| {
						egui::WidgetInfo::labeled(
							egui::Role::Button,
							true,
							format!(
								"/{} · {}",
								active.name,
								crate::i18n::translate(
									"slash-commands-composer-choose-a-different-command"
								)
							),
						)
					});
					name.on_hover_text(format!(
						"/{} · {}",
						active.name,
						crate::i18n::translate(
							"slash-commands-composer-choose-a-different-command"
						)
					));
					if !allowed {
						ui.add(
							egui::Label::new(
								egui::RichText::new(crate::slash_builtin::status_text(
									if self.submitted.is_some() {
										"slash-commands-sending"
									} else if command.is_some() {
										NO_PERMISSION
									} else {
										"slash-commands-composer-command-unavailable-your-arguments-are-kept"
									},
								))
								.color(colors.muted),
							)
							.truncate(),
						);
						return;
					}
					for (vis_pos, &index) in visible_indices.iter().enumerate() {
						let option = &all_options[index];
						if !active.values.iter().any(|(name, _)| *name == option.name) {
							active.values.push((option.name.clone(), String::new()));
						}
						let value = &mut active
							.values
							.iter_mut()
							.find(|(name, _)| *name == option.name)
							.unwrap()
							.1;
						let label = option.name.as_str();
						let label_font = egui::FontId::new(14.0, design::medium_family(ui.ctx()));
						let label_width = ui
							.fonts_mut(|fonts| {
								fonts.layout_no_wrap(
									label.to_owned(),
									label_font.clone(),
									colors.text,
								)
							})
							.size()
							.x
							.min(140.0);
						let resolved_pill = matches!(option.kind, 6..=9)
							.then(|| resolved_entity(state, channel, option, value))
							.flatten();
						let shown = if !option.choices.is_empty() || option.kind == 5 {
							option
								.choices
								.iter()
								.find(|choice| value_text(&choice.value) == *value)
								.map_or_else(
									|| {
										if value.is_empty() {
											"Choose…".chars().count()
										} else {
											value.chars().count()
										}
									},
									|choice| choice.name.chars().count(),
								) + 3
						} else if matches!(option.kind, 6..=9) {
							if let Some(pill) = &resolved_pill {
								pill.display.chars().count() + 6
							} else {
								let typed = self
									.entity_queries
									.get(&option.name)
									.map_or(0, |q| q.chars().count());
								typed.max(entity_hint(option.kind).chars().count()) + 2
							}
						} else if option.kind == 11 {
							self.files
								.iter()
								.find(|(name, _, _)| name == &option.name)
								.map_or_else(
									|| {
										crate::i18n::translate("slash-commands-choose-file")
											.chars()
											.count()
									},
									|(_, _, name)| name.chars().count() + 4,
								)
						} else {
							value.chars().count()
						};
						let dismiss_extra = if option.required { 0.0 } else { 22.0 };
						let value_width = (shown as f32 * 7.5 + 30.0).clamp(60.0, 220.0);
						let label_span = label_width + 20.0;
						let chip_width = (label_span + value_width + dismiss_extra).min(width);
						let id = option_chip_id(channel, active.id, &option.name);
						let had_focus = ui.memory(|memory| memory.has_focus(id));
						let invalid = option.problem(value).is_some()
							|| (value.is_empty() && option.required && submit_failed);
						ui.allocate_ui_with_layout(
							egui::vec2(chip_width, CHIP),
							egui::Layout::left_to_right(egui::Align::Center),
							|ui| {
								let rect = egui::Rect::from_min_size(
									ui.max_rect().min,
									egui::vec2(chip_width, CHIP),
								);
								let painter = ui.painter();
								let value_fill = if ui.visuals().dark_mode {
									colors.base
								} else {
									colors.chat
								};
								painter.rect_filled(rect, 6, value_fill);
								painter.rect_filled(
									egui::Rect::from_min_size(
										rect.min,
										egui::vec2(label_span, CHIP),
									),
									egui::CornerRadius {
										nw: 6,
										sw: 6,
										..Default::default()
									},
									colors.hover,
								);
								if invalid || had_focus {
									painter.rect_stroke(
										rect,
										6,
										egui::Stroke::new(
											1.0,
											if invalid { colors.danger } else { colors.muted },
										),
										egui::StrokeKind::Inside,
									);
								}
								ui.set_max_width(chip_width - 4.0);
								ui.spacing_mut().item_spacing.x = 0.0;
								let widgets = &mut ui.visuals_mut().widgets;
								widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
								widgets.inactive.bg_stroke = egui::Stroke::NONE;
								widgets.hovered.bg_stroke = egui::Stroke::NONE;
								widgets.active.bg_stroke = egui::Stroke::NONE;
								widgets.open.bg_stroke = egui::Stroke::NONE;
								ui.add_space(10.0);
								ui.add_sized(
									egui::vec2(label_width, CHIP),
									egui::Label::new(
										egui::RichText::new(label).font(label_font).color(
											if option.required {
												colors.text
											} else {
												colors.muted
											},
										),
									)
									.truncate(),
								)
								.on_hover_text(&option.description);
								ui.add_space(14.0);
								let control_width =
									(ui.available_width() - dismiss_extra - 4.0).max(24.0);
								if had_focus
									&& !dropdown_selected_now && option.choices.is_empty()
									&& !matches!(option.kind, 5 | 11)
									&& inline_submit(ui, send_chord)
								{
									self.run = true;
								}
								let response = ui
									.allocate_ui_with_layout(
										egui::vec2(control_width, CHIP),
										egui::Layout::left_to_right(egui::Align::Center),
										|ui| {
											if option.kind == 11 {
												let selected = self
													.files
													.iter()
													.find(|(name, _, _)| name == &option.name);
												let button_width = (ui.available_width()
													- if selected.is_some() { 24.0 } else { 0.0 })
												.max(24.0);
												let response = ui
													.add_enabled_ui(!self.files_busy, |ui| {
														ui.add_sized(
															egui::vec2(button_width, CHIP),
															egui::Button::new(
																selected.map_or_else(
																	|| {
																		crate::i18n::translate(
																			"slash-commands-choose-file",
																		)
																	},
																	|(_, _, name)| name.clone(),
																),
															)
															.truncate(),
														)
													})
													.inner;
												response.widget_info(|| {
													egui::WidgetInfo::labeled(
														egui::Role::Button,
														!self.files_busy,
														format!(
															"{}: {}",
															crate::i18n::translate(
																"slash-commands-choose-file"
															),
															option.name
														),
													)
												});
												if response.clicked() {
													self.file_request = Some(option.name.clone());
												}
												if selected.is_some() {
													let remove = ui
														.add_enabled(
															!self.files_busy,
															egui::Button::new("×"),
														)
														.on_hover_text(crate::i18n::translate(
															"slash-commands-remove-file",
														));
													remove.widget_info(|| {
														egui::WidgetInfo::labeled(
															egui::Role::Button,
															!self.files_busy,
															format!(
																"{}: {}",
																crate::i18n::translate(
																	"slash-commands-remove-file"
																),
																option.name
															),
														)
													});
													if remove.clicked() {
														self.file_remove =
															Some(option.name.clone());
													}
												}
												response
											} else if matches!(option.kind, 6..=9) {
												entity_argument(
													ui,
													option,
													value,
													&mut self.entity_queries,
													resolved_pill.as_ref(),
													state.demo,
													avatars,
													id,
													&mut self.option_dropdown_dismissed,
													&mut self.option_dropdown_index,
												)
											} else {
												argument(
													ui,
													option,
													value,
													state,
													(
														channel,
														active.id,
														&active.path,
														completion_current,
													),
													id,
												)
											}
										},
									)
									.inner;

								if !option.required {
									let dismiss = ui
										.add_sized(
											egui::vec2(20.0, 22.0),
											egui::Button::new(
												egui::RichText::new("×")
													.size(13.0)
													.color(colors.muted),
											)
											.frame(false),
										)
										.on_hover_text(crate::i18n::translate(
											"slash-commands-remove-optional-option",
										));
									dismiss.widget_info(|| {
										egui::WidgetInfo::labeled(
											egui::Role::Button,
											true,
											format!(
												"{}: {}",
												crate::i18n::translate(
													"slash-commands-remove-optional-option"
												),
												option.name
											),
										)
									});
									if dismiss.clicked() {
										clicked_dismiss = Some((option.name.clone(), vis_pos));
									}
								}

								let wants_focus = (focus_first && vis_pos == 0)
									|| focus_option_name.as_deref() == Some(option.name.as_str());
								if wants_focus {
									response.request_focus();
									focus_option_name = None;
								}
								if response.gained_focus() || wants_focus {
									response.scroll_to_me(None);
									self.option_dropdown_dismissed = false;
									self.option_dropdown_index = 0;
								}
								if response.changed() {
									completion_current = false;
									self.last_completion = None;
									self.completion_wait = None;
									self.option_dropdown_dismissed = false;
									self.option_dropdown_index = 0;
								}
								if response.has_focus() || response.hovered() {
									if self.focused_option != index && response.has_focus() {
										self.option_dropdown_dismissed = false;
										self.option_dropdown_index = 0;
									}
									self.focused_option = index;
								}
								if response.has_focus()
									&& matches!(option.kind, 6 | 9)
									&& value.is_empty()
								{
									let q = self
										.entity_queries
										.get(&option.name)
										.map(|s| s.trim().trim_start_matches('@'))
										.unwrap_or_default();
									self.active_member_query = q.to_owned();
								}
							},
						);
					}
					if !hidden_indices.is_empty() {
						let add_label = format!("+{}", hidden_indices.len());
						let menu_id =
							egui::Id::unique(("slash-optional-picker", channel, active.id));
						ui.allocate_ui_with_layout(
							egui::vec2(46.0, CHIP),
							egui::Layout::left_to_right(egui::Align::Center),
							|ui| {
								let btn = ui.menu_button(
									egui::RichText::new(&add_label)
										.size(13.0)
										.color(colors.text_strong),
									|ui| {
										ui.set_min_width(220.0);
										ui.label(
											design::semibold(
												ui,
												crate::i18n::translate(
													"slash-commands-optional-options",
												),
												12.0,
											)
											.color(colors.muted),
										);
										ui.separator();
										egui::ScrollArea::vertical()
											.id_salt(menu_id)
											.max_height(220.0)
											.show(ui, |ui| {
												for &idx in &hidden_indices {
													let opt = &all_options[idx];
													let row = ui
														.add(
															egui::Button::new(format!(
																"{}  —  {}",
																opt.name, opt.description
															))
															.truncate(),
														)
														.on_hover_text(&opt.description);
													if row.clicked() {
														clicked_add_optional =
															Some(opt.name.clone());
														ui.close();
													}
												}
											});
									},
								);
								btn.response.on_hover_text(crate::i18n::translate(
									"slash-commands-add-optional-option",
								));
							},
						);
					}
				})
			});
		self.argument_rect = Some(response.inner_rect);

		if let Some((name, vis_pos)) = clicked_dismiss {
			self.remove_optional_option(&name);
			if vis_pos > 0
				&& let Some(&prev_idx) = visible_indices.get(vis_pos - 1)
			{
				self.pending_focus_option = Some(all_options[prev_idx].name.clone());
				self.focused_option = prev_idx;
			} else {
				self.pending_focus_command = true;
			}
		}
		if let Some(name) = clicked_add_optional
			&& let Some(active) = self.active.as_mut()
		{
			if !active.active_optional.contains(&name) {
				active.active_optional.push(name.clone());
			}
			if !active.values.iter().any(|(n, _)| n == &name) {
				active.values.push((name.clone(), String::new()));
			}
			if let Some(idx) = all_options.iter().position(|o| o.name == name) {
				self.focused_option = idx;
			}
			self.pending_focus_option = Some(name);
			self.option_dropdown_dismissed = false;
			self.option_dropdown_index = 0;
		}

		let completion = self
			.active
			.as_ref()
			.filter(|_| self.enabled && self.visible())
			.and_then(|active| {
				let command = state.application_commands.commands.iter().find(|command| {
					command.id == active.id && state.can_use_application_command(channel, command)
				})?;
				let option = command
					.options_at(&active.path)
					.ok()?
					.get(self.focused_option)
					.filter(|option| option.autocomplete)?;
				Some(CompletionInput {
					id: active.id,
					path: active.path.clone(),
					values: active.values.clone(),
					focused: option.name.clone(),
				})
			});
		if let Some(input) = completion.filter(|input| self.last_completion.as_ref() != Some(input))
		{
			if self
				.completion_wait
				.as_ref()
				.is_none_or(|(_, previous)| previous != &input)
			{
				self.completion_wait = Some((std::time::Instant::now(), input.clone()));
			}
			if let Some((changed, _)) = &self.completion_wait {
				let delay = std::time::Duration::from_millis(300);
				if changed.elapsed() >= delay {
					self.completion_request = Some(input.clone());
					self.last_completion = Some(input);
					self.completion_wait = None;
				} else {
					ui.ctx()
						.request_repaint_after(delay.saturating_sub(changed.elapsed()));
				}
			}
		}

		if back {
			self.active = None;
			self.error = None;
			self.dismissed = false;
			self.focus_argument = false;
			self.entity_queries.clear();
			self.active_member_query.clear();
			self.option_dropdown_open = false;
			self.option_dropdown_dismissed = false;
		}
		true
	}
	fn remove_optional_option(&mut self, name: &str) {
		if let Some(active) = self.active.as_mut() {
			active.active_optional.retain(|entry| entry != name);
			for (opt_name, value) in &mut active.values {
				if opt_name == name {
					value.clear();
				}
			}
		}
		self.entity_queries.remove(name);
		if self.files.iter().any(|(field, _, _)| field == name) {
			self.file_remove = Some(name.to_owned());
		}
	}
	fn apply_dropdown_pick(
		&mut self,
		option_name: &str,
		chosen: String,
		is_autocomplete: bool,
		visible_indices: &[usize],
		all_options: &[CommandOption],
		current_vis_pos: usize,
	) {
		if let Some(active) = self.active.as_mut() {
			if let Some((_, val)) = active.values.iter_mut().find(|(n, _)| n == option_name) {
				*val = chosen;
			} else {
				active.values.push((option_name.to_owned(), chosen));
			}
		}
		self.entity_queries.remove(option_name);
		self.option_dropdown_index = 0;
		self.option_dropdown_dismissed = is_autocomplete;
		if is_autocomplete {
			self.last_completion = None;
			self.completion_wait = None;
		}
		// Advance focus to the next unfilled visible option if one exists.
		if let Some(active) = self.active.as_ref() {
			for step in 1..visible_indices.len() {
				let next_pos = (current_vis_pos + step) % visible_indices.len();
				let next_opt = &all_options[visible_indices[next_pos]];
				let empty = active
					.values
					.iter()
					.find(|(n, _)| n == &next_opt.name)
					.is_none_or(|(_, v)| v.is_empty());
				if empty {
					self.pending_focus_option = Some(next_opt.name.clone());
					self.focused_option = visible_indices[next_pos];
					self.option_dropdown_dismissed = false;
					break;
				}
			}
		}
	}
	fn active_option_dropdown(
		&self,
		ctx: &egui::Context,
		state: &State,
		channel: Id,
	) -> Option<OptionDropdown> {
		if self.option_dropdown_dismissed {
			return None;
		}
		let active = self.active.as_ref()?;
		let command = state.application_commands.commands.iter().find(|command| {
			command.id == active.id && state.can_use_application_command(channel, command)
		})?;
		let options = command.options_at(&active.path).ok()?;
		let option = options.get(self.focused_option)?;
		if !is_option_visible(active, option, &self.files) {
			return None;
		}
		let current_value = active
			.values
			.iter()
			.find(|(name, _)| *name == option.name)
			.map(|(_, value)| value.as_str())
			.unwrap_or("");
		if option.autocomplete {
			let completion_current =
				state.autocomplete_matches_form(channel, active.id, &active.path, &active.values);
			let view = completion_current
				.then(|| {
					state.autocomplete_view(
						channel,
						active.id,
						&active.path,
						&option.name,
						current_value,
					)
				})
				.flatten();
			let waiting = self
				.completion_wait
				.as_ref()
				.is_some_and(|(_, input)| input.focused == option.name);
			if let Some(view) = view {
				if view.loading || view.error.is_some() || !view.choices.is_empty() {
					return Some(OptionDropdown::Autocomplete {
						option_name: option.name.clone(),
						loading: view.loading,
						error: view.error,
						choices: view
							.choices
							.iter()
							.take(25)
							.map(|c| (c.name.clone(), value_text(&c.value)))
							.collect(),
					});
				}
			} else if waiting {
				return Some(OptionDropdown::Autocomplete {
					option_name: option.name.clone(),
					loading: true,
					error: None,
					choices: Vec::new(),
				});
			}
			return None;
		}
		if matches!(option.kind, 6..=9) && current_value.parse::<Id>().is_err() {
			let chip_id = option_chip_id(channel, active.id, &option.name);
			let focused = ctx.memory(|m| m.has_focus(chip_id))
				|| self.focus_argument
				|| self.pending_focus_option.as_deref() == Some(option.name.as_str())
				|| self.pointer_interacting(ctx, channel);
			if !focused {
				return None;
			}
			let query = self
				.entity_queries
				.get(&option.name)
				.map(String::as_str)
				.unwrap_or("");
			let items = entity_candidates(state, channel, option, query);
			return Some(OptionDropdown::Entity {
				option_name: option.name.clone(),
				kind: option.kind,
				items,
			});
		}
		None
	}
	fn show_option_dropdown(
		&mut self,
		ui: &mut egui::Ui,
		rect: egui::Rect,
		state: &State,
		channel: Id,
		avatars: &mut Avatars,
		dropdown: &OptionDropdown,
	) {
		let colors = design::palette(ui);
		let mut body = ui.new_child(
			egui::UiBuilder::new()
				.id_salt(("slash-option-dropdown", channel))
				.max_rect(rect),
		);
		body.set_clip_rect(rect);
		body.spacing_mut().item_spacing.y = 2.0;
		let follow = std::mem::take(&mut self.option_dropdown_follow);
		let mut picked: Option<(String, String, bool)> = None;
		let mut retry = false;

		match dropdown {
			OptionDropdown::Autocomplete {
				option_name,
				loading,
				error,
				choices,
			} => {
				let selected = self
					.option_dropdown_index
					.min(choices.len().saturating_sub(1));
				egui::ScrollArea::vertical()
					.id_salt(("slash-autocomplete-list", option_name))
					.max_height(rect.height())
					.auto_shrink([false, false])
					.show(&mut body, |ui| {
						if *loading {
							ui.horizontal(|ui| {
								ui.add_space(8.0);
								ui.add(crate::design::Busy::new());
								ui.label(
									egui::RichText::new(crate::i18n::translate(
										"action-app-loading",
									))
									.size(13.0)
									.color(colors.muted),
								);
							});
						}
						if let Some(err) = error {
							ui.horizontal(|ui| {
								ui.add_space(8.0);
								ui.label(
									egui::RichText::new(crate::slash_builtin::status_text(err))
										.size(13.0)
										.color(colors.danger),
								);
								if ui
									.button(crate::i18n::translate(
										"application-menu-retry-suggestions",
									))
									.clicked()
								{
									retry = true;
								}
							});
						}
						for (index, (label, val)) in choices.iter().enumerate() {
							let is_sel = index == selected;
							let (row_rect, resp) = ui.allocate_exact_size(
								egui::vec2(ui.available_width(), DROPDOWN_ROW),
								egui::Sense::click(),
							);
							if is_sel || resp.hovered() {
								ui.painter().rect_filled(
									row_rect,
									6,
									if is_sel {
										colors.selected
									} else {
										colors.hover
									},
								);
							}
							let mut row_ui = ui.new_child(
								egui::UiBuilder::new()
									.max_rect(row_rect.shrink2(egui::vec2(10.0, 0.0)))
									.layout(egui::Layout::left_to_right(egui::Align::Center)),
							);
							row_ui.add(
								egui::Label::new(
									egui::RichText::new(label)
										.size(14.0)
										.color(colors.text_strong),
								)
								.truncate()
								.selectable(false),
							);
							if follow && is_sel {
								resp.scroll_to_me(None);
							}
							if resp.clicked() {
								picked = Some((option_name.clone(), val.clone(), true));
							}
						}
					});
			}
			OptionDropdown::Entity {
				option_name,
				kind,
				items,
			} => {
				let selected = self
					.option_dropdown_index
					.min(items.len().saturating_sub(1));
				egui::ScrollArea::vertical()
					.id_salt(("slash-entity-list", option_name))
					.max_height(rect.height())
					.auto_shrink([false, false])
					.show(&mut body, |ui| {
						for (index, candidate) in items.iter().enumerate() {
							let is_sel = index == selected;
							let (row_rect, resp) = ui.allocate_exact_size(
								egui::vec2(ui.available_width(), DROPDOWN_ROW),
								egui::Sense::click(),
							);
							if is_sel || resp.hovered() {
								ui.painter().rect_filled(
									row_rect,
									6,
									if is_sel {
										colors.selected
									} else {
										colors.hover
									},
								);
							}
							let mut row_ui = ui.new_child(
								egui::UiBuilder::new()
									.max_rect(row_rect.shrink2(egui::vec2(10.0, 0.0)))
									.layout(egui::Layout::left_to_right(egui::Align::Center)),
							);
							row_ui.spacing_mut().item_spacing.x = 8.0;
							match candidate {
								EntityCandidate::User {
									user,
									display,
									color,
								} => {
									avatars.show(&mut row_ui, user, 22.0, state.demo);
									let text_color =
										color.map(rgb_color).unwrap_or(colors.text_strong);
									row_ui.add(
										egui::Label::new(
											design::semibold(ui, display, 14.0).color(text_color),
										)
										.truncate()
										.selectable(false),
									);
									if let Some(username) = user
										.username
										.as_deref()
										.filter(|u| !u.eq_ignore_ascii_case(display))
									{
										row_ui.label(
											egui::RichText::new(format!("@{username}"))
												.size(12.0)
												.color(colors.muted),
										);
									}
								}
								EntityCandidate::Role { name, color, .. } => {
									let dot_color = if *color != 0 {
										rgb_color(*color)
									} else {
										colors.muted
									};
									let (dot_rect, _) = row_ui.allocate_exact_size(
										egui::Vec2::splat(12.0),
										egui::Sense::hover(),
									);
									row_ui.painter().circle_filled(
										dot_rect.center(),
										5.0,
										dot_color,
									);
									row_ui.add(
										egui::Label::new(
											design::semibold(ui, format!("@{name}"), 14.0).color(
												if *color != 0 {
													dot_color
												} else {
													colors.text_strong
												},
											),
										)
										.truncate()
										.selectable(false),
									);
								}
								EntityCandidate::Channel {
									name,
									kind: ch_kind,
									parent,
									..
								} => {
									icons::inline(
										&mut row_ui,
										icons::channel(*ch_kind),
										16.0,
										colors.muted,
									);
									row_ui.add(
										egui::Label::new(
											design::medium(ui, name, 14.0)
												.color(colors.text_strong),
										)
										.truncate()
										.selectable(false),
									);
									if let Some(cat) = parent {
										row_ui.with_layout(
											egui::Layout::right_to_left(egui::Align::Center),
											|ui| {
												ui.add(
													egui::Label::new(
														egui::RichText::new(cat)
															.size(12.0)
															.color(colors.muted),
													)
													.truncate()
													.selectable(false),
												);
											},
										);
									}
								}
							}
							if follow && is_sel {
								resp.scroll_to_me(None);
							}
							if resp.clicked() {
								picked =
									Some((option_name.clone(), candidate.id().to_string(), false));
							}
						}
						if items.is_empty() {
							ui.horizontal(|ui| {
								ui.add_space(10.0);
								ui.label(
									egui::RichText::new(crate::i18n::translate(match *kind {
										7 => "search-overlays-no-matching-channels",
										8 => "slash-commands-no-matching-roles",
										_ => "slash-commands-no-matching-entities",
									}))
									.size(13.0)
									.color(colors.muted),
								);
							});
						}
					});
			}
		}

		if retry {
			self.last_completion = None;
			self.completion_wait = None;
		}
		if let Some((option_name, chosen, is_autocomplete)) = picked
			&& let Some(active) = self.active.as_ref()
			&& let Some(command) = state
				.application_commands
				.commands
				.iter()
				.find(|c| c.id == active.id)
			&& let Ok(all_options) = command.options_at(&active.path)
		{
			let visible_indices: Vec<usize> = all_options
				.iter()
				.enumerate()
				.filter(|(_, o)| is_option_visible(active, o, &self.files))
				.map(|(i, _)| i)
				.collect();
			let current_vis_pos = visible_indices
				.iter()
				.position(|&i| all_options[i].name == option_name)
				.unwrap_or(0);
			self.apply_dropdown_pick(
				&option_name,
				chosen,
				is_autocomplete,
				&visible_indices,
				all_options,
				current_vis_pos,
			);
		}
	}
	fn help(&mut self, ui: &mut egui::Ui, state: &State, channel: Id) {
		let Some(active) = self.active.as_ref() else {
			return;
		};
		let command = state
			.application_commands
			.commands
			.iter()
			.find(|command| command.id == active.id);
		let option = command
			.and_then(|command| command.options_at(&active.path).ok())
			.and_then(|options| options.get(self.focused_option));
		let colors = design::palette(ui);
		// One line, as in the official client: the focused argument's name, then its
		// description. Problems replace the description instead of stacking below it.
		let error = if command
			.is_some_and(|command| !state.can_use_application_command(channel, command))
		{
			Some(NO_PERMISSION)
		} else {
			self.error.or(state.interactions.error)
		};
		let title = option.map_or(active.name.as_str(), |option| option.name.as_str());
		ui.add(
			egui::Label::new(design::semibold(ui, title, 15.0).color(colors.text_strong))
				.truncate(),
		);
		// The focused argument's own problem beats the generic submission error.
		let problem = option.and_then(|option| {
			active
				.values
				.iter()
				.find(|(name, _)| *name == option.name)
				.and_then(|(_, value)| option.typed_problem(value))
		});
		let error = error.filter(|_| problem.is_none());
		let problem_text = problem.as_ref().map(option_problem_text);
		let error_text = error.map(crate::slash_builtin::status_text);
		let file_help = crate::i18n::translate("slash-commands-file-help");
		let waiting = crate::i18n::translate("action-app-waiting");
		let unavailable = crate::i18n::translate(
			"slash-commands-composer-command-unavailable-your-arguments-are-kept",
		);
		let (detail, color) = if let Some(problem) = problem_text.as_deref() {
			(problem, colors.danger)
		} else if let Some(error) = error_text.as_deref() {
			(error, colors.danger)
		} else if state.interactions.busy() {
			(waiting.as_str(), colors.muted)
		} else if option.is_some_and(|option| option.kind == 11) {
			(file_help.as_str(), colors.muted)
		} else {
			(
				option
					.map(|option| option.description.as_str())
					.or_else(|| command.map(|command| command.description.as_str()))
					.unwrap_or(&unavailable),
				colors.muted,
			)
		};
		let detail = if error.is_none() && option.is_some_and(|option| !option.required) {
			format!(
				"{detail} · {}",
				crate::i18n::translate("action-app-optional")
			)
		} else {
			detail.to_owned()
		};
		ui.add(egui::Label::new(egui::RichText::new(&detail).size(15.0).color(color)).truncate())
			.on_hover_text(detail);
	}
}

fn inline_submit(ui: &egui::Ui, chord: &model::KeyChord) -> bool {
	!egui::Popup::is_any_open(ui.ctx())
		&& ui.input_mut(|input| {
			!input
				.events
				.iter()
				.any(|event| matches!(event, egui::Event::Ime(_)))
				&& crate::keybinds::pressed_exact(input, chord)
		})
}

fn rail_button(
	ui: &mut egui::Ui,
	target: Filter,
	selected: Filter,
	icon: Option<&str>,
	label: &str,
	avatars: &mut Avatars,
	demo: bool,
) -> egui::Response {
	let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(40.0), egui::Sense::click());
	let colors = design::palette(ui);
	if target == selected || response.hovered() {
		ui.painter().rect_filled(rect, 10, colors.hover);
	}
	if target == selected {
		ui.painter().rect_filled(
			egui::Rect::from_min_size(rect.min - egui::vec2(7.0, -10.0), egui::vec2(3.0, 20.0)),
			2,
			colors.text_strong,
		);
	}
	command_icon(ui, rect.shrink(5.0), target, icon, avatars, demo, label);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
	response.on_hover_text(label)
}

fn command_icon(
	ui: &mut egui::Ui,
	rect: egui::Rect,
	source: Filter,
	icon: Option<&str>,
	avatars: &mut Avatars,
	demo: bool,
	label: &str,
) {
	let colors = design::palette(ui);
	match source {
		Filter::All => {
			for y in 0..2 {
				for x in 0..2 {
					let size = rect.width() * 0.32;
					let min = rect.min
						+ rect.size() * 0.1
						+ egui::vec2(x as f32, y as f32) * rect.width() * 0.48;
					ui.painter().rect_filled(
						egui::Rect::from_min_size(min, egui::Vec2::splat(size)),
						2,
						colors.text,
					);
				}
			}
		}
		Filter::Builtins => {
			ui.painter().rect_filled(rect.shrink(2.0), 3, colors.text);
			ui.painter().line_segment(
				[
					rect.min + rect.size() * egui::vec2(0.65, 0.22),
					rect.min + rect.size() * egui::vec2(0.35, 0.78),
				],
				egui::Stroke::new(rect.width() * 0.14, colors.base),
			);
		}
		Filter::Application(id) => {
			if let Some(hash) = icon {
				let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
				avatars.show_icon(
					&mut child,
					Some(format!("application-icon-{id}-{hash}")),
					rect.width(),
					demo,
					label,
				);
			} else {
				icons::paint(
					ui.painter(),
					icons::Icon::GameController,
					rect.shrink(2.0),
					colors.text,
				);
			}
		}
	}
}

fn empty_row(ui: &mut egui::Ui) {
	let (rect, _) =
		ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), egui::Sense::hover());
	ui.painter().text(
		rect.center(),
		egui::Align2::CENTER_CENTER,
		"No commands match",
		egui::FontId::proportional(14.0),
		design::palette(ui).muted,
	);
}

/// `icon` paints the source application beside the row; grouped lists carry it in the heading.
fn command_row(
	ui: &mut egui::Ui,
	item: &Pick,
	selected: bool,
	icon: Option<(&mut Avatars, bool)>,
) -> egui::Response {
	let colors = design::palette(ui);
	let (rect, response) =
		ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), egui::Sense::click());
	if !ui.is_rect_visible(rect) {
		return response;
	}
	if selected || response.hovered() {
		ui.painter().rect_filled(
			rect.shrink2(egui::vec2(0.0, 1.0)),
			6,
			if selected {
				colors.selected
			} else {
				colors.hover
			},
		);
	}
	let text_left = if icon.is_some() { 60.0 } else { 12.0 };
	if let Some((avatars, demo)) = icon {
		let icon_rect = egui::Rect::from_min_size(
			rect.min + egui::vec2(12.0, (ROW - 36.0) * 0.5),
			egui::Vec2::splat(36.0),
		);
		command_icon(
			ui,
			icon_rect,
			item.application_id
				.map_or(Filter::Builtins, Filter::Application),
			item.icon.as_deref(),
			avatars,
			demo,
			&item.application,
		);
	}
	let source_width = (rect.width() * 0.26).min(160.0);
	let label_width = (rect.width() - text_left - source_width - 16.0).max(32.0);
	let mut name = egui::text::LayoutJob::simple_singleline(
		format!("/{}", item.name),
		egui::FontId::new(15.0, design::semibold_family(ui.ctx())),
		colors.text_strong,
	);
	name.wrap = egui::text::TextWrapping {
		max_width: label_width,
		max_rows: 1,
		break_anywhere: true,
		..Default::default()
	};
	let mut description = egui::text::LayoutJob::simple_singleline(
		item.description.clone(),
		egui::FontId::proportional(13.0),
		colors.muted,
	);
	description.wrap = egui::text::TextWrapping {
		max_width: label_width,
		max_rows: 1,
		break_anywhere: true,
		..Default::default()
	};
	ui.painter().galley(
		rect.min + egui::vec2(text_left, 9.0),
		ui.fonts_mut(|f| f.layout_job(name)),
		colors.text_strong,
	);
	ui.painter().galley(
		rect.min + egui::vec2(text_left, 30.0),
		ui.fonts_mut(|f| f.layout_job(description)),
		colors.muted,
	);
	let mut source = ui.new_child(
		egui::UiBuilder::new()
			.max_rect(egui::Rect::from_min_max(
				egui::pos2(rect.right() - source_width, rect.top()),
				rect.max - egui::vec2(12.0, 0.0),
			))
			.layout(egui::Layout::right_to_left(egui::Align::Center)),
	);
	source.spacing_mut().item_spacing.x = 6.0;
	source.add(
		egui::Label::new(
			egui::RichText::new(&item.application)
				.size(13.0)
				.color(colors.muted),
		)
		.truncate(),
	);
	if item.nsfw {
		egui::Frame::new()
			.fill(colors.danger.gamma_multiply(0.18))
			.stroke(egui::Stroke::new(1.0, colors.danger.gamma_multiply(0.5)))
			.corner_radius(4)
			.inner_margin(egui::Margin::symmetric(5, 1))
			.show(&mut source, |ui| {
				ui.label(
					design::semibold(
						ui,
						crate::i18n::translate("slash-commands-nsfw-badge"),
						10.0,
					)
					.color(colors.danger),
				);
			});
	}
	response.widget_info(|| {
		egui::WidgetInfo::labeled(
			egui::Role::Button,
			true,
			format!(
				"/{} · {} · {}",
				item.name, item.description, item.application
			),
		)
	});
	let tooltip = slash_builtin::ALL
		.iter()
		.find(|entry| item.id.is_none() && entry.name == item.name)
		.map_or_else(
			|| item.description.clone(),
			|entry| format!("{}\n{}", item.description, entry.usage),
		);
	response.on_hover_text(tooltip)
}

fn value_text(value: &Value) -> String {
	match value {
		Value::String(value) => value.clone(),
		Value::Integer(value) => value.to_string(),
		Value::Number(value) => value.to_string(),
		Value::Boolean(value) => value.to_string(),
	}
}

fn option_chip_id(channel: Id, command: Id, option_name: &str) -> egui::Id {
	egui::Id::unique(("slash-argument", channel, command, option_name))
}

fn is_option_visible(
	active: &Active,
	option: &CommandOption,
	files: &[(String, usize, String)],
) -> bool {
	option.required
		|| active.active_optional.iter().any(|n| n == &option.name)
		|| active
			.values
			.iter()
			.any(|(n, v)| n == &option.name && !v.is_empty())
		|| files.iter().any(|(n, _, _)| n == &option.name)
}

fn rgb_color(color: u32) -> egui::Color32 {
	egui::Color32::from_rgb((color >> 16) as u8, (color >> 8) as u8, color as u8)
}

fn entity_hint(kind: u8) -> String {
	crate::i18n::translate(match kind {
		6 => "slash-commands-search-user",
		7 => "slash-commands-search-channel",
		8 => "slash-commands-search-role",
		_ => "slash-commands-search-mentionable",
	})
}

#[derive(Clone)]
enum EntityCandidate {
	User {
		user: model::User,
		display: String,
		color: Option<u32>,
	},
	Role {
		id: Id,
		name: String,
		color: u32,
	},
	Channel {
		id: Id,
		name: String,
		kind: u8,
		parent: Option<String>,
	},
}

impl EntityCandidate {
	fn id(&self) -> Id {
		match self {
			Self::User { user, .. } => user.id,
			Self::Role { id, .. } | Self::Channel { id, .. } => *id,
		}
	}
}

enum OptionDropdown {
	Autocomplete {
		option_name: String,
		loading: bool,
		error: Option<&'static str>,
		choices: Vec<(String, String)>,
	},
	Entity {
		option_name: String,
		kind: u8,
		items: Vec<EntityCandidate>,
	},
}

impl OptionDropdown {
	fn item_count(&self) -> usize {
		match self {
			Self::Autocomplete { choices, .. } => choices.len(),
			Self::Entity { items, .. } => items.len(),
		}
	}
	fn value_at(&self, index: usize) -> Option<String> {
		match self {
			Self::Autocomplete { choices, .. } => choices.get(index).map(|(_, v)| v.clone()),
			Self::Entity { items, .. } => items.get(index).map(|c| c.id().to_string()),
		}
	}
	fn desired_height(&self) -> f32 {
		match self {
			Self::Autocomplete {
				loading,
				error,
				choices,
				..
			} => {
				let extra = if *loading || error.is_some() {
					28.0
				} else {
					0.0
				};
				let rows = choices.len().min(6) as f32 * (DROPDOWN_ROW + 2.0);
				(rows + extra + 14.0).clamp(42.0, 260.0)
			}
			Self::Entity { items, .. } => {
				let rows = items.len().clamp(1, 6) as f32 * (DROPDOWN_ROW + 2.0);
				(rows + 14.0).clamp(44.0, 260.0)
			}
		}
	}
}

enum ResolvedKind {
	User(Option<model::User>),
	Role,
	Channel(u8),
}

struct ResolvedEntity {
	kind: ResolvedKind,
	display: String,
	color: Option<u32>,
}

fn user_role_color(state: &State, channel: Id, user_id: Id) -> Option<u32> {
	let guild = state.channel(channel)?.guild?;
	if let Some(member) = state
		.observed_display_members(channel)
		.find(|member| member.user.id == user_id)
	{
		let ids = state.display_member_role_ids(channel, member);
		return state
			.roles_for_display(guild, ids)
			.1
			.map(|role| role.color)
			.filter(|c| *c != 0);
	}
	if let Some(member) = state.member_search[0]
		.rows
		.iter()
		.find(|m| m.user.id == user_id)
	{
		let ids = state.display_member_role_ids(channel, member);
		return state
			.roles_for_display(guild, ids)
			.1
			.map(|role| role.color)
			.filter(|c| *c != 0);
	}
	if let Some(identity) = state.member_identity(channel, user_id)
		&& let model::Patch::Value(roles) = &identity.roles
	{
		return state
			.roles_for_display(guild, roles)
			.1
			.map(|role| role.color)
			.filter(|c| *c != 0);
	}
	None
}

fn entity_candidates(
	state: &State,
	channel: Id,
	option: &CommandOption,
	raw_query: &str,
) -> Vec<EntityCandidate> {
	let trimmed = raw_query.trim().trim_start_matches(['@', '#']);
	let needle = trimmed.to_lowercase();
	let mut out = Vec::new();
	if matches!(option.kind, 6 | 9) {
		for user in mentions::matching_users(
			state,
			channel,
			(!needle.is_empty()).then_some(needle.as_str()),
		)
		.into_iter()
		.take(32)
		{
			let display = mentions::mention_label(
				user.id,
				std::slice::from_ref(&user),
				Some(&mentions::MentionSource { state, channel }),
			)
			.trim_start_matches('@')
			.to_owned();
			let color = user_role_color(state, channel, user.id);
			out.push(EntityCandidate::User {
				user,
				display,
				color,
			});
		}
	}
	if matches!(option.kind, 8 | 9) {
		for role in mentions::known_roles(state, channel)
			.iter()
			.filter(|role| {
				needle.is_empty()
					|| role.name.to_lowercase().contains(&needle)
					|| role.id.to_string() == needle
			})
			.take(32)
		{
			out.push(EntityCandidate::Role {
				id: role.id,
				name: role.name.clone(),
				color: role.color,
			});
		}
	}
	if option.kind == 7 {
		let guild = state.channel(channel).and_then(|channel| channel.guild);
		for target in state
			.channels
			.iter()
			.filter(|target| {
				target.guild == guild
					&& state.can_view(target.id)
					&& (option.channel_types.is_empty()
						|| option.channel_types.contains(&target.kind))
					&& (needle.is_empty()
						|| target.name.to_lowercase().contains(&needle)
						|| target.id.to_string() == needle)
			})
			.take(32)
		{
			let parent = target
				.parent_id
				.and_then(|id| state.channel(id))
				.map(|parent| parent.name.clone());
			out.push(EntityCandidate::Channel {
				id: target.id,
				name: target.name.clone(),
				kind: target.kind,
				parent,
			});
		}
	}
	out
}

fn resolved_entity(
	state: &State,
	channel: Id,
	option: &CommandOption,
	raw_value: &str,
) -> Option<ResolvedEntity> {
	let id = raw_value.parse::<Id>().ok()?;
	if matches!(option.kind, 6 | 9)
		&& let Some(user) =
			mentions::find_user(id, &[], Some(&mentions::MentionSource { state, channel }))
	{
		let display = mentions::mention_label(
			user.id,
			std::slice::from_ref(user),
			Some(&mentions::MentionSource { state, channel }),
		);
		return Some(ResolvedEntity {
			kind: ResolvedKind::User(Some(user.clone())),
			display,
			color: user_role_color(state, channel, user.id),
		});
	}
	if matches!(option.kind, 8 | 9)
		&& let Some(role) = mentions::known_roles(state, channel)
			.iter()
			.find(|role| role.id == id)
	{
		return Some(ResolvedEntity {
			kind: ResolvedKind::Role,
			display: format!("@{}", role.name),
			color: (role.color != 0).then_some(role.color),
		});
	}
	if option.kind == 7 {
		if let Some(target) = state.channel(id) {
			return Some(ResolvedEntity {
				kind: ResolvedKind::Channel(target.kind),
				display: format!("#{}", target.name),
				color: None,
			});
		}
		return Some(ResolvedEntity {
			kind: ResolvedKind::Channel(0),
			display: format!("#{id}"),
			color: None,
		});
	}
	Some(ResolvedEntity {
		kind: if option.kind == 8 {
			ResolvedKind::Role
		} else {
			ResolvedKind::User(None)
		},
		display: format!("@{id}"),
		color: None,
	})
}

#[allow(clippy::too_many_arguments)]
fn entity_argument(
	ui: &mut egui::Ui,
	option: &CommandOption,
	value: &mut String,
	queries: &mut std::collections::BTreeMap<String, String>,
	resolved: Option<&ResolvedEntity>,
	demo: bool,
	avatars: &mut Avatars,
	id: egui::Id,
	dropdown_dismissed: &mut bool,
	dropdown_index: &mut usize,
) -> egui::Response {
	let colors = design::palette(ui);
	if let Some(pill) = resolved {
		let tint = pill.color.map(rgb_color).unwrap_or(colors.accent);
		let mut clear = false;
		let pill_width = ui.available_width().max(28.0);
		let (pill_rect, _) =
			ui.allocate_exact_size(egui::vec2(pill_width, CHIP - 6.0), egui::Sense::hover());
		let resp = ui.interact(pill_rect, id, egui::Sense::click());
		ui.painter()
			.rect_filled(pill_rect, 4, tint.gamma_multiply(0.18));
		let mut inner = ui.new_child(
			egui::UiBuilder::new()
				.max_rect(pill_rect.shrink2(egui::vec2(4.0, 0.0)))
				.layout(egui::Layout::left_to_right(egui::Align::Center)),
		);
		inner.spacing_mut().item_spacing.x = 4.0;
		match &pill.kind {
			ResolvedKind::User(Some(user)) => {
				avatars.show(&mut inner, user, 16.0, demo);
			}
			ResolvedKind::Role => {
				let (dot, _) =
					inner.allocate_exact_size(egui::Vec2::splat(8.0), egui::Sense::hover());
				inner.painter().circle_filled(dot.center(), 4.0, tint);
			}
			ResolvedKind::Channel(kind) => {
				icons::inline(&mut inner, icons::channel(*kind), 13.0, tint);
			}
			ResolvedKind::User(None) => {}
		}
		let label_w = (inner.available_width() - 18.0).max(16.0);
		inner.add_sized(
			egui::vec2(label_w, CHIP - 6.0),
			egui::Label::new(
				design::semibold(ui, &pill.display, 13.0)
					.color(pill.color.map(rgb_color).unwrap_or(colors.text_strong)),
			)
			.truncate()
			.selectable(false),
		);
		let clear_btn = inner
			.add_sized(
				egui::vec2(16.0, 16.0),
				egui::Button::new(egui::RichText::new("×").size(12.0).color(colors.muted))
					.frame(false),
			)
			.on_hover_text(crate::i18n::translate("slash-commands-clear-entity"));
		if clear_btn.clicked() {
			clear = true;
		}
		if clear {
			value.clear();
			queries.remove(&option.name);
			*dropdown_dismissed = false;
			*dropdown_index = 0;
			resp.request_focus();
		}
		resp.widget_info(|| {
			egui::WidgetInfo::labeled(
				egui::Role::Button,
				true,
				format!("{}: {}", option.name, pill.display),
			)
		});
		return resp;
	}
	let query = queries.entry(option.name.clone()).or_default();
	let resp = ui.add(
		egui::TextEdit::singleline(query)
			.align(egui::Align2::LEFT_CENTER)
			.id(id)
			.frame(egui::Frame::NONE)
			.font(egui::FontId::proportional(14.0))
			.text_color(colors.text_strong)
			.hint_text(entity_hint(option.kind))
			.char_limit(64)
			.desired_width(ui.available_width().max(24.0)),
	);
	if resp.clicked() || resp.gained_focus() || resp.changed() {
		*dropdown_dismissed = false;
		if resp.changed() {
			*dropdown_index = 0;
		}
	}
	resp
}

fn argument(
	ui: &mut egui::Ui,
	option: &CommandOption,
	value: &mut String,
	state: &State,
	(channel, command, path, completion_current): (Id, Id, &[String], bool),
	id: egui::Id,
) -> egui::Response {
	if !option.choices.is_empty() || option.kind == 5 {
		let label = option
			.choices
			.iter()
			.find(|choice| value_text(&choice.value) == *value)
			.map_or(value.as_str(), |choice| choice.name.as_str());
		egui::ComboBox::from_id_salt(id)
			.width(ui.available_width())
			.selected_text(crate::i18n::translate_if_key(
				&(if label.is_empty() {
					crate::i18n::translate("slash-commands-argument-choose")
				} else {
					label.to_owned()
				}),
			))
			.show_ui(ui, |ui| {
				ui.selectable_value(
					value,
					String::new(),
					crate::i18n::translate("slash-commands-argument-not-set"),
				);
				if option.kind == 5 {
					ui.selectable_value(
						value,
						"true".into(),
						crate::i18n::translate("slash-commands-argument-true"),
					);
					ui.selectable_value(
						value,
						"false".into(),
						crate::i18n::translate("slash-commands-argument-false"),
					);
				}
				for choice in &option.choices {
					ui.selectable_value(value, value_text(&choice.value), &choice.name);
				}
			})
			.response
	} else if matches!(option.kind, 6..=9) {
		ui.horizontal(|ui| {
			let response = ui.add(
				egui::TextEdit::singleline(value)
					.align(egui::Align2::LEFT_CENTER)
					.id(id)
					.frame(egui::Frame::NONE)
					.hint_text(crate::i18n::translate(
						"slash-commands-argument-id-or-choose",
					))
					.char_limit(22)
					.desired_width((ui.available_width() - 25.0).max(24.0)),
			);
			let picker = ui.menu_button("▾", |ui| {
				egui::ScrollArea::vertical()
					.max_height(180.0)
					.show(ui, |ui| {
						if matches!(option.kind, 6 | 9) {
							for user in mentions::known_users(state, channel) {
								let label = mentions::mention_label(
									user.id,
									std::slice::from_ref(&user),
									Some(&mentions::MentionSource { state, channel }),
								);
								if ui.button(label).clicked() {
									*value = user.id.to_string();
									ui.close();
								}
							}
						}
						if matches!(option.kind, 8 | 9) {
							for role in mentions::known_roles(state, channel) {
								if ui.button(format!("@{}", role.name)).clicked() {
									*value = role.id.to_string();
									ui.close();
								}
							}
						}
						if option.kind == 7 {
							let guild = state.channel(channel).and_then(|channel| channel.guild);
							for target in state
								.channels
								.iter()
								.filter(|target| {
									target.guild == guild
										&& state.can_view(target.id) && (option
										.channel_types
										.is_empty() || option
										.channel_types
										.contains(&target.kind))
								})
								.take(256)
							{
								if ui.button(format!("#{}", target.name)).clicked() {
									*value = target.id.to_string();
									ui.close();
								}
							}
						}
					});
			});
			picker.response.accessible_name(crate::i18n::translate_args(
				"command-choose-option",
				&[("name", &option.name)],
			));
			response
		})
		.inner
	} else if option.autocomplete {
		ui.horizontal(|ui| {
			let mut response = ui.add(
				egui::TextEdit::singleline(value)
					.align(egui::Align2::LEFT_CENTER)
					.id(id)
					.frame(egui::Frame::NONE)
					.font(egui::FontId::proportional(14.0))
					.text_color(design::palette(ui).text_strong)
					.char_limit(usize::from(option.max_length.unwrap_or(6000)).min(6000))
					.desired_width((ui.available_width() - 25.0).max(24.0)),
			);
			let suggestions = completion_current
				.then(|| state.autocomplete_view(channel, command, path, &option.name, value))
				.flatten();
			let picker = ui.menu_button("▾", |ui| {
				if let Some(view) = suggestions {
					if view.loading {
						ui.add(crate::design::Busy::new());
					}
					if let Some(error) = view.error {
						ui.weak(error);
					}
					for choice in &view.choices {
						if ui.button(&choice.name).clicked() {
							*value = value_text(&choice.value);
							response.mark_changed();
							ui.close();
						}
					}
					if !view.loading
						&& ui
							.button(crate::i18n::translate("application-menu-retry-suggestions"))
							.clicked()
					{
						response.mark_changed();
						ui.close();
					}
				} else {
					ui.weak(crate::i18n::translate("application-menu-type-suggestions"));
				}
			});
			picker.response.accessible_name(crate::i18n::translate_args(
				"command-choose-option",
				&[("name", &option.name)],
			));
			response
		})
		.inner
	} else {
		ui.add(
			egui::TextEdit::singleline(value)
				.align(egui::Align2::LEFT_CENTER)
				.id(id)
				.frame(egui::Frame::NONE)
				.font(egui::FontId::proportional(14.0))
				.text_color(design::palette(ui).text_strong)
				.char_limit(usize::from(option.max_length.unwrap_or(6000)).min(6000))
				.desired_width(ui.available_width()),
		)
	}
}

impl crate::MessagingUi {
	pub fn take_command_file_remove(&mut self) -> Option<String> {
		self.slash_commands.file_remove.take()
	}
	pub fn command_file_scope(&self, state: &State) -> Option<(Id, Id, Vec<String>)> {
		let channel = state.selected?;
		if self.slash_commands.channel != Some(channel)
			|| self.slash_commands.generation != state.generation
		{
			return None;
		}
		let active = self.slash_commands.active.as_ref()?;
		let definition = state
			.application_commands
			.commands
			.iter()
			.find(|command| command.id == active.id)?;
		Some((active.id, definition.version, active.path.clone()))
	}
	/// A message transfer occupies the connection slot, but never blocks file selection.
	pub fn set_command_upload_busy(&mut self, busy: bool) {
		self.slash_commands.upload_slot_busy = busy;
	}
	pub fn set_command_files(&mut self, files: Vec<(String, usize, String)>, busy: bool) {
		let menu = &mut self.slash_commands;
		if let Some(active) = &mut menu.active {
			active
				.values
				.retain(|(name, _)| !menu.files.iter().any(|(field, _, _)| field == name));
			for (name, index, _) in files.iter().take(10) {
				active.values.retain(|(field, _)| field != name);
				active.values.push((name.clone(), index.to_string()));
			}
		}
		menu.files = files.into_iter().take(10).collect();
		menu.files_busy = busy;
	}
	pub(crate) fn reconcile_submitted_command(&mut self, state: &mut State) {
		if self.slash_commands.generation != state.generation
			|| self.slash_commands.channel != state.selected
		{
			return;
		}
		let Some(nonce) = self.slash_commands.submitted.as_deref() else {
			return;
		};
		let result = match state.interactions.submission_result(nonce) {
			Some(result) => result,
			None if state
				.interactions
				.pending
				.as_ref()
				.is_some_and(|p| p.nonce == nonce) =>
			{
				return;
			}
			None => Err(client_core::auth::Failure::Ambiguous),
		};
		let channel = self.slash_commands.channel;
		self.slash_commands.submitted = None;
		match result {
			Ok(()) => {
				if let Some(channel) = channel {
					self.clear_draft(state, channel);
				}
				self.slash_commands = Menu {
					channel,
					generation: state.generation,
					..Default::default()
				};
			}
			Err(failure) => {
				self.slash_commands.error = Some(failure.label());
				self.slash_commands.focus_argument = true;
			}
		}
	}
	#[cfg(feature = "demo")]
	pub fn preview_slash_command_options(&mut self, state: &mut State) {
		if !state.demo || self.slash_commands.active.is_some() {
			return;
		}
		let Some(channel) = state.selected else {
			return;
		};
		let Some(draft) = state.drafts.get(&channel) else {
			return;
		};
		self.slash_commands.refresh(state, channel, draft, true);
		let Some(name) = draft.strip_prefix('/') else {
			return;
		};
		let Some(pick) = self
			.slash_commands
			.items
			.iter()
			.find(|pick| pick.id.is_some() && pick.name == name.trim_end())
			.cloned()
		else {
			return;
		};
		let remaining = client_core::MAX_DRAFT_BYTES.saturating_sub(state.draft_bytes());
		self.slash_commands
			.accept(pick, state.drafts.get_mut(&channel).unwrap(), remaining);
		self.preview_slash_commands();
	}
	pub(super) fn send_application_command(
		&mut self,
		state: &mut State,
		channel: Id,
		commands: &mut Vec<Command>,
	) -> bool {
		if self.slash_commands.active.is_some()
			&& (self.slash_commands.submitted.is_some()
				|| self.slash_commands.files_busy
				|| (self.slash_commands.upload_slot_busy && !self.slash_commands.files.is_empty()))
		{
			self.action_notice(
				state,
				"Wait for the current command or file selection to finish",
				crate::design::Level::Warning,
			);
			return true;
		}
		let Some(active) = self.slash_commands.active.as_ref() else {
			let Some(draft) = state
				.drafts
				.get(&channel)
				.filter(|draft| draft.starts_with('/'))
			else {
				return false;
			};
			if slash_builtin::parse(draft).is_some() {
				return false;
			}
			let name = draft[1..].split_whitespace().next().unwrap_or("");
			let mut matching = state
				.application_commands
				.commands
				.iter()
				.filter(|command| command.kind == 1 && command.name == name)
				.peekable();
			if matching.peek().is_some()
				&& !matching.any(|command| state.can_use_application_command(channel, command))
			{
				self.slash_commands.error = Some(NO_PERMISSION);
				if self.slash_commands.visible() {
					state.status = NO_PERMISSION;
				} else {
					self.action_notice(state, NO_PERMISSION, crate::design::Level::Warning);
				}
				return true;
			}
			if state.application_commands.loading
				|| self.slash_commands.visible()
				|| state
					.application_commands
					.commands
					.iter()
					.any(|command| command.name == name)
			{
				let status = "Choose a command from the list before running it.";
				self.slash_commands.dismissed = false;
				self.slash_commands.error = Some(status);
				if self.slash_commands.visible() {
					state.status = status;
				} else {
					self.action_notice(state, status, crate::design::Level::Warning);
				}
				return true;
			}
			return false;
		};
		match state.prepare_application_command(active.id, &active.path, &active.values) {
			Ok(command) => {
				if let Command::Interaction(request) = &command {
					self.slash_commands.submitted = Some(request.nonce.clone());
				}
				commands.push(command);
			}
			Err(error) => {
				self.slash_commands.error = Some(error);
				if self.slash_commands.visible() {
					state.status = error;
				} else {
					self.action_notice(state, error, crate::design::Level::Warning);
				}
			}
		}
		true
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn localized_builtin_picker_refreshes_and_option_help_uses_typed_bounds() {
		struct ResetLanguage;
		impl Drop for ResetLanguage {
			fn drop(&mut self) {
				crate::i18n::set_current(crate::i18n::Language::English);
			}
		}
		let _reset = ResetLanguage;
		let mut state = test_support::demo_state();
		let channel = state.selected.unwrap();
		let mut permissions = test_support::permission_snapshot(&state);
		for guild in &mut permissions.guilds {
			for role in guild.roles.iter_mut().flatten() {
				role.bits |= model::permissions::USE_APPLICATION_COMMANDS
					| model::permissions::SEND_MESSAGES;
			}
		}
		state.permissions.replace(permissions).unwrap();
		let mut menu = Menu::default();
		crate::i18n::set_current(crate::i18n::Language::English);
		menu.refresh(&state, channel, "/", true);
		assert!(
			menu.items
				.iter()
				.any(|item| item.name == "gif" && item.description == "Search animated GIFs.")
		);
		crate::i18n::set_current(crate::i18n::Language::Spanish);
		menu.refresh(&state, channel, "/", true);
		assert!(menu.items.iter().any(|item| item.name == "gif"
			&& item.description == crate::i18n::translate("slash-builtin-gif")));
		assert_ne!(
			crate::i18n::translate("slash-builtin-gif"),
			"Search animated GIFs."
		);
		let option = CommandOption {
			kind: 3,
			name: "text".into(),
			description: "Bot-provided description".into(),
			required: true,
			min_length: Some(2),
			max_length: Some(4),
			..Default::default()
		};
		state
			.application_commands
			.commands
			.push(model::application_commands::Command {
				id: Id(987),
				version: Id(1),
				application_id: Id(986),
				guild_id: None,
				kind: 1,
				name: "sample".into(),
				description: "Bot description".into(),
				options: vec![option],
				contexts: None,
				integration_types: None,
				application_name: "Bot".into(),
				application_icon: None,
				nsfw: false,
				default_member_permissions: None,
				permissions: Default::default(),
				application_permissions: Default::default(),
			});
		menu.active = Some(Active {
			id: Id(987),
			path: vec![],
			name: "sample".into(),
			values: vec![("text".into(), "x".into())],
			active_optional: vec![],
		});
		let ctx = egui::Context::default();
		let labels = crate::composer::tests::frame(&ctx, |ui| menu.help(ui, &state, channel));
		let expected = crate::i18n::translate_args(
			"slash-option-chars-between",
			&[("min", "2"), ("max", "4")],
		);
		assert!(labels.contains(&expected), "{labels:?}");
		menu.active.as_mut().unwrap().values[0].1 = "good".into();
		let labels = crate::composer::tests::frame(&ctx, |ui| menu.help(ui, &state, channel));
		assert!(
			labels.contains(&"Bot-provided description".to_owned()),
			"{labels:?}"
		);
	}

	#[test]
	fn busy_command_shows_an_actionable_notice_without_losing_arguments() {
		let mut state = test_support::demo_state();
		let channel = state.selected.unwrap();
		let mut view = crate::MessagingUi {
			slash_commands: Menu {
				enabled: true,
				files_busy: true,
				active: Some(Active {
					id: Id(987),
					path: vec![],
					name: "example".into(),
					values: vec![("text".into(), "Keep this text".into())],
					active_optional: vec![],
				}),
				..Default::default()
			},
			..Default::default()
		};
		let mut commands = Vec::new();
		let ctx = egui::Context::default();
		assert!(view.send_application_command(&mut state, channel, &mut commands));
		for _ in 0..2 {
			crate::composer::tests::frame(&ctx, |ui| view.toasts.show(ui.ctx(), 0.0));
		}
		let labels = crate::composer::tests::frame(&ctx, |ui| view.toasts.show(ui.ctx(), 0.0));
		let expected = crate::i18n::translate("action-command-busy");
		assert_eq!(labels.iter().filter(|label| *label == &expected).count(), 1);
		assert!(commands.is_empty());
		assert_eq!(
			view.slash_commands.active.as_ref().unwrap().values[0].1,
			"Keep this text"
		);
	}

	#[test]
	fn command_files_reindex_without_losing_arguments_and_keyboard_opens_the_picker() {
		let mut state = test_support::demo_state();
		let channel = state.selected.unwrap();
		let mut permissions = test_support::permission_snapshot(&state);
		for guild in &mut permissions.guilds {
			for role in guild.roles.iter_mut().flatten() {
				role.bits |= model::permissions::USE_APPLICATION_COMMANDS
					| model::permissions::SEND_MESSAGES;
			}
		}
		state.permissions.replace(permissions).unwrap();
		let definition = model::application_commands::Command {
			id: Id(987),
			version: Id(1),
			application_id: Id(986),
			guild_id: None,
			kind: 1,
			name: "files".into(),
			description: "Synthetic command attachments".into(),
			options: vec!["first", "second"]
				.into_iter()
				.map(|name| CommandOption {
					kind: 11,
					name: name.into(),
					description: "A synthetic attachment".into(),
					required: true,
					..Default::default()
				})
				.collect(),
			contexts: None,
			integration_types: None,
			application_name: "Synthetic app".into(),
			application_icon: None,
			nsfw: false,
			default_member_permissions: None,
			permissions: Default::default(),
			application_permissions: Default::default(),
		};
		let Some(Command::ApplicationCommands { request, .. }) =
			state.request_application_commands(channel, true)
		else {
			panic!("catalog request");
		};
		state.apply_application_commands(channel, request, Ok(vec![definition]));
		let mut view = crate::MessagingUi {
			slash_commands: Menu {
				channel: Some(channel),
				generation: state.generation,
				enabled: true,
				active: Some(Active {
					id: Id(987),
					path: vec![],
					name: "files".into(),
					values: vec![("text".into(), "Keep this text".into())],
					active_optional: vec![],
				}),
				focus_argument: true,
				..Default::default()
			},
			..Default::default()
		};
		assert_eq!(
			view.command_file_scope(&state),
			Some((Id(987), Id(1), vec![]))
		);
		view.set_command_files(
			vec![
				("first".into(), 0, "a.txt".into()),
				("second".into(), 1, "b.txt".into()),
			],
			false,
		);
		view.set_command_upload_busy(true);
		assert!(!view.slash_commands.can_submit(&state, channel));
		let mut commands = vec![];
		assert!(view.send_application_command(&mut state, channel, &mut commands));
		assert!(commands.is_empty());
		assert!(state.interactions.pending.is_none());
		assert_eq!(view.slash_commands.files.len(), 2);
		assert!(
			!view.slash_commands.files_busy,
			"the picker stays available"
		);
		view.set_command_upload_busy(false);
		assert!(view.slash_commands.can_submit(&state, channel));
		view.set_command_files(vec![("second".into(), 0, "b.txt".into())], true);
		let values = &view.slash_commands.active.as_ref().unwrap().values;
		assert!(values.contains(&("text".into(), "Keep this text".into())));
		assert!(!values.iter().any(|(name, _)| name == "first"));
		assert!(values.contains(&("second".into(), "0".into())));
		assert!(!view.slash_commands.can_submit(&state, channel));
		view.set_command_files(vec![], false);
		view.set_command_upload_busy(true);
		assert!(view.slash_commands.can_submit(&state, channel));
		view.set_command_upload_busy(false);

		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut frame = |key: Option<egui::Key>| {
			ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(760.0, 520.0),
					)),
					events: key
						.into_iter()
						.map(|key| egui::Event::Key {
							key,
							physical_key: None,
							pressed: true,
							repeat: false,
							modifiers: egui::Modifiers::NONE,
						})
						.collect(),
					..Default::default()
				},
				|ui| {
					view.slash_commands.composer(
						ui,
						&state,
						channel,
						&model::Keybinds::default().send_message,
						&mut view.avatars,
					);
				},
			)
			.drop_without_applying_deltas();
			ctx.input_mut(|input| input.keys_down.clear());
		};
		frame(None);
		frame(Some(egui::Key::Enter));
		assert_eq!(view.slash_commands.file_request.as_deref(), Some("first"));
		assert!(
			!view.slash_commands.run,
			"Enter on a file button chooses rather than submits"
		);
		state.generation += 1;
		assert_eq!(view.command_file_scope(&state), None);
		view.slash_commands.suspend(&state, channel);
		assert!(view.slash_commands.files.is_empty());
	}
	#[test]
	fn slash_picker_selects_before_sending_and_preserves_failed_fields() {
		for (width, theme) in [(1000.0, egui::Theme::Dark), (390.0, egui::Theme::Light)] {
			let ctx = egui::Context::default();
			design::apply(&ctx);
			ctx.set_theme(theme);
			let mut state = test_support::demo_state();
			let channel = state.selected.unwrap();
			let mut view = crate::MessagingUi::default();
			state.drafts.insert(channel, "/shr".into());
			let frame = |view: &mut crate::MessagingUi,
			             state: &mut State,
			             key: Option<(egui::Key, bool)>| {
				view.reconcile_submitted_command(state);
				let mut commands = Vec::new();
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(width, 720.0),
						)),
						events: key
							.map(|(key, repeat)| egui::Event::Key {
								key,
								physical_key: None,
								pressed: true,
								repeat,
								modifiers: egui::Modifiers::NONE,
							})
							.into_iter()
							.collect(),
						..Default::default()
					},
					|ui| {
						ui.add_space(610.0);
						let editor = view.slash_commands.active.as_ref().map_or_else(
							|| ui.make_persistent_id("message-input"),
							|active| {
								state
									.application_commands
									.commands
									.iter()
									.find(|command| command.id == active.id)
									.and_then(|command| command.options_at(&active.path).ok())
									.and_then(|options| options.first())
									.map_or_else(
										|| egui::Id::unique(("slash-command", channel, active.id)),
										|option| {
											egui::Id::unique((
												"slash-argument",
												channel,
												active.id,
												&option.name,
											))
										},
									)
							},
						);
						ctx.memory_mut(|memory| memory.request_focus(editor));
						view.composer(ui, state, channel, &ctx, &mut commands);
					},
				);
				output.drop_without_applying_deltas();
				ctx.input_mut(|input| input.keys_down.clear());
				commands
			};
			for _ in 0..3 {
				frame(&mut view, &mut state, None);
			}
			let rect = view.slash_commands.rect.unwrap();
			assert!(
				rect.width() <= width
					&& rect.height() <= 420.0
					&& rect.left() >= 0.0
					&& rect.right() <= width + 1.0,
				"bounded popup: {rect:?}"
			);
			assert!(frame(&mut view, &mut state, Some((egui::Key::Enter, false))).is_empty());
			assert_eq!(state.drafts[&channel], "/shrug ");
			let commands = frame(&mut view, &mut state, Some((egui::Key::Enter, false)));
			assert!(
				matches!(commands.as_slice(), [Command::Send { content, .. }] if !content.starts_with('/'))
			);
			state.auth = client_core::auth::AuthState::Authenticated;
			state.gateway_connected = true;
			let mut permissions = test_support::permission_snapshot(&state);
			for guild in &mut permissions.guilds {
				for role in guild.roles.iter_mut().flatten() {
					role.bits |= model::permissions::USE_APPLICATION_COMMANDS;
					role.bits &= !model::permissions::SEND_MESSAGES;
				}
			}
			state.permissions.replace(permissions).unwrap();
			assert!(!state.can_compose(channel));
			assert!(!state.can_request_application_commands(channel));
			for source in [
				"/ask",
				"/msg @user hi",
				"/gif cats",
				"/sticker cats",
				"/shrug hello",
			] {
				state.drafts.insert(channel, source.into());
				assert!(frame(&mut view, &mut state, Some((egui::Key::Enter, false))).is_empty());
				assert_eq!(state.drafts[&channel], source);
				assert!(!view.slash_commands.visible());
			}
			let mut permissions = test_support::permission_snapshot(&state);
			for guild in &mut permissions.guilds {
				for role in guild.roles.iter_mut().flatten() {
					role.bits |= model::permissions::USE_APPLICATION_COMMANDS
						| model::permissions::SEND_MESSAGES;
				}
			}
			state.permissions.replace(permissions).unwrap();
			assert!(state.can_request_application_commands(channel));
			let app = model::application_commands::Command {
				id: Id(987),
				version: Id(1),
				application_id: Id(986),
				guild_id: None,
				kind: 1,
				name: "ask".into(),
				description: "Ask the synthetic app".into(),
				options: vec![CommandOption {
					kind: 3,
					name: "a_long_required_option_name".into(),
					description: "Enter a question".into(),
					required: true,
					..Default::default()
				}],
				contexts: None,
				integration_types: None,
				application_name: "Synthetic app".into(),
				application_icon: None,
				nsfw: false,
				default_member_permissions: None,
				permissions: Default::default(),
				application_permissions: Default::default(),
			};
			let Some(Command::ApplicationCommands { request, .. }) =
				state.request_application_commands(channel, true)
			else {
				panic!("catalog request");
			};
			let mut denied = app.clone();
			denied.id = Id(988);
			denied.application_id = Id(989);
			denied.name = "restricted".into();
			denied.permissions.user = Some(false);
			state.apply_application_commands(channel, request, Ok(vec![app, denied]));
			state.drafts.insert(channel, "/".into());
			for _ in 0..3 {
				frame(&mut view, &mut state, None);
			}
			assert_eq!(
				view.slash_commands
					.items
					.iter()
					.filter(|item| item.application_id.is_some())
					.map(|item| item.name.as_str())
					.collect::<Vec<_>>(),
				vec!["ask"],
				"hide denied apps"
			);
			assert_eq!(
				view.slash_commands
					.applications
					.iter()
					.copied()
					.collect::<Vec<_>>(),
				vec![Id(986)]
			);
			state.drafts.insert(channel, "/restricted".into());
			frame(&mut view, &mut state, None);
			assert!(frame(&mut view, &mut state, Some((egui::Key::Enter, false))).is_empty());
			assert_eq!(state.drafts[&channel], "/restricted");
			assert_eq!(state.status, NO_PERMISSION);
			assert!(!view.emoji_picker.is_open());
			state.drafts.insert(channel, "/ask".into());
			for _ in 0..3 {
				frame(&mut view, &mut state, None);
			}
			assert!(frame(&mut view, &mut state, Some((egui::Key::Enter, false))).is_empty());
			assert_eq!(state.drafts[&channel], "/ask ");
			assert!(view.slash_commands.active.is_some());
			assert!(
				view.slash_commands.can_submit(&state, channel),
				"message and application permissions enable the normal Send action"
			);
			ctx.run_ui(
				egui::RawInput {
					events: vec![egui::Event::Key {
						key: egui::Key::Enter,
						physical_key: None,
						pressed: true,
						repeat: false,
						modifiers: egui::Modifiers::NONE,
					}],
					..Default::default()
				},
				|_| {
					assert!(view.slash_commands.keys(&ctx).is_none());
					assert!(!view.slash_commands.run, "field controls must retain Enter");
					assert!(ctx.input(|input| input.key_pressed(egui::Key::Enter)));
				},
			)
			.drop_without_applying_deltas();
			ctx.input_mut(|input| input.keys_down.clear());
			assert!(frame(&mut view, &mut state, Some((egui::Key::Enter, true))).is_empty());
			assert!(
				!state.interactions.busy(),
				"holding Enter must not execute a selection"
			);
			let rect = view.slash_commands.rect.unwrap();
			assert!(
				rect.right() <= width + 1.0 && rect.height() <= 90.0,
				"compact contextual help: {rect:?}"
			);
			let inline = view.slash_commands.argument_rect.unwrap();
			assert!(inline.width() <= width && inline.height() <= 112.0);
			assert!(frame(&mut view, &mut state, Some((egui::Key::Enter, false))).is_empty());
			assert!(
				view.slash_commands.error.is_some(),
				"required blank input is rejected"
			);
			view.slash_commands.active.as_mut().unwrap().values[0].1 = "Hello".into();
			state.application_commands.commands[0].options[0].autocomplete = true;
			frame(&mut view, &mut state, None);
			let (changed, _) = view.slash_commands.completion_wait.as_mut().unwrap();
			*changed = std::time::Instant::now() - std::time::Duration::from_millis(400);
			frame(&mut view, &mut state, None);
			let input = view.slash_commands.completion_request.take().unwrap();
			let Some(Command::Autocomplete(request)) =
				state.request_autocomplete(input.id, input.path, input.values, input.focused)
			else {
				panic!("autocomplete request")
			};
			state.apply_autocomplete(
				client_core::application_commands::CompletionEvent::Submitted {
					nonce: request.nonce,
					result: Err(client_core::auth::Failure::Network),
				},
			);
			frame(&mut view, &mut state, None);
			assert!(
				view.slash_commands.completion_request.is_none(),
				"failed suggestions do not retry automatically"
			);
			assert!(
				!state.interactions.busy(),
				"suggestions never execute commands"
			);
			assert_eq!(state.drafts[&channel], "/ask ");
			assert_eq!(
				view.slash_commands.active.as_ref().unwrap().values[0].1,
				"Hello"
			);
			state.application_commands.commands[0].permissions.user = Some(false);
			state.application_commands.request += 1;
			frame(&mut view, &mut state, None);
			assert!(view.slash_commands.items.is_empty());
			assert!(view.slash_commands.applications.is_empty());
			assert!(!view.slash_commands.can_submit(&state, channel));
			assert!(frame(&mut view, &mut state, Some((egui::Key::Enter, false))).is_empty());
			assert_eq!(Some(state.status), view.slash_commands.error);
			assert_eq!(state.drafts[&channel], "/ask ");
			assert_eq!(
				view.slash_commands.active.as_ref().unwrap().values[0].1,
				"Hello"
			);
			view.slash_commands.suspend(&state, channel);
			assert!(!view.slash_commands.visible());
			assert_eq!(
				view.slash_commands.active.as_ref().unwrap().values[0].1,
				"Hello"
			);
			state.application_commands.commands[0].permissions.user = Some(true);
			state.application_commands.request += 1;
			frame(&mut view, &mut state, None);
			assert!(
				view.slash_commands
					.items
					.iter()
					.any(|item| item.id == Some(Id(987)))
			);
			assert!(view.slash_commands.applications.contains(&Id(986)));
			let commands = frame(&mut view, &mut state, Some((egui::Key::Enter, false)));
			assert!(matches!(commands.as_slice(), [Command::Interaction(_)]));
			assert!(
				view.slash_commands.active.is_some(),
				"the form stays until HTTP acceptance"
			);
			let Command::Interaction(request) = &commands[0] else {
				unreachable!()
			};
			let nonce = request.nonce.clone();
			state
				.apply_interaction(client_core::interactions::Event::Submitted {
					nonce,
					result: Err(client_core::auth::Failure::RateLimited),
				})
				.unwrap();
			frame(&mut view, &mut state, None);
			assert_eq!(
				view.slash_commands.active.as_ref().unwrap().values[0].1,
				"Hello"
			);
			assert!(!state.interactions.busy());
			let commands = frame(&mut view, &mut state, Some((egui::Key::Enter, false)));
			let Command::Interaction(request) = &commands[0] else {
				panic!("explicit retry")
			};
			state
				.apply_interaction(client_core::interactions::Event::Submitted {
					nonce: request.nonce.clone(),
					result: Ok(()),
				})
				.unwrap();
			frame(&mut view, &mut state, None);
			assert!(
				view.slash_commands.active.is_none(),
				"a sent command leaves no sticky status behind"
			);
			assert!(state.drafts.get(&channel).is_none_or(String::is_empty));
			state.drafts.insert(channel, "/unknown".into());
			state.application_commands.loading = true;
			let mut commands = Vec::new();
			assert!(view.send_application_command(&mut state, channel, &mut commands));
			assert!(commands.is_empty());
			assert_eq!(state.drafts[&channel], "/unknown");
			view.slash_commands.active = Some(Active {
				id: Id(999),
				path: Vec::new(),
				values: vec![("text".into(), "keep me".into())],
				active_optional: vec![],
				name: "missing".into(),
			});
			assert!(view.send_application_command(&mut state, channel, &mut commands));
			assert_eq!(
				view.slash_commands.active.as_ref().unwrap().values[0].1,
				"keep me"
			);
			state.application_commands.loading = false;
			state.interactions = Default::default();
			state.application_commands.commands[0].options = (0..25)
				.map(|index| CommandOption {
					kind: 3,
					name: format!("option_{index}"),
					description: "Synthetic argument".into(),
					required: true,
					..Default::default()
				})
				.collect();
			state.drafts.insert(channel, "/ask ".into());
			view.slash_commands.active = Some(Active {
				id: Id(987),
				name: "ask".into(),
				path: vec![],
				values: vec![],
				active_optional: vec![],
			});
			for _ in 0..3 {
				frame(&mut view, &mut state, None);
			}
			let inline = view.slash_commands.argument_rect.unwrap();
			assert!(
				inline.width() <= width && (100.0..=112.0).contains(&inline.height()),
				"25 options stay inside the composer: {inline:?}"
			);
			state.application_commands.commands[0].options.clear();
			view.slash_commands.focus_argument = true;
			frame(&mut view, &mut state, None);
			assert!(view.slash_commands.can_submit(&state, channel));
			assert!(
				matches!(
					frame(&mut view, &mut state, Some((egui::Key::Enter, false))).as_slice(),
					[Command::Interaction(_)]
				),
				"a command without options accepts Send from its focused token"
			);
			view.slash_commands.suspend(&state, Id(9999));
			assert!(view.slash_commands.active.is_none());
		}
	}

	#[test]
	fn optional_options_collapse_support_tab_backspace_and_nsfw_channel_gating() {
		let mut state = test_support::demo_state();
		let channel = state.selected.unwrap();
		let mut permissions = test_support::permission_snapshot(&state);
		for guild in &mut permissions.guilds {
			for role in guild.roles.iter_mut().flatten() {
				role.bits |= model::permissions::USE_APPLICATION_COMMANDS
					| model::permissions::SEND_MESSAGES;
			}
		}
		state.permissions.replace(permissions).unwrap();
		let cmd = model::application_commands::Command {
			id: Id(700),
			version: Id(1),
			application_id: Id(701),
			guild_id: None,
			kind: 1,
			name: "moderate".into(),
			description: "Moderate a member".into(),
			options: vec![
				CommandOption {
					kind: 6,
					name: "target".into(),
					description: "User to moderate".into(),
					required: true,
					..Default::default()
				},
				CommandOption {
					kind: 3,
					name: "reason".into(),
					description: "Optional reason".into(),
					required: false,
					..Default::default()
				},
				CommandOption {
					kind: 7,
					name: "log_channel".into(),
					description: "Optional log channel".into(),
					required: false,
					..Default::default()
				},
			],
			contexts: None,
			integration_types: None,
			application_name: "ModBot".into(),
			application_icon: None,
			nsfw: true,
			default_member_permissions: None,
			permissions: Default::default(),
			application_permissions: Default::default(),
		};
		let Some(Command::ApplicationCommands { request, .. }) =
			state.request_application_commands(channel, true)
		else {
			panic!("catalog request");
		};
		state.apply_application_commands(channel, request, Ok(vec![cmd]));

		// Non-NSFW channel hides the NSFW slash command.
		let mut menu = Menu::default();
		menu.refresh(&state, channel, "/mod", true);
		assert!(menu.items.iter().all(|item| item.id != Some(Id(700))));

		// Marking channel NSFW unlocks the NSFW command with nsfw flag preserved.
		state
			.channels
			.iter_mut()
			.find(|c| c.id == channel)
			.unwrap()
			.nsfw = true;
		state.application_commands.request += 1;
		menu.refresh(&state, channel, "/mod", true);
		let picked = menu
			.items
			.iter()
			.find(|item| item.id == Some(Id(700)))
			.cloned()
			.expect("nsfw command available in nsfw channel");
		assert!(picked.nsfw);

		let mut draft = "/mod".to_owned();
		menu.accept(picked, &mut draft, 256);
		let active = menu.active.as_ref().unwrap();
		let opts = state.application_commands.commands[0]
			.options_at(&active.path)
			.unwrap();
		// Only required option is initially visible; 2 optional options collapse into +2.
		assert!(is_option_visible(active, &opts[0], &menu.files));
		assert!(!is_option_visible(active, &opts[1], &menu.files));
		assert!(!is_option_visible(active, &opts[2], &menu.files));

		// Expanding an optional option makes it visible, and dismissing clears it.
		menu.active
			.as_mut()
			.unwrap()
			.active_optional
			.push("reason".into());
		assert!(is_option_visible(
			menu.active.as_ref().unwrap(),
			&opts[1],
			&menu.files
		));
		menu.remove_optional_option("reason");
		assert!(!is_option_visible(
			menu.active.as_ref().unwrap(),
			&opts[1],
			&menu.files
		));

		// Entity candidates resolve users and channels cleanly.
		let user_items = entity_candidates(&state, channel, &opts[0], "");
		assert!(!user_items.is_empty());
		let chan_items = entity_candidates(&state, channel, &opts[2], "");
		assert!(!chan_items.is_empty());
		let first_chan_id = chan_items[0].id().to_string();
		let pill = resolved_entity(&state, channel, &opts[2], &first_chan_id)
			.expect("resolved channel pill");
		assert!(pill.display.starts_with('#'));
	}
}
