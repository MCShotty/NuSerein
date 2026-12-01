//! Native Server Discovery workspace: bounded category browsing, search, and explicit joining.
use crate::{MessagingUi, design, dialog, icons};
use client_core::{Command, State};
use egui::RichText;
use model::discovery::{DiscoverGuild, MAX_QUERY_CHARS, PAGE_LIMIT};

#[derive(Default)]
pub(super) struct DiscoveryUi {
	pub(super) open: bool,
	generation: u64,
	query_draft: String,
	confirm_join: Option<(u64, model::Id, String)>,
}

impl DiscoveryUi {
	pub(super) fn sync(&mut self, state: &State) {
		if self.generation != state.generation {
			self.generation = state.generation;
			self.open = false;
			self.query_draft.clear();
			self.confirm_join = None;
		}
		if self
			.confirm_join
			.as_ref()
			.is_some_and(|(generation, id, _)| {
				*generation != state.generation || state.guild(*id).is_some()
			}) {
			self.confirm_join = None;
		}
	}

	pub(super) fn open_page(&mut self, state: &mut State, commands: &mut Vec<Command>) {
		self.sync(state);
		self.open = true;
		if !state.discovery.categories_loaded
			&& !state.discovery.categories_loading
			&& let Some(cmd) = state.request_discovery_categories()
		{
			commands.push(cmd);
		}
		if !state.discovery.loaded
			&& !state.discovery.loading
			&& let Some(cmd) =
				state.request_discover_guilds(state.discovery.category, self.query_draft.clone(), 0)
		{
			commands.push(cmd);
		}
	}

	pub(super) fn close(&mut self) {
		self.open = false;
		self.confirm_join = None;
	}
}

fn format_count(n: u32) -> String {
	if n >= 1_000_000 {
		format!("{:.1}M", f64::from(n) / 1_000_000.0)
	} else if n >= 1_000 {
		format!("{:.1}K", f64::from(n) / 1_000.0)
	} else {
		n.to_string()
	}
}

impl MessagingUi {
	pub fn open_discover(&mut self, state: &mut State, commands: &mut Vec<Command>) {
		self.guild = None;
		self.search.open = false;
		self.friends.close_direct_requests_view();
		state.open_home();
		self.discovery.open_page(state, commands);
	}

	#[cfg(feature = "demo")]
	pub fn open_discover_demo(&mut self, state: &mut State, commands: &mut Vec<Command>) {
		self.open_discover(state, commands);
	}

	pub(super) fn show_discover(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		self.discovery.sync(state);
		let colors = design::palette(ui);
		let mut select_category: Option<Option<u32>> = None;
		let mut run_search = false;
		let mut page_offset: Option<u32> = None;
		let mut open_joined_guild: Option<model::Id> = None;
		let mut request_join: Option<(model::Id, String)> = None;

		egui::Frame::new()
			.inner_margin(egui::Margin::symmetric(design::WORKSPACE_INSET, 16))
			.show(ui, |ui| {
				ui.horizontal_wrapped(|ui| {
					ui.label(design::workspace_title(
						ui,
						crate::i18n::translate("discover-title"),
					));
					ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
						if design::button(
							ui,
							"discover-open-web-directory",
							design::ButtonKind::Outline,
						)
						.clicked()
						{
							ui.ctx().open_url(egui::OpenUrl::new_tab(
								crate::join_server::PUBLIC_SERVER_DIRECTORY,
							));
						}
					});
				});
				ui.add_space(4.0);
				ui.label(
					RichText::new(crate::i18n::translate("discover-subtitle"))
						.size(13.0)
						.color(colors.muted),
				);
				ui.add_space(12.0);

				// Search row
				ui.horizontal_wrapped(|ui| {
					let search_width = (ui.available_width() - 180.0).clamp(160.0, 420.0);
					let edit = ui.add_sized(
						[search_width, 32.0],
						egui::TextEdit::singleline(&mut self.discovery.query_draft)
							.hint_text(crate::i18n::translate("discover-search-placeholder"))
							.char_limit(MAX_QUERY_CHARS),
					);
					if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
						run_search = true;
					}
					if design::button(ui, "discover-search-submit", design::ButtonKind::Primary)
						.clicked()
					{
						run_search = true;
					}
					if !self.discovery.query_draft.is_empty()
						&& design::button(ui, "discover-search-clear", design::ButtonKind::Outline)
							.clicked()
					{
						self.discovery.query_draft.clear();
						run_search = true;
					}
				});
				ui.add_space(10.0);

