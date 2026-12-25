//! Native navigation, member, account and channel panels.
use super::{
	Command, Freshness, Id, MessagingUi, RichText, State, account_badge, account_menu, design,
	header_search_button, i18n, icons, mentions, name_styles, profiles, shortcuts,
	thread_member_rows, user_menu,
};

fn title_bar_side_slots(
	strip: egui::Rect,
	traffic_light_inset: f32,
	right_inset: f32,
) -> (egui::Rect, egui::Rect) {
	let left_min = (strip.left() + traffic_light_inset + 8.0).min(strip.right());
	let left_max = (left_min + 60.0).min(strip.right()).max(left_min);
	let right_max = (strip.right() - right_inset).max(left_max);
	let right_min = (left_max + 8.0).min(right_max);
	(
		egui::Rect::from_min_max(
			egui::pos2(left_min, strip.top()),
			egui::pos2(left_max, strip.bottom()),
		),
		egui::Rect::from_min_max(
			egui::pos2(right_min, strip.top()),
			egui::pos2(right_max, strip.bottom()),
		),
	)
}

fn title_bar_title_slot(
	strip: egui::Rect,
	left_used_right: f32,
	right_used_left: f32,
	desired_width: f32,
) -> egui::Rect {
	let gap_min = (left_used_right + 10.0).min(strip.right());
	let gap_max = (right_used_left - 10.0).max(gap_min);
	let width = desired_width.clamp(0.0, (gap_max - gap_min).max(0.0));
	let left = (strip.center().x - width * 0.5).clamp(gap_min, (gap_max - width).max(gap_min));
	egui::Rect::from_min_max(
		egui::pos2(left, strip.top()),
		egui::pos2(left + width, strip.bottom()),
	)
}

impl MessagingUi {
	/// Window title strip: traffic-light inset, centred context title and session state.
	pub(super) fn title_bar(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
		title: &str,
	) {
		let colors = design::palette(ui);
		egui::Panel::top("title-bar")
			.exact_size(design::TITLE_BAR_HEIGHT)
			.show_separator_line(false)
			.frame(egui::Frame::new().fill(design::section_surface(
				ui,
				design::window_palette(ui).base,
				design::ImageSection::TopBar,
			)))
			.show(ui, |ui| {
				// Caption text belongs to the window drag region, not text selection.
				ui.style_mut().interaction.selectable_labels = false;
				let rect = ui.max_rect();
				design::window_drag(ui, rect);
				let right_inset = if design::WINDOW_CONTROLS_WIDTH > 0.0 {
					0.0
				} else {
					12.0
				};
				let (left_slot, right_slot) =
					title_bar_side_slots(rect, design::TRAFFIC_LIGHT_INSET, right_inset);
				let mut left_used_right = left_slot.left();
				ui.scope_builder(
					egui::UiBuilder::new()
						.max_rect(left_slot)
						.layout(egui::Layout::left_to_right(egui::Align::Center)),
					|ui| {
						ui.set_clip_rect(ui.clip_rect().intersect(left_slot));
						ui.spacing_mut().item_spacing.x = 4.0;
						let back = ui
							.add_enabled_ui(
								self.settings.open
									|| self.server_settings.is_open()
									|| state.can_return_from_reply()
									|| state.trail.can_go_back(),
								|ui| {
									icons::button(
										ui,
										icons::Icon::ArrowLeft,
										28.0,
										&self.language.text("menu-back"),
									)
								},
							)
							.inner;
						left_used_right = left_used_right.max(back.rect.right());
						if back.clicked() {
							self.navigate_history(state, commands, true);
						}
						let forward = ui
							.add_enabled_ui(
								!self.settings.open
									&& !self.server_settings.is_open()
									&& state.trail.can_go_forward(),
								|ui| {
									icons::button(
										ui,
										icons::Icon::ArrowRight,
										28.0,
										&self.language.text("navigation-forward"),
									)
								},
							)
							.inner;
						left_used_right = left_used_right.max(forward.rect.right());
						if forward.clicked() {
							self.navigate_history(state, commands, false);
						}
					},
				);

				let mut right_used_left = right_slot.right();
				ui.scope_builder(
					egui::UiBuilder::new()
						.max_rect(right_slot)
						.layout(egui::Layout::right_to_left(egui::Align::Center)),
					|ui| {
						ui.set_clip_rect(ui.clip_rect().intersect(right_slot));
						design::window_controls(ui);
						if design::WINDOW_CONTROLS_WIDTH > 0.0 {
							right_used_left = right_used_left
								.min(right_slot.right() - design::WINDOW_CONTROLS_WIDTH);
						}
						ui.spacing_mut().item_spacing.x = 4.0;
						self.inbox_icon_pair(ui, state, commands, 28.0);
						for &(icon_rect, _) in self.inbox_icons.iter().flatten() {
							right_used_left = right_used_left.min(icon_rect.left());
						}
						ui.add_space(4.0);
						ui.spacing_mut().item_spacing.x = 10.0;
						if self.updates.available || self.updates.ready {
							let (label_key, icon) = if self.updates.ready {
								(
									"updates-shows-update-banner-restart-to-update",
									icons::Icon::Reload,
								)
							} else if self.updates.busy {
								(
									"updates-shows-update-banner-updating",
									icons::Icon::Download,
								)
							} else {
								(
									"updates-shows-update-banner-update-available",
									icons::Icon::Download,
								)
							};
							let label = crate::i18n::translate(label_key);
							let font = egui::FontId::new(12.0, design::medium_family(ui.ctx()));
							let galley =
								ui.painter()
									.layout_no_wrap(label.clone(), font, colors.accent);
							let icon_size = 13.0;
							let gap = 5.0;
							let pad = egui::vec2(6.0, 2.0);
							let full_width = galley.size().x + icon_size + gap + pad.x * 2.0;
							let compact =
								rect.width() < 720.0 || ui.available_width() < full_width + 96.0;
							let size = if compact {
								egui::vec2(icon_size + pad.x * 2.0 + 2.0, 22.0)
							} else {
								egui::vec2(full_width, galley.size().y.max(icon_size) + pad.y * 2.0)
							};
							let (pill_rect, response) =
								ui.allocate_exact_size(size, egui::Sense::click());
							right_used_left = right_used_left.min(pill_rect.left());
							response.widget_info(|| {
								egui::WidgetInfo::labeled(
									egui::Role::Button,
									ui.is_enabled(),
									&label,
								)
							});
							ui.painter().rect_filled(
								pill_rect,
								255,
								colors.accent.gamma_multiply(
									if response.hovered() || response.has_focus() {
										0.24
									} else {
										0.16
									},
								),
							);
							if compact {
								let icon_rect = egui::Rect::from_center_size(
									pill_rect.center(),
									egui::Vec2::splat(icon_size),
								);
								icons::paint(ui.painter(), icon, icon_rect, colors.accent);
							} else {
								let icon_rect = egui::Rect::from_center_size(
									egui::pos2(
										pill_rect.left() + pad.x + icon_size / 2.0,
										pill_rect.center().y,
									),
									egui::Vec2::splat(icon_size),
								);
								icons::paint(ui.painter(), icon, icon_rect, colors.accent);
								ui.painter().galley(
									egui::pos2(
										icon_rect.right() + gap,
										pill_rect.center().y - galley.size().y / 2.0,
									),
									galley,
									colors.accent,
								);
							}
							design::focus_outline(ui, &response, 11);
							let status = crate::i18n::translate_if_key(&self.updates.status);
							let hover_text = if compact && !status.is_empty() {
								format!("{label} · {status}")
							} else if compact {
								label
							} else {
								status
							};
							if response.on_hover_text(hover_text).clicked() {
								self.open_update_settings();
							}
						} else if rect.width() >= 920.0
							&& let Some(badge) = design::build_badge(ui, self.build)
						{
							right_used_left = right_used_left.min(badge.rect.left() - 3.0);
						}
						if state.demo
							&& !self.updates.available
							&& !self.updates.ready
							&& rect.width() >= 760.0
						{
							let demo_badge = egui::Frame::new()
								.stroke(egui::Stroke::new(1.0, colors.border))
								.corner_radius(10)
								.inner_margin(egui::Margin::symmetric(8, 3))
								.show(ui, |ui| {
									ui.label(
										design::semibold(
											ui,
											crate::i18n::translate("lib-title-bar-offline-preview"),
											10.0,
										)
										.color(colors.muted),
									);
								})
								.response;
							right_used_left = right_used_left.min(demo_badge.rect.left());
							demo_badge.on_hover_text(crate::i18n::translate(
								"lib-title-bar-synthetic-data-no-network-or-local-storage",
							));
						}
						if !state.demo
							&& state.auth != client_core::auth::AuthState::Authenticated
							&& ui.available_width() >= 48.0
						{
							let sign_in = design::text_action(ui, "lib-title-bar-sign-in-again");
							right_used_left = right_used_left.min(sign_in.rect.left());
							if sign_in.clicked() {
								self.reconnect_requested = true;
							}
						}
					},
				);

				let title_rich = design::semibold(ui, title, 13.0).color(colors.text);
				let natural_width = egui::WidgetText::from(title_rich.clone())
					.into_galley(
						ui,
						Some(egui::TextWrapMode::Extend),
						f32::INFINITY,
						egui::FontSelection::Default,
					)
					.size()
					.x + 2.0;
				let title_rect = title_bar_title_slot(
					rect,
					left_used_right,
					right_used_left,
					natural_width.ceil(),
				);
				if title_rect.width() >= 20.0 {
					ui.scope_builder(
						egui::UiBuilder::new().max_rect(title_rect).layout(
							egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
						),
						|ui| {
							ui.set_clip_rect(ui.clip_rect().intersect(title_rect));
							design::truncated_label(ui, title_rich);
						},
					);
				}
			});
	}
	pub(super) fn guild_member_view_channel(&self, state: &State) -> Option<Id> {
		let (generation, guild, channel) = self.guild_members_view?;
		(generation == state.generation
			&& self.guild == Some(guild)
			&& state.selected == Some(channel)
			&& state.guild(guild).is_some()
			&& state.can_view(channel)
			&& state
				.channel(channel)
				.is_some_and(|entry| entry.guild == Some(guild) && entry.supports_text()))
		.then_some(channel)
	}

	pub(super) fn member_view_summary(state: &State, channel: Id, complete: Option<u16>) -> String {
		let name = state
			.channel(channel)
			.map_or("", |entry| entry.name.as_str());
		if let Some(count) = complete {
			crate::i18n::translate_args(
				"sidebar-full-server-roster",
				&[("channel", name), ("count", &count.to_string())],
			)
		} else {
			crate::i18n::translate_args("sidebar-members-scope", &[("channel", name)])
		}
	}

	pub(super) fn load_full_roster_action(
		ui: &mut egui::Ui,
		state: &mut State,
		channel: Id,
		commands: &mut Vec<Command>,
	) {
		let wait = state.full_roster_wait(channel);
		if let Some(wait) = wait
			&& !wait.is_zero()
		{
			ui.ctx().request_repaint_after(wait);
			ui.horizontal_wrapped(|ui| {
				ui.add(design::Busy::new());
				ui.label(crate::i18n::translate("sidebar-full-roster-loading"));
			});
			return;
		}
		if wait.is_some() {
			design::hint(ui, "sidebar-full-roster-incomplete");
		}
		if state.can_load_full_server_roster(channel)
			&& design::text_action(
				ui,
				if wait.is_some() {
					"sidebar-full-roster-retry"
				} else {
					"sidebar-load-full-roster"
				},
			)
			.clicked()
			&& let Some(command) = state.load_full_server_roster(channel)
		{
			commands.push(command);
		}
	}

