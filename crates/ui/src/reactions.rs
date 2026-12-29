use model::{Reaction, ReactionEmoji};

#[derive(Debug, PartialEq)]
pub enum Action {
	Reload,
	Toggle(ReactionEmoji),
	ToggleBurst(ReactionEmoji),
	Inspect(ReactionEmoji, bool),
	AddReaction(egui::Rect, egui::Id),
	RemoveEmoji(ReactionEmoji),
	RemoveAll,
}

fn parse_burst_color(raw: &str) -> Option<egui::Color32> {
	let hex = raw.strip_prefix('#')?;
	if !hex.is_ascii() {
		return None;
	}
	let parse_byte = |s: &str| u8::from_str_radix(s, 16).ok();
	match hex.len() {
		3 => {
			let r = parse_byte(&hex[0..1])?;
			let g = parse_byte(&hex[1..2])?;
			let b = parse_byte(&hex[2..3])?;
			Some(egui::Color32::from_rgb(r * 17, g * 17, b * 17))
		}
		6 | 8 => Some(egui::Color32::from_rgb(
			parse_byte(&hex[0..2])?,
			parse_byte(&hex[2..4])?,
			parse_byte(&hex[4..6])?,
		)),
		_ => None,
	}
}

fn burst_accent(reaction: &Reaction) -> egui::Color32 {
	reaction
		.burst_colors
		.iter()
		.find_map(|color| parse_burst_color(color))
		.unwrap_or(egui::Color32::from_rgb(168, 85, 247))
}

fn reacting_names<'a>(names: impl Iterator<Item = &'a str>, count: u32) -> String {
	let names = names.take(3).collect::<Vec<_>>();
	let remaining = count.saturating_sub(names.len() as u32);
	let names = names.join(", ");
	if remaining == 0 {
		names
	} else {
		crate::i18n::translate_args(
			if remaining == 1 {
				"reactions-tooltip-one-other"
			} else {
				"reactions-tooltip-many-others"
			},
			&[("names", &names), ("count", &remaining.to_string())],
		)
	}
}

/// Reaction summaries name default emoji by their Discord shortcode, as custom emoji are.
fn summary_name(emoji: &ReactionEmoji) -> String {
	match (emoji.id, emoji.name.as_deref()) {
		(None, Some(name)) => crate::emoji_details::shortcode(name),
		_ => emoji.label(),
	}
}

struct ReactionPill<'a> {
	emoji: &'a ReactionEmoji,
	image: Option<egui::Image<'static>>,
	text: String,
	sense: egui::Sense,
	fill: egui::Color32,
	hover_fill: egui::Color32,
	stroke: egui::Stroke,
	hover_stroke: egui::Stroke,
	selected: bool,
	burst_dot: Option<egui::Color32>,
}

impl egui::Widget for ReactionPill<'_> {
	fn ui(self, ui: &mut egui::Ui) -> egui::Response {
		use egui::AtomExt as _;
		let colors = crate::design::palette(ui);
		let mut atoms = egui::Atoms::default();
		if let Some(image) = self.image {
			atoms.push_right(image.atom_max_height_font_size(ui));
		}
		atoms.push_right(self.text);
		let frame = egui::Frame::new()
			.inner_margin(egui::Margin::symmetric(7, 3))
			.corner_radius(crate::design::RADIUS_CONTROL)
			.fill(self.fill)
			.stroke(self.stroke);
		// Stamp the per-emoji persistent Id directly onto the WidgetAtom instead of wrapping
		// in ui.push_id (which creates a child Ui that breaks horizontal_wrapped row wrapping),
		// and force TextWrapMode::Extend so multi-digit counts never break vertically.
		let mut allocated = egui::WidgetAtom::new(atoms)
			.id(ui.make_persistent_id(self.emoji))
			.sense(self.sense)
			.wrap_mode(egui::TextWrapMode::Extend)
			.fallback_font(egui::TextStyle::Button)
			.gap(5.0)
			.min_size(egui::vec2(0.0, 28.0))
			.frame(frame)
			.allocate(ui);
		let hot = ui.is_enabled()
			&& (allocated.response.hovered()
				|| allocated.response.is_pointer_button_down_on()
				|| allocated.response.has_focus());
		if hot {
			allocated.container.frame.fill = self.hover_fill;
			allocated.container.frame.stroke = self.hover_stroke;
		}
		allocated.container.fallback_text_color = if self.selected || hot {
			colors.text_strong
		} else {
			colors.text
		};
		let response = allocated.paint(ui).response;
		if let Some(dot_color) = self.burst_dot {
			let dot = egui::pos2(response.rect.right() - 4.5, response.rect.top() + 4.5);
			ui.painter().circle_filled(dot, 2.5, dot_color);
		}
		response
	}
}

#[allow(clippy::too_many_arguments)]
fn reaction_pill<'a>(
	ctx: &egui::Context,
	avatars: &mut crate::avatars::Avatars,
	emoji: &'a ReactionEmoji,
	count: u32,
	demo: bool,
	sense: egui::Sense,
	fill: egui::Color32,
	hover_fill: egui::Color32,
	stroke: egui::Stroke,
	hover_stroke: egui::Stroke,
	selected: bool,
	burst_dot: Option<egui::Color32>,
) -> ReactionPill<'a> {
	let label = emoji.label();
	let count = count.to_string();
	let (image, text) = match emoji.id {
		None => {
			if let Some(image) = crate::emoji::lookup(&label)
				.and_then(|cell| avatars.unicode_image(ctx, cell, 22.0))
				.or_else(|| crate::emoji::image(ctx, &label, 22.0))
			{
				(Some(image), count)
			} else {
				(None, format!("{label} {count}"))
			}
		}
		Some(id) => {
			let image = avatars
				.custom_image(ctx, id, 22.0, demo)
				.unwrap_or_else(|| crate::emoji::blank(ctx, 22.0));
			(Some(image.alt_text(label)), count)
		}
	};
	ReactionPill {
		emoji,
		image,
		text,
		sense,
		fill,
		hover_fill,
		stroke,
		hover_stroke,
		selected,
		burst_dot,
	}
}

