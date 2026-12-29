//! Native guide navigation for ordinary members. Chat tasks complete after an actual own message.
use crate::{avatars::Avatars, design, dialog, i18n};
use client_core::{Command, State};
use model::{Id, MemberSlot, User, member_guide::Action};

/// Resolve only resident users. Guild nicknames must belong to this Guide's guild.
fn known_author(state: &State, guild: Id, author: Id) -> Option<(&User, &str)> {
	if let Some(member) = state
		.members
		.as_ref()
		.filter(|list| list.guild == Some(guild))
		.and_then(|list| {
			list.slots.iter().flatten().find_map(|slot| match slot {
				MemberSlot::Person(member) if member.user.id == author => Some(member),
				_ => None,
			})
		}) {
		return Some((
			&member.user,
			member
				.nick
				.as_deref()
				.filter(|nick| !nick.is_empty())
				.unwrap_or_else(|| state.user_display_name(&member.user)),
		));
	}
	if state.server_admin.guild == Some(guild)
		&& let Some(member) = state
			.server_admin
			.members
			.as_ref()
			.and_then(|members| members.items.iter().find(|member| member.user.id == author))
	{
		return Some((
			&member.user,
			member
				.nick
				.as_deref()
				.filter(|nick| !nick.is_empty())
				.unwrap_or_else(|| state.user_display_name(&member.user)),
		));
	}
	let user = state
		.user
		.as_ref()
		.filter(|user| user.id == author)
		.or_else(|| state.known_profile(author).map(|profile| &profile.user))
		.or_else(|| state.friend(author))?;
	Some((user, state.user_display_name(user)))
}

fn welcome_authors(
	ui: &mut egui::Ui,
	state: &State,
	guild: Id,
	authors: &[Id],
	avatars: &mut Avatars,
) {
	if authors.is_empty() {
		return;
	}
	ui.label(i18n::translate("member-guide-welcomed-by"));
	ui.horizontal_wrapped(|ui| {
		for &author in authors.iter().take(10) {
			ui.push_id(author, |ui| {
				ui.horizontal(|ui| {
					if let Some((user, name)) = known_author(state, guild, author) {
						avatars.show_quiet(ui, user, 32.0, state.demo);
						ui.label(name);
					} else {
						let label = i18n::translate("member-guide-unknown-author");
						avatars.show_icon(ui, None, 32.0, state.demo, &label);
						ui.label(label).on_hover_text(author.to_string());
					}
				});
			});
		}
	});
}