	pub(super) fn member_rows(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		let colors = design::palette(ui);
		let language = self.language;
		let cached = state.members_cached();
		let Some(list) = state
			.members
			.as_ref()
			.filter(|list| Some(list.channel) == state.selected)
		else {
			ui.add_space(8.0);
			ui.label(
				RichText::new(language.text("choose-conversation-people")).color(colors.muted),
			);
			return;
		};
		let has_entry = list.slots.iter().any(|slot| slot.is_some()) || cached;
		if list.guild.is_none()
			&& state
				.channel(list.channel)
				.is_some_and(|channel| channel.kind == 3)
			&& (list.freshness == Freshness::Fresh || has_entry)
		{
			let text = format!("{} — {}", language.text("members-heading"), list.total);
			egui::Frame::new()
				.inner_margin(egui::Margin::same(8))
				.show(ui, |ui| {
					design::truncated_label(
						ui,
						design::medium(ui, &text, 12.0).color(colors.muted),
					);
				});
		}
		if !has_entry {
			ui.add_space(8.0);
			if list.freshness != Freshness::Fresh {
				let text = if list.freshness == Freshness::Unavailable {
					language.text("people-unavailable")
				} else {
					language.text("loading-people")
				};
				ui.label(RichText::new(text).small().color(colors.muted));
			} else {
				ui.label(
					RichText::new(language.text("no-people"))
						.small()
						.color(colors.muted),
				);
			}
		}
		// Thread snapshots contain people only; paged channel lists supply their own headers.
		let thread_rows = (!list.lazy
			&& state
				.channel(list.channel)
				.is_some_and(|channel| matches!(channel.kind, 10..=12)))
		.then(|| thread_member_rows(state, list));
		let channel = list.channel;
		let lazy = list.lazy;
		let start = list.start;
		let guild = list.guild;
		let complete_roster = state.complete_server_roster(channel).is_some();
		let voice_users = profiles::voice_users(state);
		let guild_or_channel = guild.unwrap_or(channel);
		let member_key = (state.generation, guild_or_channel, list.request);
		let reset_scroll = self.member_extent.is_none_or(|(key, _)| key != member_key);
		if reset_scroll {
			self.member_extent = Some((member_key, 100));
			self.member_filter.clear();
		}
		if has_entry {
			egui::Frame::new()
				.inner_margin(egui::Margin {
					left: 8,
					right: 8,
					top: 6,
					bottom: 6,
				})
				.show(ui, |ui| {
					design::search_input(
						ui,
						("member-list-filter", guild_or_channel),
						&mut self.member_filter,
						"server-roles-members-search-members",
					);
				});
		}
		let filter_query = self.member_filter.trim().to_lowercase();
		let filtered_slots: Option<Vec<&model::MemberSlot>> =
			(!filter_query.is_empty()).then(|| {
				let mut seen = std::collections::BTreeSet::new();
				let mut matches = Vec::new();
				let mut accept = |slot: &model::MemberSlot| -> bool {
					let model::MemberSlot::Person(member) = slot else {
						return false;
					};
					if !seen.insert(member.user.id) {
						return false;
					}
					let nick = state
						.member_nickname(channel, member.user.id)
						.unwrap_or(member.nick.as_deref());
					let display = state.user_display_name(&member.user);
					nick.is_some_and(|n| n.to_lowercase().contains(&filter_query))
						|| display.to_lowercase().contains(&filter_query)
						|| member.user.name.to_lowercase().contains(&filter_query)
						|| member
							.user
							.username
							.as_deref()
							.is_some_and(|u| u.to_lowercase().contains(&filter_query))
				};
				if complete_roster {
					for slot in list.slots.iter().flatten() {
						if accept(slot) {
							matches.push(slot);
						}
					}
				} else if lazy {
					let scan = self
						.member_extent
						.unwrap()
						.1
						.min(list.total.min(250_000) as usize);
					for index in 0..scan {
						if let Some(slot) = state.member_slot(index).or_else(|| {
							(index >= start)
								.then(|| list.slots.get(index - start).and_then(Option::as_ref))
								.flatten()
						}) && accept(slot)
						{
							matches.push(slot);
						}
					}
				} else if let Some(rows) = &thread_rows {
					for (slot, _) in rows {
						let slot = slot.as_ref();
						if accept(slot) {
							matches.push(slot);
						}
					}
				} else {
					for slot in list.slots.iter().flatten() {
						if accept(slot) {
							matches.push(slot);
						}
					}
				}
				matches
			});
		if let Some(matches) = &filtered_slots
			&& matches.is_empty()
		{
			egui::Frame::new()
				.inner_margin(egui::Margin::symmetric(12, 8))
				.show(ui, |ui| {
					ui.label(
						RichText::new(crate::i18n::translate(
							"search-filters-user-picker-no-matching-users",
						))
						.small()
						.color(colors.muted),
					);
				});
			return;
		}
		let total = list.total.min(250_000) as usize;
		let row_count = if let Some(matches) = &filtered_slots {
			matches.len()
		} else if lazy {
			self.member_extent.unwrap().1.min(total)
		} else {
			thread_rows.as_ref().map_or(list.slots.len(), Vec::len)
		};
		let row_spacing = ui.spacing().item_spacing.y;
		ui.spacing_mut().item_spacing.y = 0.0;
		let mut visible = 0usize..0;
		let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
		if reset_scroll {
			area = area.vertical_scroll_offset(0.0);
		}
		let output = self
			.scroll
			.attach(ui, ("people", guild_or_channel, list.request), area)
			.show_rows(ui, 42.0, row_count, |ui, range| {
				visible = range.clone();
				for index in range {
					let slot = if let Some(matches) = &filtered_slots {
						matches.get(index).copied()
					} else if complete_roster {
						list.slots.get(index).and_then(Option::as_ref)
					} else if lazy {
						state.member_slot(index).or_else(|| {
							if index >= start {
								list.slots.get(index - start).and_then(|slot| slot.as_ref())
							} else {
								None
							}
						})
					} else if let Some(rows) = &thread_rows {
						rows.get(index).map(|row| row.0.as_ref())
					} else {
						list.slots.get(index).and_then(|s| s.as_ref())
					};
					match slot {
						Some(model::MemberSlot::Group(id)) => {
							let name = match id.as_str() {
								"online" => language.text("status-online"),
								"offline" => language.text("status-offline"),
								_ => {
									let role = id.parse::<u64>().ok().and_then(|role_id| {
										guild.and_then(|guild| {
											state.guild_roles(guild).and_then(|roles| {
												roles.iter().find(|role| role.id == Id(role_id))
											})
										})
									});
									match role {
										Some(role) if !role.name.is_empty() => role.name.clone(),
										_ => language.text("role"),
									}
								}
							};
							let text = list
								.groups
								.iter()
								.find(|(group_id, _)| group_id == id)
								.map(|(_, count)| *count)
								.or_else(|| thread_rows.as_ref().and_then(|rows| rows[index].1))
								.map(|count| format!("{name} - {count}"))
								.unwrap_or(name);
							let (rect, _) = ui.allocate_exact_size(
								egui::vec2(ui.available_width(), 42.0),
								egui::Sense::hover(),
							);
							let mut header = ui.new_child(
								egui::UiBuilder::new()
									.max_rect(egui::Rect::from_min_max(
										rect.left_top() + egui::vec2(8.0, 16.0),
										rect.right_bottom() - egui::vec2(8.0, 0.0),
									))
									.layout(egui::Layout::left_to_right(egui::Align::Center)),
							);
							let galley = crate::role_names::galley(
								&header,
								&text,
								egui::FontId::new(12.0, design::semibold_family(ui.ctx())),
								// Group headers stay neutral; role colours belong to names.
								None,
								colors.sidebar,
								colors.muted,
								header.available_width(),
							);
							let elided = galley.elided;
							let label = header.add(egui::Label::new(galley).truncate());
							if elided {
								label.on_hover_text(&text);
							}
						}
						Some(model::MemberSlot::Person(member)) => {
							let name = state
								.member_nickname(channel, member.user.id)
								.unwrap_or(member.nick.as_deref())
								.filter(|nick| !nick.is_empty())
								.unwrap_or_else(|| state.user_display_name(&member.user));
							let (status, custom, activities, clients) =
								profiles::member_presence(state, member, guild);
							let subtitle = profiles::subtitle(custom, activities);
							let in_voice = voice_users.contains(&member.user.id);
							let voice_label = in_voice.then(|| language.text("member-in-voice"));
							let online =
								status.is_some_and(|s| matches!(s, "online" | "idle" | "dnd"));
							let (rect, response) = ui.allocate_exact_size(
								egui::vec2(ui.available_width(), 42.0),
								egui::Sense::click(),
							);
							response.widget_info(|| {
								egui::WidgetInfo::labeled(
									egui::Role::Button,
									true,
									format!(
										"{name}, {}{}{}",
										status.map_or_else(
											|| crate::i18n::translate(
												"friends-presence-unavailable"
											),
											profiles::presence_label,
										),
										subtitle
											.as_ref()
											.map_or_else(String::new, |text| format!(", {text}")),
										voice_label
											.as_ref()
											.map_or_else(String::new, |text| format!(", {text}"))
									),
								)
							});
							let row = rect.shrink2(egui::vec2(0.0, 1.0));
							let focused = response.hovered() || response.has_focus();
							if focused {
								ui.painter().rect_filled(
									row,
									design::RADIUS_CONTROL,
									design::row_highlight(ui, colors.hover, 1.0),
								);
							}
							design::focus_outline(ui, &response, design::RADIUS_CONTROL);
							self.avatars.paint_nameplate(
								ui,
								&member.user,
								row,
								design::RADIUS_CONTROL,
								focused,
								!online,
								state.demo,
							);
							let mut inner = ui.new_child(
								egui::UiBuilder::new()
									.max_rect(row.shrink2(egui::vec2(8.0, 4.0)))
									.layout(egui::Layout::left_to_right(egui::Align::Center)),
							);
							inner.spacing_mut().item_spacing.x = 12.0;
							let animate_avatar = ui.rect_contains_pointer(rect);
							let ring_bg = if focused {
								colors.hover
							} else {
								colors.sidebar
							};
							inner.push_id(member.user.id.0, |ui| {
								let avatar = self
									.avatars
									.with_avatar_animation(animate_avatar, |avatars| {
										avatars.show(ui, &member.user, 32.0, state.demo)
									});
								user_menu::show(
									&avatar,
									state,
									&member.user,
									&mut self.profile,
									&mut self.user_action,
								);
								if let Some(status) = status {
									profiles::presence_badge(
										ui,
										avatar.rect,
										status,
										clients,
										ring_bg,
									);
								}
								let role_ids = state.display_member_role_ids(channel, member);
								// Missing presence is not evidence that guild role assignments were removed.
								let role_colors = (online || status.is_none())
									.then(|| {
										guild.and_then(|guild| {
											state
												.roles_for_display(guild, role_ids)
												.1
												.map(|role| role.colors())
										})
									})
									.flatten();
								let text_color = if online { colors.text } else { colors.muted };
								let icon_role = guild
									.and_then(|guild| state.guild_roles(guild))
									.and_then(|roles| mentions::member_icon_role(roles, role_ids));
								let show_name =
									|ui: &mut egui::Ui, avatars: &mut crate::avatars::Avatars| {
										ui.allocate_ui_with_layout(
											egui::vec2(ui.available_width(), 18.0),
											egui::Layout::left_to_right(egui::Align::Center),
											|ui| {
												ui.spacing_mut().item_spacing.x = 5.0;
												let server_tag =
													member.user.primary_guild.as_deref();
												let trailing =
													profiles::server_tag_width(ui, server_tag)
														+ if server_tag.is_some() {
															5.0
														} else {
															0.0
														} + if icon_role.is_some() {
														21.0
													} else {
														0.0
													};
												crate::name_styles::in_row(
													response.contains_pointer()
														|| response.has_focus(),
													|| {
														account_badge::name(
															ui,
															&member.user,
															name,
															15.0,
															(
																text_color,
																role_colors,
																if response.hovered()
																	|| response.has_focus()
																{
																	colors.hover
																} else {
																	colors.sidebar
																},
															),
															egui::Sense::hover(),
															trailing,
														)
													},
												);
												if let Some(role) = icon_role {
													mentions::show_role_icon(
														ui, avatars, role, 16.0, state.demo,
													);
												}
												if let Some(tag) = server_tag {
													profiles::server_tag_with_state(
														ui,
														tag,
														Some(state),
														avatars,
														state.demo,
													);
												}
											},
										);
									};
								let status_emoji =
									profiles::custom_status_emoji(state, member.user.id, guild)
										.or(member.custom_status_emoji.as_ref());
								if subtitle.is_some() || status_emoji.is_some() || in_voice {
									ui.vertical(|ui| {
										ui.spacing_mut().item_spacing.y = 1.0;
										ui.spacing_mut().interact_size.y = 0.0;
										show_name(ui, &mut self.avatars);
										ui.allocate_ui_with_layout(
											egui::vec2(ui.available_width(), 14.0),
											egui::Layout::left_to_right(egui::Align::Center),
											|ui| {
												ui.style_mut().interaction.selectable_labels =
													false;
												ui.spacing_mut().item_spacing.x = 4.0;
												profiles::voice_badge(
													ui,
													in_voice,
													subtitle.is_some() || status_emoji.is_some(),
												);
												if let Some(emoji) = status_emoji
													&& (custom.is_some() || subtitle.is_none())
												{
													profiles::custom_status_row(
														ui,
														&mut self.avatars,
														state.demo,
														Some(emoji),
														custom.or(subtitle.as_deref()),
														12.0,
														colors.muted,
														false,
													);
												} else if let Some(subtitle) = subtitle {
													if activities
														.first()
														.is_some_and(profiles::is_spotify)
													{
														icons::inline(
															ui,
															icons::Icon::Spotify,
															12.0,
															colors.positive,
														);
													}
													design::truncated_label(
														ui,
														RichText::new(subtitle)
															.size(12.0)
															.color(colors.muted),
													);
												}
											},
										);
									});
								} else {
									show_name(ui, &mut self.avatars);
								}
								user_menu::show(
									&response,
									state,
									&member.user,
									&mut self.profile,
									&mut self.user_action,
								);
								self.profile.person_click(
									ui,
									&response,
									Some(&avatar),
									&member.user,
								);
							});
						}
						None => {
							ui.allocate_exact_size(
								egui::vec2(ui.available_width(), 42.0),
								egui::Sense::hover(),
							);
						}
					}
				}
			});
		ui.spacing_mut().item_spacing.y = row_spacing;
		let is_filtered = filtered_slots.is_some();
		drop(filtered_slots);
		if lazy && !is_filtered && !visible.is_empty() {
			let first = visible.start;
			let mut last = visible.end.saturating_sub(1);
			if row_count < total
				&& output.state.clamped_offset().y > 0.0
				&& output.state.clamped_offset().y + output.inner_rect.height()
					>= output.content_size.y - 1.0
			{
				// Keep requesting the next chunk while at the bottom, without exposing
				// another page of empty rows before its first entry arrives.
				last = row_count;
				if state.member_slot(row_count).is_some()
					|| row_count
						.checked_sub(start)
						.is_some_and(|index| list.slots.get(index).is_some_and(Option::is_some))
				{
					self.member_extent = Some((member_key, (row_count + 100).min(total)));
					ui.ctx().request_repaint();
				}
			}
			if let Some(cmd) = state.focus_member_ranges(first, last) {
				commands.push(cmd);
			}
		}
	}
	/// Channel sidebar: context header, scrolling list and the account card.
	pub(super) fn sidebar(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		title: &str,
		commands: &mut Vec<Command>,
	) {
		let colors = design::palette(ui);
		let language = self.language;
		let banner = self.guild.and_then(|guild| {
			state
				.synced_server_banner(guild)
				.flatten()
				.map(|hash| (guild, hash.to_owned()))
		});
		let has_banner = banner.is_some();
		let nw_radius = if design::has_window_background(ui) {
			0
		} else {
			8
		};
		let header_height = if has_banner {
			(ui.available_width() * 9.0 / 16.0)
				.clamp(135.0, 168.0)
				.round()
		} else {
			48.0
		};
		egui::Panel::top("sidebar-header")
			.exact_size(header_height)
			.show_separator_line(false)
			.frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(16, 0)))
			.show(ui, |ui| {
				let rect = ui.max_rect();
				if let Some((guild, hash)) = &banner {
					let art = egui::Rect::from_min_size(
						rect.left_top() - egui::vec2(16.0, 0.0),
						egui::vec2(rect.width() + 32.0, header_height),
					);
					self.avatars
						.paint_guild_banner(ui, *guild, hash, art, nw_radius, state.demo);
					paint_banner_top_scrim(ui.painter(), art, nw_radius);
				}
				let header_bar = |ui: &mut egui::Ui| {
					if let Some(guild) = self.guild {
						if !has_banner && let Some(server) = state.guild(guild) {
							let (_, icon) = ui.allocate_space(egui::Vec2::splat(24.0));
							self.avatars.paint_guild(ui, server, icon, state.demo, 6);
						}
						ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
							if let Some(channel) = state.invite_channel(guild)
								&& (state.demo || state.gateway_connected)
							{
								let invite_label =
									language.text("server-menu-header-create-invite");
								let clicked = if has_banner {
									banner_icon_button(
										ui,
										icons::Icon::AddPeople,
										28.0,
										&invite_label,
									)
									.clicked()
								} else {
									icons::button(ui, icons::Icon::AddPeople, 28.0, &invite_label)
										.clicked()
								};
								if clicked {
									self.server_menu.open_invite(state, guild, channel);
								}
							}
							ui.with_layout(
								egui::Layout::left_to_right(egui::Align::Center),
								|ui| {
									let header = if has_banner {
										self.server_menu.header_over_banner(ui, state, guild, title)
									} else {
										self.server_menu.header(ui, state, guild, title)
									};
									let header_width = (header.rect.width() - 19.0).max(0.0);
									if (header.hovered() || header.has_focus())
										&& !header.context_menu_opened()
										&& !egui::Popup::is_any_open(ui.ctx())
										&& ui
											.painter()
											.layout_no_wrap(
												title.to_owned(),
												egui::FontId::new(
													15.0,
													design::semibold_family(ui.ctx()),
												),
												colors.text_strong,
											)
											.size()
											.x > header_width + 0.5
									{
										header.on_hover_text(title);
									}
								},
							);
						});
						return;
					}
					ui.style_mut().interaction.selectable_labels = false;
					ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
						ui.spacing_mut().item_spacing.x = 4.0;
						let connected = state.demo
							|| (state.auth == client_core::auth::AuthState::Authenticated
								&& state.gateway_connected);
						if ui
							.add_enabled_ui(connected, |ui| {
								icons::button(
									ui,
									icons::Icon::Plus,
									26.0,
									&language.text("dm-header-create-dm"),
								)
							})
							.inner
							.clicked()
						{
							self.group_create.open(state);
						}
						let has_groups = state
							.channels
							.iter()
							.any(|c| c.guild.is_none() && c.kind == 3);
						if has_groups
							&& ui
								.add_enabled_ui(connected, |ui| {
									icons::button(
										ui,
										icons::Icon::Trash,
										24.0,
										&language.text("group-bulk-leave-title"),
									)
								})
								.inner
								.clicked()
						{
							self.bulk_leave_groups.open(state);
						}
						ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
							design::truncated_label(
								ui,
								design::semibold(ui, title, 15.0).color(colors.text_strong),
							);
						});
					});
				};
				if has_banner {
					ui.allocate_ui_with_layout(
						egui::vec2(ui.available_width(), 48.0),
						egui::Layout::left_to_right(egui::Align::Center),
						header_bar,
					);
				} else {
					ui.horizontal_centered(header_bar);
					ui.painter().hline(
						rect.x_range().expand(16.0),
						rect.bottom(),
						egui::Stroke::new(1.0, colors.border),
					);
				}
			});
		egui::Frame::new()
			.inner_margin(egui::Margin {
				left: 8,
				right: 8,
				top: if self.guild.is_some() { 0 } else { 8 },
				bottom: 0,
			})
			.show(ui, |ui| {
				let ctx = ui.ctx().clone();
				if self.guild.is_none() {
					let search_enabled = !self.ime_active
						&& !ctx.input(|input| {
							input
								.events
								.iter()
								.any(|event| matches!(event, egui::Event::Ime(_)))
						});
					let find = ui
						.add_enabled_ui(search_enabled, |ui| {
							sidebar_search_button(
								ui,
								ui.available_width().max(60.0),
								&language.text("find-conversation"),
								&language.text("find-conversation-tooltip"),
							)
						})
						.inner;
					if find.clicked() {
						self.switcher.open(&ctx);
					}
					ui.add_space(6.0);
					ui.vertical(|ui| {
						ui.spacing_mut().item_spacing.y = 2.0;
						let friends = state.selected.is_none() && !self.direct_requests_open(state);
						if sidebar_shortcut_row(
							ui,
							"sidebar-friends",
							icons::Icon::People,
							&language.text("friends"),
							friends,
							None,
						)
						.clicked()
						{
							self.close_direct_requests();
							state.open_home();
							self.guild = None;
							self.search.open = false;
						}
						if self.direct_requests_open(state)
							|| state.direct_request_channels(false).next().is_some()
							|| state.direct_request_channels(true).next().is_some()
						{
							let request_count = state.home_request_parts().1;
							let badge = (request_count > 0).then_some(request_count);
							if sidebar_shortcut_row(
								ui,
								"sidebar-message-requests",
								icons::Icon::Inbox,
								&language.text("channel-list-heading-message-requests"),
								self.direct_requests_open(state),
								badge,
							)
							.clicked()
							{
								self.open_direct_requests(state);
							}
						}
					});
					ui.add_space(6.0);
					design::search_input(
						ui,
						("dm-sidebar-filter", state.generation),
						&mut self.dm_filter,
						"sidebar-filter-dms",
					);
					ui.add_space(4.0);
					if !self.channel_preferences_status.is_empty() {
						ui.colored_label(
							design::palette(ui).warning,
							crate::i18n::translate_if_key(self.channel_preferences_status),
						);
						if design::text_action(ui, "retry-shortcuts").clicked() {
							if self.channel_preferences_loaded {
								self.channel_preferences_changed = true;
							} else {
								self.channel_preferences_reload = true;
							}
						}
					}
				}
				if let Some(command) = state.request_sidebar_forum_posts(self.guild) {
					commands.push(command);
				}
				let select = if let Some(guild) = self.guild {
					self.channel_list_with_header(
						ui,
						state,
						Some(|this: &mut Self, ui: &mut egui::Ui, state: &mut State| {
							ui.add_space(if has_banner { 2.0 } else { 8.0 });
							let members_here = state.selected.is_some_and(|id| {
								state
									.channel(id)
									.is_some_and(|c| c.guild == Some(guild) && c.supports_text())
									&& state.can_view(id)
							});
							let directory = state.server_members_shortcut(guild);
							ui.vertical(|ui| {
								ui.spacing_mut().item_spacing.y = 2.0;
								if sidebar_boost_widget(
									ui,
									state,
									guild,
									this.boost_overview == Some((state.generation, guild)),
									&language.text("sidebar-server-boosts"),
								)
								.clicked()
								{
									this.boost_overview = Some((state.generation, guild));
								}
								if (state
									.guild_has_feature(guild, model::GUILD_FEATURE_SERVER_GUIDE)
									|| state
										.member_guide
										.snapshot
										.as_ref()
										.is_some_and(|s| s.guild == guild && s.guide.enabled))
									&& sidebar_shortcut_row(
										ui,
										(guild, "community-guide"),
										icons::Icon::Compass,
										&language.text("community-guide"),
										state.member_guide.open
											&& state.member_guide.guild == Some(guild),
										None,
									)
									.clicked()
								{
									state.browse_channels = None;
									if let Some(command) = state.open_server_guide(guild) {
										commands.push(command);
									}
								}
								if state.can_browse_events(guild) {
									let live_events = state.active_event_count(guild);
									let events_label = if live_events == 1 {
										format!(
											"{} · {}",
											language.text("server-events-title"),
											language.text("sidebar-events-live")
										)
									} else if live_events > 1 {
										format!(
											"{} · {}",
											language.text("server-events-title"),
											crate::i18n::translate_args(
												"sidebar-events-live-count",
												&[("count", &live_events.to_string())],
											)
										)
									} else {
										language.text("server-events-title")
									};
									if sidebar_shortcut_row(
										ui,
										(guild, "server-events-title"),
										icons::Icon::Calendar,
										&events_label,
										false,
										(live_events > 0)
											.then_some(live_events.min(u32::MAX as usize) as u32),
									)
									.clicked()
									{
										this.community_ui.open_events(state, guild, commands);
									}
								}
								if state.has_member_onboarding(guild) {
									if sidebar_shortcut_row(
										ui,
										(guild, "sidebar-channels-roles"),
										icons::Icon::Thread,
										&language.text("sidebar-channels-roles"),
										state.browse_channels == Some(guild),
										None,
									)
									.clicked()
									{
										this.browse_channels.open_tab(
											state,
											guild,
											crate::browse_channels::Tab::Customize,
										);
									}
								} else if sidebar_shortcut_row(
									ui,
									(guild, "browse-channels-title"),
									icons::Icon::Hash,
									&language.text("browse-channels-title"),
									state.browse_channels == Some(guild),
									None,
								)
								.clicked()
								{
									this.browse_channels.open(state, guild);
								}
								if directory
									&& sidebar_shortcut_row(
										ui,
										(guild, "members"),
										icons::Icon::People,
										&language.text("members"),
										false,
										None,
									)
									.clicked()
								{
									commands.extend(this.open_member_sidebar(state, guild));
								}
								if let Some(channel) = state.selected.filter(|_| members_here)
									&& sidebar_shortcut_row(
										ui,
										(guild, "sidebar-channel-members"),
										icons::Icon::People,
										&language.text("sidebar-channel-members"),
										this.guild_member_view_channel(state).is_some(),
										None,
									)
									.clicked()
								{
									this.guild_members_view =
										Some((state.generation, guild, channel));
									this.compact_navigation_open = false;
									state.browse_channels = None;
									ui.ctx().request_repaint();
								}
							});
							if !state.channel_preferences_known(guild) {
								ui.small(language.text("sidebar-channel-list-not-synced"))
									.on_hover_text(
										language.text("sidebar-channel-list-not-synced-tooltip"),
									);
							}
							if state.browse_channels != Some(guild) {
								crate::browse_channels::preference_feedback(
									ui, state, guild, None, commands,
								);
							}
							if !this.channel_preferences_status.is_empty() {
								ui.colored_label(
									design::palette(ui).warning,
									crate::i18n::translate_if_key(this.channel_preferences_status),
								);
								if design::text_action(ui, "retry-shortcuts").clicked() {
									if this.channel_preferences_loaded {
										this.channel_preferences_changed = true;
									} else {
										this.channel_preferences_reload = true;
									}
								}
							}
							ui.add_space(4.0);
							ui.separator();
							ui.add_space(4.0);
						}),
					)
				} else {
					self.channel_list(ui, state)
				};
				if let Some((guild, channel, user)) = self.stream_preview_request.take()
					&& let Some(command) = state.request_stream_preview(guild, channel, user)
				{
					commands.push(command);
				}

				self.apply_watch_request(state);
				if let Some((channel, action)) = self.channel_move.take()
					&& let Some(command) = state.request_channel_action(channel, action)
				{
					commands.push(command);
				}
				if let Some(id) = select
					&& let Some(command) = state.select(id)
				{
					commands.push(command);
				}
				if let Some(parent) = self.archive_parent.take()
					&& let Some(command) =
						state.request_archives(parent, model::archives::Kind::Public, None)
				{
					self.search.open = false;
					self.archives.focus = true;
					commands.push(command);
				}
			});
	}
	/// Account card; while in a call it grows upward with the call header and quick actions.
	pub(super) fn account_card(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		let colors = design::palette(ui);
		let language = self.language;
		let mut anchor = None;
		let in_call = state.voice.active.is_some();
		let (card_fill, card_edge) = design::account_card_surface(ui);
		// A see-through card has no coat of its own; the presence ring cuts out the strip's.
		let ring = if card_fill.a() == 0 {
			design::section_surface(
				ui,
				design::window_palette(ui).base,
				design::ImageSection::ServerList,
			)
		} else {
			card_fill
		};
		let card = egui::Frame::new()
			.fill(card_fill)
			.corner_radius(8)
			.inner_margin(0)
			.show(ui, |ui| {
				ui.set_width(ui.available_width());
				ui.spacing_mut().item_spacing.y = 0.0;
				let divider = |ui: &mut egui::Ui| {
					let (line, _) = ui.allocate_exact_size(
						egui::vec2(ui.available_width(), 1.0),
						egui::Sense::hover(),
					);
					ui.painter().rect_filled(line, 0, colors.border);
				};
				if self.shows_update_banner() {
					self.update_banner(ui);
					divider(ui);
				}
				if !state.demo
					&& state.auth == client_core::auth::AuthState::Authenticated
					&& !state.gateway_connected
				{
					let first = !self.shows_update_banner();
					self.reconnecting_banner(ui, first);
					divider(ui);
				}
				if in_call {
					self.voice_card_section(ui, state, commands);
					divider(ui);
				}
				egui::Frame::new()
					.inner_margin(egui::Margin::symmetric(8, 6))
					.show(ui, |ui| {
						ui.set_width(ui.available_width());
						ui.horizontal(|ui| {
							ui.spacing_mut().item_spacing.x = 8.0;
							if let Some(user) = &state.user {
								let avatar = self.avatars.show(ui, user, 32.0, state.demo);
								avatar.widget_info(|| {
									egui::WidgetInfo::labeled(
										egui::Role::Button,
										true,
										language.text("profile-and-status"),
									)
								});
								design::focus_outline(ui, &avatar, design::RADIUS_CONTROL);
								user_menu::show(
									&avatar,
									state,
									user,
									&mut self.profile,
									&mut self.user_action,
								);
								design::presence_dot(
									ui,
									avatar.rect,
									self.own_presence.status.wire(),
									ring,
								);
								anchor =
									Some(avatar.on_hover_text(language.text("profile-and-status")));
							}
							ui.with_layout(
								egui::Layout::right_to_left(egui::Align::Center),
								|ui| {
									ui.spacing_mut().item_spacing.x = 2.0;
									let settings = icons::button(
										ui,
										icons::Icon::Gear,
										32.0,
										&language.text("user-settings"),
									);
									if settings.clicked() {
										self.settings.open = true;
										egui::Popup::close_all(ui.ctx());
									}
									self.mute_toggle_with_settings(ui, state, commands, true);
									ui.add_space(4.0);
									self.mute_toggle_with_settings(ui, state, commands, false);
									ui.with_layout(
										egui::Layout::left_to_right(egui::Align::Center),
										|ui| {
											let name = state.user.as_ref().map_or_else(
												|| language.text("your-account"),
												|u| u.name.clone(),
											);
											let status_text = if self
												.own_presence
												.has_custom_status()
											{
												match (
													self.own_presence.emoji.as_ref(),
													(!self.own_presence.custom_status.is_empty())
														.then_some(
															self.own_presence
																.custom_status
																.as_str(),
														),
												) {
													(Some(emoji), Some(text))
														if emoji.id.is_none()
															&& !text.starts_with(&emoji.name) =>
													{
														format!("{} {text}", emoji.name)
													}
													(Some(emoji), Some(text))
														if emoji.id.is_some() =>
													{
														format!(":{}: {text}", emoji.name)
													}
													(Some(emoji), None) => {
														if emoji.id.is_some() {
															format!(":{}:", emoji.name)
														} else {
															emoji.name.clone()
														}
													}
													(_, Some(text)) => text.to_owned(),
													(None, None) => String::new(),
												}
											} else if let Some(game) = self
												.own_game
												.as_deref()
												.filter(|_| self.share_game_activity)
											{
												game.to_owned()
											} else if state.demo {
												language.text("offline-preview")
											} else if state.gateway_connected {
												language.text(account_menu::presence_status_key(
													self.own_presence.status,
												))
											} else {
												language.text("reconnecting")
											};
											let identity = ui
												.vertical(|ui| {
													ui.spacing_mut().item_spacing.y = 0.0;
													name_styles::label(
														ui,
														state
															.user
															.as_ref()
															.and_then(name_styles::style),
														&name,
														egui::FontId::new(
															14.0,
															design::semibold_family(ui.ctx()),
														),
														None,
														card_fill,
														colors.text_strong,
														egui::Sense::hover(),
														true,
													);
													ui.add(
														egui::Label::new(
															RichText::new(&status_text)
																.size(12.0)
																.color(colors.muted),
														)
														.truncate()
														.selectable(false),
													);
												})
												.response;
											let identity_width = identity.rect.width();
											let identity = ui
												.interact(
													identity.rect,
													ui.scope_id().with("account-identity"),
													egui::Sense::click(),
												)
												.on_hover_ui(|ui| {
													let name_width = ui
														.painter()
														.layout_no_wrap(
															name.clone(),
															egui::FontId::new(
																14.0,
																design::semibold_family(ui.ctx()),
															),
															colors.text_strong,
														)
														.size()
														.x;
													let status_width = ui
														.painter()
														.layout_no_wrap(
															status_text.clone(),
															egui::FontId::proportional(12.0),
															colors.muted,
														)
														.size()
														.x;
													let hint = language.text("profile-and-status");
													if name_width > identity_width + 0.5
														|| status_width > identity_width + 0.5
													{
														ui.set_max_width(
															ui.spacing().tooltip_width,
														);
														ui.add(
															egui::Label::new(
																design::semibold(ui, &name, 13.0)
																	.color(colors.text_strong),
															)
															.wrap(),
														);
														ui.add(
															egui::Label::new(
																RichText::new(&status_text)
																	.size(12.0)
																	.color(colors.muted),
															)
															.wrap(),
														);
														ui.add_space(2.0);
														ui.add(
															egui::Label::new(
																RichText::new(hint)
																	.size(11.0)
																	.color(colors.muted),
															)
															.wrap(),
														);
													} else {
														icons::wrapped_tooltip(ui, &hint);
													}
												});
											identity.widget_info(|| {
												egui::WidgetInfo::labeled(
													egui::Role::Button,
													true,
													language.text("profile-and-status"),
												)
											});
											if let Some(avatar) = anchor.take() {
												design::focus_outline(
													ui,
													&identity,
													design::RADIUS_CONTROL,
												);
												anchor = Some(avatar.union(identity));
											}
										},
									);
								},
							);
						});
					});
			});
		// Painted over the frame rather than as its stroke, so the card keeps the composer's height.
		ui.painter()
			.rect_stroke(card.response.rect, 8, card_edge, egui::StrokeKind::Inside);
		if let Some(anchor) = anchor {
			self.account_menu(&anchor, state, commands);
		}
	}
	fn can_reload_history(state: &State) -> bool {
		state.selected.is_some_and(|id| {
			if state.is_forum(id) {
				state.can_load_posts(id) && !state.posts.loading
			} else {
				!state.history_pending
					&& state.freshness != Freshness::Loading
					&& state.can_read_history(id)
			}
		})
	}

	fn can_reconnect_gateway(state: &State) -> bool {
		state.auth == client_core::auth::AuthState::Authenticated && !state.gateway_connected
	}

	pub(super) fn reload_history(&mut self, state: &mut State, commands: &mut Vec<Command>) {
		if Self::can_reconnect_gateway(state) {
			self.reconnect_requested = true;
			return;
		}
		if Self::can_reload_history(state) && !state.history_pending {
			if let Some((channel, anchor)) = state.selected.zip(self.timeline.refresh_anchor())
				&& !state.is_forum(channel)
			{
				self.timeline.remember_position(state);
				commands.extend(state.refresh_history_at(channel, anchor));
			} else {
				commands.push(state.history(None));
			}
		}
	}

	/// Conversation header: channel identity on the left, tools and search on the right.
	#[allow(clippy::too_many_arguments)]
	pub(super) fn channel_header(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		selected_voice: bool,
		show_members: bool,
		wide_members: bool,
		search_open: bool,
		commands: &mut Vec<Command>,
	) {
		let colors = design::palette(ui);
		egui::Panel::top("channel-header")
			.exact_size(48.0)
			.show_separator_line(false)
			.frame(
				egui::Frame::new()
					// Like the composer, the header shares the conversation's single coat.
					.fill(if design::has_section_background(ui) {
						design::section_surface(
							ui,
							design::window_palette(ui).chat,
							design::ImageSection::TopBar,
						)
					} else if search_open {
						// Spanning the search pane, the header sits outside the central panel,
						// so it paints the chat coat that panel would otherwise provide.
						design::window_palette(ui).chat
					} else {
						egui::Color32::TRANSPARENT
					})
					.inner_margin(egui::Margin::symmetric(design::WORKSPACE_INSET, 0)),
			)
			.show(ui, |ui| {
				let rect = ui.max_rect();
				ui.painter().hline(
					rect.x_range().expand(f32::from(design::WORKSPACE_INSET)),
					rect.bottom(),
					egui::Stroke::new(1.0, colors.border),
				);
				design::destination_signal(
					ui,
					egui::Id::unique("channel-header"),
					egui::Id::unique(state.selected),
					rect.translate(egui::vec2(0.0, -1.0)),
				);
				self.channel_header_row(
					ui,
					state,
					selected_voice,
					show_members,
					wide_members,
					commands,
				);
			});
	}
	/// The header's avatar, name and actions; the DM call stage draws it over the call.
	pub(crate) fn channel_header_row(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		selected_voice: bool,
		show_members: bool,
		wide_members: bool,
		commands: &mut Vec<Command>,
	) {
		let colors = design::palette(ui);
		let language = self.language;
		let channel = state.selected.and_then(|id| state.channel(id)).cloned();
		let dm = channel
			.as_ref()
			.is_some_and(|c| c.kind == 1 && c.guild.is_none());
		let is_forum = channel.as_ref().is_some_and(|c| state.is_forum(c.id));
		let forum_parent = channel
			.as_ref()
			.filter(|c| state.is_forum_post(c.id))
			.and_then(|c| c.parent_id)
			.and_then(|parent_id| {
				state
					.channel(parent_id)
					.map(|parent| (parent_id, parent.name.clone()))
			});
		let shortcuts_available = self.shortcuts_available(state);
		ui.horizontal_centered(|ui| {
			ui.spacing_mut().item_spacing.x = 8.0;
			let voice_chat_label = language.text(if self.voice_chat_open {
				"hide-chat"
			} else {
				"show-chat"
			});
			match channel.as_ref() {
				Some(c) if c.guild.is_none() && c.kind == 3 => {
					let avatar = self.avatars.show_group(ui, c, 24.0, state.demo);
					self.group_menu.context(
						&avatar,
						state,
						c,
						shortcuts::ShortcutView::new(
							&self.channel_preferences,
							shortcuts_available,
						),
					);
				}
				Some(c) if c.guild.is_none() => {
					if let Some(user) = c.recipients.first() {
						// Header avatar identifies the conversation; the profile is a
						// context-menu action, not a click target.
						let avatar = self.avatars.show_plain(ui, user, 24.0, state.demo);
						if dm {
							user_menu::show_with_pin(
								&avatar,
								state,
								user,
								&mut self.profile,
								&mut self.user_action,
								Some(shortcuts::ShortcutView::new(
									&self.channel_preferences,
									shortcuts_available,
								)),
							);
						}
						let (status, _, _, clients) = profiles::presence(state, user.id, None);
						let status = profiles::shown_status(state, user.id, status);
						if dm && let Some(status) = status {
							profiles::presence_badge(ui, avatar.rect, status, clients, colors.chat);
						}
					} else {
						icons::inline(ui, icons::Icon::People, 22.0, colors.muted);
					}
				}
				Some(_) if forum_parent.is_some() => {
					if let Some((parent_id, parent_name)) = &forum_parent {
						let max_crumb = (ui.available_width() * 0.28).clamp(72.0, 168.0);
						let back_response = ui
							.scope(|ui| {
								ui.spacing_mut().button_padding = egui::vec2(8.0, 4.0);
								ui.set_max_width(max_crumb);
								let button = egui::Button::new((
									icons::atom(icons::Icon::ArrowLeft, 14.0, colors.text),
									design::medium(ui, parent_name.as_str(), 13.0)
										.color(colors.text),
								))
								.gap(5.0)
								.wrap_mode(egui::TextWrapMode::Truncate)
								.fill(colors.raised)
								.stroke(egui::Stroke::new(1.0, colors.border))
								.corner_radius(design::RADIUS_CONTROL)
								.min_size(egui::vec2(0.0, 28.0));
								let response = ui
									.add(button)
									.on_hover_cursor(egui::CursorIcon::PointingHand)
									.on_hover_text(parent_name.as_str());
								design::focus_outline(ui, &response, design::RADIUS_CONTROL);
								response.accessible_name(parent_name.clone())
							})
							.inner;
						if back_response.clicked()
							&& let Some(command) = state.select(*parent_id)
						{
							commands.push(command);
						}
						icons::inline(
							ui,
							icons::Icon::ChevronRight,
							14.0,
							colors.muted.gamma_multiply(0.8),
						);
					}
				}
				Some(c) => {
					let icon = match c.kind {
						2 | 13 => icons::Icon::Speaker,
						5 => icons::Icon::Megaphone,
						15 | 16 => icons::Icon::Forum,
						10..=12 => icons::Icon::Thread,
						_ => icons::Icon::Hash,
					};
					icons::inline(ui, icon, 22.0, colors.muted);
				}
				None => {}
			}
			ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
				ui.spacing_mut().item_spacing.x = 4.0;
				self.inbox_header_button(ui, state, commands);
				if selected_voice
					&& icons::toggle(
						ui,
						icons::Icon::Forum,
						32.0,
						self.voice_chat_open,
						&voice_chat_label,
					)
					.clicked()
				{
					self.voice_chat_open = !self.voice_chat_open;
					self.focus_switched_composer = self.voice_chat_open;
				}
				if selected_voice
					&& let Some(voice_id) = state.selected
					&& state.can_set_voice_channel_status(voice_id)
					&& icons::button(
						ui,
						icons::Icon::Pencil,
						32.0,
						&i18n::translate("voice-status-set-action"),
					)
					.clicked()
				{
					self.open_voice_status_editor(state, voice_id);
				}
				if let Some(c) = channel
					.as_ref()
					.filter(|c| c.guild.is_none() && c.kind == 3)
				{
					self.group_menu.dropdown(
						ui,
						state,
						c,
						shortcuts::ShortcutView::new(
							&self.channel_preferences,
							shortcuts_available,
						),
					);
				}
				if state.selected.is_some() && !selected_voice {
					if let Some(source) = channel
						.as_ref()
						.filter(|channel| channel.kind == 5 && channel.guild.is_some())
						&& icons::button(
							ui,
							icons::Icon::Megaphone,
							32.0,
							&i18n::translate("announcement-follow-title"),
						)
						.clicked()
					{
						state.clear_channel_action_result(source.id);
						self.announcement_follow.open(state, source.id);
					}
					if self.search.open && !self.search.pins() {
						ui.allocate_ui_with_layout(
							egui::vec2(240.0_f32.min(ui.available_width() * 0.5).max(120.0), 28.0),
							egui::Layout::left_to_right(egui::Align::Center),
							|ui| self.search.header_input(ui, state, commands),
						);
					} else if self.search.can_return_to_results(state) {
						let label = language.text("search-return-to-results");
						let activate = if ui.ctx().content_rect().width() < 620.0 {
							icons::button(ui, icons::Icon::Search, 32.0, &label).clicked()
						} else {
							header_search_button(ui, true, &label).clicked()
						};
						if activate {
							self.search.return_to_results(state);
						}
					} else {
						let label = language.text(if is_forum {
							"forum-search-messages"
						} else {
							"search"
						});
						let clicked = if is_forum && ui.ctx().content_rect().width() < 620.0 {
							state.can_search()
								&& icons::button(ui, icons::Icon::Search, 32.0, &label).clicked()
						} else {
							header_search_button(ui, state.can_search(), &label)
								.on_hover_text(if is_forum {
									label
								} else {
									language.text("search-conversation")
								})
								.clicked()
						};
						if clicked {
							if state.archives.is_some() {
								commands.push(state.clear_archives());
							}
							self.search.toggle(false);
						}
					}
					ui.add_space(4.0);
					if !is_forum {
						if icons::toggle(
							ui,
							icons::Icon::People,
							32.0,
							show_members,
							&language.text("show-member-list"),
						)
						.clicked()
						{
							if self.guild_member_view_channel(state).is_some() {
								self.guild_members_view = None;
							} else if wide_members {
								let shown = self.members_preference(state);
								*shown = !*shown;
							} else {
								self.members_narrow_open = !self.members_narrow_open;
							}
						}
						let pins_open = self.search.open && self.search.pins();
						let unread_pins =
							!pins_open && channel.as_ref().is_some_and(|c| self.has_unread_pins(c));
						let pins = ui
							.add_enabled_ui(state.can_search() || pins_open, |ui| {
								icons::toggle(
									ui,
									icons::Icon::Pin,
									32.0,
									pins_open,
									&language.text("pinned-messages"),
								)
							})
							.inner;
						if unread_pins {
							let dot_center =
								egui::pos2(pins.rect.right() - 6.0, pins.rect.top() + 7.0);
							ui.painter().circle_filled(dot_center, 4.0, colors.danger);
						}
						if pins.clicked() && self.search.toggle(true) {
							if let Some(c) = channel.as_ref() {
								self.mark_pins_viewed(c.id, state);
							}
							if let Some(command) = state.request_pins() {
								commands.push(command);
							}
						}
						self.pins_anchor =
							(self.search.open && self.search.pins()).then_some(pins.rect);
						if self.pins_anchor.is_some() {
							self.search.remember_pins_trigger(state, pins.id);
						}
					} else {
						self.pins_anchor = None;
					}
					if let Some(c) = channel
						.as_ref()
						.filter(|c| c.guild.is_some() && matches!(c.kind, 0 | 5 | 15 | 16))
					{
						let allowed = state.can_archive(c.id, model::archives::Kind::Public)
							|| state.can_create_thread(c.id)
							|| state.can_create_private_thread(c.id);
						let archive = ui
							.add_enabled_ui(allowed, |ui| {
								icons::button(
									ui,
									icons::Icon::Thread,
									32.0,
									&language.text("threads"),
								)
							})
							.inner;
						if archive.clicked() {
							if state.can_archive(c.id, model::archives::Kind::Public) {
								self.archive_parent = Some(c.id);
							} else {
								self.thread_create.open(state, c.id, None, String::new());
							}
						}
					}
					let enabled =
						Self::can_reload_history(state) || Self::can_reconnect_gateway(state);
					let reload = ui
						.add_enabled_ui(enabled, |ui| {
							icons::button(
								ui,
								icons::Icon::Reload,
								32.0,
								&language.text(if Self::can_reconnect_gateway(state) {
									"history-reconnect-action"
								} else {
									"reload-history"
								}),
							)
						})
						.inner;
					if reload.clicked() {
						self.reload_history(state, commands);
					}
				}
				if let Some(channel) = state.selected.filter(|_| {
					channel
						.as_ref()
						.is_some_and(|c| c.guild.is_none() && matches!(c.kind, 1 | 3))
				}) {
					self.voice_settings(ui, state.demo, state.voice.active.is_some());
					self.video_call_button(ui, state, channel, commands);
					self.call_button(ui, state, channel, commands);
				}
				ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
					// Centre the name block in the fixed-height header even without a subtitle.
					let name = channel.as_ref().map_or_else(
						|| language.text("direct-messages"),
						|c| state.conversation_name(c).to_owned(),
					);
					let channel_topic = (!selected_voice && !dm && !is_forum)
						.then(|| {
							channel.as_ref().and_then(|c| {
								let topic = c.topic.as_deref()?.trim();
								(!topic.is_empty()).then(|| {
									let preview =
										topic.split_whitespace().collect::<Vec<_>>().join(" ");
									(c.id, preview)
								})
							})
						})
						.flatten();
					let subtitle = if selected_voice {
						channel
							.as_ref()
							.and_then(|c| state.voice_channel_status(c.id))
							.map(ToOwned::to_owned)
					} else if let Some((_, preview)) = &channel_topic {
						Some(preview.clone())
					} else {
						channel
							.as_ref()
							.filter(|_| dm)
							.and_then(|c| c.recipients.first())
							.and_then(|user| {
								let (_, custom, activities, _) =
									profiles::presence(state, user.id, None);
								profiles::subtitle(custom, activities)
							})
					};
					let in_call = state.voice.active.as_ref().is_some_and(|call| {
						Some(call.channel) == state.selected
							&& matches!(
								call.phase,
								client_core::voice::Phase::Connected
									| client_core::voice::Phase::Waiting
							)
					});
					// The "In a call" label beside the name already says it while we share the call.
					let in_voice = !in_call
						&& channel
							.as_ref()
							.filter(|_| dm)
							.and_then(|channel| channel.recipients.first())
							.is_some_and(|user| profiles::user_in_voice(state, user.id));
					let name_height = ui
						.painter()
						.layout_no_wrap(
							name.to_owned(),
							egui::FontId::new(
								design::WORKSPACE_TITLE_SIZE,
								design::semibold_family(ui.ctx()),
							),
							colors.text_strong,
						)
						.size()
						.y;
					let subtitle_height = subtitle.as_ref().map_or(0.0, |text| {
						1.0 + ui
							.painter()
							.layout_no_wrap(
								text.clone(),
								egui::FontId::proportional(design::METADATA_SIZE),
								colors.muted,
							)
							.size()
							.y
					});
					let subtitle_height = if in_voice {
						subtitle_height.max(16.0)
					} else {
						subtitle_height
					};
					let status_label = language.text("in-a-call");
					let status_width = ui
						.painter()
						.layout_no_wrap(
							status_label.clone(),
							egui::FontId::new(14.0, design::medium_family(ui.ctx())),
							colors.positive,
						)
						.size()
						.x;
					let show_status_label = in_call && ui.available_width() >= status_width + 128.0;
					let reserve = if !in_call {
						0.0
					} else if show_status_label {
						16.0 + 2.0 * ui.spacing().item_spacing.x + status_width
					} else {
						16.0 + ui.spacing().item_spacing.x
					};
					let title_width = (ui.available_width() - reserve).max(1.0);
					ui.allocate_ui_with_layout(
						egui::vec2(title_width, ui.available_height()),
						egui::Layout::top_down(egui::Align::Min),
						|ui| {
							ui.set_width(title_width);
							ui.add_space(
								((ui.available_height() - name_height - subtitle_height) / 2.0)
									.max(0.0),
							);
							ui.spacing_mut().item_spacing.y = 1.0;
							// Keep the status row at its text height so the measured centring holds.
							ui.spacing_mut().interact_size.y = 0.0;
							design::truncated_label(ui, design::workspace_title(ui, name.as_str()));
							if subtitle.is_some() || in_voice {
								ui.horizontal(|ui| {
									ui.spacing_mut().item_spacing.x = 4.0;
									profiles::voice_badge(ui, in_voice, subtitle.is_some());
									if let Some(text) = subtitle {
										if let Some((topic_channel, _)) = &channel_topic {
											let tip = i18n::translate("channel-topic-view-full");
											let response = ui
												.add(
													egui::Label::new(
														RichText::new(&text)
															.size(design::METADATA_SIZE)
															.color(colors.muted),
													)
													.truncate()
													.selectable(false)
													.sense(egui::Sense::click()),
												)
												.on_hover_cursor(egui::CursorIcon::PointingHand)
												.on_hover_text(&tip);
											response.widget_info(|| {
												egui::WidgetInfo::labeled(
													egui::Role::Button,
													ui.is_enabled(),
													&tip,
												)
											});
											if response.clicked() {
												self.topic_modal =
													Some((state.generation, *topic_channel));
											}
										} else {
											design::truncated_label(
												ui,
												RichText::new(&text)
													.size(design::METADATA_SIZE)
													.color(colors.muted),
											);
										}
									}
								});
							}
						},
					);
					if in_call {
						let badge = icons::inline(ui, icons::Icon::InCall, 16.0, colors.positive);
						if !show_status_label {
							ui.interact(
								badge,
								ui.scope_id().with("call-status"),
								egui::Sense::hover(),
							)
							.accessible_name(status_label.clone())
							.on_hover_text(status_label);
						} else {
							ui.add(
								egui::Label::new(
									design::medium(ui, status_label, 14.0).color(colors.positive),
								)
								.selectable(false),
							);
						}
					}
				});
			});
		});
	}

	/// Full channel topic modal opened from the truncated header preview.
	pub(super) fn show_topic_modal(&mut self, ctx: &egui::Context, state: &State) {
		let Some((generation, channel_id)) = self.topic_modal else {
			return;
		};
		if generation != state.generation || state.selected != Some(channel_id) {
			self.topic_modal = None;
			return;
		}
		let Some(channel) = state.channel(channel_id).filter(|c| state.can_view(c.id)) else {
			self.topic_modal = None;
			return;
		};
		let Some(topic) = channel
			.topic
			.as_deref()
			.map(str::trim)
			.filter(|t| !t.is_empty())
		else {
			self.topic_modal = None;
			return;
		};
		let title = format!("#{}", channel.name);
		let response = crate::dialog::Dialog::new(("channel-topic", generation, channel_id), title)
			.subtitle(i18n::translate("channel-topic-title"))
			.width(480.0)
			.show(ctx, |dialog| {
				let max_height = (dialog.available_height() - 180.0).clamp(120.0, 460.0);
				dialog.content(|ui| {
					egui::ScrollArea::vertical()
						.max_height(max_height)
						.show(ui, |ui| {
							let mut surface =
								crate::select::Surface::new(ui, ("channel-topic-body", channel_id));
							let source = mentions::MentionSource {
								state,
								channel: channel_id,
							};
							let formatted = self.topic_formatted.get(channel_id, topic);
							let mut revealed = u32::MAX;
							formatted.show_references(
								ui,
								&mut self.timeline.opening,
								&[],
								Some(&source),
								&mut self.profile,
								(
									&state.channels,
									&mut self.timeline.channel_reference,
									&state.guilds,
									mentions::known_roles(state, channel_id),
								),
								(&mut self.avatars, state.demo, &mut revealed),
								&mut surface,
								design::MessageCardSurface::Conversation,
							);
							surface.cover(ui.min_rect());
							surface.finish(ui);
						});
				});
			});
		if response.close {
			self.topic_modal = None;
		}
	}

	/// Keybind entry point: the Inbox on its last non-Bookmarks tab.
	pub(super) fn open_inbox(&mut self, state: &mut State, commands: &mut Vec<Command>) {
		self.open_inbox_surface(state, commands, false);
	}

	/// Header fallback for Inbox and Bookmarks. Discord keeps both at the right end of the
	/// title strip; when that strip is hidden (Linux, or the owner's setting) they sit in
	/// the conversation and Friends headers instead, and draw nothing here otherwise.
	pub(super) fn inbox_header_button(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		if self.shows_title_bar() {
			return;
		}
		self.inbox_icon_pair(ui, state, commands, 32.0);
	}

	/// Inbox then Bookmarks, for right-to-left rows: Inbox lands outermost. Each icon is
	/// selected while its popover surface is open, and records its rect so the popover
	/// can hang below it.
	fn inbox_icon_pair(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
		size: f32,
	) {
		let language = self.language;
		for (slot, bookmarks) in [(0, false), (1, true)] {
			let active = self.inbox_surface_active(bookmarks);
			let (icon, label) = if bookmarks {
				(icons::Icon::Bookmark, language.text("inbox-saved"))
			} else {
				(icons::Icon::Inbox, language.text("inbox-title"))
			};
			let response = icons::toggle(ui, icon, size, active, &label);
			// Unread mentions mark the closed Inbox with a small dot, like Discord's badge.
			if !bookmarks
				&& !active && state
				.channels
				.iter()
				.any(|channel| state.mention_count(channel.id) > 0)
			{
				let colors = design::palette(ui);
				let ring_bg = if response.hovered() || response.has_focus() {
					colors.hover
				} else if self.shows_title_bar() {
					colors.base
				} else {
					colors.chat
				};
				let center = response.rect.right_top() + egui::vec2(-size * 0.24, size * 0.24);
				ui.painter().circle(
					center,
					4.0,
					colors.danger_fill(),
					egui::Stroke::new(1.5, ring_bg),
				);
			}
			self.inbox_icons[slot] = Some((response.rect, response.enabled()));
			if response.clicked() {
				self.toggle_inbox_surface(state, commands, bookmarks);
			}
		}
	}
}

