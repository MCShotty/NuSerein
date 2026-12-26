//! Session-bound server creation and explicit, user-confirmed invite joining.
use crate::{design, dialog, icons, invites::input_code};
use client_core::{Command, State};
use model::Id;

pub(super) const PUBLIC_SERVER_DIRECTORY: &str = "https://discord.com/servers";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
	#[default]
	Join,
	Choose,
	Audience,
	Customize,
}

fn invite_input(ui: &mut egui::Ui, text: &mut String, focus: bool) -> egui::Response {
	let colors = design::palette(ui);
	let response = ui.add_sized(
		[ui.available_width(), 48.0],
		egui::TextEdit::singleline(text)
			.hint_text("https://discord.gg/hTKzmak")
			.font(egui::FontId::proportional(16.0))
			.align(egui::Align2::LEFT_CENTER)
			.frame(
				egui::Frame::new()
					.fill(colors.base)
					.corner_radius(8)
					.inner_margin(egui::Margin::symmetric(12, 8)),
			)
			.char_limit(512),
	);
	if focus {
		response.request_focus();
	}
	let stroke = if response.has_focus() {
		egui::Stroke::new(2.0, colors.accent)
	} else {
		egui::Stroke::new(1.0, colors.border)
	};
	ui.painter()
		.rect_stroke(response.rect, 8, stroke, egui::StrokeKind::Inside);
	response
}

fn option_row(ui: &mut egui::Ui, icon: icons::Icon, label: &str) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let colors = design::palette(ui);
	let (rect, response) =
		ui.allocate_exact_size(egui::vec2(ui.available_width(), 56.0), egui::Sense::click());
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
	let hot = response.hovered() || response.has_focus();
	ui.painter().rect(
		rect,
		9,
		if hot { colors.hover } else { colors.base },
		egui::Stroke::new(1.0, if hot { colors.accent } else { colors.border }),
		egui::StrokeKind::Inside,
	);
	icons::paint(
		ui.painter(),
		icon,
		egui::Rect::from_center_size(
			egui::pos2(rect.left() + 27.0, rect.center().y),
			egui::Vec2::splat(22.0),
		),
		if hot {
			colors.text_strong
		} else {
			colors.muted
		},
	);
	let mut job = egui::text::LayoutJob::simple_singleline(
		label.clone(),
		egui::FontId::new(15.0, design::medium_family(ui.ctx())),
		colors.text,
	);
	job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 84.0).max(1.0));
	let galley = ui.painter().layout_job(job);
	ui.painter().galley(
		egui::pos2(rect.left() + 50.0, rect.center().y - galley.size().y * 0.5),
		galley,
		colors.text,
	);
	icons::paint(
		ui.painter(),
		icons::Icon::ChevronRight,
		egui::Rect::from_center_size(
			egui::pos2(rect.right() - 20.0, rect.center().y),
			egui::Vec2::splat(16.0),
		),
		colors.muted,
	);
	response
}

pub(super) struct JoinDialog {
	generation: Option<u64>,
	page: Page,
	picker: bool,
	input: String,
	focus: bool,
	status: &'static str,
	name: String,
	name_focus: bool,
	icon: Option<String>,
	icon_preview: Option<egui::TextureHandle>,
	icon_request: u64,
	icon_requested: bool,
	icon_pending: bool,
	icon_error: Option<&'static str>,
	template: client_core::guild_creation::PresetTemplate,
	submitted: bool,
}

impl Default for JoinDialog {
	fn default() -> Self {
		Self {
			generation: None,
			page: Page::Join,
			picker: false,
			input: String::new(),
			focus: false,
			status: "",
			name: String::new(),
			name_focus: false,
			icon: None,
			icon_preview: None,
			icon_request: 0,
			icon_requested: false,
			icon_pending: false,
			icon_error: None,
			template: client_core::guild_creation::PresetTemplate::Custom,
			submitted: false,
		}
	}
}