fn render_guide_content(
	ui: &mut egui::Ui,
	state: &State,
	guild: Id,
	snapshot: Option<&model::member_guide::Snapshot>,
	avatars: &mut Avatars,
	visit: &mut Option<Id>,
) {
	if let Some(error) = state.member_guide.error {
		dialog::notice(ui, dialog::Level::Error, error);
	}
	if state.member_guide.pending {
		design::skeleton_rows(ui, 3, 64.0, true);
	}
	if let Some(snapshot) = snapshot {
		if !snapshot.guide.enabled {
			ui.label(i18n::translate("member-guide-unavailable"));
			return;
		}
		let colors = design::palette(ui);
		let welcome = snapshot.guide.message.replace(
			"[@username]",
			state.user.as_ref().map_or("member", |u| &u.name),
		);
		if let Some(hash) = &snapshot.guide.header {
			avatars.show_guide_header(ui, guild, hash, state.demo);
		}
		welcome_authors(ui, state, guild, &snapshot.guide.authors, avatars);
		ui.label(design::semibold(ui, &welcome, design::FONT_TITLE).color(colors.text_strong));
		design::section(ui, "community-new-member-actions", None);
		for action in &snapshot.guide.actions {
			ui.push_id(action.channel, |ui| {
				let can_view = state.can_view(action.channel);
				let done = snapshot.completed.contains(&action.channel);
				let card_id = ui.scope_id().with("guide-action");
				let rect_key = card_id.with("rect");
				let prev_rect = ui.data(|d| d.get_temp::<egui::Rect>(rect_key));
				let bg = prev_rect
					.filter(|r| can_view && ui.is_rect_visible(*r))
					.map(|r| ui.interact(r, card_id, egui::Sense::click()));
				let hot = bg
					.as_ref()
					.is_some_and(|r| ui.rect_contains_pointer(r.rect) || r.has_focus());
				let button_label = i18n::translate(if action.action == 1 {
					"member-guide-chat"
				} else {
					"member-guide-view"
				});
				let button_reserve = (ui
					.painter()
					.layout_no_wrap(
						button_label.clone(),
						egui::FontId::new(design::FONT_CAPTION, design::medium_family(ui.ctx())),
						colors.text,
					)
					.size()
					.x + 28.0)
					.max(60.0) + 12.0;
				let mut button_hit = false;
				let frame = egui::Frame::new()
					.fill(if hot {
						design::row_highlight(ui, colors.hover, 1.0)
					} else {
						colors.raised
					})
					.corner_radius(design::RADIUS_OVERLAY)
					.inner_margin(egui::Margin::same(12))
					.show(ui, |ui| {
						ui.set_width(ui.available_width());
						ui.horizontal(|ui| {
							ui.spacing_mut().item_spacing.x = 12.0;
							crate::community_admin::guide_icon(
								ui, avatars, action, false, state.demo,
							);
							let text_w = (ui.available_width() - button_reserve).max(40.0);
							ui.allocate_ui_with_layout(
								egui::vec2(text_w, 0.0),
								egui::Layout::top_down(egui::Align::Min),
								|ui| {
									ui.set_width(text_w);
									ui.spacing_mut().item_spacing.y = 2.0;
									ui.horizontal(|ui| {
										ui.spacing_mut().item_spacing.x = 6.0;
										if done {
											crate::icons::inline(
												ui,
												crate::icons::Icon::Check,
												14.0,
												colors.positive,
											);
										} else {
											let (dot_rect, _) = ui.allocate_exact_size(
												egui::Vec2::splat(14.0),
												egui::Sense::hover(),
											);
											ui.painter().circle_stroke(
												dot_rect.center(),
												5.5,
												egui::Stroke::new(1.5, colors.muted),
											);
										}
										ui.add(
											egui::Label::new(
												design::semibold(
													ui,
													&action.title,
													design::FONT_BODY,
												)
												.color(colors.text_strong),
											)
											.wrap(),
										);
									});
									if !action.description.is_empty() {
										ui.add(
											egui::Label::new(
												egui::RichText::new(&action.description)
													.size(design::FONT_CAPTION)
													.color(colors.muted),
											)
											.wrap(),
										);
									}
								},
							);
							ui.with_layout(
								egui::Layout::right_to_left(egui::Align::Center),
								|ui| {
									if design::compact_button_enabled(
										ui,
										can_view,
										&button_label,
										design::ButtonKind::Outline,
									)
									.clicked()
									{
										button_hit = true;
										*visit = Some(action.channel);
									}
								},
							);
						});
					});
				ui.data_mut(|d| d.insert_temp(rect_key, frame.response.rect));
				if let Some(bg) = bg {
					bg.widget_info(|| {
						egui::WidgetInfo::labeled(egui::Role::Button, can_view, &action.title)
					});
					design::focus_outline(ui, &bg, design::RADIUS_OVERLAY);
					if bg.clicked() && !button_hit {
						*visit = Some(action.channel);
					}
				}
			});
		}
		design::section(ui, "community-resource-channels", None);
		for resource in &snapshot.guide.resources {
			ui.push_id(resource.channel, |ui| {
				let can_view = state.can_view(resource.channel);
				let card_id = ui.scope_id().with("guide-resource");
				let rect_key = card_id.with("rect");
				let prev_rect = ui.data(|d| d.get_temp::<egui::Rect>(rect_key));
				let bg = prev_rect
					.filter(|r| can_view && ui.is_rect_visible(*r))
					.map(|r| ui.interact(r, card_id, egui::Sense::click()));
				let hot = bg
					.as_ref()
					.is_some_and(|r| ui.rect_contains_pointer(r.rect) || r.has_focus());
				let button_label = i18n::translate("member-guide-view");
				let button_reserve = (ui
					.painter()
					.layout_no_wrap(
						button_label.clone(),
						egui::FontId::new(design::FONT_CAPTION, design::medium_family(ui.ctx())),
						colors.text,
					)
					.size()
					.x + 28.0)
					.max(60.0) + 12.0;
				let mut button_hit = false;
				let frame = egui::Frame::new()
					.fill(if hot {
						design::row_highlight(ui, colors.hover, 1.0)
					} else {
						colors.raised
					})
					.corner_radius(design::RADIUS_OVERLAY)
					.inner_margin(egui::Margin::same(12))
					.show(ui, |ui| {
						ui.set_width(ui.available_width());
						ui.horizontal(|ui| {
							ui.spacing_mut().item_spacing.x = 12.0;
							crate::community_admin::guide_icon(
								ui, avatars, resource, true, state.demo,
							);
							let text_w = (ui.available_width() - button_reserve).max(40.0);
							ui.allocate_ui_with_layout(
								egui::vec2(text_w, 0.0),
								egui::Layout::top_down(egui::Align::Min),
								|ui| {
									ui.set_width(text_w);
									ui.spacing_mut().item_spacing.y = 2.0;
									ui.add(
										egui::Label::new(
											design::semibold(
												ui,
												&resource.title,
												design::FONT_BODY,
											)
											.color(colors.text_strong),
										)
										.wrap(),
									);
									if !resource.description.is_empty() {
										ui.add(
											egui::Label::new(
												egui::RichText::new(&resource.description)
													.size(design::FONT_CAPTION)
													.color(colors.muted),
											)
											.wrap(),
										);
									}
								},
							);
							ui.with_layout(
								egui::Layout::right_to_left(egui::Align::Center),
								|ui| {
									if design::compact_button_enabled(
										ui,
										can_view,
										&button_label,
										design::ButtonKind::Outline,
									)
									.clicked()
									{
										button_hit = true;
										*visit = Some(resource.channel);
									}
								},
							);
						});
					});
				ui.data_mut(|d| d.insert_temp(rect_key, frame.response.rect));
				if let Some(bg) = bg {
					bg.widget_info(|| {
						egui::WidgetInfo::labeled(egui::Role::Button, can_view, &resource.title)
					});
					design::focus_outline(ui, &bg, design::RADIUS_OVERLAY);
					if bg.clicked() && !button_hit {
						*visit = Some(resource.channel);
					}
				}
			});
		}
	} else if !state.member_guide.pending {
		ui.label(i18n::translate("member-guide-unavailable"));
	}
}