fn sidebar_shortcut_row(
	ui: &mut egui::Ui,
	id: impl std::hash::Hash + std::fmt::Debug,
	icon: icons::Icon,
	label: &str,
	selected: bool,
	badge: Option<u32>,
) -> egui::Response {
	let colors = design::palette(ui);
	ui.push_id(id, |ui| {
		let (rect, response) =
			ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
		let hovered = response.hovered() || response.has_focus();
		if selected {
			design::gliding_selection(
				ui,
				egui::Id::unique("sidebar-shortcut-selection"),
				response.id,
				rect,
			);
		} else if hovered {
			ui.painter()
				.rect_filled(rect, 8, design::row_highlight(ui, colors.hover, 1.0));
		}
		if hovered {
			ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
		}
		let active = selected || hovered;
		let icon_color = if active {
			colors.text_strong
		} else {
			colors.muted
		};
		let text_color = if active {
			colors.text_strong
		} else {
			colors.text
		};
		let glyph = egui::Rect::from_center_size(
			rect.left_center() + egui::vec2(17.0, 0.0),
			egui::Vec2::splat(18.0),
		);
		icons::paint(ui.painter(), icon, glyph, icon_color);
		let badge_count = badge.filter(|&count| count > 0);
		let badge_galley = badge_count.map(|count| {
			let text = if count > 99 {
				"99+".to_owned()
			} else {
				count.to_string()
			};
			ui.painter().layout_no_wrap(
				text,
				egui::FontId::new(11.0, design::semibold_family(ui.ctx())),
				egui::Color32::WHITE,
			)
		});
		let badge_reserve = badge_galley
			.as_ref()
			.map_or(0.0, |galley| (galley.size().x + 10.0).max(18.0) + 8.0);
		let text_left = rect.left() + 34.0;
		let text_width = (rect.right() - 8.0 - badge_reserve - text_left).max(1.0);
		let mut job = egui::text::LayoutJob::simple_singleline(
			label.to_owned(),
			egui::FontId::new(14.0, design::medium_family(ui.ctx())),
			text_color,
		);
		job.wrap = egui::text::TextWrapping::truncate_at_width(text_width);
		let galley = ui.painter().layout_job(job);
		let elided = galley.elided;
		ui.painter().galley(
			egui::pos2(text_left, rect.center().y - galley.size().y * 0.5),
			galley,
			text_color,
		);
		if let Some(badge_galley) = badge_galley {
			let pop = design::badge_pop(
				ui,
				response.id.with("shortcut-badge"),
				badge_count.unwrap_or(0),
			);
			let pill_width = (badge_galley.size().x + 10.0).max(18.0);
			let center = egui::pos2(rect.right() - 8.0 - pill_width * 0.5, rect.center().y);
			let pill = egui::Rect::from_center_size(center, egui::vec2(pill_width, 18.0) * pop);
			ui.painter()
				.rect_filled(pill, (9.0 * pop).round() as u8, colors.danger_fill());
			ui.painter().galley(
				pill.center() - badge_galley.size() * 0.5,
				badge_galley,
				egui::Color32::WHITE,
			);
		}
		design::focus_outline(ui, &response, 8);
		response.widget_info(|| {
			let accessible = match badge_count {
				Some(count) => format!("{label}, {count}"),
				None => label.to_owned(),
			};
			egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, accessible)
		});
		if elided {
			response.on_hover_text(label)
		} else {
			response
		}
	})
	.inner
}