				// Category pills
				ui.horizontal_wrapped(|ui| {
					let all_selected = state.discovery.category.is_none();
					if ui
						.selectable_label(
							all_selected,
							crate::i18n::translate("discover-category-all"),
						)
						.clicked() && !all_selected
					{
						select_category = Some(None);
					}
					for category in &state.discovery.categories {
						let selected = state.discovery.category == Some(category.id);
						if ui.selectable_label(selected, &category.name).clicked() && !selected {
							select_category = Some(Some(category.id));
						}
					}
				});
				ui.add_space(10.0);

				if let Some(error) = state.discovery.join_error {
					design::notice(ui, design::Level::Warning, error);
					ui.add_space(6.0);
				}
				if let Some(error) = state.discovery.error {
					ui.horizontal_wrapped(|ui| {
						ui.colored_label(colors.danger, crate::i18n::translate_if_key(error));
						if design::button(ui, "discover-retry", design::ButtonKind::Outline)
							.clicked()
						{
							run_search = true;
						}
					});
					ui.add_space(6.0);
				}
				if state.discovery.loading {
					ui.horizontal(|ui| {
						ui.add(design::Busy::new());
						ui.label(crate::i18n::translate("discover-loading"));
					});
					ui.add_space(8.0);
				}

				let guilds: Vec<DiscoverGuild> = state.discovery.page.guilds.clone();
				let total = state.discovery.page.total;
				let offset = state.discovery.page.offset;
				let limit = u32::from(state.discovery.page.limit.max(PAGE_LIMIT));
				let joining = state.discovery.joining;