/// Height of the pill strip, using the same row/spacing metrics as [`show_with_controls`].
/// Empty and still-loading counts reserve nothing.
pub fn estimated_height(ui: &egui::Ui, reactions: Option<&[Reaction]>, width: f32) -> f32 {
	let Some(reactions) = reactions.filter(|reactions| !reactions.is_empty()) else {
		return 0.0;
	};
	let width = width.max(40.0);
	let font = egui::FontId::new(13.0, egui::FontFamily::Name("medium".into()));
	let mut rows = 1u32;
	let mut used = 0.0_f32;
	for reaction in reactions {
		let text_width = ui
			.painter()
			.layout_no_wrap(
				reaction.count.to_string(),
				font.clone(),
				egui::Color32::WHITE,
			)
			.size()
			.x;
		// 22px icon + 5px gap + 14px horizontal padding = 41px chrome.
		let pill = 41.0 + text_width;
		if used > 0.0 && used + 5.0 + pill > width {
			rows += 1;
			used = pill;
		} else {
			used = if used == 0.0 { pill } else { used + 5.0 + pill };
		}
	}
	// Reserve room for the trailing inline `+` Add Reaction pill (32px wide).
	if used > 0.0 && used + 5.0 + 32.0 > width {
		rows += 1;
	}
	5.0 + rows as f32 * 33.0
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn show(
	ui: &mut egui::Ui,
	reactions: Option<&[Reaction]>,
	enabled: bool,
	writing: bool,
	refreshing: bool,
	media: (&mut crate::avatars::Avatars, bool),
	message: model::Id,
	details: Option<&client_core::reactions::ReactionUsers>,
	can_react: impl Fn(&ReactionEmoji, bool) -> bool,
) -> Option<Action> {
	show_with_controls(
		ui, reactions, enabled, writing, refreshing, media, message, details, false, false,
		can_react,
	)
}

#[allow(clippy::too_many_arguments)]
pub fn show_with_controls(
	ui: &mut egui::Ui,
	reactions: Option<&[Reaction]>,
	enabled: bool,
	writing: bool,
	refreshing: bool,
	media: (&mut crate::avatars::Avatars, bool),
	message: model::Id,
	details: Option<&client_core::reactions::ReactionUsers>,
	can_open_picker: bool,
	can_manage: bool,
	can_react: impl Fn(&ReactionEmoji, bool) -> bool,
) -> Option<Action> {
	// Unknown cached counts are not a failure while history/reactions are loading.
	// Allocate no placeholder row, so reaction-free messages do not jump in height.
	if reactions.is_some_and(<[Reaction]>::is_empty) || (reactions.is_none() && refreshing) {
		return None;
	}
	let mut action = None;
	let colors = crate::design::palette(ui);
	ui.horizontal_wrapped(|ui| {
		ui.style_mut().text_styles.insert(
			egui::TextStyle::Button,
			egui::FontId::new(13.0, egui::FontFamily::Name("medium".into())),
		);
		ui.spacing_mut().item_spacing = egui::vec2(5.0, 5.0);
		ui.spacing_mut().button_padding = egui::vec2(7.0, 3.0);
		ui.spacing_mut().interact_size.y = 28.0;
		let Some(reactions) = reactions else {
			ui.weak(crate::i18n::translate(
				"reactions-show-reactions-unavailable",
			));
			if crate::design::compact_button_enabled(
				ui,
				enabled,
				&crate::i18n::translate("reactions-show-reload-reactions"),
				crate::design::ButtonKind::Outline,
			)
			.clicked()
			{
				action = Some(Action::Reload);
			}
			return;
		};
		for reaction in reactions {
			let has_burst = reaction.has_burst();
			let burst_only = has_burst && reaction.normal_count() == 0;
			let burst_color = burst_accent(reaction);
			let mine = reaction.me || reaction.me_burst;
			let label = if has_burst {
				format!("{} {} (Super)", reaction.emoji.label(), reaction.count)
			} else {
				format!("{} {}", reaction.emoji.label(), reaction.count)
			};
			let fill = if has_burst {
				burst_color.gamma_multiply(if reaction.me_burst { 0.28 } else { 0.16 })
			} else if reaction.me {
				colors.accent.gamma_multiply(0.16)
			} else {
				crate::design::message_card_fill(ui, colors.raised)
			};
			let hover_fill = if has_burst {
				burst_color.gamma_multiply(if reaction.me_burst { 0.34 } else { 0.22 })
			} else if reaction.me {
				colors.accent.gamma_multiply(0.24)
			} else {
				crate::design::message_card_fill(ui, colors.hover)
			};
			let stroke = if has_burst {
				egui::Stroke::new(
					if reaction.me_burst { 1.5 } else { 1.0 },
					burst_color.gamma_multiply(if reaction.me_burst { 0.95 } else { 0.6 }),
				)
			} else if reaction.me {
				egui::Stroke::new(1.0, colors.accent)
			} else {
				crate::design::message_card_stroke(ui)
			};
			let hover_stroke = if has_burst {
				egui::Stroke::new(
					if reaction.me_burst { 1.5 } else { 1.0 },
					burst_color.gamma_multiply(if reaction.me_burst { 1.0 } else { 0.85 }),
				)
			} else if reaction.me {
				stroke
			} else {
				egui::Stroke::new(1.0, colors.muted)
			};
			let toggle_adds = if burst_only && reaction.me_burst {
				false
			} else {
				!reaction.me
			};
			let pill_enabled = !writing
				&& !refreshing
				&& reaction.emoji.name.is_some()
				&& can_react(&reaction.emoji, toggle_adds);
			// Stable per-emoji ID on ReactionPill prevents pointer-down/up mismatches when earlier
			// pills change without breaking horizontal_wrapped, and Sense::click_and_drag absorbs
			// tiny jitter so ScrollArea drag-scroll never steals clicks.
			let mut response = ui.add_enabled(
				pill_enabled,
				reaction_pill(
					ui.ctx(),
					media.0,
					&reaction.emoji,
					reaction.count,
					media.1,
					egui::Sense::click_and_drag(),
					fill,
					hover_fill,
					stroke,
					hover_stroke,
					mine,
					has_burst.then_some(burst_color),
				),
			);
			if pill_enabled {
				response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
			}
			crate::design::focus_outline(ui, &response, crate::design::RADIUS_CONTROL);
			response.widget_info(|| {
				egui::WidgetInfo::selected(egui::Role::Button, response.enabled(), mine, &label)
			});
			let matching = details
				.filter(|value| value.message == message && value.emoji.same(&reaction.emoji));
			let show_tooltip = enabled
				&& !response.context_menu_opened()
				&& egui::Tooltip::should_show_tooltip(&response, false);
			// Only fetch reactor names once the hover tooltip actually activates, never on
			// frame-0 pointer-down when the user is simply clicking to react.
			if show_tooltip && matching.is_none() && action.is_none() {
				action = Some(Action::Inspect(reaction.emoji.clone(), false));
			}
			let clicked = response.clicked();
			let shift = ui.input(|i| i.modifiers.shift);
			let width = 320.0_f32.min((ui.ctx().content_rect().width() - 40.0).max(180.0));
			let mut tooltip = egui::Tooltip::for_widget(&response);
			tooltip.popup = tooltip
				.popup
				.open(show_tooltip)
				.gap(6.0)
				.width(width)
				.interactable(false)
				.frame(
					egui::Frame::popup(ui.style())
						.fill(colors.raised)
						.stroke(egui::Stroke::new(1.0, colors.border))
						.inner_margin(egui::Margin::symmetric(12, 10))
						.corner_radius(crate::design::RADIUS_OVERLAY),
				);
			tooltip.show(|ui| {
				ui.set_width(width - 24.0);
				ui.horizontal_centered(|ui| {
					if let Some(image) = match reaction.emoji.id {
						Some(id) => Some(
							media
								.0
								.custom_image(ui.ctx(), id, 40.0, media.1)
								.unwrap_or_else(|| crate::emoji::blank(ui.ctx(), 40.0)),
						),
						// The full-size raster matches message artwork; the atlas cell bridges it.
						None => crate::emoji::lookup(&reaction.emoji.label())
							.and_then(|cell| media.0.unicode_image(ui.ctx(), cell, 40.0))
							.or_else(|| {
								crate::emoji::image(ui.ctx(), &reaction.emoji.label(), 40.0)
							}),
					} {
						ui.add(image);
					} else {
						ui.label(
							egui::RichText::new(reaction.emoji.label())
								.size(24.0)
								.color(colors.text_strong),
						);
					}
					ui.add_space(10.0);
					ui.vertical(|ui| {
						let summary = if let Some(value) = matching
							&& !value.users.is_empty()
						{
							let reactors = reacting_names(
								value.users.iter().map(|r| r.user.name.as_str()),
								reaction.count.max(1),
							);
							crate::i18n::translate_args(
								"reactions-tooltip-reacted-by",
								&[
									("emoji", &summary_name(&reaction.emoji)),
									("reactors", &reactors),
								],
							)
						} else if matching.is_some_and(|value| value.error().is_some()) {
							crate::i18n::translate("reactions-tooltip-unavailable")
						} else if matching.is_some_and(|value| !value.loading()) {
							crate::i18n::translate(
								"reactions-show-users-nobody-currently-has-this-reaction",
							)
						} else {
							crate::i18n::translate("reactions-show-users-loading-reactions")
						};
						ui.add(
							egui::Label::new(
								egui::RichText::new(summary).size(13.5).color(colors.text),
							)
							.wrap(),
						);
						if has_burst {
							ui.label(
								egui::RichText::new(crate::i18n::translate_args(
									"reactions-super-summary",
									&[
										("burst", &reaction.burst_count().to_string()),
										("normal", &reaction.normal_count().to_string()),
									],
								))
								.size(12.0)
								.color(burst_color),
							);
						}
					});
				});
			});
			egui::Popup::context_menu(&response)
				.frame(crate::message_menu::frame(ui.ctx()))
				.show(|ui| {
					crate::message_menu::content(ui, |ui| {
						if crate::message_menu::row(
							ui,
							"timeline-message-actions-view-reactions",
							crate::icons::Icon::Smile,
							true,
							false,
						)
						.clicked()
						{
							action = Some(Action::Inspect(reaction.emoji.clone(), true));
							ui.close();
						}
						if enabled
							&& !writing && !refreshing
							&& reaction.emoji.name.is_some()
							&& can_react(&reaction.emoji, !reaction.me_burst)
							&& crate::message_menu::row(
								ui,
								"reactions-super-toggle",
								crate::icons::Icon::Boost,
								true,
								false,
							)
							.clicked()
						{
							action = Some(Action::ToggleBurst(reaction.emoji.clone()));
							ui.close();
						}
						if can_manage && !writing && !refreshing {
							crate::message_menu::separator(ui);
							if reaction.emoji.name.is_some()
								&& crate::message_menu::row(
									ui,
									"reactions-remove-emoji",
									crate::icons::Icon::Trash,
									true,
									false,
								)
								.clicked()
							{
								action = Some(Action::RemoveEmoji(reaction.emoji.clone()));
								ui.close();
							}
							if crate::message_menu::row(
								ui,
								"reactions-remove-all",
								crate::icons::Icon::Trash,
								true,
								true,
							)
							.clicked()
							{
								action = Some(Action::RemoveAll);
								ui.close();
							}
						}
					});
				});
			if clicked {
				if shift || (burst_only && reaction.me_burst) {
					action = Some(Action::ToggleBurst(reaction.emoji.clone()));
				} else {
					action = Some(Action::Toggle(reaction.emoji.clone()));
				}
			}
		}
		if can_open_picker {
			let label = crate::i18n::translate("reactions-add-inline");
			let add_enabled = !writing && !refreshing;
			let (rect, response) = ui.allocate_exact_size(
				egui::vec2(32.0, 28.0),
				if add_enabled {
					egui::Sense::click_and_drag()
				} else {
					egui::Sense::hover()
				},
			);
			let hot = add_enabled && (response.hovered() || response.has_focus());
			ui.painter().rect(
				rect,
				crate::design::RADIUS_CONTROL,
				crate::design::message_card_fill(
					ui,
					if hot { colors.hover } else { colors.raised },
				),
				if hot {
					egui::Stroke::new(1.0, colors.muted)
				} else {
					crate::design::message_card_stroke(ui)
				},
				egui::StrokeKind::Inside,
			);
			crate::design::focus_outline(ui, &response, crate::design::RADIUS_CONTROL);
			crate::icons::paint(
				ui.painter(),
				crate::icons::Icon::Plus,
				egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(16.0)),
				if hot {
					colors.text_strong
				} else {
					colors.muted
				},
			);
			response
				.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, add_enabled, &label));
			let response = if add_enabled {
				response
					.on_hover_cursor(egui::CursorIcon::PointingHand)
					.on_hover_text(label)
			} else {
				response.on_hover_text(label)
			};
			if add_enabled && response.clicked() {
				action = Some(Action::AddReaction(response.rect, response.id));
			}
		}
	});
	action
}