fn sidebar_search_button(
	ui: &mut egui::Ui,
	width: f32,
	label: &str,
	tooltip: &str,
) -> egui::Response {
	let colors = design::palette(ui);
	let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 28.0), egui::Sense::click());
	let enabled = ui.is_enabled();
	let hot = enabled && (response.hovered() || response.has_focus());
	if hot {
		ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
	}
	let fill = if !enabled {
		colors.raised.gamma_multiply(0.5)
	} else if hot {
		design::mix(colors.base, colors.hover, 0.55)
	} else {
		colors.base
	};
	let stroke = if hot {
		egui::Stroke::new(1.0, colors.border)
	} else {
		egui::Stroke::new(1.0, colors.border.gamma_multiply(0.5))
	};
	ui.painter().rect(
		rect,
		design::RADIUS_CONTROL,
		fill,
		stroke,
		egui::StrokeKind::Inside,
	);
	let text_color = if !enabled {
		colors.muted.gamma_multiply(0.5)
	} else if hot {
		colors.text
	} else {
		colors.muted
	};
	let icon_rect = egui::Rect::from_center_size(
		rect.right_center() - egui::vec2(14.0, 0.0),
		egui::Vec2::splat(13.0),
	);
	icons::paint(ui.painter(), icons::Icon::Search, icon_rect, text_color);
	let text_left = rect.left() + 10.0;
	let text_width = (icon_rect.left() - 6.0 - text_left).max(1.0);
	let mut job = egui::text::LayoutJob::simple_singleline(
		label.to_owned(),
		egui::FontId::new(13.0, design::medium_family(ui.ctx())),
		text_color,
	);
	job.wrap = egui::text::TextWrapping::truncate_at_width(text_width);
	let galley = ui.painter().layout_job(job);
	ui.painter().galley(
		egui::pos2(text_left, rect.center().y - galley.size().y * 0.5),
		galley,
		text_color,
	);
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
	response.on_hover_text(tooltip)
}