impl JoinDialog {
	pub fn open_picker(&mut self, generation: u64) {
		*self = Self {
			generation: Some(generation),
			page: Page::Choose,
			picker: true,
			..Self::default()
		};
	}
	#[cfg_attr(not(any(test, feature = "demo")), allow(dead_code))]
	pub fn open(&mut self, generation: u64) {
		self.open_with(generation, String::new());
	}
	/// Prefills the field only. The invite is still looked up and joined on confirmation.
	pub fn open_with(&mut self, generation: u64, input: String) {
		*self = Self {
			generation: Some(generation),
			page: Page::Join,
			focus: true,
			input,
			..Self::default()
		};
	}
	pub fn take_icon_request(&mut self) -> Option<(u64, Id, u64)> {
		if !std::mem::take(&mut self.icon_requested) {
			return None;
		}
		self.icon_request = self.icon_request.wrapping_add(1);
		Some((self.generation?, Id(0), self.icon_request))
	}
	pub fn accept_icon(
		&mut self,
		ctx: &egui::Context,
		request: (u64, Id, u64),
		result: Result<Option<(String, egui::ColorImage)>, &'static str>,
	) {
		if self.generation != Some(request.0)
			|| request.1 != Id(0)
			|| request.2 != self.icon_request
			|| !self.icon_pending
		{
			return;
		}
		self.icon_pending = false;
		match result {
			Ok(Some((data, image)))
				if model::valid_avatar_uri(&data)
					&& !image.size.contains(&0)
					&& image.size[0] <= 512
					&& image.size[1] <= 512 =>
			{
				self.icon = Some(data);
				self.icon_preview = Some(ctx.load_texture(
					"create-server-icon",
					image,
					egui::TextureOptions::LINEAR,
				));
				self.icon_error = None;
			}
			Ok(Some(_)) => self.icon_error = Some("join-server-icon-too-large"),
			Ok(None) => {}
			Err(error) => self.icon_error = Some(error),
		}
	}
	pub fn show(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		avatars: &mut crate::avatars::Avatars,
		commands: &mut Vec<Command>,
	) {
		if self.page == Page::Join {
			self.show_join(ctx, state, avatars, commands);
		} else {
			self.show_picker(ctx, state, commands);
		}
	}
	fn show_join(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		avatars: &mut crate::avatars::Avatars,
		commands: &mut Vec<Command>,
	) {
		if self.generation != Some(state.generation) {
			*self = Self::default();
			return;
		}
		let mut close = false;
		let response = dialog::Dialog::new(
			"join-server-dialog",
			crate::i18n::translate("join-server-show-join-join-a-server"),
		)
		.subtitle(crate::i18n::translate(
			"join-server-show-join-enter-an-invite-below-to-join-an-existing-server",
		))
		.width(460.0)
		.show(ctx, |d| {
			let (ready, member, loading, accepted, parsed) =
				d.scroll(260.0, |ui| self.body(ui, state, avatars));
			d.footer(|ui| {
				let busy = loading || state.invite_join.pending;
				let enabled = !state.demo && !busy && !member && !accepted;
				let text = if busy {
					"join-server-show-join-please-wait"
				} else if ready {
					"join-server-show-join-confirm"
				} else {
					"join-server-show-join-check-invite"
				};
				ui.add_enabled_ui(enabled, |ui| {
					if dialog::action(ui, text, dialog::Action::Primary).clicked() {
						self.submit(state, parsed.clone(), ready, commands);
					}
				});
				if dialog::action(
					ui,
					if self.picker {
						"join-server-show-join-back"
					} else {
						"join-server-show-join-cancel"
					},
					dialog::Action::Neutral,
				)
				.clicked()
				{
					if self.picker {
						self.page = Page::Choose;
					} else {
						close = true;
					}
				}
			});
		});
		// Like Discord, a successful join lands in the server; the dialog has done its job.
		let joined = matches!(state.invite_join.result, Some(Ok(guild))
			if state.selected.and_then(|id| state.channel(id)).is_some_and(|c| c.guild == Some(guild)));
		if close
			|| response.close
			|| joined && input_code(&self.input).as_deref() == Some(state.invite_join.code.as_str())
		{
			*self = Self::default();
		}
	}
	fn show_picker(&mut self, ctx: &egui::Context, state: &mut State, commands: &mut Vec<Command>) {
		if self.generation != Some(state.generation) {
			*self = Self::default();
			return;
		}
		if self.submitted
			&& state
				.guild_creation
				.result
				.as_ref()
				.is_some_and(|result| result.as_ref().is_ok_and(|id| state.guild(*id).is_some()))
		{
			*self = Self::default();
			return;
		}
		let (title, subtitle) = match self.page {
			Page::Choose => (
				"join-server-picker-choose-title",
				"join-server-picker-choose-subtitle",
			),
			Page::Audience => (
				"join-server-picker-audience-title",
				"join-server-picker-audience-subtitle",
			),
			Page::Customize => (
				"join-server-picker-customize-title",
				"join-server-picker-customize-subtitle",
			),
			Page::Join => unreachable!(),
		};
		let response = dialog::Dialog::new("add-server-dialog", crate::i18n::translate(title))
			.subtitle(crate::i18n::translate(subtitle))
			.width(460.0)
			.show(ctx, |d| match self.page {
				Page::Choose => self.choose(d, state),
				Page::Audience => self.audience(d, state),
				Page::Customize => self.customize(d, state, commands),
				Page::Join => {}
			});
		if response.close {
			*self = Self::default();
		}
	}
	fn choose(&mut self, d: &mut dialog::Body<'_>, state: &State) {
		d.scroll(320.0, |ui| {
			ui.spacing_mut().item_spacing.y = 8.0;
			if option_row(ui, icons::Icon::Plus, "join-server-choose-create-my-own").clicked() {
				self.template = client_core::guild_creation::PresetTemplate::Custom;
				self.page = Page::Audience;
			}
			ui.add_space(6.0);
			ui.label(design::eyebrow(
				ui,
				crate::i18n::translate("join-server-choose-start-from-template"),
				design::palette(ui).muted,
			));
			for template in client_core::guild_creation::PresetTemplate::PRESETS {
				let icon = match template {
					client_core::guild_creation::PresetTemplate::Gaming => icons::Icon::Sparkle,
					client_core::guild_creation::PresetTemplate::SchoolClub => icons::Icon::Globe,
					client_core::guild_creation::PresetTemplate::StudyGroup => {
						icons::Icon::Calendar
					}
					client_core::guild_creation::PresetTemplate::Friends => icons::Icon::People,
					client_core::guild_creation::PresetTemplate::ArtistsCreators => {
						icons::Icon::Pencil
					}
					client_core::guild_creation::PresetTemplate::LocalCommunity => {
						icons::Icon::Compass
					}
					client_core::guild_creation::PresetTemplate::Custom => icons::Icon::Plus,
				};
				if option_row(ui, icon, template.label_key()).clicked() {
					self.template = template;
					self.page = Page::Audience;
				}
			}
			ui.add_space(8.0);
			ui.label(design::eyebrow(
				ui,
				crate::i18n::translate("join-server-choose-have-an-invite-already"),
				design::palette(ui).muted,
			));
			if option_row(ui, icons::Icon::Compass, "join-server-choose-join-a-server").clicked() {
				self.page = Page::Join;
				self.focus = true;
			}
			if state.demo {
				ui.add_space(4.0);
				design::notice(
					ui,
					design::Level::Info,
					&crate::i18n::translate(
						"join-server-choose-offline-preview-creating-and-joining-servers-are-disabled",
					),
				);
			}
		});
	}
	fn audience(&mut self, d: &mut dialog::Body<'_>, state: &State) {
		d.content(|ui| {
			ui.spacing_mut().item_spacing.y = 10.0;
			let community = option_row(
				ui,
				icons::Icon::Globe,
				"join-server-audience-for-a-club-or-community",
			)
			.clicked();
			let friends = option_row(
				ui,
				icons::Icon::People,
				"join-server-audience-for-me-and-my-friends",
			)
			.clicked();
			if community || friends {
				self.begin_customize(state);
			}
			ui.add_space(8.0);
			ui.horizontal_wrapped(|ui| {
				ui.label(crate::i18n::translate("join-server-audience-not-sure"));
				if ui
					.link(crate::i18n::translate("join-server-audience-skip"))
					.clicked()
				{
					self.begin_customize(state);
				}
				ui.label(crate::i18n::translate("join-server-audience-for-now"));
			});
		});
		d.footer(|ui| {
			if dialog::action(ui, "join-server-audience-back", dialog::Action::Neutral).clicked() {
				self.page = Page::Choose;
			}
		});
	}
	fn begin_customize(&mut self, state: &State) {
		if self.name.is_empty() {
			self.name = state
				.user
				.as_ref()
				.map(|user| {
					crate::i18n::translate_args(
						"join-server-customize-users-server",
						&[("user", &user.name)],
					)
				})
				.unwrap_or_else(|| crate::i18n::translate("join-server-customize-my-server"));
		}
		self.page = Page::Customize;
		self.name_focus = true;
	}
	fn customize(
		&mut self,
		d: &mut dialog::Body<'_>,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		d.scroll(275.0, |ui| {
			let colors = design::palette(ui);
			ui.vertical_centered(|ui| {
				let (rect, response) =
					ui.allocate_exact_size(egui::Vec2::splat(82.0), egui::Sense::click());
				response.widget_info(|| {
					egui::WidgetInfo::labeled(
						egui::Role::Button,
						!self.icon_pending,
						crate::i18n::translate_if_key(if self.icon.is_some() {
							"join-server-customize-change-server-icon"
						} else {
							"join-server-customize-upload-server-icon"
						}),
					)
				});
				ui.painter().circle(
					rect.center(),
					40.0,
					colors.base,
					egui::Stroke::new(
						2.0,
						if response.hovered() || response.has_focus() {
							colors.accent
						} else {
							colors.border
						},
					),
				);
				if let Some(texture) = &self.icon_preview {
					ui.painter().image(
						texture.id(),
						rect.shrink(5.0),
						egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
						egui::Color32::WHITE,
					);
				} else {
					icons::paint(
						ui.painter(),
						icons::Icon::Image,
						rect.shrink(27.0),
						colors.muted,
					);
				}
				if response.clicked() && !self.icon_pending {
					self.icon_requested = true;
					self.icon_pending = true;
					self.icon_error = None;
				}
			});
			ui.add_space(18.0);
			let label = design::label(
				ui,
				&crate::i18n::translate("join-server-customize-server-name"),
			);
			let input = design::input(
				ui,
				egui::TextEdit::singleline(&mut self.name)
					.align(egui::Align2::LEFT_CENTER)
					.char_limit(100)
					.hint_text(crate::i18n::translate("join-server-customize-my-server")),
			)
			.labelled_by(label.id);
			if std::mem::take(&mut self.name_focus) {
				input.request_focus();
			}
			if input.changed() {
				self.status = "";
			}
			if let Some(error) = self.icon_error {
				ui.add_space(10.0);
				design::notice(ui, design::Level::Error, error);
			}
			if self.template != client_core::guild_creation::PresetTemplate::Custom {
				ui.add_space(6.0);
				dialog::hint(
					ui,
					&crate::i18n::translate_args(
						"join-server-customize-using-template",
						&[(
							"template",
							&crate::i18n::translate(self.template.label_key()),
						)],
					),
				);
			}
			let result = self
				.submitted
				.then_some(state.guild_creation.result.as_ref())
				.flatten();
			if let Some(Err(error)) = result {
				ui.add_space(10.0);
				design::notice(ui, design::Level::Error, error.label());
			} else if result.is_some_and(Result::is_ok) {
				ui.add_space(10.0);
				design::notice(
					ui,
					design::Level::Success,
					&crate::i18n::translate(
						"join-server-customize-server-created-waiting-for-discord-to-add-it-to-your",
					),
				);
			} else if state.demo {
				ui.add_space(10.0);
				design::notice(
					ui,
					design::Level::Info,
					&crate::i18n::translate(
						"join-server-customize-offline-preview-creation-is-disabled",
					),
				);
			} else if !self.status.is_empty() {
				ui.add_space(10.0);
				design::notice(ui, design::Level::Error, self.status);
			}
		});
		d.footer(|ui| {
			let accepted = self.submitted
				&& state
					.guild_creation
					.result
					.as_ref()
					.is_some_and(Result::is_ok);
			let busy = self.icon_pending || state.guild_creation.pending;
			let name = self.name.trim();
			let valid =
				(2..=100).contains(&name.chars().count()) && !name.chars().any(char::is_control);
			ui.add_enabled_ui(!state.demo && !busy && !accepted && valid, |ui| {
				if dialog::action(
					ui,
					if busy {
						"join-server-customize-please-wait"
					} else {
						"join-server-customize-create"
					},
					dialog::Action::Primary,
				)
				.clicked()
				{
					match state.create_guild_with_template(
						name.to_owned(),
						self.icon.clone(),
						self.template,
					) {
						Some(command) => {
							commands.push(command);
							self.submitted = true;
							self.status = "";
						}
						None => self.status = "join-server-customize-unable-to-create",
					}
				}
			});
			if dialog::action(ui, "join-server-customize-back", dialog::Action::Neutral).clicked() {
				self.page = Page::Audience;
			}
		});
	}

	/// Field, examples and the resolved invite preview; returns the lookup state for the footer.
	fn body(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		avatars: &mut crate::avatars::Avatars,
	) -> (bool, bool, bool, bool, Option<String>) {
		let colors = design::palette(ui);
		let label = ui.label(design::eyebrow(
			ui,
			crate::i18n::translate("join-server-body-invite-link"),
			colors.muted,
		));
		ui.add_space(6.0);
		let input = invite_input(ui, &mut self.input, std::mem::take(&mut self.focus))
			.labelled_by(label.id);
		if input.changed() {
			self.status = "";
		}
		ui.add_space(10.0);
		ui.add(
			egui::Label::new(
				egui::RichText::new(crate::i18n::translate("join-server-body-invites-look-like"))
					.size(12.0)
					.color(colors.muted),
			)
			.wrap(),
		);
		ui.add_space(2.0);
		ui.add(
			egui::Label::new(
				egui::RichText::new(crate::i18n::translate(
					"join-server-body-htkzmak-discord-gg-htkzmak-discord-gg-wumpus-friends",
				))
				.size(12.0)
				.monospace()
				.color(colors.muted),
			)
			.wrap(),
		);
		let parsed = input_code(&self.input);
		let entry = parsed
			.as_ref()
			.and_then(|code| state.invites.get(code))
			.filter(|(at, _)| at.elapsed().as_secs() < 300);
		let loading = entry.is_some_and(|(_, value)| value.is_none());
		let preview = entry
			.and_then(|(_, value)| value.as_ref())
			.and_then(|value| value.as_ref().ok());
		let lookup_error = entry
			.and_then(|(_, value)| value.as_ref())
			.and_then(|value| value.as_ref().err());
		let member = preview.is_some_and(|preview| state.guild(preview.guild).is_some());
		let ready = preview.is_some();
		let accepted = parsed.as_deref() == Some(state.invite_join.code.as_str())
			&& matches!(state.invite_join.result, Some(Ok(_)));
		let join_error = (parsed.as_deref() == Some(state.invite_join.code.as_str()))
			.then_some(state.invite_join.result.as_ref())
			.flatten()
			.and_then(|result| result.as_ref().err());
		if loading || preview.is_some() {
			ui.add_space(16.0);
			egui::Frame::new()
				.fill(colors.base)
				.corner_radius(10)
				.inner_margin(14)
				.show(ui, |ui| {
					ui.set_width(ui.available_width());
					ui.horizontal(|ui| {
						ui.spacing_mut().item_spacing.x = 14.0;
						let (icon, _) =
							ui.allocate_exact_size(egui::Vec2::splat(52.0), egui::Sense::hover());
						match preview.and_then(|p| p.embed.thumbnail.as_ref()) {
							Some(media) => {
								let mut icon_ui =
									ui.new_child(egui::UiBuilder::new().max_rect(icon));
								avatars.show_media(
									&mut icon_ui,
									media,
									icon.size(),
									state.demo,
									crate::avatars::Surface::Inline,
								);
							}
							None => {
								ui.painter().rect_filled(icon, 16, colors.raised);
								let initial = preview
									.and_then(|p| p.embed.title.as_deref())
									.and_then(|title| title.chars().next())
									.map(|c| c.to_uppercase().to_string());
								ui.painter().text(
									icon.center(),
									egui::Align2::CENTER_CENTER,
									initial.as_deref().unwrap_or("?"),
									egui::FontId::proportional(20.0),
									colors.muted,
								);
							}
						}
						ui.vertical(|ui| {
							ui.spacing_mut().item_spacing.y = 4.0;
							ui.add(
								egui::Label::new(
									design::semibold(
										ui,
										preview.and_then(|p| p.embed.title.clone()).unwrap_or_else(
											|| {
												crate::i18n::translate(
													"join-server-body-checking-invite",
												)
											},
										),
										17.0,
									)
									.color(colors.text_strong),
								)
								.truncate(),
							);
							match preview
								.and_then(|p| p.embed.description.as_deref())
								.and_then(crate::invites::counts)
							{
								Some((online, members)) => {
									ui.horizontal(|ui| {
										ui.spacing_mut().item_spacing.x = 6.0;
										crate::invites::dot_stat(
											ui,
											colors.positive,
											online,
											"status-online",
										);
										ui.add_space(6.0);
										crate::invites::dot_stat(
											ui,
											colors.muted,
											members,
											"members",
										);
									});
								}
								None => {
									ui.add(
										egui::Label::new(
											egui::RichText::new(crate::i18n::translate_if_key(
												if member {
													"join-server-body-you-are-already-a-member"
												} else if loading {
													"join-server-body-fetching-server-details"
												} else {
													"join-server-body-review-this-server-then-choose-join-server"
												},
											))
											.size(13.0)
											.color(colors.muted),
										)
										.truncate(),
									);
								}
							}
							if preview.is_some() {
								ui.add(
									egui::Label::new(
										egui::RichText::new(crate::i18n::translate_if_key(
											if member {
												"join-server-body-you-are-already-a-member-of-this-server"
											} else {
												"join-server-body-choose-join-server-to-confirm"
											},
										))
										.size(12.0)
										.color(colors.muted),
									)
									.wrap(),
								);
							}
						});
					});
				});
		}
		for (text, danger) in [
			(lookup_error.map(|error| error.label()), true),
			(join_error.map(|error| error.label()), true),
			(
				accepted.then_some("join-server-status-invite-accepted"),
				false,
			),
			(
				state.demo.then_some("join-server-status-offline-preview"),
				false,
			),
			((!self.status.is_empty()).then_some(self.status), false),
		] {
			let Some(text) = text else { continue };
			let text = crate::i18n::translate_if_key(text);
			ui.add_space(12.0);
			let (fill, color) = if danger {
				(colors.danger.gamma_multiply(0.14), colors.danger)
			} else {
				(colors.base, colors.muted)
			};
			egui::Frame::new()
				.fill(fill)
				.corner_radius(8)
				.inner_margin(egui::Margin::symmetric(12, 10))
				.show(ui, |ui| {
					ui.set_width(ui.available_width());
					ui.add(
						egui::Label::new(egui::RichText::new(text).size(13.0).color(color)).wrap(),
					);
				});
		}
		ui.add_space(16.0);
		egui::Frame::new()
			.fill(colors.base)
			.corner_radius(10)
			.inner_margin(14)
			.show(ui, |ui| {
				ui.set_width(ui.available_width());
				ui.spacing_mut().item_spacing.y = 4.0;
				ui.label(design::semibold(
					ui,
					crate::i18n::translate("join-server-body-don-t-have-an-invite"),
					15.0,
				));
				ui.hyperlink_to(
					egui::RichText::new(crate::i18n::translate(
						"join-server-body-explore-discoverable-communities-in-discord",
					))
					.size(13.0)
					.color(colors.link),
					PUBLIC_SERVER_DIRECTORY,
				);
			});
		(ready, member, loading, accepted, parsed)
	}

	/// Look the invite up, or join once a preview is on screen; never both in one click.
	fn submit(
		&mut self,
		state: &mut State,
		parsed: Option<String>,
		ready: bool,
		commands: &mut Vec<Command>,
	) {
		let Some(code) = parsed else {
			self.status = "join-server-status-invalid-invite";
			return;
		};
		let command = if ready {
			state.join_invite(code)
		} else {
			// Only an explicit retry may discard a completed failed lookup.
			state.invites.remove(&code);
			state.request_join_preview(code)
		};
		match command {
			Some(command) => {
				commands.push(command);
				self.status = "";
			}
			None => {
				self.status = "join-server-status-unable-to-proceed";
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn frame(
		ctx: &egui::Context,
		dialog: &mut JoinDialog,
		state: &mut State,
		commands: &mut Vec<Command>,
		size: egui::Vec2,
		events: Vec<egui::Event>,
	) -> Vec<(String, egui::Rect)> {
		let mut avatars = crate::avatars::Avatars::default();
		use crate::test_ui::logical_text as labels;
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
				events,
				..Default::default()
			},
			|ui| dialog.show(ui.ctx(), state, &mut avatars, commands),
		);
		let mut texts = vec![];
		for shape in &output.shapes {
			labels(&shape.shape, &mut texts);
		}
		output.drop_without_applying_deltas();
		texts
	}
	fn click(
		ctx: &egui::Context,
		dialog: &mut JoinDialog,
		state: &mut State,
		commands: &mut Vec<Command>,
		size: egui::Vec2,
		label: &str,
	) {
		let texts = frame(ctx, dialog, state, commands, size, vec![]);
		let rect = texts
			.iter()
			.find(|(text, _)| text == label)
			.unwrap_or_else(|| panic!("Missing {label}: {texts:?}"))
			.1;
		assert!(egui::Rect::from_min_size(egui::Pos2::ZERO, size).contains_rect(rect));
		for pressed in [true, false] {
			frame(
				ctx,
				dialog,
				state,
				commands,
				size,
				vec![
					egui::Event::PointerMoved(rect.center()),
					egui::Event::PointerButton {
						pos: rect.center(),
						button: egui::PointerButton::Primary,
						pressed,
						modifiers: egui::Modifiers::NONE,
					},
				],
			);
		}
	}
	#[test]
	fn add_server_flow_reaches_creation_and_preserves_the_draft_on_back() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let size = egui::vec2(320.0, 760.0);
		let mut state = State {
			auth: client_core::auth::AuthState::Authenticated,
			gateway_connected: true,
			..State::default()
		};
		let mut dialog = JoinDialog::default();
		dialog.open_picker(state.generation);
		let mut commands = vec![];
		for _ in 0..3 {
			frame(&ctx, &mut dialog, &mut state, &mut commands, size, vec![]);
		}
		click(
			&ctx,
			&mut dialog,
			&mut state,
			&mut commands,
			size,
			"Create My Own",
		);
		assert_eq!(dialog.page, Page::Audience);
		click(
			&ctx,
			&mut dialog,
			&mut state,
			&mut commands,
			size,
			"For me and my friends",
		);
		assert_eq!(dialog.page, Page::Customize);
		dialog.name = "Synthetic server".into();
		click(&ctx, &mut dialog, &mut state, &mut commands, size, "Back");
		assert_eq!(dialog.page, Page::Audience);
		dialog.begin_customize(&state);
		assert_eq!(dialog.name, "Synthetic server");
		click(&ctx, &mut dialog, &mut state, &mut commands, size, "Create");
		let Some(Command::CreateGuild { request, .. }) = commands.pop() else {
			panic!("create command missing")
		};
		assert_eq!(request.name(), "Synthetic server");
		assert!(request.icon().is_none());
		assert!(dialog.submitted);
		assert!(state.guild_creation.pending);
	}
	#[test]
	fn join_dialog_checks_then_confirms_once_and_clears_on_session_change() {
		for (light, size) in [
			(false, egui::vec2(960.0, 760.0)),
			(true, egui::vec2(320.0, 760.0)),
		] {
			let ctx = egui::Context::default();
			design::apply(&ctx);
			ctx.set_visuals(if light {
				egui::Visuals::light()
			} else {
				egui::Visuals::dark()
			});
			let mut state = State {
				auth: client_core::auth::AuthState::Authenticated,
				gateway_connected: true,
				..State::default()
			};
			let mut dialog = JoinDialog::default();
			dialog.open(state.generation);
			dialog.input = "https://discord.gg/synthetic".into();
			let mut commands = vec![];
			for _ in 0..3 {
				frame(&ctx, &mut dialog, &mut state, &mut commands, size, vec![]);
			}
			assert!(commands.is_empty());
			click(
				&ctx,
				&mut dialog,
				&mut state,
				&mut commands,
				size,
				"Check Invite",
			);
			assert!(matches!(commands.pop(), Some(Command::Invite { .. })));
			frame(&ctx, &mut dialog, &mut state, &mut commands, size, vec![]);
			assert!(commands.is_empty());
			state.apply_invite(
				"synthetic".into(),
				Err(client_core::auth::Failure::Forbidden),
			);
			let texts = frame(&ctx, &mut dialog, &mut state, &mut commands, size, vec![]);
			assert!(
				texts.iter().any(|(text, _)| text == "Permission denied"),
				"{texts:?}"
			);
			assert!(commands.is_empty(), "no automatic retries");
			click(
				&ctx,
				&mut dialog,
				&mut state,
				&mut commands,
				size,
				"Check Invite",
			);
			assert!(matches!(commands.pop(), Some(Command::Invite { .. })));
			state.apply_invite(
				"synthetic".into(),
				Ok(model::InvitePreview {
					guild: model::Id(12),
					embed: model::Embed {
						title: Some("Synthetic server".into()),
						..Default::default()
					},
				}),
			);
			for _ in 0..2 {
				frame(&ctx, &mut dialog, &mut state, &mut commands, size, vec![]);
			}
			assert!(commands.is_empty(), "preview never joins automatically");
			click(
				&ctx,
				&mut dialog,
				&mut state,
				&mut commands,
				size,
				"Join Server",
			);
			let Some(Command::JoinInvite { request, .. }) = commands.pop() else {
				panic!("join missing")
			};
			click(
				&ctx,
				&mut dialog,
				&mut state,
				&mut commands,
				size,
				"Please wait…",
			);
			assert!(commands.is_empty());
			state.apply(client_core::Envelope {
				generation: state.generation,
				event: client_core::Event::JoinInvite {
					request,
					result: Ok(model::Id(12)),
				},
			});
			assert!(state.guild(model::Id(12)).is_none());
			// The dialog now closes from the header control or Escape; there is no Back button.
			assert!(!texts.iter().any(|(text, _)| text == "Back"));
			frame(
				&ctx,
				&mut dialog,
				&mut state,
				&mut commands,
				size,
				vec![egui::Event::Key {
					key: egui::Key::Escape,
					physical_key: None,
					pressed: true,
					repeat: false,
					modifiers: egui::Modifiers::NONE,
				}],
			);
			assert!(dialog.generation.is_none());
			dialog.open(state.generation);
			state.generation += 1;
			frame(&ctx, &mut dialog, &mut state, &mut commands, size, vec![]);
			assert!(dialog.generation.is_none());
		}
	}

	#[test]
	fn accept_icon_bounds_uri_and_dimensions() {
		let ctx = egui::Context::default();
		let mut dialog = JoinDialog::default();
		dialog.open_picker(1);
		let valid_uri = "data:image/png;base64,AAAA";
		for (uri, size, accepted) in [
			("not-a-data-uri", [64, 64], false),
			(valid_uri, [0, 64], false),
			(valid_uri, [64, 0], false),
			(valid_uri, [513, 64], false),
			(valid_uri, [64, 513], false),
			(valid_uri, [512, 512], true),
		] {
			dialog.icon_requested = true;
			dialog.icon_pending = true;
			let request = dialog.take_icon_request().unwrap();
			let mut output = ctx.run_ui(Default::default(), |ui| {
				dialog.accept_icon(
					ui.ctx(),
					request,
					Ok(Some((
						uri.to_owned(),
						egui::ColorImage::filled(size, egui::Color32::WHITE),
					))),
				);
			});
			output.textures_delta.clear();
			assert_eq!(dialog.icon.is_some(), accepted, "{uri} {size:?}");
			assert_eq!(dialog.icon_preview.is_some(), accepted, "{uri} {size:?}");
			assert_eq!(
				dialog.icon_error,
				(!accepted).then_some("join-server-icon-too-large")
			);
			dialog.icon = None;
			dialog.icon_preview = None;
		}
	}
}