				if !state.discovery.loading && state.discovery.loaded && guilds.is_empty() {
					ui.add_space(16.0);
					ui.label(
						RichText::new(crate::i18n::translate("discover-empty"))
							.size(14.0)
							.color(colors.muted),
					);
				} else {
					self.scroll
						.attach(
							ui,
							("discover-servers-list", state.generation),
							egui::ScrollArea::vertical(),
						)
						.show(ui, |ui| {
							let avail = (ui.available_width() - 12.0).max(200.0);
							let cols = if avail >= 900.0 {
								3
							} else if avail >= 560.0 {
								2
							} else {
								1
							};
							let gap = 12.0;
							let card_w = ((avail - gap * (cols as f32 - 1.0)) / cols as f32)
								.floor()
								.max(180.0);
							for row in guilds.chunks(cols) {
								ui.horizontal_top(|ui| {
									ui.spacing_mut().item_spacing.x = gap;
									for guild in row {
										let joined = state.guild(guild.id).is_some()
											|| state.discovery.joined_guild == Some(guild.id);
										ui.allocate_ui_with_layout(
											egui::vec2(card_w, 0.0),
											egui::Layout::top_down(egui::Align::Min),
											|ui| {
												design::card(ui, |ui| {
													ui.set_width((card_w - 32.0).max(140.0));
													ui.horizontal(|ui| {
														design::avatar(ui, &guild.name, 36.0);
														ui.vertical(|ui| {
															ui.horizontal_wrapped(|ui| {
																ui.label(
																	design::semibold(
																		ui,
																		&guild.name,
																		15.0,
																	)
																	.color(colors.text_strong),
																);
																if guild.verified {
																	ui.label(
																		RichText::new(
																			crate::i18n::translate(
																				"discover-badge-verified",
																			),
																		)
																		.small()
																		.color(colors.positive),
																	);
																} else if guild.partnered {
																	ui.label(
																		RichText::new(
																			crate::i18n::translate(
																				"discover-badge-partnered",
																			),
																		)
																		.small()
																		.color(colors.accent),
																	);
																}
															});
															ui.label(
																RichText::new(
																	crate::i18n::translate_args(
																		"discover-counts",
																		&[
																			(
																				"online",
																				&format_count(
																					guild
																						.online_count,
																				),
																			),
																			(
																				"members",
																				&format_count(
																					guild
																						.member_count,
																				),
																			),
																		],
																	),
																)
																.size(12.0)
																.color(colors.muted),
															);
														});
													});
													ui.add_space(6.0);
													if let Some(desc) = &guild.description {
														ui.add(
															egui::Label::new(
																RichText::new(desc)
																	.size(13.0)
																	.color(colors.text),
															)
															.wrap(),
														);
													}
													if !guild.keywords.is_empty() {
														ui.add_space(4.0);
														ui.horizontal_wrapped(|ui| {
															for kw in guild.keywords.iter().take(4)
															{
																egui::Frame::new()
																	.fill(colors.base)
																	.corner_radius(4)
																	.inner_margin(
																		egui::Margin::symmetric(
																			6, 2,
																		),
																	)
																	.show(ui, |ui| {
																		ui.label(
																			RichText::new(kw)
																				.size(11.0)
																				.color(
																					colors.muted,
																				),
																		);
																	});
															}
														});
													}
													ui.add_space(8.0);
													ui.horizontal(|ui| {
														if joined {
															if design::button(
																ui,
																"discover-open-server",
																design::ButtonKind::Outline,
															)
															.clicked()
															{
																open_joined_guild = Some(guild.id);
															}
														} else {
															let busy = joining == Some(guild.id);
															let label = if busy {
																"discover-joining"
															} else {
																"discover-join-server"
															};
															if ui
																.add_enabled_ui(
																	joining.is_none()
																		&& state.can_discover(),
																	|ui| {
																		design::button(
																			ui,
																			label,
																			design::ButtonKind::Primary,
																		)
																	},
																)
																.inner
																.clicked()
															{
																request_join = Some((
																	guild.id,
																	guild.name.clone(),
																));
															}
														}
														if let Some(code) = &guild.vanity_url_code {
															ui.with_layout(
																egui::Layout::right_to_left(
																	egui::Align::Center,
																),
																|ui| {
																	icons::inline(
																		ui,
																		icons::Icon::Link,
																		13.0,
																		colors.muted,
																	);
																	ui.label(
																		RichText::new(code)
																			.size(11.0)
																			.color(colors.muted),
																	);
																},
															);
														}
													});
												});
											},
										);
									}
								});
								ui.add_space(gap);
							}
							if total > limit {
								ui.add_space(4.0);
								ui.horizontal(|ui| {
									if ui
										.add_enabled_ui(
											offset > 0 && !state.discovery.loading,
											|ui| {
												design::button(
													ui,
													"discover-prev-page",
													design::ButtonKind::Outline,
												)
											},
										)
										.inner
										.clicked()
									{
										page_offset = Some(offset.saturating_sub(limit));
									}
									if ui
										.add_enabled_ui(
											offset.saturating_add(limit) < total
												&& !state.discovery.loading,
											|ui| {
												design::button(
													ui,
													"discover-next-page",
													design::ButtonKind::Outline,
												)
											},
										)
										.inner
										.clicked()
									{
										page_offset = Some(offset.saturating_add(limit));
									}
								});
							}
						});
				}
			});

		if let Some(guild) = open_joined_guild {
			self.discovery.close();
			if state.guild(guild).is_some() {
				self.guild = Some(guild);
				if let Some(channel) = state
					.channels
					.iter()
					.find(|c| c.guild == Some(guild) && c.supports_text() && state.can_view(c.id))
					.map(|c| c.id) && let Some(cmd) = state.select(channel)
				{
					commands.push(cmd);
				}
			}
		}
		if let Some((guild_id, name)) = request_join {
			self.discovery.confirm_join = Some((state.generation, guild_id, name));
		}
		if let Some((generation, guild_id, name)) = self.discovery.confirm_join.clone()
			&& generation == state.generation
			&& let Some(choice) = dialog::Confirm::new(
				("discover-join-confirm", generation, guild_id),
				"discover-join-confirm-title",
				crate::i18n::translate_args(
					"discover-join-confirm-description",
					&[("server", &name)],
				),
			)
			.confirm_label("discover-join-server")
			.show(ui.ctx())
		{
			self.discovery.confirm_join = None;
			if choice == dialog::Choice::Confirmed
				&& let Some(cmd) = state.join_discoverable_guild(guild_id)
			{
				commands.push(cmd);
				ui.ctx().request_repaint();
			}
		}
		if let Some(category) = select_category
			&& let Some(cmd) =
				state.request_discover_guilds(category, self.discovery.query_draft.clone(), 0)
		{
			commands.push(cmd);
		} else if run_search
			&& let Some(cmd) = state.request_discover_guilds(
				state.discovery.category,
				self.discovery.query_draft.clone(),
				0,
			) {
			commands.push(cmd);
		} else if let Some(offset) = page_offset
			&& let Some(cmd) = state.request_discover_guilds(
				state.discovery.category,
				state.discovery.query.clone(),
				offset,
			) {
			commands.push(cmd);
		}
	}
}