pub(super) fn boost_count_label(state: &State, count: u32) -> String {
	crate::i18n::translate_args(
		if state.gateway_connected && state.freshness == Freshness::Fresh {
			"sidebar-boost-count"
		} else {
			"sidebar-boost-last-known"
		},
		&[("count", &count.to_string())],
	)
}

pub(super) fn boost_goal_label(goal: client_core::server_display::BoostGoal) -> String {
	if goal.reached() {
		crate::i18n::translate_args(
			"sidebar-boost-goal-reached",
			&[("count", &goal.count.to_string())],
		)
	} else {
		crate::i18n::translate_args(
			"sidebar-boost-goal-progress",
			&[
				("count", &goal.count.to_string()),
				("target", &goal.target.to_string()),
			],
		)
	}
}

pub(super) fn boost_accent(ui: &egui::Ui) -> (egui::Color32, egui::Color32, egui::Color32) {
	if design::palette(ui).is_dark() {
		(
			egui::Color32::from_rgb(0xb4, 0x73, 0xf5),
			egui::Color32::from_rgb(0xff, 0x73, 0xfa),
			egui::Color32::from_rgb(0xff, 0x73, 0xfa),
		)
	} else {
		(
			egui::Color32::from_rgb(0x9b, 0x4d, 0xe0),
			egui::Color32::from_rgb(0xe0, 0x40, 0xd8),
			egui::Color32::from_rgb(0x9d, 0x1e, 0x99),
		)
	}
}