pub fn show_frozen(
	ui: &mut egui::Ui,
	reactions: Option<&[Reaction]>,
	media: (&mut crate::avatars::Avatars, bool),
) {
	if reactions.is_none_or(<[Reaction]>::is_empty) {
		return;
	}
	let colors = crate::design::palette(ui);
	ui.horizontal_wrapped(|ui| {
		ui.style_mut().text_styles.insert(
			egui::TextStyle::Button,
			egui::FontId::new(13.0, egui::FontFamily::Name("medium".into())),
		);
		ui.spacing_mut().item_spacing = egui::vec2(5.0, 5.0);
		ui.spacing_mut().button_padding = egui::vec2(7.0, 3.0);
		ui.spacing_mut().interact_size.y = 28.0;
		ui.visuals_mut().disabled_alpha = 1.0;
		for reaction in reactions.unwrap_or_default() {
			let has_burst = reaction.has_burst();
			let burst_color = burst_accent(reaction);
			let mine = reaction.me || reaction.me_burst;
			let label = if has_burst {
				format!("{} {} (Super)", reaction.emoji.label(), reaction.count)
			} else {
				format!("{} {}", reaction.emoji.label(), reaction.count)
			};
			let fill = if has_burst {
				burst_color.gamma_multiply(if reaction.me_burst { 0.28 } else { 0.16 })
			} else if reaction.me {
				colors.accent.gamma_multiply(0.16)
			} else {
				crate::design::message_card_fill(ui, colors.raised)
			};
			let stroke = if has_burst {
				egui::Stroke::new(
					if reaction.me_burst { 1.5 } else { 1.0 },
					burst_color.gamma_multiply(if reaction.me_burst { 0.95 } else { 0.6 }),
				)
			} else if reaction.me {
				egui::Stroke::new(1.0, colors.accent)
			} else {
				crate::design::message_card_stroke(ui)
			};
			let response = ui.add_enabled(
				false,
				reaction_pill(
					ui.ctx(),
					media.0,
					&reaction.emoji,
					reaction.count,
					media.1,
					egui::Sense::hover(),
					fill,
					fill,
					stroke,
					stroke,
					mine,
					has_burst.then_some(burst_color),
				),
			);
			response.widget_info(|| {
				egui::WidgetInfo::selected(egui::Role::Button, false, mine, &label)
			});
		}
	});
}

pub fn add_button(
	ui: &mut egui::Ui,
	enabled: bool,
	writing: bool,
) -> Option<(egui::Rect, egui::Id)> {
	let response = ui
		.add_enabled_ui(enabled && !writing, |ui| {
			crate::icons::button_immediate(
				ui,
				crate::icons::Icon::Smile,
				28.0,
				&crate::i18n::translate("reactions-add-button-add-reaction"),
			)
		})
		.inner;
	response.clicked().then_some((response.rect, response.id))
}

/// Hover-bar reactions before the reader has used any emoji this session.
pub const QUICK_DEFAULTS: [&str; 3] = ["👍", "❤️", "😂"];

/// One quick reaction in the message hover bar, sized like its icon buttons.
pub fn quick_button(
	ui: &mut egui::Ui,
	emoji: &ReactionEmoji,
	reacted: bool,
	avatars: &mut crate::avatars::Avatars,
	demo: bool,
) -> egui::Response {
	let colors = crate::design::palette(ui);
	let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(28.0), egui::Sense::click());
	if reacted || response.hovered() || response.has_focus() {
		ui.painter().rect_filled(
			rect,
			crate::design::RADIUS_CONTROL,
			if reacted {
				colors.selected
			} else {
				colors.hover
			},
		);
	}
	crate::design::focus_outline(ui, &response, crate::design::RADIUS_CONTROL);
	let size = if response.hovered() && ui.is_enabled() {
		22.0
	} else {
		20.0
	};
	let target = egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(size));
	let tint = if ui.is_enabled() {
		egui::Color32::WHITE
	} else {
		egui::Color32::WHITE.gamma_multiply(0.4)
	};
	let image = match emoji.id {
		Some(id) => avatars.custom_image(ui.ctx(), id, size, demo),
		None => emoji.name.as_deref().and_then(|name| {
			crate::emoji::lookup(name)
				.and_then(|cell| avatars.unicode_image(ui.ctx(), cell, size))
				.or_else(|| crate::emoji::image(ui.ctx(), name, size))
		}),
	};
	if let Some(image) = image {
		image.tint(tint).paint_at(ui, target);
	} else {
		ui.painter().text(
			rect.center(),
			egui::Align2::CENTER_CENTER,
			emoji
				.name
				.as_deref()
				.filter(|_| emoji.id.is_none())
				.unwrap_or("◌"),
			egui::FontId::proportional(16.0),
			colors.text_strong.gamma_multiply(tint.a() as f32 / 255.0),
		);
	}
	let label =
		crate::i18n::translate_args("reactions-quick-react", &[("emoji", &summary_name(emoji))]);
	response.widget_info(|| {
		egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), reacted, &label)
	});
	crate::icons::immediate_tooltip(response, &label)
}