/// Render the Server Guide inline inside the main content pane when opened for the active server.
pub(super) fn show_inline(
	ui: &mut egui::Ui,
	state: &mut State,
	avatars: &mut Avatars,
	commands: &mut Vec<Command>,
) {
	if let Some(command) = state.continue_member_guide() {
		commands.push(command);
	}
	if !state.member_guide.open {
		return;
	}
	let Some(guild) = state.member_guide.guild else {
		return;
	};
	let name = state
		.guild(guild)
		.map_or_else(String::new, |g| g.name.clone());
	let snapshot = state.member_guide.snapshot.clone();
	let mut visit = None;
	let mut close = false;
	let mut reload = false;
	let available = ui.available_rect_before_wrap();
	ui.set_min_size(available.size());
	let margin = if available.width() < 500.0 {
		16.0
	} else {
		28.0
	};
	let width = (available.width() - margin * 2.0).clamp(120.0, 960.0);
	let rect = egui::Rect::from_min_max(
		egui::pos2(available.center().x - width * 0.5, available.top() + 20.0),
		egui::pos2(
			available.center().x + width * 0.5,
			available.bottom() - 12.0,
		),
	);
	ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
		ui.horizontal_top(|ui| {
			ui.spacing_mut().item_spacing.x = 8.0;
			if crate::icons::button(
				ui,
				crate::icons::Icon::ArrowLeft,
				32.0,
				&i18n::translate("browse-channels-back"),
			)
			.clicked()
			{
				close = true;
			}
			ui.allocate_ui(egui::vec2(ui.available_width().max(40.0), 0.0), |ui| {
				design::page_header(
					ui,
					"community-guide",
					(!name.is_empty()).then_some(name.as_str()),
					|ui| {
						if design::compact_button_enabled(
							ui,
							!state.member_guide.pending,
							&i18n::translate("community-reload"),
							design::ButtonKind::Outline,
						)
						.clicked()
						{
							reload = true;
						}
					},
				);
			});
		});
		ui.add_space(8.0);
		ui.separator();
		ui.add_space(8.0);
		egui::ScrollArea::vertical()
			.id_salt(("member-server-guide-inline", guild.0))
			.auto_shrink([false, false])
			.show(ui, |ui| {
				ui.spacing_mut().item_spacing.y = 8.0;
				render_guide_content(ui, state, guild, snapshot.as_ref(), avatars, &mut visit);
			});
	});
	if reload && let Some(command) = state.request_member_guide(Action::Load) {
		commands.push(command);
	}
	if let Some(channel) = visit
		&& let Some(command) = state.visit_server_guide_channel(channel)
	{
		commands.push(command);
	}
	if !close
		&& !ui.ctx().egui_wants_keyboard_input()
		&& ui.ctx().memory(|memory| memory.top_modal_layer().is_none())
		&& !egui::Popup::is_any_open(ui.ctx())
		&& ui
			.ctx()
			.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
	{
		close = true;
	}
	if close {
		state.close_server_guide();
	}
}