/// Top readability gradient behind the white server title over a guild banner.
fn paint_banner_top_scrim(painter: &egui::Painter, art: egui::Rect, nw_radius: u8) {
	let height = 64.0_f32.min(art.height());
	if height <= 1.0 || art.width() <= 1.0 {
		return;
	}
	let r = f32::from(nw_radius).min(height).min(art.width() * 0.5);
	let mut rows: Vec<(f32, f32)> = Vec::with_capacity(18);
	if r > 0.0 {
		const CORNER_STEPS: usize = 8;
		for step in 0..=CORNER_STEPS {
			let y_rel = r * (step as f32 / CORNER_STEPS as f32);
			let dy = r - y_rel;
			let x_left = art.left() + r - (r * r - dy * dy).max(0.0).sqrt();
			rows.push((y_rel, x_left));
		}
	} else {
		rows.push((0.0, art.left()));
	}
	const BODY_STEPS: usize = 8;
	for step in 1..=BODY_STEPS {
		let y_rel = egui::lerp(r..=height, step as f32 / BODY_STEPS as f32);
		rows.push((y_rel, art.left()));
	}
	let mut mesh = egui::Mesh::default();
	mesh.vertices.reserve(rows.len() * 2);
	mesh.indices.reserve(rows.len().saturating_sub(1) * 6);
	for (y_rel, x_left) in &rows {
		let t = (*y_rel / height).clamp(0.0, 1.0);
		let alpha = ((1.0 - t).powf(1.75) * 165.0).round() as u8;
		let color = egui::Color32::from_black_alpha(alpha);
		let y = art.top() + *y_rel;
		mesh.colored_vertex(egui::pos2(*x_left, y), color);
		mesh.colored_vertex(egui::pos2(art.right(), y), color);
	}
	for band in 0..rows.len().saturating_sub(1) {
		let base = (band * 2) as u32;
		mesh.add_triangle(base, base + 1, base + 2);
		mesh.add_triangle(base + 1, base + 3, base + 2);
	}
	painter.add(mesh);
}