pub fn show_users(
	ctx: &egui::Context,
	state: &mut client_core::State,
	avatars: &mut crate::avatars::Avatars,
	commands: &mut Vec<client_core::Command>,
) {
	let Some(details) = state
		.reactions
		.users
		.as_ref()
		.filter(|details| details.open)
	else {
		return;
	};
	let message_id = details.message;
	let channel_id = details.channel;
	let active_emoji = details.emoji.clone();
	let can_manage = state.can_manage_reactions(channel_id, message_id) && !state.reactions.busy();
	let reactions = state
		.timeline
		.get(message_id)
		.and_then(|message| state.reactions.display(message))
		.map(<[Reaction]>::to_vec)
		.unwrap_or_default();
	let active_burst_color = reactions
		.iter()
		.find(|r| r.emoji.same(&active_emoji))
		.map(burst_accent);
	let loading = details.loading();
	let exhausted = details.exhausted();
	let error = details.error();
	let mut select: Option<ReactionEmoji> = None;
	let mut remove_user: Option<model::Id> = None;
	let mut remove_emoji = false;
	let mut remove_all = false;
	let mut more = false;
	let mut close = false;
	let response = crate::dialog::Dialog::new(
		"reaction-users",
		crate::i18n::translate("reactions-show-users-reactions"),
	)
	.width(560.0)
	.show(ctx, |dialog| {
		dialog.content(|ui| {
			let colors = crate::design::palette(ui);
			ui.style_mut().text_styles.insert(
				egui::TextStyle::Button,
				egui::FontId::new(13.0, egui::FontFamily::Name("medium".into())),
			);
			ui.spacing_mut().item_spacing = egui::vec2(5.0, 5.0);
			egui::ScrollArea::vertical()
				.id_salt("reaction-users-pills")
				.max_height(104.0)
				.auto_shrink([false, true])
				.animated(false)
				.show(ui, |ui| {
					ui.set_width(ui.available_width());
					ui.horizontal_wrapped(|ui| {
						for reaction in &reactions {
							let selected = active_emoji.same(&reaction.emoji);
							let has_burst = reaction.has_burst();
							let burst_color = burst_accent(reaction);
							let fill = if selected {
								if has_burst {
									burst_color.gamma_multiply(0.24)
								} else {
									colors.accent.gamma_multiply(0.20)
								}
							} else if has_burst {
								burst_color.gamma_multiply(0.10)
							} else {
								colors.raised
							};
							let hover_fill = if selected {
								fill
							} else if has_burst {
								burst_color.gamma_multiply(0.18)
							} else {
								colors.hover
							};
							let stroke = if selected {
								egui::Stroke::new(
									1.5,
									if has_burst {
										burst_color
									} else {
										colors.accent
									},
								)
							} else if has_burst {
								egui::Stroke::new(1.0, burst_color.gamma_multiply(0.55))
							} else {
								egui::Stroke::new(1.0, colors.border)
							};
							let hover_stroke = if selected {
								stroke
							} else if has_burst {
								egui::Stroke::new(1.0, burst_color.gamma_multiply(0.85))
							} else {
								egui::Stroke::new(1.0, colors.muted)
							};
							let response = ui
								.add(reaction_pill(
									ui.ctx(),
									avatars,
									&reaction.emoji,
									reaction.count,
									state.demo,
									egui::Sense::click(),
									fill,
									hover_fill,
									stroke,
									hover_stroke,
									selected,
									has_burst.then_some(burst_color),
								))
								.on_hover_cursor(egui::CursorIcon::PointingHand);
							crate::design::focus_outline(
								ui,
								&response,
								crate::design::RADIUS_CONTROL,
							);
							if response.clicked() && !selected {
								select = Some(reaction.emoji.clone());
							}
						}
					});
				});
			if can_manage && active_emoji.name.is_some() {
				ui.add_space(6.0);
				// Right-to-left centered layouts expand to fill all offered height inside a modal;
				// bound the row height to a single control row (matching Dialog::footer).
				let row_size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
				ui.allocate_ui_with_layout(
					row_size,
					egui::Layout::right_to_left(egui::Align::Center),
					|ui| {
						if crate::design::compact_button(
							ui,
							&crate::i18n::translate("reactions-remove-emoji"),
							crate::design::ButtonKind::Outline,
						)
						.clicked()
						{
							remove_emoji = true;
						}
					},
				);
			}
			ui.add_space(4.0);
			ui.separator();
		});
		dialog.scroll(240.0, |ui| {
			if details.users.is_empty() && loading {
				crate::design::skeleton_rows(ui, 4, 44.0, true);
			} else if details.users.is_empty() {
				crate::dialog::hint(
					ui,
					error.unwrap_or("reactions-show-users-nobody-currently-has-this-reaction"),
				);
			}
			for reactor in &details.users {
				let user = &reactor.user;
				let display_name = state
					.member_nickname(channel_id, user.id)
					.flatten()
					.unwrap_or(&user.name);
				let _ = crate::design::list_row(
					ui,
					("reactor", user.id),
					44.0,
					false,
					|ui| {
						ui.spacing_mut().item_spacing.x = 8.0;
						avatars.show_plain(ui, user, 32.0, state.demo);
						ui.add(
							egui::Label::new(crate::design::medium(
								ui,
								display_name,
								crate::design::FONT_BODY,
							))
							.truncate()
							.selectable(false),
						);
					},
					|ui| {
						if can_manage
							&& active_emoji.name.is_some()
							&& crate::icons::button(
								ui,
								crate::icons::Icon::Close,
								24.0,
								"reactions-remove-user",
							)
							.clicked()
						{
							remove_user = Some(user.id);
						}
						if reactor.burst {
							let burst_color = active_burst_color
								.unwrap_or_else(|| crate::design::palette(ui).accent);
							let (badge_rect, badge_response) = ui
								.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
							ui.painter().rect(
								badge_rect,
								egui::CornerRadius::same(10),
								burst_color.gamma_multiply(0.18),
								egui::Stroke::new(1.0, burst_color.gamma_multiply(0.75)),
								egui::StrokeKind::Inside,
							);
							crate::icons::paint(
								ui.painter(),
								crate::icons::Icon::Boost,
								egui::Rect::from_center_size(
									badge_rect.center(),
									egui::Vec2::splat(12.0),
								),
								burst_color,
							);
							badge_response.widget_info(|| {
								egui::WidgetInfo::labeled(egui::Role::Image, true, "Super")
							});
							badge_response.on_hover_text("Super");
						}
					},
				);
			}
			if details.users.len() >= client_core::reactions::MAX_REACTION_USERS {
				crate::dialog::hint(ui, "reactions-show-users-showing-the-first-1-000-reactions");
			} else if let Some(error) = error {
				crate::dialog::notice(ui, crate::dialog::Level::Warning, error);
				if crate::dialog::action(
					ui,
					"reactions-show-users-retry",
					crate::dialog::Action::Neutral,
				)
				.clicked()
				{
					more = true;
				}
			} else if !exhausted {
				if loading {
					crate::design::skeleton_rows(ui, 2, 44.0, true);
				} else if crate::dialog::action(
					ui,
					"reactions-show-users-load-more",
					crate::dialog::Action::Neutral,
				)
				.clicked()
				{
					more = true;
				}
			}
		});
		dialog.footer(|ui| {
			close = crate::dialog::action(
				ui,
				"reactions-show-users-close",
				crate::dialog::Action::Neutral,
			)
			.clicked();
			if can_manage
				&& crate::dialog::action(ui, "reactions-remove-all", crate::dialog::Action::Danger)
					.clicked()
			{
				remove_all = true;
			}
		});
	});
	close |= response.close;
	if close {
		state.close_reaction_users();
	} else if remove_all {
		if let Some(command) = state.prepare_remove_all_reactions(message_id) {
			commands.push(command);
		}
		state.close_reaction_users();
	} else if remove_emoji {
		if let Some(command) = state.prepare_remove_emoji_reactions(message_id, active_emoji) {
			commands.push(command);
		}
		state.close_reaction_users();
	} else if let Some(user_id) = remove_user {
		if let Some(command) = state.prepare_remove_user_reaction(message_id, active_emoji, user_id)
		{
			commands.push(command);
		}
	} else if let Some(emoji) = select {
		commands.extend(state.request_reaction_users(message_id, emoji, true));
	} else if more {
		commands.extend(state.next_reaction_users_page());
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn custom_reaction_button_loads_its_image() {
		let ctx = egui::Context::default();
		let mut avatars = crate::avatars::Avatars::default();
		let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
			ui.add(reaction_pill(
				ui.ctx(),
				&mut avatars,
				&ReactionEmoji {
					id: Some(model::Id(9001)),
					name: Some("catgirlvibe".into()),
				},
				2,
				true,
				egui::Sense::click(),
				egui::Color32::TRANSPARENT,
				egui::Color32::TRANSPARENT,
				egui::Stroke::NONE,
				egui::Stroke::NONE,
				false,
				None,
			));
		});
		assert!(!output.textures_delta.set.is_empty());
		output.textures_delta.clear();

		{
			let ctx = egui::Context::default();
			crate::emoji::install(&ctx).unwrap();
			let emoji = ReactionEmoji {
				id: None,
				name: Some("👍".into()),
			};
			let mut action = None;
			for frame in 0..3 {
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(240.0, 180.0),
						)),
						time: Some(frame as f64),
						events: (frame == 0)
							.then(|| egui::Event::PointerMoved(egui::pos2(20.0, 15.0)))
							.into_iter()
							.collect(),
						..Default::default()
					},
					|ui| {
						action = show(
							ui,
							Some(&[Reaction {
								count_details: Default::default(),
								burst_colors: Vec::new(),
								emoji: emoji.clone(),
								count: 3,
								me: false,
								me_burst: false,
							}]),
							true,
							false,
							false,
							(&mut crate::avatars::Avatars::default(), true),
							model::Id(1),
							None,
							|_, _| true,
						);
					},
				);
				output.drop_without_applying_deltas();
			}
			assert_eq!(action, Some(Action::Inspect(emoji, false)));
		}
	}

	#[test]
	fn reaction_hover_does_not_fire_users_inspect_before_tooltip_delay() {
		let ctx = egui::Context::default();
		crate::emoji::install(&ctx).unwrap();
		let emoji = ReactionEmoji {
			id: None,
			name: Some("👍".into()),
		};
		let mut avatars = crate::avatars::Avatars::default();
		let mut early_action = None;
		for (frame, time) in [(0, 0.0), (1, 0.05)] {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(320.0, 180.0),
					)),
					time: Some(time),
					events: (frame == 0)
						.then(|| egui::Event::PointerMoved(egui::pos2(20.0, 15.0)))
						.into_iter()
						.collect(),
					..Default::default()
				},
				|ui| {
					early_action = show(
						ui,
						Some(&[Reaction {
							count_details: Default::default(),
							burst_colors: Vec::new(),
							emoji: emoji.clone(),
							count: 3,
							me: false,
							me_burst: false,
						}]),
						true,
						false,
						false,
						(&mut avatars, true),
						model::Id(1),
						None,
						|_, _| true,
					);
				},
			);
			output.drop_without_applying_deltas();
			assert!(
				early_action.is_none(),
				"quick hover at t={time}s must not enqueue Command::Users before tooltip delay"
			);
		}
		let mut delayed_action = None;
		for time in [1.0, 1.5] {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(320.0, 180.0),
					)),
					time: Some(time),
					..Default::default()
				},
				|ui| {
					delayed_action = show(
						ui,
						Some(&[Reaction {
							count_details: Default::default(),
							burst_colors: Vec::new(),
							emoji: emoji.clone(),
							count: 3,
							me: false,
							me_burst: false,
						}]),
						true,
						false,
						false,
						(&mut avatars, true),
						model::Id(1),
						None,
						|_, _| true,
					);
				},
			);
			output.drop_without_applying_deltas();
		}
		assert_eq!(delayed_action, Some(Action::Inspect(emoji, false)));
	}

	#[test]
	fn reaction_hover_can_inspect_while_toggling_is_disabled() {
		for (writing, refreshing) in [(false, false), (true, false), (false, true)] {
			let ctx = egui::Context::default();
			crate::emoji::install(&ctx).unwrap();
			let emoji = ReactionEmoji {
				id: None,
				name: Some("👍".into()),
			};
			let mut action = None;
			let mut avatars = crate::avatars::Avatars::default();
			for frame in 0..3 {
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(480.0, 320.0),
						)),
						time: Some(frame as f64),
						events: (frame == 0)
							.then(|| egui::Event::PointerMoved(egui::pos2(20.0, 15.0)))
							.into_iter()
							.collect(),
						..Default::default()
					},
					|ui| {
						action = show(
							ui,
							Some(&[Reaction {
								count_details: Default::default(),
								burst_colors: Vec::new(),
								emoji: emoji.clone(),
								count: 3,
								me: false,
								me_burst: false,
							}]),
							true,
							writing,
							refreshing,
							(&mut avatars, true),
							model::Id(1),
							None,
							|_, _| false,
						);
					},
				);
				output.drop_without_applying_deltas();
			}
			assert_eq!(action, Some(Action::Inspect(emoji, false)));
		}
	}

	#[test]
	fn reaction_tooltip_keeps_loaded_names_visible_when_toggle_is_disabled() {
		fn text(shape: &egui::Shape, output: &mut String) {
			match shape {
				egui::Shape::Text(value) => output.push_str(&value.galley.job.text),
				egui::Shape::Vec(values) => values.iter().for_each(|value| text(value, output)),
				_ => {}
			}
		}
		let mut state = test_support::demo_state();
		let channel = model::Id(22);
		state.selected = Some(channel);
		state.gateway_connected = true;
		state.auth = client_core::auth::AuthState::Authenticated;
		state.freshness = model::Freshness::Fresh;
		let mut message = test_support::message(500, channel);
		let emoji = message.reactions.as_ref().unwrap()[0].emoji.clone();
		message.reactions.as_mut().unwrap()[0].count = 5;
		let users = ["Avery", "Robin", "Sam"]
			.into_iter()
			.enumerate()
			.map(|(index, name)| {
				let mut user = message.author.clone();
				user.id = model::Id(900 + index as u64);
				user.name = name.into();
				user
			})
			.collect();
		state.timeline.insert(message, false, false).unwrap();
		let requests = state.request_reaction_users(model::Id(500), emoji.clone(), false);
		let [
			client_core::Command::Reactions(client_core::reactions::Command::Users {
				request, ..
			}),
		] = requests.as_slice()
		else {
			panic!("The hover requests the actual reactor list");
		};
		state
			.apply_reactions(client_core::reactions::Event::Users {
				burst: false,
				channel,
				message: model::Id(500),
				emoji,
				request: *request,
				result: Ok(users),
			})
			.unwrap();
		for (writing, refreshing) in [(false, false), (true, false), (false, true)] {
			let ctx = egui::Context::default();
			crate::emoji::install(&ctx).unwrap();
			let mut avatars = crate::avatars::Avatars::default();
			for frame in 0..6 {
				let mut action = None;
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(640.0, 320.0),
						)),
						time: Some(frame as f64),
						events: (frame == 0)
							.then(|| egui::Event::PointerMoved(egui::pos2(20.0, 15.0)))
							.into_iter()
							.collect(),
						..Default::default()
					},
					|ui| {
						action = show(
							ui,
							state
								.timeline
								.get(model::Id(500))
								.unwrap()
								.reactions
								.as_deref(),
							true,
							writing,
							refreshing,
							(&mut avatars, true),
							model::Id(500),
							state.reactions.users.as_ref(),
							|_, _| false,
						);
					},
				);
				if frame >= 3 {
					let mut painted = String::new();
					for shape in &output.shapes {
						text(&shape.shape, &mut painted);
					}
					assert!(
						painted.contains("Avery, Robin, Sam"),
						"Loaded reactor names stay visible: {painted}"
					);
					let plain: String = painted
						.chars()
						.filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
						.collect();
					assert!(
						plain.contains("2 others"),
						"The remaining count is retained: {painted}"
					);
				}
				assert!(
					action.is_none(),
					"A loaded tooltip must not request on every paint"
				);
				output.drop_without_applying_deltas();
			}
		}
	}

	#[test]
	fn reaction_summaries_name_default_emoji_by_shortcode() {
		let emoji = |id: Option<u64>, name: Option<&str>| ReactionEmoji {
			id: id.map(model::Id),
			name: name.map(str::to_owned),
		};
		assert_eq!(summary_name(&emoji(None, Some("😂"))), ":joy:");
		assert_eq!(summary_name(&emoji(None, Some("👍🏽"))), ":thumbsup_tone3:");
		// Fully qualified and unqualified forms share one shortcode.
		assert_eq!(summary_name(&emoji(None, Some("❤️"))), ":heart:");
		assert_eq!(summary_name(&emoji(None, Some("❤"))), ":heart:");
		assert_eq!(
			summary_name(&emoji(Some(7), Some("catgirlvibe"))),
			":catgirlvibe:"
		);
		assert_eq!(summary_name(&emoji(Some(7), None)), "Deleted emoji");
		// Unknown text stays as received rather than borrowing another emoji's name.
		assert_eq!(summary_name(&emoji(None, Some("🫠🫠"))), "🫠🫠");
	}

	#[test]
	fn keyboard_reaction_toggle_and_disabled_refresh_emit_only_local_actions() {
		let values = vec![Reaction {
			count_details: Default::default(),
			burst_colors: Vec::new(),
			emoji: ReactionEmoji {
				id: None,
				name: Some("👍".into()),
			},
			count: 3,
			me: true,
			me_burst: false,
		}];
		for (enabled, toggle) in [(true, true), (false, true), (true, false), (false, false)] {
			let ctx = egui::Context::default();
			crate::emoji::install(&ctx).unwrap();
			let mut action = None;
			for key in [None, Some(egui::Key::Tab), Some(egui::Key::Enter)] {
				let input = egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(240.0, 180.0),
					)),
					events: key
						.map(|key| {
							vec![egui::Event::Key {
								key,
								physical_key: None,
								pressed: true,
								repeat: false,
								modifiers: egui::Modifiers::NONE,
							}]
						})
						.unwrap_or_default(),
					..Default::default()
				};
				let mut output = ctx.run_ui(input, |ui| {
					action = show(
						ui,
						Some(&values),
						enabled,
						false,
						false,
						(&mut crate::avatars::Avatars::default(), true),
						model::Id(1),
						None,
						|_, add| {
							assert!(!add, "The owned reaction is removed");
							toggle
						},
					);
				});
				assert!(output.platform_output.commands.is_empty());
				output.textures_delta.clear();
			}
			assert!(
				matches!(action, Some(Action::Toggle(ref emoji)) if toggle && emoji.same(&values[0].emoji))
					|| (!toggle && action.is_none())
			);
		}
	}

	#[test]
	fn super_reaction_inline_add_pill_and_moderation_controls_emit_expected_actions() {
		let burst_reaction = Reaction {
			emoji: ReactionEmoji {
				id: None,
				name: Some("🔥".into()),
			},
			count: 3,
			count_details: model::ReactionCountDetails {
				normal: 1,
				burst: 2,
			},
			burst_colors: vec!["#ff66aa".into()],
			me: false,
			me_burst: true,
		};
		assert_eq!(
			burst_accent(&burst_reaction),
			egui::Color32::from_rgb(0xff, 0x66, 0xaa)
		);
		let ctx = egui::Context::default();
		crate::emoji::install(&ctx).unwrap();
		let mut avatars = crate::avatars::Avatars::default();
		let values = vec![burst_reaction.clone()];

		let mut find_labels = |events: Vec<egui::Event>, can_manage: bool| {
			let mut action = None;
			let mut labels = Vec::new();
			let mut output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(360.0, 220.0),
					)),
					events,
					..Default::default()
				},
				|ui| {
					action = show_with_controls(
						ui,
						Some(&values),
						true,
						false,
						false,
						(&mut avatars, true),
						model::Id(7),
						None,
						true,
						can_manage,
						|_, _| true,
					);
				},
			);
			for shape in &output.shapes {
				crate::test_ui::visual_text(&shape.shape, &mut labels);
			}
			output.textures_delta.clear();
			(action, labels)
		};

		let (_, labels) = find_labels(vec![], true);
		let pill_pos = labels
			.iter()
			.find(|(text, _)| text.contains('3'))
			.expect("reaction pill")
			.1
			.center();

		// Shift-clicking a reaction pill dispatches ToggleBurst.
		let mut action = None;
		for pressed in [true, false] {
			let (a, _) = find_labels(
				vec![
					egui::Event::ModifiersChanged(egui::Modifiers::SHIFT),
					egui::Event::PointerMoved(pill_pos),
					egui::Event::PointerButton {
						pos: pill_pos,
						button: egui::PointerButton::Primary,
						pressed,
						modifiers: egui::Modifiers::SHIFT,
					},
				],
				true,
			);
			if a.is_some() {
				action = a;
			}
		}
		assert!(
			matches!(action, Some(Action::ToggleBurst(ref e)) if e.same(&burst_reaction.emoji))
		);

		// Right-clicking with can_manage exposes Remove Emoji and Remove All Reactions.
		for pressed in [true, false] {
			find_labels(
				vec![
					egui::Event::ModifiersChanged(egui::Modifiers::NONE),
					egui::Event::PointerMoved(pill_pos),
					egui::Event::PointerButton {
						pos: pill_pos,
						button: egui::PointerButton::Secondary,
						pressed,
						modifiers: egui::Modifiers::NONE,
					},
				],
				true,
			);
		}
		let (_, menu) = find_labels(vec![], true);
		assert!(
			menu.iter().any(|(t, _)| t == "Remove all reactions"),
			"moderator context menu must include Remove All Reactions: {menu:?}"
		);
		let remove_emoji_pos = menu
			.iter()
			.find(|(t, _)| t == "Remove Emoji Reactions")
			.expect("Remove Emoji Reactions")
			.1
			.center();
		let mut mod_action = None;
		for pressed in [true, false] {
			let (a, _) = find_labels(
				vec![
					egui::Event::PointerMoved(remove_emoji_pos),
					egui::Event::PointerButton {
						pos: remove_emoji_pos,
						button: egui::PointerButton::Primary,
						pressed,
						modifiers: egui::Modifiers::NONE,
					},
				],
				true,
			);
			if a.is_some() {
				mod_action = a;
			}
		}
		assert!(
			matches!(mod_action, Some(Action::RemoveEmoji(ref e)) if e.same(&burst_reaction.emoji))
		);
	}

	#[test]
	fn show_users_renders_unified_ordered_list_without_normal_super_tabs() {
		let mut state = test_support::demo_state();
		let channel = model::Id(22);
		state.selected = Some(channel);
		state.gateway_connected = true;
		state.auth = client_core::auth::AuthState::Authenticated;
		state.freshness = model::Freshness::Fresh;
		let mut message = test_support::message(501, channel);
		let fire = ReactionEmoji {
			id: None,
			name: Some("🔥".into()),
		};
		message.reactions = Some(vec![Reaction {
			emoji: fire.clone(),
			count: 3,
			count_details: model::ReactionCountDetails {
				normal: 2,
				burst: 1,
			},
			burst_colors: vec!["#ff66aa".into()],
			me: false,
			me_burst: false,
		}]);
		let base_author = message.author.clone();
		state.timeline.insert(message, false, false).unwrap();
		let requests = state.request_reaction_users(model::Id(501), fire.clone(), true);
		assert_eq!(requests.len(), 2);
		for command in requests {
			let client_core::Command::Reactions(client_core::reactions::Command::Users {
				burst,
				request,
				..
			}) = command
			else {
				panic!("expected reaction users command")
			};
			let mk_user = |id: u64, name: &str| {
				let mut u = base_author.clone();
				u.id = model::Id(id);
				u.name = name.into();
				u
			};
			let batch = if burst {
				vec![mk_user(20, "Nova")]
			} else {
				vec![mk_user(10, "Avery"), mk_user(30, "Sam")]
			};
			state
				.apply_reactions(client_core::reactions::Event::Users {
					channel,
					message: model::Id(501),
					emoji: fire.clone(),
					burst,
					request,
					result: Ok(batch),
				})
				.unwrap();
		}
		let ctx = egui::Context::default();
		crate::emoji::install(&ctx).unwrap();
		let mut avatars = crate::avatars::Avatars::default();
		let mut commands = Vec::new();
		let mut labels = Vec::new();
		for _ in 0..2 {
			labels.clear();
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(640.0, 480.0),
					)),
					..Default::default()
				},
				|ui| {
					show_users(ui.ctx(), &mut state, &mut avatars, &mut commands);
				},
			);
			for shape in &output.shapes {
				crate::test_ui::visual_text(&shape.shape, &mut labels);
			}
			output.drop_without_applying_deltas();
		}
		assert!(
			!labels
				.iter()
				.any(|(t, _)| t.starts_with("Normal (") || t.starts_with("Super (")),
			"Who Reacted modal must not render Normal/Super split tabs: {labels:?}"
		);
		let y_of = |needle: &str| {
			labels
				.iter()
				.find(|(t, _)| t == needle)
				.unwrap_or_else(|| panic!("missing reactor {needle:?} in {labels:?}"))
				.1
				.center()
				.y
		};
		assert!(y_of("Avery") < y_of("Nova") && y_of("Nova") < y_of("Sam"));
		assert!(
			!labels.iter().any(|(t, _)| t.contains('✦')),
			"Who Reacted modal must not render literal sparkle glyph: {labels:?}"
		);
		let mut badge_count = 0usize;
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(640.0, 480.0),
				)),
				..Default::default()
			},
			|ui| {
				show_users(ui.ctx(), &mut state, &mut avatars, &mut commands);
			},
		);
		for shape in &output.shapes {
			if let egui::Shape::Rect(rect_shape) = &shape.shape
				&& rect_shape.corner_radius == egui::CornerRadius::same(10)
				&& (rect_shape.rect.width() - 20.0).abs() < 0.5
				&& (rect_shape.rect.height() - 20.0).abs() < 0.5
			{
				badge_count += 1;
			}
		}
		output.drop_without_applying_deltas();
		assert!(
			badge_count >= 1,
			"Super reactor must display inline burst badge"
		);
	}

	#[test]
	fn reaction_pill_click_survives_scrollarea_drag_jitter_and_emoji_list_shift() {
		let ctx = egui::Context::default();
		crate::emoji::install(&ctx).unwrap();
		let mut avatars = crate::avatars::Avatars::default();
		let first = Reaction {
			emoji: ReactionEmoji {
				id: None,
				name: Some("👍".into()),
			},
			count: 2,
			count_details: Default::default(),
			burst_colors: Vec::new(),
			me: false,
			me_burst: false,
		};
		let target = Reaction {
			emoji: ReactionEmoji {
				id: None,
				name: Some("🔥".into()),
			},
			count: 7,
			count_details: Default::default(),
			burst_colors: Vec::new(),
			me: false,
			me_burst: false,
		};
		let mut render = |items: &[Reaction], events: Vec<egui::Event>| {
			let mut action = None;
			let mut labels = Vec::new();
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(360.0, 200.0),
					)),
					events,
					..Default::default()
				},
				|ui| {
					egui::ScrollArea::vertical()
						.scroll_source(egui::scroll_area::ScrollSource::ALL)
						.show(ui, |ui| {
							action = show(
								ui,
								Some(items),
								true,
								false,
								false,
								(&mut avatars, true),
								model::Id(42),
								None,
								|_, _| true,
							);
							ui.allocate_space(egui::vec2(320.0, 600.0));
						});
				},
			);
			for shape in &output.shapes {
				crate::test_ui::visual_text(&shape.shape, &mut labels);
			}
			output.drop_without_applying_deltas();
			(action, labels)
		};

		let both = vec![first, target.clone()];
		let (_, labels) = render(&both, vec![]);
		let pos = labels
			.iter()
			.find(|(t, _)| t.contains('7'))
			.expect("target pill")
			.1
			.center();

		// Press on second pill inside drag-to-scroll ScrollArea, jitter slightly, and release
		// after an earlier pill shifts out — per-emoji push_id + drag sense preserve the click.
		let _ = render(
			&both,
			vec![
				egui::Event::PointerMoved(pos),
				egui::Event::PointerButton {
					pos,
					button: egui::PointerButton::Primary,
					pressed: true,
					modifiers: egui::Modifiers::NONE,
				},
			],
		);
		let jitter = pos + egui::vec2(2.0, 2.0);
		let _ = render(&both, vec![egui::Event::PointerMoved(jitter)]);
		let (action, _) = render(
			&both,
			vec![
				egui::Event::PointerMoved(jitter),
				egui::Event::PointerButton {
					pos: jitter,
					button: egui::PointerButton::Primary,
					pressed: false,
					modifiers: egui::Modifiers::NONE,
				},
			],
		);
		assert_eq!(action, Some(Action::Toggle(target.emoji)));
	}

	#[test]
	fn show_users_wraps_many_reactions_without_expanding_dialog_or_breaking_counts() {
		let mut state = test_support::demo_state();
		let channel = model::Id(22);
		state.selected = Some(channel);
		state.gateway_connected = true;
		state.auth = client_core::auth::AuthState::Authenticated;
		state.freshness = model::Freshness::Fresh;
		let mut message = test_support::message(502, channel);
		let samples = [
			("💜", 505),
			("👎", 1458),
			("🔥", 872),
			("👍", 1318),
			("🎉", 393),
			("🚀", 58),
			("❤️", 100),
			("😂", 74),
			("👀", 40),
			("🤡", 267),
			("🐸", 181),
			("⭐", 178),
			("💯", 437),
			("😎", 37),
			("🙏", 251),
			("✨", 39),
			("❌", 255),
			("⚡", 40),
			("🐷", 87),
			("💎", 28),
		];
		let first_emoji = ReactionEmoji {
			id: None,
			name: Some(samples[0].0.into()),
		};
		message.reactions = Some(
			samples
				.iter()
				.map(|(name, count)| Reaction {
					emoji: ReactionEmoji {
						id: None,
						name: Some((*name).into()),
					},
					count: *count,
					count_details: model::ReactionCountDetails {
						normal: *count,
						burst: 0,
					},
					burst_colors: Vec::new(),
					me: false,
					me_burst: false,
				})
				.collect(),
		);
		state.timeline.insert(message, false, false).unwrap();
		let _ = state.request_reaction_users(model::Id(502), first_emoji, true);

		let ctx = egui::Context::default();
		crate::emoji::install(&ctx).unwrap();
		let mut avatars = crate::avatars::Avatars::default();
		let mut commands = Vec::new();
		let mut labels = Vec::new();
		for _ in 0..3 {
			labels.clear();
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(1280.0, 720.0),
					)),
					..Default::default()
				},
				|ui| {
					show_users(ui.ctx(), &mut state, &mut avatars, &mut commands);
				},
			);
			for shape in &output.shapes {
				crate::test_ui::visual_text(&shape.shape, &mut labels);
			}
			output.drop_without_applying_deltas();
		}

		let count_rects: Vec<_> = samples
			.iter()
			.map(|(_, count)| {
				let needle = count.to_string();
				labels
					.iter()
					.find(|(text, _)| text.trim() == needle || text.ends_with(&needle))
					.unwrap_or_else(|| panic!("missing reaction count {needle:?} in {labels:?}"))
					.1
			})
			.collect();
		let min_x = count_rects
			.iter()
			.map(|r| r.left())
			.fold(f32::INFINITY, f32::min);
		let max_x = count_rects
			.iter()
			.map(|r| r.right())
			.fold(f32::NEG_INFINITY, f32::max);
		assert!(
			max_x - min_x <= 560.0,
			"Reactions modal pill strip overflowed 560px width: span={:.1} ({min_x:.1}..{max_x:.1})",
			max_x - min_x
		);
		let distinct_rows: std::collections::BTreeSet<i32> = count_rects
			.iter()
			.map(|r| (r.center().y / 16.0).round() as i32)
			.collect();
		assert!(
			distinct_rows.len() >= 2,
			"20 reactions must wrap onto multiple rows inside 560px modal: rows={distinct_rows:?}"
		);
		for ((_, count), rect) in samples.iter().zip(&count_rects) {
			assert!(
				rect.height() < 24.0,
				"reaction count {count} wrapped vertically (height={:.1})",
				rect.height()
			);
		}
	}

	#[test]
	fn show_with_controls_wraps_many_reactions_within_container_width() {
		let ctx = egui::Context::default();
		crate::emoji::install(&ctx).unwrap();
		let mut avatars = crate::avatars::Avatars::default();
		let items: Vec<_> = [
			"💜", "👎", "🔥", "👍", "🎉", "🚀", "❤️", "😂", "👀", "🤡", "🐸", "⭐", "💯", "😎",
		]
		.iter()
		.enumerate()
		.map(|(idx, name)| Reaction {
			emoji: ReactionEmoji {
				id: None,
				name: Some((*name).into()),
			},
			count: 100 + idx as u32 * 37,
			count_details: Default::default(),
			burst_colors: Vec::new(),
			me: false,
			me_burst: false,
		})
		.collect();
		let mut labels = Vec::new();
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(360.0, 240.0),
				)),
				..Default::default()
			},
			|ui| {
				ui.set_max_width(340.0);
				let _ = show_with_controls(
					ui,
					Some(&items),
					true,
					false,
					false,
					(&mut avatars, true),
					model::Id(77),
					None,
					true,
					false,
					|_, _| true,
				);
			},
		);
		for shape in &output.shapes {
			crate::test_ui::visual_text(&shape.shape, &mut labels);
		}
		output.drop_without_applying_deltas();
		let rects: Vec<_> = items
			.iter()
			.map(|r| {
				let needle = r.count.to_string();
				labels
					.iter()
					.find(|(t, _)| t.trim() == needle || t.ends_with(&needle))
					.unwrap_or_else(|| panic!("missing count {needle:?} in {labels:?}"))
					.1
			})
			.collect();
		let max_x = rects.iter().map(|r| r.right()).fold(0.0_f32, f32::max);
		assert!(
			max_x <= 360.0,
			"chat reaction pills overflowed 360px container: max_x={max_x:.1}"
		);
		let rows: std::collections::BTreeSet<i32> = rects
			.iter()
			.map(|r| (r.center().y / 16.0).round() as i32)
			.collect();
		assert!(
			rows.len() >= 2,
			"14 chat reactions must wrap onto multiple rows within 340px: rows={rows:?}"
		);
		for (item, rect) in items.iter().zip(&rects) {
			assert!(
				rect.height() < 24.0,
				"chat reaction count {} wrapped vertically (height={:.1})",
				item.count,
				rect.height()
			);
		}
	}

	#[test]
	fn show_users_with_manage_permission_stays_compact_and_keeps_header_visible() {
		let mut state = test_support::demo_state();
		let channel = model::Id(20);
		let guild = model::Id(10);
		state.selected = Some(channel);
		state.gateway_connected = true;
		state.auth = client_core::auth::AuthState::Authenticated;
		state.freshness = model::Freshness::Fresh;
		state.permissions.guilds.insert(
			guild,
			model::permissions::Guild {
				id: guild,
				owner: Some(model::Id(1)),
				roles: Some(Vec::new()),
				member: Some(model::permissions::Member {
					roles: Vec::new(),
					timeout_until: None,
				}),
			},
		);
		state.permissions.channels.insert(
			channel,
			model::permissions::Channel {
				id: channel,
				guild,
				overwrites: Some(Vec::new()),
			},
		);
		state.permissions.clear_cache();
		let mut message = test_support::message(502, channel);
		let fire = ReactionEmoji {
			id: None,
			name: Some("🔥".into()),
		};
		message.reactions = Some(vec![Reaction {
			emoji: fire.clone(),
			count: 1,
			count_details: model::ReactionCountDetails {
				normal: 1,
				burst: 0,
			},
			burst_colors: Vec::new(),
			me: false,
			me_burst: false,
		}]);
		let mut reactor = message.author.clone();
		reactor.id = model::Id(42);
		reactor.name = "Avery".into();
		state.timeline.insert(message, false, false).unwrap();
		assert!(
			state.can_manage_reactions(channel, model::Id(502)),
			"guild owner must have MANAGE_MESSAGES permission for test setup"
		);
		let requests = state.request_reaction_users(model::Id(502), fire.clone(), true);
		for command in requests {
			let client_core::Command::Reactions(client_core::reactions::Command::Users {
				burst,
				request,
				..
			}) = command
			else {
				continue;
			};
			let batch = if burst {
				Vec::new()
			} else {
				vec![reactor.clone()]
			};
			state
				.apply_reactions(client_core::reactions::Event::Users {
					channel,
					message: model::Id(502),
					emoji: fire.clone(),
					burst,
					request,
					result: Ok(batch),
				})
				.unwrap();
		}
		let ctx = egui::Context::default();
		crate::emoji::install(&ctx).unwrap();
		let mut avatars = crate::avatars::Avatars::default();
		let mut commands = Vec::new();
		let mut labels = Vec::new();
		let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 760.0));
		for _ in 0..3 {
			labels.clear();
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(screen),
					..Default::default()
				},
				|ui| {
					show_users(ui.ctx(), &mut state, &mut avatars, &mut commands);
				},
			);
			for shape in &output.shapes {
				crate::test_ui::visual_text(&shape.shape, &mut labels);
			}
			output.drop_without_applying_deltas();
		}
		let rect_of = |needle: &str| {
			labels
				.iter()
				.find(|(t, _)| t == needle)
				.unwrap_or_else(|| panic!("missing {needle:?} in {labels:?}"))
				.1
		};
		let title = rect_of("Reactions");
		let remove_emoji = rect_of("Remove Emoji Reactions");
		let user_row = rect_of("Avery");
		let close = rect_of("Close");
		let remove_all = rect_of("Remove all reactions");
		for (name, rect) in [
			("Reactions", title),
			("Remove Emoji Reactions", remove_emoji),
			("Avery", user_row),
			("Close", close),
			("Remove all reactions", remove_all),
		] {
			assert!(
				rect.top() >= 0.0 && rect.bottom() <= screen.height(),
				"{name} was pushed off-screen ({rect:?}) in {screen:?}"
			);
		}
		assert!(title.bottom() < remove_emoji.top());
		assert!(remove_emoji.bottom() < user_row.top());
		assert!(user_row.bottom() < close.top());
		assert!(
			close.bottom() - title.top() < 520.0,
			"Who Reacted dialog exploded vertically (span={:.1}px)",
			close.bottom() - title.top()
		);
	}

	#[test]
	fn parse_burst_color_rejects_non_ascii_without_panicking() {
		assert_eq!(
			super::parse_burst_color("#f0a"),
			Some(egui::Color32::from_rgb(0xff, 0x00, 0xaa))
		);
		assert_eq!(
			super::parse_burst_color("#ff66aa"),
			Some(egui::Color32::from_rgb(0xff, 0x66, 0xaa))
		);
		for bad in ["#中", "#ééé", "#aé", "#😀😀"] {
			assert_eq!(super::parse_burst_color(bad), None, "{bad:?}");
		}
	}
}