pub(super) fn show(
	ctx: &egui::Context,
	state: &mut State,
	avatars: &mut Avatars,
	commands: &mut Vec<Command>,
) {
	if let Some(command) = state.continue_member_guide() {
		commands.push(command);
	}
	if !state.member_guide.open {
		return;
	}
	let Some(guild) = state.member_guide.guild else {
		return;
	};
	let name = state
		.guild(guild)
		.map_or_else(String::new, |g| g.name.clone());
	let snapshot = state.member_guide.snapshot.clone();
	let mut visit = None;
	let mut close = false;
	let mut reload = false;
	let response = dialog::Dialog::new("member-server-guide", i18n::translate("community-guide"))
		.subtitle(name)
		.width(680.0)
		.show(ctx, |d| {
			d.scroll(190.0, |ui| {
				render_guide_content(ui, state, guild, snapshot.as_ref(), avatars, &mut visit);
			});
			d.footer(|ui| {
				close =
					dialog::action(ui, "onboarding-show-close", dialog::Action::Neutral).clicked();
				reload = design::compact_button_enabled(
					ui,
					!state.member_guide.pending,
					&i18n::translate("community-reload"),
					design::ButtonKind::Outline,
				)
				.clicked();
			});
		});
	if reload && let Some(command) = state.request_member_guide(Action::Load) {
		commands.push(command);
	}
	if let Some(channel) = visit
		&& let Some(command) = state.visit_server_guide_channel(channel)
	{
		commands.push(command);
	}
	if close || response.close {
		state.close_server_guide();
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn member_list(user: User, guild: Id, nick: Option<&str>) -> model::MemberList {
		model::MemberList {
			server_member_count: None,
			missing_identity: vec![],
			guild: Some(guild),
			channel: Id(20),
			request: 0,
			start: 0,
			slots: vec![Some(MemberSlot::Person(model::Member {
				user,
				nick: nick.map(str::to_owned),
				roles: vec![],
				status: None,
				custom_status: None,
				custom_status_emoji: None,
				activities: vec![],
				clients: Default::default(),
			}))],
			total: 1,
			lazy: false,
			freshness: model::Freshness::Fresh,
			groups: vec![],
			ranges: vec![],
		}
	}

	#[test]
	fn welcome_authors_use_resident_guild_names_without_cross_guild_nicknames() {
		let mut state = test_support::demo_state();
		let own = state.user.as_ref().unwrap().clone();
		assert_eq!(known_author(&state, Id(10), own.id).unwrap().1, own.name);
		let mut author = own.clone();
		author.id = Id(999999);
		author.name = "Known welcome author".into();
		author.avatar = Some("a".repeat(32));
		state.members = Some(member_list(author.clone(), Id(10), Some("Guild host")));
		let (user, name) = known_author(&state, Id(10), author.id).unwrap();
		assert_eq!(name, "Guild host");
		assert_eq!(user.avatar, author.avatar);
		assert!(known_author(&state, Id(11), author.id).is_none());
		state.members.as_mut().unwrap().slots[0] = Some(MemberSlot::Person(model::Member {
			user: author.clone(),
			nick: Some(String::new()),
			roles: vec![],
			status: None,
			custom_status: None,
			custom_status_emoji: None,
			activities: vec![],
			clients: Default::default(),
		}));
		assert_eq!(
			known_author(&state, Id(10), author.id).unwrap().1,
			author.name
		);
		state.members = None;
		state.server_admin.guild = Some(Id(10));
		state.server_admin.members = Some(model::server_admin::Members {
			items: vec![model::server_admin::Member {
				user: author.clone(),
				nick: Some("Administration host".into()),
				roles: vec![],
				joined_at: None,
				join_source: None,
				invite_code: None,
				flags: None,
				unusual_dm_until: None,
				timeout_until: None,
			}],
			..Default::default()
		});
		assert_eq!(
			known_author(&state, Id(10), author.id).unwrap().1,
			"Administration host"
		);
		assert!(known_author(&state, Id(11), author.id).is_none());
	}

	#[test]
	fn guide_unknown_authors_render_without_user_fetches_or_mutations() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut state = test_support::demo_state();
		let own = state.user.as_ref().unwrap().id;
		state.member_guide.guild = Some(Id(10));
		state.member_guide.open = true;
		state.member_guide.snapshot = Some(model::member_guide::Snapshot {
			guild: Id(10),
			user: own,
			guide: model::community_admin::Guide {
				enabled: true,
				message: "Welcome, [@username]".into(),
				authors: vec![own, Id(999999)],
				..Default::default()
			},
			completed: vec![],
			header_known: false,
		});
		let mut avatars = Avatars::default();
		let mut commands = vec![];
		for _ in 0..2 {
			ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(1000.0, 900.0),
					)),
					..Default::default()
				},
				|ui| show(ui.ctx(), &mut state, &mut avatars, &mut commands),
			)
			.drop_without_applying_deltas();
		}
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(1000.0, 900.0),
				)),
				..Default::default()
			},
			|ui| show(ui.ctx(), &mut state, &mut avatars, &mut commands),
		);
		fn text(shape: &egui::Shape, labels: &mut Vec<String>) {
			match shape {
				egui::Shape::Text(text) => labels.push(text.galley.job.text.clone()),
				egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| text(shape, labels)),
				_ => {}
			}
		}
		let mut labels = vec![];
		for shape in &output.shapes {
			text(&shape.shape, &mut labels);
		}
		assert!(
			labels
				.iter()
				.any(|label| label == &state.user.as_ref().unwrap().name)
		);
		assert!(
			labels
				.iter()
				.any(|label| label == &i18n::translate("member-guide-unknown-author"))
		);
		assert!(commands.is_empty());
		assert!(avatars.take_requests().is_empty());
		assert!(known_author(&state, Id(10), Id(999999)).is_none());
		output.drop_without_applying_deltas();
	}
}