/// High-contrast white icon button overlaid on top of a server banner.
fn banner_icon_button(
	ui: &mut egui::Ui,
	icon: icons::Icon,
	size: f32,
	label: &str,
) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::click());
	let hot = response.hovered() || response.has_focus();
	if hot {
		ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
		ui.painter()
			.rect_filled(rect, 6, egui::Color32::from_black_alpha(72));
	}
	let glyph = rect.shrink(size * 0.2);
	icons::paint(
		ui.painter(),
		icon,
		glyph.translate(egui::vec2(0.0, 1.0)),
		egui::Color32::from_black_alpha(150),
	);
	icons::paint(
		ui.painter(),
		icon,
		glyph,
		if hot {
			egui::Color32::WHITE
		} else {
			egui::Color32::from_white_alpha(232)
		},
	);
	design::focus_outline(ui, &response, 6);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
	response.on_hover_text(label)
}

fn paint_rounded_horizontal_gradient(
	painter: &egui::Painter,
	rect: egui::Rect,
	left: egui::Color32,
	right: egui::Color32,
) {
	if rect.width() <= 0.5 || rect.height() <= 0.5 {
		return;
	}
	let radius = (rect.height() * 0.5).min(rect.width() * 0.5);
	let mut outline: Vec<egui::Pos2> = Vec::with_capacity(28);
	let corners = [
		(
			egui::pos2(rect.right() - radius, rect.top() + radius),
			-90.0_f32,
		),
		(
			egui::pos2(rect.right() - radius, rect.bottom() - radius),
			0.0,
		),
		(
			egui::pos2(rect.left() + radius, rect.bottom() - radius),
			90.0,
		),
		(egui::pos2(rect.left() + radius, rect.top() + radius), 180.0),
	];
	for (center, start) in corners {
		for step in 0..=6 {
			let angle = (start + step as f32 * 90.0 / 6.0).to_radians();
			outline.push(center + egui::vec2(angle.cos(), angle.sin()) * radius);
		}
	}
	let color = |x: f32| {
		let t = ((x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
		left.lerp_to_gamma(right, t)
	};
	let mut mesh = egui::Mesh::default();
	mesh.colored_vertex(rect.center(), color(rect.center().x));
	for point in &outline {
		mesh.colored_vertex(*point, color(point.x));
	}
	let count = outline.len() as u32;
	for index in 0..count {
		mesh.add_triangle(0, 1 + index, 1 + (index + 1) % count);
	}
	painter.add(egui::Shape::mesh(mesh));
}

pub(super) fn paint_boost_gradient_bar(
	painter: &egui::Painter,
	rect: egui::Rect,
	fill: f32,
	track: egui::Color32,
	start: egui::Color32,
	end: egui::Color32,
) {
	let radius = (rect.height() * 0.5).ceil() as u8;
	painter.rect_filled(rect, radius, track);
	let progress = fill.clamp(0.0, 1.0);
	if progress > 0.0 {
		let width = (rect.width() * progress)
			.max(rect.height())
			.min(rect.width());
		let filled = egui::Rect::from_min_size(rect.min, egui::vec2(width, rect.height()));
		paint_rounded_horizontal_gradient(painter, filled, start, end);
	}
}

fn paint_boost_tier_segments(
	painter: &egui::Painter,
	rect: egui::Rect,
	tier: u8,
	track: egui::Color32,
	start: egui::Color32,
	end: egui::Color32,
) {
	const LEVELS: usize = 3;
	let gap = 3.0;
	let seg_width = ((rect.width() - gap * (LEVELS - 1) as f32) / LEVELS as f32).max(4.0);
	let radius = (rect.height() * 0.5).ceil() as u8;
	for index in 0..LEVELS {
		let x = rect.left() + index as f32 * (seg_width + gap);
		let seg = egui::Rect::from_min_size(
			egui::pos2(x, rect.top()),
			egui::vec2(seg_width, rect.height()),
		);
		if u8::try_from(index + 1).is_ok_and(|level| level <= tier) {
			let t0 = index as f32 / LEVELS as f32;
			let t1 = (index + 1) as f32 / LEVELS as f32;
			paint_rounded_horizontal_gradient(
				painter,
				seg,
				start.lerp_to_gamma(end, t0),
				start.lerp_to_gamma(end, t1),
			);
		} else {
			painter.rect_filled(seg, radius, track);
		}
	}
}

/// Cohesive Discord-style Server Boosts sidebar widget (replaces the old indented hint row).
fn sidebar_boost_widget(
	ui: &mut egui::Ui,
	state: &State,
	guild: Id,
	selected: bool,
	label: &str,
) -> egui::Response {
	let goal = state.sidebar_boost_goal(guild);
	let count = state.sidebar_boost_count(guild);
	if goal.is_none() && count.is_none() {
		return sidebar_shortcut_row(
			ui,
			(guild, "sidebar-server-boosts"),
			icons::Icon::Sparkle,
			label,
			selected,
			None,
		);
	}
	let tier = state.server_boost_tier(guild);
	let fresh = state.gateway_connected && state.freshness == Freshness::Fresh;
	let show_goal_bar = goal.is_some();
	let show_tier_row = !show_goal_bar && tier.is_some();
	let show_stale_row = !show_goal_bar && !show_tier_row && !fresh;
	let has_second_row = show_goal_bar || show_tier_row || show_stale_row;
	let height = if has_second_row { 54.0 } else { 36.0 };

	let colors = design::palette(ui);
	let (grad_start, grad_end, boost_text) = boost_accent(ui);

	let response = ui
		.push_id((guild, "sidebar-server-boosts"), |ui| {
			let (rect, response) = ui.allocate_exact_size(
				egui::vec2(ui.available_width().max(1.0), height),
				egui::Sense::click(),
			);
			let hot = ui.is_enabled() && (response.hovered() || response.has_focus());
			if hot {
				ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
			}
			let fill = if selected {
				design::mix(colors.hover, grad_end, 0.12)
			} else if hot {
				design::mix(colors.hover, grad_end, 0.08)
			} else {
				design::mix(
					design::mix(colors.sidebar, colors.raised, 0.55),
					grad_end,
					0.04,
				)
			};
			let border = if selected {
				design::mix(colors.border, grad_end, 0.50)
			} else if hot {
				design::mix(colors.border, grad_end, 0.35)
			} else {
				colors.border.gamma_multiply(0.70)
			};
			if selected {
				design::selection_surface(ui, rect);
			} else {
				ui.painter().rect(
					rect,
					design::RADIUS_CONTROL,
					fill,
					egui::Stroke::new(1.0, border),
					egui::StrokeKind::Inside,
				);
			}
			design::focus_outline(ui, &response, design::RADIUS_CONTROL);

			let pad_x = 10.0;
			let row1_y = if has_second_row {
				rect.top() + 17.0
			} else {
				rect.center().y
			};
			let icon_rect = egui::Rect::from_center_size(
				egui::pos2(rect.left() + pad_x + 7.5, row1_y),
				egui::Vec2::splat(15.0),
			);
			icons::paint(ui.painter(), icons::Icon::Sparkle, icon_rect, boost_text);

			let chevron_size = 12.0;
			let chevron_rect = egui::Rect::from_center_size(
				egui::pos2(rect.right() - pad_x - chevron_size * 0.5, row1_y),
				egui::Vec2::splat(chevron_size),
			);
			icons::paint(
				ui.painter(),
				icons::Icon::ChevronRight,
				chevron_rect,
				if selected || hot {
					colors.text
				} else {
					colors.muted
				},
			);

			let pill_text = if let Some(goal) = goal {
				if goal.reached() {
					goal.count.to_string()
				} else {
					format!("{}/{}", goal.count, goal.target)
				}
			} else {
				count.map(|c| c.to_string()).unwrap_or_default()
			};
			let pill_galley = ui.painter().layout_no_wrap(
				pill_text,
				egui::FontId::new(11.5, design::semibold_family(ui.ctx())),
				boost_text,
			);
			let pill_width = (pill_galley.size().x + 12.0).max(24.0);
			let pill_rect = egui::Rect::from_center_size(
				egui::pos2(chevron_rect.left() - 5.0 - pill_width * 0.5, row1_y),
				egui::vec2(pill_width, 18.0),
			);
			let pill_fill = if ui.visuals().dark_mode {
				grad_end.gamma_multiply(0.16)
			} else {
				grad_end.gamma_multiply(0.14)
			};
			ui.painter().rect_filled(pill_rect, 9, pill_fill);
			ui.painter().galley(
				pill_rect.center() - pill_galley.size() * 0.5,
				pill_galley,
				boost_text,
			);

			let text_left = icon_rect.right() + 7.0;
			let text_width = (pill_rect.left() - 6.0 - text_left).max(1.0);
			let mut job = egui::text::LayoutJob::simple_singleline(
				label.to_owned(),
				egui::FontId::new(13.5, design::semibold_family(ui.ctx())),
				colors.text_strong,
			);
			job.wrap = egui::text::TextWrapping::truncate_at_width(text_width);
			let galley = ui.painter().layout_job(job);
			ui.painter().galley(
				egui::pos2(text_left, row1_y - galley.size().y * 0.5),
				galley,
				colors.text_strong,
			);

			let track = boost_track_color(ui, &colors);
			if show_goal_bar && let Some(goal) = goal {
				let bar_rect = egui::Rect::from_min_max(
					egui::pos2(rect.left() + pad_x, rect.bottom() - 15.0),
					egui::pos2(rect.right() - pad_x, rect.bottom() - 9.5),
				);
				let fill_ratio = if goal.count > 0 {
					goal.fill().max(0.06)
				} else {
					0.0
				};
				paint_boost_gradient_bar(
					ui.painter(),
					bar_rect,
					fill_ratio,
					track,
					grad_start,
					grad_end,
				);
			} else if show_tier_row && let Some(tier) = tier {
				let row2_y = rect.bottom() - 13.0;
				let seg_width = ((rect.width() - pad_x * 2.0) * 0.42).clamp(48.0, 82.0);
				let seg_rect = egui::Rect::from_center_size(
					egui::pos2(rect.right() - pad_x - seg_width * 0.5, row2_y),
					egui::vec2(seg_width, 5.0),
				);
				paint_boost_tier_segments(
					ui.painter(),
					seg_rect,
					tier,
					track,
					grad_start,
					grad_end,
				);
				let tier_label = crate::i18n::translate_args(
					"sidebar-boost-tier",
					&[("tier", &tier.to_string())],
				);
				let tier_color = if tier > 0 { colors.text } else { colors.muted };
				let tier_max = (seg_rect.left() - 8.0 - (rect.left() + pad_x)).max(1.0);
				let mut tier_job = egui::text::LayoutJob::simple_singleline(
					tier_label,
					egui::FontId::new(11.5, design::medium_family(ui.ctx())),
					tier_color,
				);
				tier_job.wrap = egui::text::TextWrapping::truncate_at_width(tier_max);
				let tier_galley = ui.painter().layout_job(tier_job);
				ui.painter().galley(
					egui::pos2(rect.left() + pad_x, row2_y - tier_galley.size().y * 0.5),
					tier_galley,
					tier_color,
				);
			} else if show_stale_row && let Some(count) = count {
				let row2_y = rect.bottom() - 13.0;
				let mut stale_job = egui::text::LayoutJob::simple_singleline(
					boost_count_label(state, count),
					egui::FontId::new(11.5, design::medium_family(ui.ctx())),
					colors.muted,
				);
				stale_job.wrap = egui::text::TextWrapping::truncate_at_width(
					(rect.width() - pad_x * 2.0).max(1.0),
				);
				let stale_galley = ui.painter().layout_job(stale_job);
				ui.painter().galley(
					egui::pos2(rect.left() + pad_x, row2_y - stale_galley.size().y * 0.5),
					stale_galley,
					colors.muted,
				);
			}

			design::focus_outline(ui, &response, 8);
			response
		})
		.inner;

	let mut summary = if let Some(goal) = goal {
		boost_goal_label(goal)
	} else if let Some(count) = count {
		boost_count_label(state, count)
	} else {
		label.to_owned()
	};
	if let Some(tier) = tier {
		summary.push_str(" · ");
		summary.push_str(&crate::i18n::translate_args(
			"sidebar-boost-tier",
			&[("tier", &tier.to_string())],
		));
	}
	response.widget_info(|| {
		egui::WidgetInfo::selected(
			egui::Role::Button,
			ui.is_enabled(),
			selected,
			format!("{label}, {summary}"),
		)
	});
	response.on_hover_text(summary)
}

fn boost_track_color(ui: &egui::Ui, colors: &design::Palette) -> egui::Color32 {
	if ui.visuals().dark_mode {
		colors.base
	} else {
		design::mix(colors.base, colors.border, 0.55)
	}
}

pub(super) fn boost_goal_meter(
	ui: &mut egui::Ui,
	goal: client_core::server_display::BoostGoal,
	summary: &str,
) {
	let colors = design::palette(ui);
	let (grad_start, grad_end, _) = boost_accent(ui);
	let (rect, response) = ui.allocate_exact_size(
		egui::vec2(ui.available_width().max(1.0), 7.0),
		egui::Sense::hover(),
	);
	let fill = if goal.count > 0 {
		goal.fill().max(0.05)
	} else {
		0.0
	};
	paint_boost_gradient_bar(
		ui.painter(),
		rect,
		fill,
		boost_track_color(ui, &colors),
		grad_start,
		grad_end,
	);
	response.on_hover_text(summary);
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn title_bar_slots_never_invert_on_narrow_macos_or_windows() {
		for width in [40.0, 100.0, 160.0, 240.0, 420.0, 600.0, 920.0, 1200.0] {
			let strip = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 36.0));
			for (traffic, right_inset) in [(0.0, 0.0), (0.0, 12.0), (72.0, 12.0)] {
				let (left, right) = title_bar_side_slots(strip, traffic, right_inset);
				assert!(left.max.x >= left.min.x, "width={width} left={left:?}");
				assert!(right.max.x >= right.min.x, "width={width} right={right:?}");
				let right_used = (right.right() - 180.0).max(left.right());
				let title = title_bar_title_slot(strip, left.right(), right_used, 220.0);
				assert!(title.max.x >= title.min.x, "width={width} title={title:?}");
				if title.width() >= 20.0 {
					assert!(title.left() >= left.right() + 9.5);
					assert!(title.right() <= right_used - 9.5);
				}
			}
		}
	}

	#[test]
	fn title_bar_keeps_title_clear_of_controls_across_narrow_and_zoomed_viewports() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let long_title = "Very long synthetic server and channel context title at 200 percent zoom";
		for width in [420.0, 600.0, 760.0, 960.0, 1200.0] {
			for mode in 0..4 {
				let mut state = if mode == 3 {
					State::default()
				} else {
					test_support::demo_state()
				};
				let mut view = MessagingUi {
					build: design::Build {
						channel: design::Channel::Nightly,
						version: "0.1.1-nightly.20261118.1",
					},
					..Default::default()
				};
				if mode == 1 {
					view.updates.available = true;
				} else if mode == 2 {
					view.updates.ready = true;
				}
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(width, 400.0),
						)),
						focused: true,
						..Default::default()
					},
					|ui| {
						view.title_bar(ui, &mut state, &mut Vec::new(), long_title);
					},
				);
				let mut title_bounds = Vec::new();
				let mut right_text_left = width;
				fn walk_texts(
					clip: egui::Rect,
					shape: &egui::Shape,
					out: &mut Vec<(String, egui::Rect)>,
				) {
					match shape {
						egui::Shape::Text(text) => {
							let bounds = clip
								.intersect(egui::Rect::from_min_size(text.pos, text.galley.size()));
							if bounds.is_positive() {
								out.push((text.galley.text().to_owned(), bounds));
							}
						}
						egui::Shape::Vec(children) => {
							for child in children {
								walk_texts(clip, child, out);
							}
						}
						_ => {}
					}
				}
				let mut texts = Vec::new();
				for clipped in &output.shapes {
					walk_texts(clipped.clip_rect, &clipped.shape, &mut texts);
				}
				output.drop_without_applying_deltas();
				for (text, bounds) in &texts {
					if text.starts_with("Very long") {
						title_bounds.push(*bounds);
					} else {
						right_text_left = right_text_left.min(bounds.left());
					}
				}
				let left_limit = design::TRAFFIC_LIGHT_INSET + 68.0;
				let mut right_limit = right_text_left;
				for &(icon_rect, _) in view.inbox_icons.iter().flatten() {
					right_limit = right_limit.min(icon_rect.left());
				}
				for bounds in &title_bounds {
					assert!(
						bounds.left() >= left_limit,
						"width={width} mode={mode}: {bounds:?} < {left_limit}"
					);
					assert!(
						bounds.right() <= right_limit,
						"width={width} mode={mode}: {bounds:?} > {right_limit}"
					);
				}
			}
		}
	}
}
