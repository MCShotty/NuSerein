//! Forum containers: a searchable post list with Discord-style cards and one-post creation.
use crate::{avatars::Avatars, design, icons};
use client_core::{Command, MAX_CONTENT, State, forum::MAX_TITLE};
use egui::RichText;
use model::{
	Channel, Id,
	archives::Kind,
	forum::{Layout, Sort, Tag},
};

/// Filter chips beside Sort & View, and the smaller recessed ones on a post card.
const TAG_HEIGHT: f32 = 30.0;
const CARD_TAG_HEIGHT: f32 = 22.0;
/// Tags a card lists before folding the rest into a "+N" pill.
const CARD_TAGS: usize = 3;
/// Edge of the starter image beside a post card.
const PREVIEW: f32 = 80.0;
/// Narrowest gallery tile before a row drops a column.
const GALLERY_TILE: f32 = 280.0;

fn sort_label(sort: Sort) -> String {
	crate::i18n::translate_if_key(match sort {
		Sort::Activity => "forum-sort-label-recent-activity",
		Sort::Created => "forum-sort-label-creation-date",
	})
}

#[derive(Default)]
struct Draft {
	title: String,
	body: String,
	/// Forum tags applied to the new post, in the order they were picked.
	tags: Vec<Id>,
	focus: bool,
	submitted: bool,
	media_tray: MediaTray,
}

#[derive(Clone, Copy, Default)]
enum MediaTray {
	#[default]
	Closed,
	Open(egui::Id),
	// Escape closes the tray even while the anchor is still hovered or focused.
	Dismissed,
}

impl MediaTray {
	fn is_open(self) -> bool {
		matches!(self, Self::Open(_))
	}

	fn dismiss(&mut self, ctx: &egui::Context) -> bool {
		if let Self::Open(anchor) = *self {
			*self = Self::Dismissed;
			ctx.memory_mut(|memory| memory.request_focus(anchor));
			true
		} else {
			false
		}
	}
}

#[derive(Default)]
pub struct ForumUi {
	forum: Option<Id>,
	query: String,
	sort: Sort,
	layout: Layout,
	/// Tags that filter the list; a post matches when it carries any of them, or all with
	/// `match_all`.
	tags: Vec<Id>,
	match_all: bool,
	guidelines_expanded: bool,
	draft: Option<Draft>,
	emoji: crate::emoji_picker::Picker,
	mention_menu: crate::mentions::Menu,
	/// A field whose context menu asked to paste from the system clipboard.
	pub(crate) paste: Option<(u64, Id, egui::Id)>,
}

const THUMB: f32 = 72.0;

/// The post title field, so a paste can target it before the composer runs.
pub(crate) fn title_id() -> egui::Id {
	egui::Id::unique("forum-post-title")
}

/// The post's first message field.
pub(crate) fn body_id() -> egui::Id {
	egui::Id::unique("forum-post-body")
}

/// Files chosen for the post's first message. The selection itself lives in the messaging
/// view's upload tray, so a forum never keeps a second copy of anything the user picked.
pub struct Staged<'a> {
	pub files: &'a [(String, u64)],
	pub textures: &'a [Option<egui::TextureHandle>],
	pub spoilers: &'a [(u64, bool)],
	pub toggle_spoiler: &'a mut Option<usize>,
	/// Stable attachment key and the summary control to focus on return.
	pub preview: &'a mut Option<(u64, egui::Id)>,
	/// Set to ask the desktop shell for the native file chooser.
	pub choose: &'a mut bool,
	/// Set to the index of a card the user removed.
	pub remove: &'a mut Option<usize>,
	/// Set to drop the whole selection, as discarding the draft does.
	pub clear: &'a mut bool,
	pub busy: bool,
}

/// Post open target: an active thread, or an archived row admitted through the archive view.
enum Open {
	Active(Id),
	Archived(Id),
}

impl ForumUi {
	pub(crate) fn can_preview_draft(&self, forum: Id) -> bool {
		self.forum == Some(forum) && self.draft.as_ref().is_some_and(|draft| !draft.submitted)
	}

	pub(crate) fn paste_text(&self, field: egui::Id) -> Option<&str> {
		let draft = self.draft.as_ref()?;
		if field == title_id() {
			Some(&draft.title)
		} else if field == body_id() {
			Some(&draft.body)
		} else {
			None
		}
	}

	pub fn show(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		forum: Id,
		commands: &mut Vec<Command>,
		(session, staged, images): (
			&mut crate::scroll::Session,
			&mut Staged<'_>,
			&mut crate::avatars::Avatars,
		),
		(menu, view): (
			&mut crate::channel_menu::ChannelMenu,
			crate::shortcuts::ShortcutView<'_>,
		),
	) {
		if self.forum != Some(forum) {
			self.forum = Some(forum);
			self.query.clear();
			self.tags.clear();
			self.guidelines_expanded = false;
			self.mention_menu = crate::mentions::Menu::default();
			// Each forum opens the way its moderators set it up; members may change it.
			let defaults = state.forum_defaults(forum).cloned().unwrap_or_default();
			self.sort = defaults.sort;
			self.layout = defaults.layout;
			self.match_all = defaults.match_all;
			self.discard_draft(staged);
		}
		if let Some(draft) = &self.draft
			&& draft.submitted
			&& state.posting.pending.is_none()
			&& state.posting.error.is_none()
		{
			self.draft = None;
		}
		// Escape belongs to a picker or modal before it can discard a post. Holding
		// the key must not close the tray and then discard the draft on auto-repeat.
		if let Some(draft) = &mut self.draft
			&& ui.is_enabled()
			&& !egui::Popup::is_any_open(ui.ctx())
			&& ui.ctx().memory(|memory| memory.top_modal_layer().is_none())
			&& ui.input_mut(|input| {
				input.events.iter().any(|event| {
					matches!(
						event,
						egui::Event::Key {
							key: egui::Key::Escape,
							pressed: true,
							repeat: false,
							modifiers: egui::Modifiers::NONE,
							..
						}
					)
				}) && input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
			}) && !draft.media_tray.dismiss(ui.ctx())
		{
			self.discard_draft(staged);
		}
		if let Some(command) = state.request_forum_posts(forum, false) {
			commands.push(command);
		}
		let mut open = None;
		let mut archive_request = None;
		let mut posts_request = false;
		let mut server_search = false;
		let mut reaction_click = None;
		let mut summary_requests = Vec::new();
		let mut author_lookup = Vec::new();
		session
			.attach(
				ui,
				("forum", forum),
				egui::ScrollArea::vertical().auto_shrink([false, false]),
			)
			.show(ui, |ui| {
				egui::Frame::new()
					.inner_margin(egui::Margin {
						left: 16,
						right: 16,
						top: 12,
						bottom: 24,
					})
					.show(ui, |ui| {
						ui.set_width(ui.available_width());
						ui.spacing_mut().item_spacing.y = 10.0;
						if let Some(topic) = state
							.channel(forum)
							.and_then(|channel| channel.topic.as_deref())
							.map(str::trim)
							.filter(|topic| !topic.is_empty())
						{
							let colors = design::palette(ui);
							let first_line = topic.lines().next().unwrap_or(topic).trim();
							let overflows =
								topic.contains('\n') || first_line.chars().count() > 140;
							egui::Frame::new()
								.fill(colors.raised)
								.stroke(egui::Stroke::new(1.0, colors.border))
								.corner_radius(10)
								.inner_margin(egui::Margin::symmetric(12, 8))
								.show(ui, |ui| {
									ui.set_width(ui.available_width());
									ui.spacing_mut().item_spacing.y = 4.0;
									ui.horizontal(|ui| {
										ui.spacing_mut().item_spacing.x = 6.0;
										icons::inline(
											ui,
											icons::Icon::Bookmark,
											14.0,
											colors.muted,
										);
										ui.label(
											design::semibold(
												ui,
												crate::i18n::translate("forum-guidelines-title"),
												13.0,
											)
											.color(colors.text_strong),
										);
										if overflows {
											ui.with_layout(
												egui::Layout::right_to_left(egui::Align::Center),
												|ui| {
													if design::text_action(
														ui,
														if self.guidelines_expanded {
															"forum-guidelines-collapse"
														} else {
															"forum-guidelines-expand"
														},
													)
													.clicked()
													{
														self.guidelines_expanded =
															!self.guidelines_expanded;
													}
												},
											);
										}
									});
									let preview: String = if self.guidelines_expanded || !overflows
									{
										topic.to_owned()
									} else {
										let clipped: String =
											first_line.chars().take(140).collect();
										let clean = clipped.trim_end().trim_end_matches('.');
										format!("{clean}…")
									};
									ui.add(
										egui::Label::new(
											RichText::new(preview).size(13.0).color(colors.muted),
										)
										.wrap(),
									);
								});
						}
						server_search |= self.toolbar(ui, state, forum);
						if self.draft.is_some() {
							self.composer(ui, state, forum, commands, staged, images);
						}
						ui.horizontal(|ui| {
							ui.spacing_mut().item_spacing.x = 8.0;
							if self.sort_menu(ui) && state.can_load_posts(forum) {
								server_search = true;
							}
							self.layout_switcher(ui);
							self.tag_filter(ui, state, forum, images);
						});
						// Only tags the forum still offers filter; a removed one matches nothing.
						let offered = state.forum_tags(forum);
						self.tags
							.retain(|id| offered.iter().any(|tag| tag.id == *id));
						let query = self.query.trim().to_lowercase();
						let (tags, all) = (&self.tags, self.match_all);
						let matches = |post: &Channel| {
							(query.is_empty() || post.name.to_lowercase().contains(&query))
								&& carries(post, tags, all)
						};
						let filtered = !query.is_empty() || !tags.is_empty();
						let mut posts: Vec<&Channel> = state.forum_posts(forum);
						if self.sort == Sort::Created {
							posts.sort_by_key(|post| {
								(!post.is_pinned(), std::cmp::Reverse(post.id))
							});
						}
						let active: Vec<_> =
							posts.into_iter().filter(|post| matches(post)).collect();
						let archive = state
							.archives
							.as_ref()
							.filter(|view| view.parent == forum && view.kind == Kind::Public);
						let archived: Vec<&Channel> = archive
							.and_then(|view| view.page.as_ref())
							.map(|page| page.threads.iter().filter(|post| matches(post)).collect())
							.unwrap_or_default();
						let now = time::OffsetDateTime::now_utc();
						let loading = state.posts.parent == Some(forum) && state.posts.loading;
						if active.is_empty() && archived.is_empty() && !loading {
							let title = crate::i18n::translate_if_key(if filtered {
								"forum-show-no-posts-match"
							} else {
								"forum-show-no-posts-loaded"
							});
							let detail = crate::i18n::translate_if_key(if !query.is_empty() {
								"forum-no-loaded-titles-match"
							} else if filtered {
								"forum-show-no-loaded-post-carries-the-selected-tags-load-more-or"
							} else {
								"forum-show-nothing-is-posted-here-yet-archived-posts-load-on-request"
							});
							design::empty_state(ui, icons::Icon::Forum, &title, &detail);
							if filtered {
								ui.vertical_centered(|ui| {
									if design::text_action(ui, "forum-clear-post-filters").clicked()
									{
										self.query.clear();
										self.tags.clear();
										ui.ctx().request_repaint();
									}
								});
							}
						}
						let active: Vec<&Channel> = active
							.into_iter()
							.filter(|post| !archived.iter().any(|row| row.id == post.id))
							.collect();
						let responses = posts_view(
							ui,
							state,
							images,
							(&active, false),
							self.layout,
							now,
							&mut reaction_click,
						);
						for (post, response) in active.iter().zip(responses) {
							if summary_requests.len() < client_core::forum::SUMMARY_BATCH
								&& ui.is_rect_visible(response.rect)
								&& state.needs_post_summary(post.id)
							{
								summary_requests.push(post.id);
							}
							if state.selected == Some(forum)
								&& let Some(latest) = state.post_preview_message(post.id)
								&& !latest.webhook && latest.roles.is_empty()
								&& author_lookup.len() < client_core::member_search::LIMIT
								&& !author_lookup.contains(&latest.author_id)
							{
								author_lookup.push(latest.author_id);
							}
							menu.context(&response, state, post, view);
							if reaction_click.is_none() && response.clicked() {
								open = Some(Open::Active(post.id));
							}
						}
						posts_request = posts_footer(ui, state, forum);
						let responses = posts_view(
							ui,
							state,
							images,
							(&archived, true),
							self.layout,
							now,
							&mut reaction_click,
						);
						for (post, response) in archived.iter().zip(responses) {
							if summary_requests.len() < client_core::forum::SUMMARY_BATCH
								&& ui.is_rect_visible(response.rect)
								&& state.needs_post_summary(post.id)
							{
								summary_requests.push(post.id);
							}
							menu.context(&response, state, post, view);
							if reaction_click.is_none() && response.clicked() {
								open = Some(Open::Archived(post.id));
							}
						}
						ui.add_space(4.0);
						archive_request = archive_footer(ui, state, forum, archive);
					});
			});
		if let Some((post_id, emoji)) = reaction_click
			&& let Some(command) = state.prepare_forum_post_reaction(post_id, emoji)
		{
			commands.push(command);
		}
		if server_search {
			let name = (!self.query.trim().is_empty()).then(|| self.query.trim().to_owned());
			if let Some(command) =
				state.search_forum_posts(forum, self.sort, name, &self.tags, self.match_all)
			{
				commands.push(command);
			}
		}
		if open.is_none()
			&& let Some(command) = state.request_post_summaries(summary_requests)
		{
			commands.push(command);
		}
		if let Some(command) = state.request_author_members(&author_lookup) {
			commands.push(command);
		}
		if let Some(open) = open {
			match open {
				Open::Active(id) => {
					if let Some(command) = state.select(id) {
						commands.push(command);
					}
				}
				Open::Archived(id) => {
					if let Some(command) = state.open_archived_thread(id) {
						commands.push(command);
					}
				}
			}
		} else if let Some(before) = archive_request
			&& let Some(command) = state.request_archives(forum, Kind::Public, before)
		{
			commands.push(command);
		} else if posts_request {
			state.posts.error = None;
			if let Some(command) = state.request_forum_posts(forum, state.posts.loaded > 0) {
				commands.push(command);
			}
		}
	}

	fn toolbar(&mut self, ui: &mut egui::Ui, state: &State, forum: Id) -> bool {
		let colors = design::palette(ui);
		let mut server_search = false;
		let search_id = ui.scope_id().with(("forum-search-input", forum));
		let search_focused = ui.ctx().memory(|m| m.has_focus(search_id));
		let border_color = if search_focused {
			colors.accent.gamma_multiply(0.8)
		} else {
			colors.border
		};
		egui::Frame::new()
			.fill(colors.raised)
			.stroke(egui::Stroke::new(1.0, border_color))
			.corner_radius(10)
			.inner_margin(egui::Margin::symmetric(12, 6))
			.show(ui, |ui| {
				ui.set_width(ui.available_width());
				ui.horizontal(|ui| {
					ui.spacing_mut().item_spacing.x = 8.0;
					let allowed = state.can_create_post(forum);
					ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
						let can_new = allowed && self.draft.is_none();
						let button = ui.add_enabled(
							can_new,
							egui::Button::new((
								icons::atom(icons::Icon::Plus, 15.0, colors.accent_text),
								design::semibold(
									ui,
									crate::i18n::translate("forum-toolbar-new-post"),
									13.5,
								)
								.color(colors.accent_text),
							))
							.gap(5.0)
							.fill(colors.accent)
							.stroke(egui::Stroke::NONE)
							.corner_radius(8)
							.min_size(egui::vec2(0.0, 32.0)),
						);
						let button = if can_new {
							button.on_hover_cursor(egui::CursorIcon::PointingHand)
						} else {
							button
						};
						if button.clicked() {
							self.start_draft(String::new());
						}
						if !allowed && state.is_forum(forum) {
							button.on_disabled_hover_text(crate::i18n::translate(
								"forum-toolbar-posting-requires-a-connected-session-with-permission-to-send-here",
							));
						}
						if state.can_load_posts(forum)
							&& (!self.query.trim().is_empty() || !self.tags.is_empty())
							&& design::compact_button(
								ui,
								"forum-search-server",
								design::ButtonKind::Outline,
							)
							.clicked()
						{
							server_search = true;
						}
						if !self.query.is_empty()
							&& icons::button(
								ui,
								icons::Icon::Close,
								24.0,
								&crate::i18n::translate("forum-clear-post-filters"),
							)
							.clicked()
						{
							self.query.clear();
						}
						ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
							icons::inline(
								ui,
								icons::Icon::Search,
								18.0,
								if search_focused {
									colors.text
								} else {
									colors.muted
								},
							);
							let response = ui
								.add(
									egui::TextEdit::singleline(&mut self.query)
										.id(search_id)
										.align(egui::Align2::LEFT_CENTER)
										.char_limit(MAX_TITLE)
										.frame(egui::Frame::NONE)
										.hint_text(crate::i18n::translate(
											"forum-toolbar-search-posts",
										))
										.font(egui::TextStyle::Body)
										.desired_width(ui.available_width().max(60.0)),
								)
								.accessible_name(crate::i18n::translate(
									"forum-toolbar-search-posts",
								));
							if response.lost_focus()
								&& ui.input(|i| i.key_pressed(egui::Key::Enter))
								&& state.can_load_posts(forum)
							{
								server_search = true;
							}
						});
					});
				});
			});
		server_search
	}

	#[cfg(feature = "demo")]
	pub(crate) fn preview(&mut self, forum: Id, tags: &[Id], draft: Option<&str>) {
		self.forum = Some(forum);
		self.tags = tags.to_vec();
		if let Some(title) = draft {
			self.start_draft(title.to_owned());
		}
	}

	#[cfg(feature = "demo")]
	pub(crate) fn preview_layout(&mut self, layout: Layout) {
		self.layout = layout;
	}

	fn start_draft(&mut self, title: String) {
		self.draft = Some(Draft {
			title: title.trim().chars().take(MAX_TITLE).collect(),
			body: String::new(),
			// Tags the list is filtered by are a good guess for what the post is about.
			tags: self
				.tags
				.iter()
				.take(model::forum::MAX_APPLIED_TAGS)
				.copied()
				.collect(),
			focus: true,
			submitted: false,
			media_tray: MediaTray::default(),
		});
	}

	/// Sort & View dropdown; returns `true` when the user changes the server sort order.
	fn sort_menu(&mut self, ui: &mut egui::Ui) -> bool {
		let colors = design::palette(ui);
		let mut sort_changed = false;
		let button = action_pill(
			ui,
			(
				Some(icons::Icon::SortArrows),
				Some(icons::Icon::ChevronDown),
			),
			"forum-sort-menu-sort-view",
			TAG_HEIGHT,
			false,
		)
		.on_hover_text(format!(
			"{} {}, {} {}",
			crate::i18n::translate("forum-sort-menu-sorted-by"),
			sort_label(self.sort).to_lowercase(),
			crate::i18n::translate_if_key(match self.layout {
				Layout::List => "forum-sort-menu-list-2",
				Layout::Gallery => "forum-sort-menu-gallery-2",
			}),
			crate::i18n::translate("forum-sort-menu-view")
		));
		egui::Popup::menu(&button)
			.frame(crate::server_menu::popup_frame(ui.ctx()))
			.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
			.show(|ui| {
				ui.set_width(210.0);
				ui.spacing_mut().item_spacing.y = 1.0;
				egui::Frame::new()
					.inner_margin(egui::Margin {
						left: 8,
						right: 8,
						top: 4,
						bottom: 3,
					})
					.show(ui, |ui| {
						ui.label(design::eyebrow(
							ui,
							crate::i18n::translate("forum-sort-menu-sort-by"),
							colors.muted,
						));
					});
				for sort in [Sort::Activity, Sort::Created] {
					if crate::server_menu::plain_menu_row(ui, &sort_label(sort), self.sort == sort)
						.clicked()
					{
						if self.sort != sort {
							self.sort = sort;
							sort_changed = true;
						}
						ui.close();
					}
				}
				crate::server_menu::menu_separator(ui);
				egui::Frame::new()
					.inner_margin(egui::Margin {
						left: 8,
						right: 8,
						top: 4,
						bottom: 3,
					})
					.show(ui, |ui| {
						ui.label(design::eyebrow(
							ui,
							crate::i18n::translate("forum-sort-menu-view-as"),
							colors.muted,
						));
					});
				for (layout, label) in [
					(Layout::List, "forum-sort-menu-list"),
					(Layout::Gallery, "forum-sort-menu-gallery"),
				] {
					if crate::server_menu::plain_menu_row(ui, label, self.layout == layout)
						.clicked()
					{
						self.layout = layout;
						ui.close();
					}
				}
			});
		sort_changed
	}

	/// Direct 1-click segmented toggle between List View and Gallery View.
	fn layout_switcher(&mut self, ui: &mut egui::Ui) {
		let colors = design::palette(ui);
		let height = TAG_HEIGHT;
		let seg_w = 30.0;
		let total = egui::vec2(seg_w * 2.0 + 4.0, height);
		let (outer, _) = ui.allocate_exact_size(total, egui::Sense::hover());
		ui.painter().rect(
			outer,
			height / 2.0,
			colors.raised,
			egui::Stroke::new(1.0, colors.border),
			egui::StrokeKind::Inside,
		);
		let inner = outer.shrink(2.0);
		let left = egui::Rect::from_min_max(
			inner.left_top(),
			egui::pos2(inner.center().x, inner.bottom()),
		);
		let right = egui::Rect::from_min_max(
			egui::pos2(inner.center().x, inner.top()),
			inner.right_bottom(),
		);
		for (layout, rect, label, id_salt) in [
			(
				Layout::List,
				left,
				crate::i18n::translate("forum-sort-menu-list"),
				"forum-layout-list",
			),
			(
				Layout::Gallery,
				right,
				crate::i18n::translate("forum-sort-menu-gallery"),
				"forum-layout-gallery",
			),
		] {
			let selected = self.layout == layout;
			let response = ui
				.interact(rect, ui.scope_id().with(id_salt), egui::Sense::click())
				.on_hover_cursor(egui::CursorIcon::PointingHand)
				.on_hover_text(&label);
			response.widget_info(|| {
				egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, &label)
			});
			let hot = response.hovered() || response.has_focus();
			if selected {
				ui.painter()
					.rect_filled(rect, (height - 4.0) / 2.0, colors.selected);
			} else if hot {
				ui.painter()
					.rect_filled(rect, (height - 4.0) / 2.0, colors.hover);
			}
			let fg = if selected || hot {
				colors.text_strong
			} else {
				colors.muted
			};
			let c = rect.center();
			match layout {
				Layout::List => {
					for dy in [-4.0_f32, 0.0, 4.0] {
						ui.painter().rect_filled(
							egui::Rect::from_center_size(
								egui::pos2(c.x, c.y + dy),
								egui::vec2(12.0, 1.8),
							),
							0.9,
							fg,
						);
					}
				}
				Layout::Gallery => {
					for dx in [-3.2_f32, 3.2] {
						for dy in [-3.2_f32, 3.2] {
							ui.painter().rect_filled(
								egui::Rect::from_center_size(
									egui::pos2(c.x + dx, c.y + dy),
									egui::vec2(4.6, 4.6),
								),
								1.2,
								fg,
							);
						}
					}
				}
			}
			design::focus_outline(ui, &response, ((height - 4.0) / 2.0) as u8);
			if response.clicked() {
				self.layout = layout;
			}
		}
	}

	/// Discord's tag bar: the tags that fit as toggles, then a menu holding all of them.
	fn tag_filter(&mut self, ui: &mut egui::Ui, state: &State, forum: Id, images: &mut Avatars) {
		let colors = design::palette(ui);
		let offered = state.forum_tags(forum);
		if offered.is_empty() {
			return;
		}
		let (rule, _) = ui.allocate_exact_size(egui::vec2(1.0, 18.0), egui::Sense::hover());
		ui.painter().rect_filled(rule, 0, colors.border);
		let menu_label = if self.tags.is_empty() {
			crate::i18n::translate("forum-tag-filter-all")
		} else {
			crate::i18n::translate_args(
				"forum-tag-filter-selected",
				&[("count", &self.tags.len().to_string())],
			)
		};
		let menu_width = action_width(ui, &menu_label, TAG_HEIGHT, 1);
		let mut folded = false;
		for tag in offered {
			if pill_width(ui, tag, TAG_HEIGHT) + ui.spacing().item_spacing.x + menu_width
				> ui.available_width()
			{
				folded = true;
				break;
			}
			let selected = self.tags.contains(&tag.id);
			if tag_pill(
				ui,
				(images, state.demo),
				tag,
				selected,
				TAG_HEIGHT,
				egui::Sense::click(),
			)
			.clicked()
			{
				toggle(&mut self.tags, tag.id, usize::MAX);
			}
		}
		let button = action_pill(
			ui,
			(None, Some(icons::Icon::ChevronDown)),
			&menu_label,
			TAG_HEIGHT,
			!self.tags.is_empty(),
		);
		let button = if folded {
			button.on_hover_text(crate::i18n::translate("forum-tag-filter-more-tags"))
		} else {
			button
		};
		egui::Popup::menu(&button)
			.frame(crate::server_menu::popup_frame(ui.ctx()))
			.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
			.show(|ui| {
				egui::Frame::new()
					.inner_margin(egui::Margin::same(6))
					.show(ui, |ui| {
						ui.set_max_width(340.0);
						ui.spacing_mut().item_spacing = egui::vec2(6.0, 8.0);
						ui.horizontal(|ui| {
							ui.label(
								design::semibold(
									ui,
									crate::i18n::translate("forum-tag-filter-select-tags"),
									14.0,
								)
								.color(colors.text_strong),
							);
							count_badge(ui, self.tags.len());
						});
						ui.horizontal_wrapped(|ui| {
							for tag in offered {
								let selected = self.tags.contains(&tag.id);
								if tag_pill(
									ui,
									(images, state.demo),
									tag,
									selected,
									TAG_HEIGHT,
									egui::Sense::click(),
								)
								.clicked()
								{
									toggle(&mut self.tags, tag.id, usize::MAX);
								}
							}
						});
						crate::server_menu::menu_separator(ui);
						ui.horizontal(|ui| {
							ui.spacing_mut().item_spacing.x = 6.0;
							ui.label(
								RichText::new(crate::i18n::translate("forum-tag-filter-match"))
									.size(12.5)
									.color(colors.muted),
							);
							for (value, label, tip) in [
								(
									false,
									"forum-tag-filter-some",
									"forum-tag-filter-show-posts-with-any-selected-tag",
								),
								(
									true,
									"forum-tag-filter-all",
									"forum-tag-filter-show-only-posts-with-every-selected-tag",
								),
							] {
								let active = self.match_all == value;
								let pill = action_pill(ui, (None, None), label, 24.0, active)
									.on_hover_text(crate::i18n::translate(tip));
								if pill.clicked() {
									self.match_all = value;
								}
							}
							ui.with_layout(
								egui::Layout::right_to_left(egui::Align::Center),
								|ui| {
									let clear = ui.add_enabled(
										!self.tags.is_empty(),
										egui::Button::new(
											design::medium(
												ui,
												crate::i18n::translate(
													"forum-tag-filter-clear-all",
												),
												12.5,
											)
											.color(if self.tags.is_empty() {
												colors.muted.gamma_multiply(0.5)
											} else {
												colors.link
											}),
										)
										.frame(false),
									);
									let clear = if !self.tags.is_empty() {
										clear.on_hover_cursor(egui::CursorIcon::PointingHand)
									} else {
										clear
									};
									if clear.clicked() {
										self.tags.clear();
									}
								},
							);
						});
					});
			});
	}

	/// Drop the draft and anything staged with it; a discarded post keeps no selection.
	fn discard_draft(&mut self, staged: &mut Staged<'_>) {
		if self.draft.take().is_some() && !staged.files.is_empty() {
			*staged.clear = true;
		}
	}

	/// Discord's post composer: one card holding the title, the first message, its images and
	/// the actions that send them together.
	fn composer(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		forum: Id,
		commands: &mut Vec<Command>,
		staged: &mut Staged<'_>,
		images: &mut Avatars,
	) {
		let colors = design::palette(ui);
		let files_allowed = state.can_attach_post(forum);
		let posting = state.posting.pending.is_some() || staged.busy;
		let error = state.posting.error;
		let emoji = &mut self.emoji;
		let mention_menu = &mut self.mention_menu;
		let paste = &mut self.paste;
		let Some(draft) = self.draft.as_mut() else {
			return;
		};
		let mut submit = false;
		let mut cancel = false;
		let mut body_rect = None;
		egui::Frame::new()
			.fill(colors.raised)
			.stroke(egui::Stroke::new(1.0, colors.border))
			.corner_radius(12)
			.show(ui, |ui| {
				ui.set_width(ui.available_width());
				ui.spacing_mut().item_spacing.y = 0.0;
				egui::Frame::new()
					.inner_margin(egui::Margin::symmetric(16, 12))
					.show(ui, |ui| {
						ui.set_width(ui.available_width());
						ui.spacing_mut().item_spacing.y = 6.0;
						// Title aligns flush-left with the body; the discard button sits top-right.
						ui.horizontal(|ui| {
							ui.spacing_mut().item_spacing.x = 8.0;
							ui.with_layout(
								egui::Layout::right_to_left(egui::Align::Center),
								|ui| {
									if icons::button(
										ui,
										icons::Icon::Close,
										24.0,
										&crate::i18n::translate("forum-composer-discard-this-post"),
									)
									.clicked()
									{
										cancel = true;
									}
									ui.with_layout(
										egui::Layout::left_to_right(egui::Align::Center),
										|ui| {
											let title_selection =
												crate::text_menu::selection_for_menu(
													ui.ctx(),
													title_id(),
												);
											let title_pasted = crate::text_menu::begin_paste_undo(
												ui.ctx(),
												title_id(),
												&draft.title,
											);
											let mut title = ui.add(
												egui::TextEdit::singleline(&mut draft.title)
													.id(title_id())
													.align(egui::Align2::LEFT_CENTER)
													.char_limit(MAX_TITLE)
													.frame(egui::Frame::NONE)
													.font(egui::FontId::new(
														18.0,
														design::semibold_family(ui.ctx()),
													))
													.text_color(colors.text_strong)
													.hint_text(
														design::semibold(
															ui,
															crate::i18n::translate(
																"forum-composer-title",
															),
															18.0,
														)
														.color(colors.muted),
													)
													.desired_width(ui.available_width().max(80.0)),
											);
											if title_pasted {
												crate::text_menu::undo_checkpoint(
													ui.ctx(),
													title_id(),
													&draft.title,
												);
											}
											if crate::text_menu::show(
												&mut title,
												title_id(),
												&mut draft.title,
												true,
												title_selection,
											) {
												*paste =
													Some((state.generation, forum, title_id()));
											}
											let title = title.accessible_name(
												crate::i18n::translate("forum-composer-title"),
											);
											if draft.focus {
												title.request_focus();
												draft.focus = false;
											}
										},
									);
								},
							);
						});
						ui.horizontal_top(|ui| {
							ui.spacing_mut().item_spacing.x = 12.0;
							let fields = (ui.available_width() - THUMB - 12.0).max(160.0);
							ui.vertical(|ui| {
								ui.set_width(fields);
								ui.spacing_mut().item_spacing.y = 4.0;
								let suggestion_pointer =
									mention_menu.pointer_interacting(ui.ctx(), forum);
								if suggestion_pointer {
									ui.ctx().memory_mut(|m| m.request_focus(body_id()));
								}
								let body_focused = ui.ctx().memory(|m| m.has_focus(body_id()));
								let cursor_before =
									egui::text_edit::TextEditState::load(ui.ctx(), body_id())
										.and_then(|s| s.cursor.char_range())
										.filter(|r| r.is_empty())
										.map(|r| r.primary.index.0);
								let active_cursor =
									cursor_before.filter(|_| body_focused || suggestion_pointer);
								let mention_query =
									crate::mentions::user_query(&draft.body, active_cursor)
										.map(str::to_owned);
								let mention_users =
									if draft.body.contains("<@") || mention_query.is_some() {
										crate::mentions::matching_users(
											state,
											forum,
											mention_query.as_deref(),
										)
									} else {
										Vec::new()
									};
								mention_menu.refresh(
									state,
									forum,
									&draft.body,
									active_cursor,
									&mention_users,
								);
								if body_focused
									&& let Some(pick) = mention_menu.keys(ui.ctx())
									&& let Some(next_cursor) = crate::mentions::insert_checked(
										state,
										forum,
										&mut draft.body,
										pick,
										true,
									) {
									let mut edit_state =
										egui::text_edit::TextEditState::load(ui.ctx(), body_id())
											.unwrap_or_default();
									edit_state.cursor.set_char_range(Some(
										egui::text::CCursorRange::one(egui::text::CCursor::new(
											next_cursor,
										)),
									));
									edit_state.store(ui.ctx(), body_id());
								}
								let body_selection =
									crate::text_menu::selection_for_menu(ui.ctx(), body_id());
								let body_pasted = crate::text_menu::begin_paste_undo(
									ui.ctx(),
									body_id(),
									&draft.body,
								);
								let mut body = ui.add(
									egui::TextEdit::multiline(&mut draft.body)
										.id(body_id())
										.char_limit(
											MAX_CONTENT + model::message_options::PREFIX_ALLOWANCE,
										)
										.frame(egui::Frame::NONE)
										.hint_text(
											RichText::new(crate::i18n::translate(
												"forum-composer-enter-a-message",
											))
											.size(14.5)
											.color(colors.muted),
										)
										.desired_rows(3)
										.desired_width(f32::INFINITY),
								);
								body_rect = Some(body.rect);
								if body_pasted {
									crate::text_menu::undo_checkpoint(
										ui.ctx(),
										body_id(),
										&draft.body,
									);
								}
								if crate::text_menu::show(
									&mut body,
									body_id(),
									&mut draft.body,
									true,
									body_selection,
								) {
									*paste = Some((state.generation, forum, body_id()));
								}
								body.accessible_name(crate::i18n::translate(
									"forum-composer-enter-a-message",
								));
								post_tags(ui, state, forum, &mut draft.tags, images);
							});
							// Discord parks the image control beside the fields, not under them.
							ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
								let enabled = files_allowed
									&& !posting && staged.files.len()
									< client_core::MAX_ATTACHMENTS;
								media_box(
									ui,
									staged,
									enabled,
									files_allowed,
									&mut draft.media_tray,
								);
							});
						});
					});
				let (rule, _) = ui.allocate_exact_size(
					egui::vec2(ui.available_width(), 1.0),
					egui::Sense::hover(),
				);
				ui.painter()
					.rect_filled(rule, 0, colors.border.gamma_multiply(0.75));
				egui::Frame::new()
					.inner_margin(egui::Margin::symmetric(12, 8))
					.show(ui, |ui| {
						ui.set_width(ui.available_width());
						ui.horizontal_wrapped(|ui| {
							ui.spacing_mut().item_spacing.x = 4.0;
							let emoji_trigger = icons::button(
								ui,
								icons::Icon::Smile,
								26.0,
								&crate::i18n::translate("forum-composer-emoji"),
							);
							if emoji_trigger.clicked() {
								emoji.open_choice(state, forum, &emoji_trigger, false);
							}
							if let Some(Some(picked)) =
								emoji.show_choice(ui, state, forum, images, &emoji_trigger)
							{
								let token =
									format_reaction_emoji_for_composer(state, forum, &picked);
								let mut edit_state =
									egui::text_edit::TextEditState::load(ui.ctx(), body_id())
										.unwrap_or_default();
								let range = edit_state.cursor.char_range();
								crate::text_menu::undo_checkpoint(ui.ctx(), body_id(), &draft.body);
								if let Some(next_cursor) = crate::emoji_picker::insert(
									&mut draft.body,
									&token,
									range,
									MAX_CONTENT * 4,
									false,
								) {
									edit_state =
										egui::text_edit::TextEditState::load(ui.ctx(), body_id())
											.unwrap_or_default();
									edit_state.cursor.set_char_range(Some(
										egui::text::CCursorRange::one(egui::text::CCursor::new(
											next_cursor,
										)),
									));
									edit_state.store(ui.ctx(), body_id());
									crate::text_menu::undo_checkpoint(
										ui.ctx(),
										body_id(),
										&draft.body,
									);
									ui.ctx().memory_mut(|m| m.request_focus(body_id()));
								}
							}
							ui.scope(|ui| {
								ui.visuals_mut().widgets.hovered.bg_stroke = egui::Stroke::NONE;
								ui.visuals_mut().widgets.active.bg_stroke = egui::Stroke::NONE;
								for (label, style, tip) in [
									("B", crate::formatting::Style::Bold, "Bold"),
									("I", crate::formatting::Style::Italic, "Italic"),
									("`", crate::formatting::Style::Code, "Inline code"),
									("||", crate::formatting::Style::Spoiler, "Spoiler"),
									(">", crate::formatting::Style::Quote, "Quote"),
								] {
									let rich = match style {
										crate::formatting::Style::Bold => {
											design::semibold(ui, label, 13.0).color(colors.muted)
										}
										crate::formatting::Style::Italic => RichText::new(label)
											.italics()
											.size(13.0)
											.color(colors.muted),
										crate::formatting::Style::Code => RichText::new(label)
											.monospace()
											.size(13.0)
											.color(colors.muted),
										_ => design::medium(ui, label, 12.5).color(colors.muted),
									};
									let button = ui
										.add(
											egui::Button::new(rich)
												.frame_when_inactive(false)
												.min_size(egui::vec2(26.0, 26.0))
												.corner_radius(6),
										)
										.on_hover_cursor(egui::CursorIcon::PointingHand)
										.on_hover_text(tip);
									if button.clicked() {
										apply_forum_format(ui.ctx(), &mut draft.body, style);
									}
								}
							});
							ui.with_layout(
								egui::Layout::right_to_left(egui::Align::Center),
								|ui| {
									let ready = state.can_create_post(forum)
										&& !draft.title.trim().is_empty()
										&& model::message_options::valid(
											model::message_options::starter(&draft.body),
											MAX_CONTENT,
											!staged.files.is_empty(),
										) && (!draft.tags.is_empty()
										|| !state.forum_requires_tag(forum));
									let can_post = ready && !draft.submitted && !posting;
									let post = ui.add_enabled(
										can_post,
										egui::Button::new(
											design::semibold(
												ui,
												crate::i18n::translate("forum-composer-post"),
												13.5,
											)
											.color(colors.accent_text),
										)
										.fill(colors.accent)
										.stroke(egui::Stroke::NONE)
										.corner_radius(8)
										.min_size(egui::vec2(88.0, 32.0)),
									);
									let post = if can_post {
										post.on_hover_cursor(egui::CursorIcon::PointingHand)
									} else {
										post
									};
									submit = post.clicked();
									if posting {
										ui.label(
											RichText::new(crate::i18n::translate(
												"forum-composer-posting",
											))
											.color(colors.muted),
										);
									} else if let Some(error) = error {
										ui.label(RichText::new(error).color(colors.danger));
									}
									ui.label(
										RichText::new(format!(
											"{}/{MAX_TITLE} · {}/{MAX_CONTENT}",
											draft.title.chars().count(),
											model::message_options::content(
												model::message_options::starter(&draft.body)
											)
											.0
											.chars()
											.count()
										))
										.size(11.5)
										.color(colors.muted),
									);
								},
							);
						});
					});
			});
		if let Some(rect) = body_rect
			&& let Some(pick) = mention_menu.show(ui, rect, images, state.demo)
			&& let Some(next_cursor) =
				crate::mentions::insert_checked(state, forum, &mut draft.body, pick, true)
		{
			let mut edit_state =
				egui::text_edit::TextEditState::load(ui.ctx(), body_id()).unwrap_or_default();
			edit_state
				.cursor
				.set_char_range(Some(egui::text::CCursorRange::one(
					egui::text::CCursor::new(next_cursor),
				)));
			edit_state.store(ui.ctx(), body_id());
			ui.ctx().memory_mut(|m| m.request_focus(body_id()));
		}
		if cancel {
			self.discard_draft(staged);
			state.posting.error = None;
		} else if submit {
			let names: Vec<&str> = staged.files.iter().map(|(name, _)| name.as_str()).collect();
			if let Some(command) = state.create_post_with_attachments(
				forum,
				&draft.title,
				&draft.body,
				&names,
				&draft.tags,
			) {
				draft.submitted = true;
				commands.push(command);
			}
		}
	}
}

fn format_reaction_emoji_for_composer(
	state: &State,
	_forum: Id,
	emoji: &model::ReactionEmoji,
) -> String {
	match emoji.id {
		Some(id) => {
			let animated = state
				.custom_emoji(id)
				.is_some_and(|(_, custom)| custom.animated);
			let name = emoji.name.as_deref().unwrap_or("emoji");
			format!("<{}:{name}:{}>", if animated { "a" } else { "" }, id.0)
		}
		None => emoji.name.clone().unwrap_or_default(),
	}
}

fn apply_forum_format(ctx: &egui::Context, body: &mut String, style: crate::formatting::Style) {
	let range = egui::text_edit::TextEditState::load(ctx, body_id())
		.and_then(|state| state.cursor.char_range());
	crate::text_menu::undo_checkpoint(ctx, body_id(), body);
	if let Some(next_range) = crate::formatting::apply(body, style, range, MAX_CONTENT * 4, true) {
		let mut edit_state =
			egui::text_edit::TextEditState::load(ctx, body_id()).unwrap_or_default();
		edit_state.cursor.set_char_range(Some(next_range));
		edit_state.store(ctx, body_id());
		crate::text_menu::undo_checkpoint(ctx, body_id(), body);
		ctx.memory_mut(|m| m.request_focus(body_id()));
	}
}

/// Discord's post media control: an add button, or the first chosen file with the number
/// chosen; hovering it opens a tray with every file, its remove buttons and another add button.
fn media_box(
	ui: &mut egui::Ui,
	staged: &mut Staged<'_>,
	enabled: bool,
	files_allowed: bool,
	tray: &mut MediaTray,
) {
	let colors = design::palette(ui);
	let hint = if files_allowed {
		crate::i18n::translate("forum-composer-add-images-or-files-up-to-10-files-and-500")
	} else {
		crate::i18n::translate("forum-composer-attaching-files-is-unavailable-in-this-forum")
	};
	if staged.files.is_empty() {
		*tray = MediaTray::Closed;
		let response = add_tile(ui, enabled);
		if response.clicked() {
			*staged.choose = true;
		}
		response.on_hover_text(hint);
		return;
	}
	let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(THUMB), egui::Sense::hover());
	let response = ui.interact(
		rect,
		ui.scope_id().with("forum-media-summary"),
		egui::Sense::click(),
	);
	media_tile(ui, rect, staged, 0);
	let count = staged.files.len().to_string();
	let badge = egui::Rect::from_center_size(
		rect.right_top() + egui::vec2(-4.0, 4.0),
		egui::vec2(if count.len() > 1 { 26.0 } else { 20.0 }, 20.0),
	);
	ui.painter().rect(
		badge,
		10,
		colors.accent,
		egui::Stroke::new(2.0, colors.raised),
		egui::StrokeKind::Outside,
	);
	ui.painter().text(
		badge.center(),
		egui::Align2::CENTER_CENTER,
		&count,
		egui::FontId::new(12.0, design::semibold_family(ui.ctx())),
		colors.accent_text,
	);
	response.widget_info(|| {
		egui::WidgetInfo::labeled(
			egui::Role::Button,
			ui.is_enabled(),
			crate::i18n::translate_count("forum-composer-attached-files", staged.files.len(), &[]),
		)
	});
	// This tray is a separate foreground area, so it cannot inherit a modal's disabled UI.
	if !ui.is_enabled() {
		return;
	}
	let engaged = response.hovered() || response.has_focus();
	if response.clicked() || (!matches!(tray, MediaTray::Dismissed) && engaged) {
		*tray = MediaTray::Open(response.id);
	} else if matches!(tray, MediaTray::Dismissed) && !engaged {
		*tray = MediaTray::Closed;
	}
	if !tray.is_open() {
		return;
	}
	const GAP: f32 = 8.0;
	const PAD: f32 = 8.0;
	let tiles = staged.files.len() + usize::from(enabled);
	let width = tiles as f32 * THUMB + (tiles - 1) as f32 * GAP + 2.0 * PAD;
	let width = width.min(ui.ctx().viewport_rect().width() - 2.0 * PAD);
	let mut tray_focused = false;
	let tray_id = ui.scope_id().with("post-media-tray");
	let shown = egui::Area::new(tray_id)
		.order(egui::Order::Foreground)
		.fixed_pos(rect.right_top() + egui::vec2(PAD - width, -PAD))
		.show(ui.ctx(), |ui| {
			egui::Frame::new()
				.fill(colors.raised)
				.stroke(egui::Stroke::new(1.0, colors.border))
				.corner_radius(12)
				.inner_margin(PAD)
				.shadow(ui.visuals().popup_shadow)
				.show(ui, |ui| {
					ui.set_width((width - 2.0 * PAD).max(THUMB));
					ui.horizontal_wrapped(|ui| {
						ui.spacing_mut().item_spacing.x = GAP;
						for index in 0..staged.files.len() {
							let (tile, hovered) = ui.allocate_exact_size(
								egui::Vec2::splat(THUMB),
								egui::Sense::hover(),
							);
							media_tile(ui, tile, staged, index);
							if let Some(&(key, false)) = staged.spoilers.get(index)
								&& files_allowed && !staged.busy
								&& staged.textures.get(index).is_some_and(Option::is_some)
							{
								let preview = crate::attachments::staged_preview_button(
									ui,
									tile,
									tray_id.with(("preview", key)),
									&staged.files[index].0,
								);
								tray_focused |= preview.has_focus();
								if preview.clicked() {
									*staged.preview = Some((key, response.id));
								}
							}
							let remove = egui::Rect::from_min_size(
								tile.right_top() + egui::vec2(-26.0, 4.0),
								egui::Vec2::splat(22.0),
							);
							if let Some(&(key, spoiler)) = staged.spoilers.get(index) {
								let mut control = ui.new_child(
									egui::UiBuilder::new()
										.scope_id(tray_id.with(("spoiler", key)))
										.max_rect(remove.translate(egui::vec2(-24.0, 0.0))),
								);
								if staged.busy {
									control.disable();
								}
								let toggle =
									crate::attachments::spoiler_toggle(&mut control, 22.0, spoiler);
								tray_focused |= toggle.has_focus();
								if toggle.clicked() {
									*staged.toggle_spoiler = Some(index);
								}
							}
							let button = ui.interact(
								remove,
								tray_id.with(("remove", index)),
								if staged.busy {
									egui::Sense::hover()
								} else {
									egui::Sense::click()
								},
							);
							tray_focused |= button.has_focus();
							if !staged.busy
								&& (hovered.hovered() || button.hovered() || button.has_focus())
							{
								ui.painter().rect_filled(
									remove,
									6,
									egui::Color32::from_black_alpha(if button.hovered() {
										220
									} else {
										170
									}),
								);
								icons::paint(
									ui.painter(),
									icons::Icon::Trash,
									remove.shrink(4.0),
									colors.danger,
								);
							}
							let name = &staged.files[index].0;
							button.widget_info(|| {
								egui::WidgetInfo::labeled(
									egui::Role::Button,
									!staged.busy,
									crate::i18n::translate_args(
										"forum-composer-remove-file",
										&[("file", name)],
									),
								)
							});
							if button.clicked() {
								*staged.remove = Some(index);
							}
							hovered.on_hover_text(name);
						}
						if enabled {
							let add = add_tile(ui, true);
							tray_focused |= add.has_focus();
							if add.clicked() {
								*staged.choose = true;
							}
							add.on_hover_text(hint.clone());
						}
					});
				});
		});
	// Keep keyboard controls alive even when the pointer is outside the tray.
	let pointer = ui.ctx().pointer_hover_pos();
	let kept = pointer.is_some_and(|pointer| {
		shown.response.rect.expand(4.0).contains(pointer) || rect.contains(pointer)
	}) || response.has_focus()
		|| tray_focused;
	if !kept {
		*tray = MediaTray::Closed;
	}
}

/// The square add-images button.
fn add_tile(ui: &mut egui::Ui, enabled: bool) -> egui::Response {
	let colors = design::palette(ui);
	let (rect, response) = ui.allocate_exact_size(
		egui::Vec2::splat(THUMB),
		if enabled {
			egui::Sense::click()
		} else {
			egui::Sense::hover()
		},
	);
	let hovered = enabled && (response.hovered() || response.has_focus());
	ui.painter().rect(
		rect,
		10,
		if hovered {
			colors.hover
		} else {
			colors.sidebar
		},
		egui::Stroke::new(1.0, colors.border),
		egui::StrokeKind::Inside,
	);
	icons::paint(
		ui.painter(),
		icons::Icon::Image,
		egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(30.0)),
		if !enabled {
			colors.muted.gamma_multiply(0.5)
		} else if hovered {
			colors.text_strong
		} else {
			colors.text
		},
	);
	response.widget_info(|| {
		egui::WidgetInfo::labeled(
			egui::Role::Button,
			enabled,
			crate::i18n::translate("forum-composer-add-images-to-this-post"),
		)
	});
	response
}

/// One chosen file: its image, or its file-type icon.
fn media_tile(ui: &egui::Ui, rect: egui::Rect, staged: &Staged<'_>, index: usize) {
	let colors = design::palette(ui);
	if staged.spoilers.get(index).map_or_else(
		|| staged.files[index].0.starts_with("SPOILER_"),
		|(_, spoiler)| *spoiler,
	) {
		crate::attachments::spoiler_cover(ui, rect);
		return;
	}
	match staged.textures.get(index).and_then(Option::as_ref) {
		Some(texture) => {
			crate::emoji_picker::paint_cover(ui, rect, (texture.id(), texture.size()), 10);
		}
		None => {
			ui.painter().rect(
				rect,
				10,
				colors.sidebar,
				egui::Stroke::new(1.0, colors.border),
				egui::StrokeKind::Inside,
			);
			let kind = crate::attachments::file_kind(&staged.files[index].0, None);
			icons::paint(
				ui.painter(),
				kind.icon(),
				egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(30.0)),
				colors.text,
			);
		}
	}
}

/// Add or remove one tag, refusing additions past `limit`.
fn toggle(tags: &mut Vec<Id>, id: Id, limit: usize) {
	if let Some(index) = tags.iter().position(|known| *known == id) {
		tags.remove(index);
	} else if tags.len() < limit {
		tags.push(id);
	}
}

/// Does a post carry the selected tags: any of them, or every one with `all`?
fn carries(post: &Channel, selected: &[Id], all: bool) -> bool {
	let applied = post
		.tags
		.as_deref()
		.map_or(&[][..], |tags| tags.applied.as_slice());
	selected.is_empty()
		|| if all {
			selected.iter().all(|id| applied.contains(id))
		} else {
			selected.iter().any(|id| applied.contains(id))
		}
}

/// The composer's tag row: picked tags (click to remove) and a menu offering the rest.
fn post_tags(
	ui: &mut egui::Ui,
	state: &State,
	forum: Id,
	picked: &mut Vec<Id>,
	images: &mut Avatars,
) {
	let offered = state.forum_tags(forum);
	if offered.is_empty() {
		return;
	}
	let colors = design::palette(ui);
	let demo = state.demo;
	let required = state.forum_requires_tag(forum);
	picked.retain(|id| offered.iter().any(|tag| tag.id == *id));
	ui.add_space(6.0);
	ui.horizontal_wrapped(|ui| {
		ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
		let mut removed = None;
		for tag in offered.iter().filter(|tag| picked.contains(&tag.id)) {
			if tag_pill(
				ui,
				(images, demo),
				tag,
				true,
				CARD_TAG_HEIGHT,
				egui::Sense::click(),
			)
			.on_hover_text(crate::i18n::translate("forum-post-tags-remove-tag"))
			.clicked()
			{
				removed = Some(tag.id);
			}
		}
		picked.retain(|id| Some(*id) != removed);
		let full = picked.len() >= model::forum::MAX_APPLIED_TAGS;
		let button = ui
			.add_enabled_ui(!full, |ui| {
				action_pill(
					ui,
					(Some(icons::Icon::Plus), None),
					if picked.is_empty() {
						"forum-post-tags-add-tags"
					} else {
						"forum-post-tags-add-tag"
					},
					CARD_TAG_HEIGHT,
					false,
				)
			})
			.inner;
		let button = if full {
			button.on_disabled_hover_text(crate::i18n::translate(
				"forum-post-tags-a-post-can-carry-up-to-5-tags",
			))
		} else {
			button
		};
		if required && picked.is_empty() {
			ui.label(
				RichText::new(crate::i18n::translate(
					"forum-post-tags-this-forum-requires-a-tag",
				))
				.size(12.0)
				.color(colors.muted),
			);
		}
		egui::Popup::menu(&button)
			.frame(crate::server_menu::popup_frame(ui.ctx()))
			.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
			.show(|ui| {
				egui::Frame::new()
					.inner_margin(egui::Margin::same(6))
					.show(ui, |ui| {
						ui.set_max_width(340.0);
						ui.spacing_mut().item_spacing = egui::vec2(6.0, 8.0);
						ui.horizontal(|ui| {
							ui.label(
								design::semibold(
									ui,
									crate::i18n::translate("forum-post-tags-select-tags"),
									14.0,
								)
								.color(colors.text_strong),
							);
							count_badge(ui, picked.len());
							ui.label(
								RichText::new(format!(
									"{} {}",
									crate::i18n::translate("forum-post-tags-up-to"),
									model::forum::MAX_APPLIED_TAGS
								))
								.size(12.0)
								.color(colors.muted),
							);
						});
						ui.horizontal_wrapped(|ui| {
							for tag in offered {
								let selected = picked.contains(&tag.id);
								let allowed = selected
									|| (picked.len() < model::forum::MAX_APPLIED_TAGS
										&& state.can_apply_tag(forum, tag));
								let pill = ui
									.add_enabled_ui(allowed, |ui| {
										tag_pill(
											ui,
											(images, demo),
											tag,
											selected,
											TAG_HEIGHT,
											egui::Sense::click(),
										)
									})
									.inner;
								let pill = if tag.moderated && !state.can_apply_tag(forum, tag) {
									pill.on_disabled_hover_text(crate::i18n::translate(
										"forum-post-tags-only-moderators-can-apply-this-tag",
									))
								} else {
									pill
								};
								if pill.clicked() {
									toggle(picked, tag.id, model::forum::MAX_APPLIED_TAGS);
								}
							}
						});
					});
			});
	});
}

fn action_width(ui: &egui::Ui, label: &str, height: f32, icons: usize) -> f32 {
	let text = ui
		.painter()
		.layout_no_wrap(label.to_owned(), tag_font(ui, height), egui::Color32::WHITE)
		.size()
		.x;
	(height * 0.45).round() * 2.0 + text + icons as f32 * ((height * 0.5).round() + 6.0)
}

/// A pill button with an optional icon before and after its label.
fn action_pill(
	ui: &mut egui::Ui,
	(leading, trailing): (Option<icons::Icon>, Option<icons::Icon>),
	label: &str,
	height: f32,
	active: bool,
) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let colors = design::palette(ui);
	let count = usize::from(leading.is_some()) + usize::from(trailing.is_some());
	let (rect, response) = ui.allocate_exact_size(
		egui::vec2(action_width(ui, &label, height, count), height),
		egui::Sense::click(),
	);
	let enabled = ui.is_enabled();
	let response = if enabled {
		response.on_hover_cursor(egui::CursorIcon::PointingHand)
	} else {
		response
	};
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &label));
	if !ui.is_rect_visible(rect) {
		return response;
	}
	let hot = enabled && (response.hovered() || response.has_focus());
	let fill = if active || response.is_pointer_button_down_on() {
		colors.selected
	} else if hot {
		colors.hover
	} else {
		colors.raised
	};
	let text = match (enabled, active || hot) {
		(false, _) => colors.muted.gamma_multiply(0.5),
		(true, true) => colors.text_strong,
		(true, false) => colors.muted,
	};
	let painter = ui.painter();
	painter.rect(
		rect,
		height / 2.0,
		fill,
		egui::Stroke::new(1.0, colors.border),
		egui::StrokeKind::Inside,
	);
	if response.has_focus() {
		painter.rect_stroke(
			rect.expand(2.0),
			height / 2.0 + 2.0,
			egui::Stroke::new(2.0, colors.accent),
			egui::StrokeKind::Outside,
		);
	}
	let icon_size = (height * 0.5).round();
	let mut x = rect.left() + (height * 0.45).round();
	let icon_rect = |x: f32| {
		egui::Rect::from_min_size(
			egui::pos2(x, rect.center().y - icon_size / 2.0),
			egui::Vec2::splat(icon_size),
		)
	};
	if let Some(icon) = leading {
		icons::paint(painter, icon, icon_rect(x), text);
		x += icon_size + 6.0;
	}
	let galley = painter.layout_no_wrap(label, tag_font(ui, height), text);
	let width = galley.size().x;
	painter.galley(
		egui::pos2(x, rect.center().y - galley.size().y / 2.0),
		galley,
		text,
	);
	if let Some(icon) = trailing {
		icons::paint(painter, icon, icon_rect(x + width + 6.0), text);
	}
	response
}

/// The accent count beside "Select Tags".
fn count_badge(ui: &mut egui::Ui, count: usize) {
	let colors = design::palette(ui);
	let galley = ui.painter().layout_no_wrap(
		count.to_string(),
		egui::FontId::new(12.0, design::semibold_family(ui.ctx())),
		colors.accent_text,
	);
	let (rect, _) = ui.allocate_exact_size(
		egui::vec2((galley.size().x + 10.0).max(20.0), 20.0),
		egui::Sense::hover(),
	);
	ui.painter().rect_filled(rect, 10, colors.accent);
	ui.painter().galley(
		rect.center() - galley.size() / 2.0,
		galley,
		colors.accent_text,
	);
}

fn tag_font(ui: &egui::Ui, height: f32) -> egui::FontId {
	if height < TAG_HEIGHT {
		egui::FontId::new(11.5, design::medium_family(ui.ctx()))
	} else {
		egui::FontId::new(13.5, design::semibold_family(ui.ctx()))
	}
}

/// Does this emoji have artwork to paint: a custom emoji, or a Unicode one in the atlas?
fn has_emoji(ctx: &egui::Context, id: Option<Id>, name: Option<&str>) -> bool {
	id.is_some()
		|| name.is_some_and(|name| crate::emoji::lookup(name).is_some() && crate::emoji::ready(ctx))
}

/// Paint a custom emoji from the image cache, or a Unicode one from the Twemoji atlas,
/// falling back cleanly so emoji slots never collapse into blank holes.
pub(crate) fn paint_emoji(
	ui: &egui::Ui,
	(images, demo): (&mut Avatars, bool),
	(id, name): (Option<Id>, Option<&str>),
	rect: egui::Rect,
) {
	let image = match id {
		Some(id) => images.custom_image(ui.ctx(), id, rect.width(), demo),
		None => name.and_then(|name| crate::emoji::image(ui.ctx(), name, rect.width())),
	};
	if let Some(image) = image {
		image.paint_at(ui, rect);
		return;
	}
	let colors = design::palette(ui);
	if id.is_none()
		&& let Some(text) = name.map(str::trim).filter(|text| !text.is_empty())
	{
		let galley = ui.painter().layout_no_wrap(
			text.to_owned(),
			egui::FontId::proportional((rect.height() * 0.78).clamp(10.0, 16.0)),
			colors.text,
		);
		let pos = rect.center() - galley.size() / 2.0;
		ui.painter()
			.with_clip_rect(rect.expand(2.0))
			.galley(pos, galley, colors.text);
	} else {
		icons::paint(
			ui.painter(),
			icons::Icon::Smile,
			rect.shrink(1.0),
			colors.muted.gamma_multiply(0.55),
		);
	}
}

pub(crate) fn pill_width(ui: &egui::Ui, tag: &Tag, height: f32) -> f32 {
	let text = ui
		.painter()
		.layout_no_wrap(tag.name.clone(), tag_font(ui, height), egui::Color32::WHITE)
		.size()
		.x;
	let emoji = if has_emoji(ui.ctx(), tag.emoji_id, tag.emoji_name.as_deref()) {
		(height * 0.6).round() + 5.0
	} else {
		0.0
	};
	(height * 0.42).round() * 2.0 + text + emoji
}

/// One rounded tag with its emoji: accent-filled when selected, quiet otherwise.
pub(crate) fn tag_pill(
	ui: &mut egui::Ui,
	(images, demo): (&mut Avatars, bool),
	tag: &Tag,
	selected: bool,
	height: f32,
	sense: egui::Sense,
) -> egui::Response {
	let colors = design::palette(ui);
	let (rect, response) =
		ui.allocate_exact_size(egui::vec2(pill_width(ui, tag, height), height), sense);
	let enabled = ui.is_enabled();
	let interactive = sense.senses_click();
	let response = if interactive && enabled {
		response.on_hover_cursor(egui::CursorIcon::PointingHand)
	} else {
		response
	};
	if interactive {
		response.widget_info(|| {
			egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, selected, &tag.name)
		});
	}
	if !ui.is_rect_visible(rect) {
		return response;
	}
	let hot = interactive && enabled && (response.hovered() || response.has_focus());
	let recessed_card_chip = !interactive && height < TAG_HEIGHT;
	let (fill, stroke, text) = if selected {
		(colors.accent, colors.accent, colors.accent_text)
	} else if hot {
		(colors.hover, colors.border, colors.text_strong)
	} else if recessed_card_chip {
		(
			design::mix(colors.sidebar, colors.chat, 0.45),
			colors.border.gamma_multiply(0.85),
			colors.text,
		)
	} else {
		(colors.raised, colors.border, colors.text_strong)
	};
	let text = if enabled {
		text
	} else {
		text.gamma_multiply(0.45)
	};
	ui.painter().rect(
		rect,
		height / 2.0,
		fill,
		egui::Stroke::new(1.0, stroke),
		egui::StrokeKind::Inside,
	);
	if response.has_focus() {
		ui.painter().rect_stroke(
			rect.expand(2.0),
			height / 2.0 + 2.0,
			egui::Stroke::new(2.0, colors.accent),
			egui::StrokeKind::Outside,
		);
	}
	let mut x = rect.left() + (height * 0.42).round();
	if has_emoji(ui.ctx(), tag.emoji_id, tag.emoji_name.as_deref()) {
		let size = (height * 0.6).round();
		paint_emoji(
			ui,
			(images, demo),
			(tag.emoji_id, tag.emoji_name.as_deref()),
			egui::Rect::from_min_size(
				egui::pos2(x, rect.center().y - size / 2.0),
				egui::Vec2::splat(size),
			),
		);
		x += size + 5.0;
	}
	let galley = ui
		.painter()
		.layout_no_wrap(tag.name.clone(), tag_font(ui, height), text);
	ui.painter().galley(
		egui::pos2(x, rect.center().y - galley.size().y / 2.0),
		galley,
		text,
	);
	response
}

/// High-contrast foreground for accent-tinted pills (`Pinned`, `New`) in dark and light themes.
fn accent_tint_fg(colors: design::Palette) -> egui::Color32 {
	if colors.is_dark() {
		design::mix(colors.accent, egui::Color32::WHITE, 0.45)
	} else {
		colors.accent
	}
}

/// Paint a compact tinted badge pill directly at a deterministic height so inline rows stay centered.
fn paint_inline_badge(
	ui: &mut egui::Ui,
	icon: Option<icons::Icon>,
	label: &str,
	height: f32,
	fill: egui::Color32,
	stroke: Option<egui::Color32>,
	fg: egui::Color32,
) {
	let font = egui::FontId::new(11.0, design::semibold_family(ui.ctx()));
	let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
	let icon_w = icon.map_or(0.0, |_| 11.0 + 3.0);
	let width = (6.0 + icon_w + galley.size().x + 6.0).ceil();
	let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
	if !ui.is_rect_visible(rect) {
		return;
	}
	let stroke = stroke.map_or(egui::Stroke::NONE, |color| egui::Stroke::new(1.0, color));
	ui.painter()
		.rect(rect, 5.0, fill, stroke, egui::StrokeKind::Inside);
	let mut x = rect.left() + 6.0;
	if let Some(icon) = icon {
		icons::paint(
			ui.painter(),
			icon,
			egui::Rect::from_min_size(
				egui::pos2(x, rect.center().y - 5.5),
				egui::Vec2::splat(11.0),
			),
			fg,
		);
		x += 14.0;
	}
	ui.painter().galley(
		egui::pos2(x, rect.center().y - galley.size().y / 2.0),
		galley,
		fg,
	);
}

/// Crisp `Pinned` pill badge with leading pin icon, legible on dark and light surfaces.
fn pinned_badge(ui: &mut egui::Ui) {
	let colors = design::palette(ui);
	let fg = accent_tint_fg(colors);
	let label = crate::i18n::translate("forum-post-pinned");
	paint_inline_badge(
		ui,
		Some(icons::Icon::Pin),
		&label,
		20.0,
		colors
			.accent
			.gamma_multiply(if colors.is_dark() { 0.22 } else { 0.14 }),
		Some(colors.accent.gamma_multiply(0.45)),
		fg,
	);
}

/// Compact metadata strip rendered under the header of an opened forum post when pinned or tagged.
pub(crate) fn post_meta_bar(ui: &mut egui::Ui, state: &State, channel: Id, images: &mut Avatars) {
	let Some(post) = state.channel(channel) else {
		return;
	};
	let tags = state.post_tags(post);
	if !post.is_pinned() && tags.is_empty() {
		return;
	}
	let colors = design::palette(ui);
	let response = egui::Frame::new()
		.inner_margin(egui::Margin::symmetric(16, 6))
		.show(ui, |ui| {
			ui.set_width(ui.available_width());
			ui.spacing_mut().interact_size.y = 0.0;
			ui.horizontal_wrapped(|ui| {
				ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
				if post.is_pinned() {
					pinned_badge(ui);
				}
				for tag in tags {
					tag_pill(
						ui,
						(images, state.demo),
						tag,
						false,
						CARD_TAG_HEIGHT,
						egui::Sense::hover(),
					);
				}
			});
		})
		.response;
	ui.painter().hline(
		response.rect.x_range(),
		response.rect.bottom(),
		egui::Stroke::new(1.0, colors.border.gamma_multiply(0.65)),
	);
}

/// A post's tags in the forum's order, folding extras past `limit` into "+N" like Discord.
fn card_tags(ui: &mut egui::Ui, (images, demo): (&mut Avatars, bool), tags: &[&Tag], limit: usize) {
	ui.horizontal(|ui| {
		ui.spacing_mut().interact_size.y = 0.0;
		ui.spacing_mut().item_spacing.x = 5.0;
		for tag in tags.iter().take(limit) {
			tag_pill(
				ui,
				(images, demo),
				tag,
				false,
				CARD_TAG_HEIGHT,
				egui::Sense::hover(),
			);
		}
		if tags.len() > limit {
			let more = Tag {
				id: Id(0),
				name: format!("+{}", tags.len() - limit),
				moderated: false,
				emoji_id: None,
				emoji_name: None,
			};
			tag_pill(
				ui,
				(images, demo),
				&more,
				false,
				CARD_TAG_HEIGHT,
				egui::Sense::hover(),
			)
			.on_hover_text(
				tags[limit..]
					.iter()
					.map(|tag| tag.name.as_str())
					.collect::<Vec<_>>()
					.join(", "),
			);
		}
	});
}

/// The starter's reaction count, highlighted when it is one of yours and clickable to toggle.
fn reaction_chip(
	ui: &mut egui::Ui,
	images: (&mut Avatars, bool),
	reaction: &model::Reaction,
) -> egui::Response {
	let colors = design::palette(ui);
	let height = 24.0;
	let galley = ui.painter().layout_no_wrap(
		reaction.count.to_string(),
		egui::FontId::new(12.5, design::semibold_family(ui.ctx())),
		if reaction.me {
			colors.text_strong
		} else {
			colors.text
		},
	);
	let emoji = 15.0;
	let (rect, response) = ui.allocate_exact_size(
		egui::vec2(8.0 + emoji + 6.0 + galley.size().x + 10.0, height),
		egui::Sense::click(),
	);
	let response = if ui.is_enabled() {
		response.on_hover_cursor(egui::CursorIcon::PointingHand)
	} else {
		response
	};
	response.widget_info(|| {
		egui::WidgetInfo::selected(
			egui::Role::Button,
			ui.is_enabled(),
			reaction.me,
			format!("{} {}", reaction.emoji.label(), reaction.count),
		)
	});
	if !ui.is_rect_visible(rect) {
		return response;
	}
	let hovered = ui.is_enabled() && (response.hovered() || response.has_focus());
	let fill = if reaction.me {
		colors
			.accent
			.gamma_multiply(if hovered { 0.28 } else { 0.18 })
	} else if hovered {
		colors.hover
	} else {
		design::mix(colors.sidebar, colors.chat, 0.45)
	};
	let stroke = if reaction.me {
		colors.accent.gamma_multiply(0.7)
	} else if hovered {
		design::mix(colors.border, colors.muted, 0.45)
	} else {
		colors.border.gamma_multiply(0.85)
	};
	ui.painter().rect(
		rect,
		design::RADIUS_CONTROL,
		fill,
		egui::Stroke::new(1.0, stroke),
		egui::StrokeKind::Inside,
	);
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	paint_emoji(
		ui,
		images,
		(reaction.emoji.id, reaction.emoji.name.as_deref()),
		egui::Rect::from_min_size(
			egui::pos2(rect.left() + 8.0, rect.center().y - emoji / 2.0),
			egui::Vec2::splat(emoji),
		),
	);
	let color = if reaction.me {
		accent_tint_fg(colors)
	} else if hovered {
		colors.text_strong
	} else {
		colors.text
	};
	ui.painter().galley(
		egui::pos2(
			rect.left() + 8.0 + emoji + 6.0,
			rect.center().y - galley.size().y / 2.0,
		),
		galley,
		color,
	);
	response
}

/// Calm interactive card surface for forum posts (subtle hover lift, accent outline only on focus).
fn forum_card_frame(ui: &egui::Ui, response: &egui::Response) -> egui::Frame {
	let colors = design::palette(ui);
	let hot = response.hovered() || response.has_focus();
	let fill = if response.is_pointer_button_down_on() {
		design::mix(colors.raised, colors.selected, 0.45)
	} else if hot {
		design::mix(colors.raised, colors.hover, 0.7)
	} else {
		colors.raised
	};
	let stroke_color = if response.has_focus() {
		colors.accent
	} else if hot {
		design::mix(colors.border, colors.muted, 0.45)
	} else {
		colors.border
	};
	if response.hovered() {
		ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
	}
	egui::Frame::new()
		.fill(fill)
		.stroke(egui::Stroke::new(1.0, stroke_color))
		.corner_radius(10)
}

/// A post's title; unread posts stay bright and read posts remain clearly legible.
fn title_row(ui: &mut egui::Ui, post: &Channel, unread: bool, mentions: u32, size: f32) {
	let colors = design::palette(ui);
	let row_height = (size + 6.0).max(22.0);
	ui.allocate_ui_with_layout(
		egui::vec2(ui.available_width(), row_height),
		egui::Layout::left_to_right(egui::Align::Center),
		|ui| {
			ui.spacing_mut().interact_size.y = 0.0;
			ui.spacing_mut().item_spacing.x = 7.0;
			if unread {
				let (rect, _) =
					ui.allocate_exact_size(egui::vec2(6.0, row_height), egui::Sense::hover());
				ui.painter()
					.circle_filled(rect.center(), 3.0, colors.text_strong);
			}
			if post.is_pinned() {
				pinned_badge(ui);
			}
			let badge = crate::notifications::badge_size(mentions);
			let title_width =
				(ui.available_width() - if mentions > 0 { badge.x + 8.0 } else { 0.0 }).max(0.0);
			ui.allocate_ui_with_layout(
				egui::vec2(title_width, row_height),
				egui::Layout::left_to_right(egui::Align::Center),
				|ui| {
					ui.set_min_width(title_width);
					ui.add(
						egui::Label::new(if unread {
							design::semibold(ui, &post.name, size).color(colors.text_strong)
						} else {
							design::medium(ui, &post.name, size).color(colors.text)
						})
						.truncate()
						.selectable(false),
					);
				},
			);
			if mentions > 0 {
				let (rect, _) = ui.allocate_exact_size(badge, egui::Sense::hover());
				crate::notifications::badge(ui, rect.center(), mentions, colors.raised);
			}
		},
	);
}

/// "Author: latest or starter message" under the title.
fn latest_row(ui: &mut egui::Ui, state: &State, post: &Channel) {
	const HEIGHT: f32 = 20.0;
	let colors = design::palette(ui);
	ui.allocate_ui_with_layout(
		egui::vec2(ui.available_width(), HEIGHT),
		egui::Layout::left_to_right(egui::Align::Center),
		|ui| {
			ui.spacing_mut().interact_size.y = 0.0;
			let Some(latest) = state.post_preview_message(post.id) else {
				ui.label(
					RichText::new(crate::i18n::translate("forum-post-no-message-preview"))
						.size(13.0)
						.color(colors.muted.gamma_multiply(0.75)),
				);
				return;
			};
			ui.spacing_mut().item_spacing.x = 5.0;
			ui.label(crate::role_names::galley(
				ui,
				&format!("{}:", latest.author),
				egui::FontId::new(13.5, design::semibold_family(ui.ctx())),
				state.forum_author_colors(post.id, latest.author_id, latest.webhook, &latest.roles),
				colors.raised,
				colors.text_strong,
				(ui.available_width() * 0.45).max(40.0),
			));
			ui.add(
				egui::Label::new(
					RichText::new(crate::i18n::translate_if_key(
						if latest.excerpt.trim().is_empty() {
							"forum-latest-row-attachment-or-non-text-message"
						} else {
							&latest.excerpt
						},
					))
					.size(13.5)
					.color(colors.muted),
				)
				.truncate()
				.selectable(false),
			);
		},
	);
}

/// Reaction, reply count, new-message badge, and age along a card's bottom edge.
fn stats_row(
	ui: &mut egui::Ui,
	state: &State,
	images: &mut Avatars,
	post: &Channel,
	(archived, unread, compact): (bool, bool, bool),
	now: time::OffsetDateTime,
	reaction_click: &mut Option<(Id, model::ReactionEmoji)>,
) {
	let colors = design::palette(ui);
	let draw = |ui: &mut egui::Ui| {
		ui.spacing_mut().interact_size.y = 0.0;
		ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
		if let Some(reaction) = state.post_reaction_or_default(post) {
			if reaction_chip(ui, (images, state.demo), &reaction).clicked() {
				*reaction_click = Some((post.id, reaction.emoji));
			}
			ui.add_space(2.0);
		}
		if let Some(count) = post.message_count {
			icons::inline(ui, icons::Icon::Forum, 14.0, colors.muted);
			ui.label(design::medium(ui, count.to_string(), 12.5).color(colors.muted));
		}
		if unread {
			let label = match state.post_new_count(post) {
				Some((count, exact)) if count > 0 => format!(
					"{count}{} {}",
					if exact { "" } else { "+" },
					crate::i18n::translate("forum-stats-row-new").to_lowercase()
				),
				_ => crate::i18n::translate("forum-stats-row-new"),
			};
			paint_inline_badge(
				ui,
				None,
				&label,
				18.0,
				colors
					.accent
					.gamma_multiply(if colors.is_dark() { 0.18 } else { 0.12 }),
				None,
				accent_tint_fg(colors),
			);
		}
		ui.label(RichText::new("·").size(12.5).color(colors.muted));
		ui.add(
			egui::Label::new(
				RichText::new(ago(post.last_message.unwrap_or(post.id), now))
					.size(12.5)
					.color(colors.muted),
			)
			.truncate()
			.selectable(false),
		);
		if archived {
			paint_inline_badge(
				ui,
				None,
				&crate::i18n::translate("forum-stats-row-archived"),
				18.0,
				colors.sidebar,
				Some(colors.border.gamma_multiply(0.75)),
				colors.muted,
			);
		}
	};
	if compact {
		ui.allocate_ui_with_layout(
			egui::vec2(ui.available_width(), 24.0),
			egui::Layout::left_to_right(egui::Align::Center),
			draw,
		);
	} else {
		ui.horizontal_wrapped(draw);
	}
}

fn describe(
	response: &egui::Response,
	post: &Channel,
	(archived, unread): (bool, bool),
	mentions: u32,
) {
	response.widget_info(|| {
		egui::WidgetInfo::labeled(
			egui::Role::Button,
			true,
			format!(
				"{}{}{}; {} {}; {} {}",
				post.name,
				if unread {
					crate::i18n::translate("forum-describe-unread")
				} else {
					String::new()
				},
				if archived {
					crate::i18n::translate("forum-describe-archived")
				} else {
					String::new()
				},
				post.message_count.map_or_else(
					|| crate::i18n::translate("forum-describe-unknown"),
					|n| n.to_string()
				),
				crate::i18n::translate("forum-describe-replies"),
				mentions,
				crate::i18n::translate("inbox-mentions")
			),
		)
	});
}

/// List view: one full-width card per post with title-first hierarchy and starter thumbnail.
fn card(
	ui: &mut egui::Ui,
	state: &State,
	images: &mut Avatars,
	post: &Channel,
	flags: (bool, bool),
	now: time::OffsetDateTime,
	reaction_click: &mut Option<(Id, model::ReactionEmoji)>,
) -> egui::Response {
	let response = ui
		.scope_builder(
			egui::UiBuilder::new()
				.id_salt(("post", post.id, flags.0))
				.sense(egui::Sense::click()),
			|ui| {
				let response = ui.response();
				forum_card_frame(ui, &response)
					.inner_margin(egui::Margin::symmetric(16, 13))
					.show(ui, |ui| {
						ui.set_width(ui.available_width());
						ui.spacing_mut().interact_size.y = 0.0;
						let preview = state.post_preview(post.id);
						let tags = state.post_tags(post);
						ui.horizontal_top(|ui| {
							ui.spacing_mut().item_spacing.x = 14.0;
							let width =
								ui.available_width() - preview.map_or(0.0, |_| PREVIEW + 14.0);
							ui.vertical(|ui| {
								ui.set_width(width.max(120.0));
								ui.spacing_mut().item_spacing.y = 5.0;
								title_row(ui, post, flags.1, state.mention_count(post.id), 15.5);
								latest_row(ui, state, post);
								if !tags.is_empty() {
									ui.add_space(1.0);
									card_tags(ui, (images, state.demo), &tags, CARD_TAGS);
								}
								ui.add_space(2.0);
								stats_row(
									ui,
									state,
									images,
									post,
									(flags.0, flags.1, false),
									now,
									reaction_click,
								);
							});
							// Starter's first image sits cleanly at the card's right edge.
							if let Some(media) = preview {
								ui.vertical(|ui| {
									ui.add_space(4.0);
									let shown = images.show_media(
										ui,
										media,
										egui::Vec2::splat(PREVIEW),
										state.demo,
										crate::avatars::media::Surface::Banner,
									);
									ui.painter().rect_stroke(
										shown.response.rect,
										8,
										egui::Stroke::new(
											1.0,
											design::palette(ui).border.gamma_multiply(0.65),
										),
										egui::StrokeKind::Inside,
									);
								});
							}
						});
					});
			},
		)
		.response;
	describe(&response, post, flags, state.mention_count(post.id));
	response
}

/// Gallery view: equal-height tiles led by starter artwork or a rich text-excerpt cover card.
fn tile(
	ui: &mut egui::Ui,
	state: &State,
	images: &mut Avatars,
	post: &Channel,
	flags: (bool, bool),
	(width, now): (f32, time::OffsetDateTime),
	reaction_click: &mut Option<(Id, model::ReactionEmoji)>,
) -> egui::Response {
	let colors = design::palette(ui);
	let response = ui
		.scope_builder(
			egui::UiBuilder::new()
				.id_salt(("tile", post.id, flags.0))
				.layout(egui::Layout::top_down(egui::Align::Min))
				.sense(egui::Sense::click()),
			|ui| {
				let response = ui.response();
				forum_card_frame(ui, &response)
					.inner_margin(egui::Margin::same(10))
					.show(ui, |ui| {
						let inner = (width - 22.0).max(1.0);
						ui.set_width(inner);
						ui.set_max_width(inner);
						ui.spacing_mut().interact_size.y = 0.0;
						ui.spacing_mut().item_spacing.y = 8.0;
						let cover_h = (inner * 0.54).round().clamp(112.0, 152.0);
						let media = state.post_preview(post.id);
						let latest = state.post_preview_message(post.id);
						// Text-only posts with a starter excerpt use a taller excerpt cover panel
						// and omit the duplicate single-line preview below so every tile aligns.
						let text_cover = media.is_none() && latest.is_some();
						const LATEST_H: f32 = 20.0;
						const META_GAP: f32 = 6.0;
						let art = egui::vec2(
							inner,
							cover_h + if text_cover { LATEST_H + META_GAP } else { 0.0 },
						);
						if let Some(media) = media {
							let shown = images.show_media(
								ui,
								media,
								art,
								state.demo,
								crate::avatars::media::Surface::Banner,
							);
							ui.painter().rect_stroke(
								shown.response.rect,
								8,
								egui::Stroke::new(1.0, colors.border.gamma_multiply(0.65)),
								egui::StrokeKind::Inside,
							);
						} else {
							let (rect, _) = ui.allocate_exact_size(art, egui::Sense::hover());
							let surface = design::mix(colors.sidebar, colors.chat, 0.35);
							ui.painter().rect(
								rect,
								8,
								surface,
								egui::Stroke::new(1.0, colors.border.gamma_multiply(0.7)),
								egui::StrokeKind::Inside,
							);
							if let Some(latest) = latest {
								let content = rect.shrink2(egui::vec2(12.0, 10.0));
								let author = crate::role_names::galley(
									ui,
									&latest.author,
									egui::FontId::new(12.5, design::semibold_family(ui.ctx())),
									state.forum_author_colors(
										post.id,
										latest.author_id,
										latest.webhook,
										&latest.roles,
									),
									surface,
									colors.text_strong,
									content.width(),
								);
								let author_h = author.size().y;
								let clipped = ui.painter().with_clip_rect(content);
								clipped.galley(content.min, author, colors.text_strong);
								let body_text = crate::i18n::translate_if_key(
									if latest.excerpt.trim().is_empty() {
										"forum-latest-row-attachment-or-non-text-message"
									} else {
										&latest.excerpt
									},
								);
								let body_top = content.min.y + author_h + 5.0;
								let body_rect = egui::Rect::from_min_max(
									egui::pos2(content.left(), body_top),
									content.max,
								);
								let body = ui.painter().layout(
									body_text,
									egui::FontId::proportional(13.0),
									colors.text,
									body_rect.width().max(24.0),
								);
								ui.painter().with_clip_rect(body_rect).galley(
									body_rect.min,
									body,
									colors.text,
								);
							} else {
								icons::paint(
									ui.painter(),
									icons::Icon::Forum,
									egui::Rect::from_center_size(
										rect.center(),
										egui::Vec2::splat(28.0),
									),
									colors.muted.gamma_multiply(0.45),
								);
							}
						}
						egui::Frame::new()
							.inner_margin(egui::Margin::symmetric(2, 0))
							.show(ui, |ui| {
								ui.set_width((inner - 4.0).max(1.0));
								ui.spacing_mut().interact_size.y = 0.0;
								ui.spacing_mut().item_spacing.y = META_GAP;
								title_row(ui, post, flags.1, state.mention_count(post.id), 14.5);
								if !text_cover {
									latest_row(ui, state, post);
								}
								// Every tile keeps a tag slot so gallery rows align evenly.
								let tags = state.post_tags(post);
								if tags.is_empty() {
									ui.allocate_exact_size(
										egui::vec2(1.0, CARD_TAG_HEIGHT),
										egui::Sense::hover(),
									);
								} else {
									card_tags(ui, (images, state.demo), &tags, 2);
								}
								stats_row(
									ui,
									state,
									images,
									post,
									(flags.0, flags.1, true),
									now,
									reaction_click,
								);
							});
					});
			},
		)
		.response;
	describe(&response, post, flags, state.mention_count(post.id));
	response
}

/// Lay out one group of posts as list cards or gallery tiles, returning each post's response.
fn posts_view(
	ui: &mut egui::Ui,
	state: &State,
	images: &mut Avatars,
	(posts, archived): (&[&Channel], bool),
	layout: Layout,
	now: time::OffsetDateTime,
	reaction_click: &mut Option<(Id, model::ReactionEmoji)>,
) -> Vec<egui::Response> {
	let flags = |post: &Channel| (archived, state.post_unread(post));
	match layout {
		Layout::List => posts
			.iter()
			.map(|post| card(ui, state, images, post, flags(post), now, reaction_click))
			.collect(),
		Layout::Gallery => {
			const GAP: f32 = 12.0;
			let width = ui.available_width();
			let columns = ((width + GAP) / (GALLERY_TILE + GAP)).floor().max(1.0) as usize;
			let tile_width = ((width - GAP * (columns - 1) as f32) / columns as f32).floor();
			let mut responses = Vec::with_capacity(posts.len());
			for row in posts.chunks(columns) {
				ui.horizontal_top(|ui| {
					ui.spacing_mut().item_spacing.x = GAP;
					for post in row {
						responses.push(tile(
							ui,
							state,
							images,
							post,
							flags(post),
							(tile_width, now),
							reaction_click,
						));
					}
				});
			}
			responses
		}
	}
}

/// Active-post status under the list; returns true when the user asks for another page.
fn posts_footer(ui: &mut egui::Ui, state: &State, forum: Id) -> bool {
	let colors = design::palette(ui);
	if state.posts.parent != Some(forum) {
		return false;
	}
	let mut request = false;
	ui.horizontal_wrapped(|ui| {
		ui.spacing_mut().item_spacing.x = 8.0;
		if state.posts.loading {
			ui.label(
				RichText::new(crate::i18n::translate("forum-posts-footer-loading-posts"))
					.size(13.0)
					.color(colors.muted),
			);
		} else if let Some(error) = state.posts.error {
			ui.label(RichText::new(error).size(13.0).color(colors.danger));
			request = design::compact_button_enabled(
				ui,
				state.can_load_posts(forum),
				"forum-posts-footer-retry",
				design::ButtonKind::Outline,
			)
			.clicked();
		} else if state.posts.more {
			request = design::compact_button(
				ui,
				"forum-posts-footer-load-more-posts",
				design::ButtonKind::Outline,
			)
			.clicked();
		}
	});
	request
}

/// Archive controls under the list; returns a page cursor request when the user asks for one.
fn archive_footer(
	ui: &mut egui::Ui,
	state: &State,
	forum: Id,
	view: Option<&client_core::archives::View>,
) -> Option<Option<model::archives::Cursor>> {
	let colors = design::palette(ui);
	let allowed = state.can_archive(forum, Kind::Public);
	let mut request = None;
	ui.horizontal_wrapped(|ui| {
		ui.spacing_mut().item_spacing.x = 8.0;
		match view {
			None => {
				if design::compact_button_enabled(
					ui,
					allowed,
					"forum-archive-footer-load-archived-posts",
					design::ButtonKind::Outline,
				)
				.clicked()
				{
					request = Some(None);
				}
				if !allowed {
					ui.label(
						RichText::new(crate::i18n::translate(
							"forum-archive-footer-archived-posts-need-a-connected-session-with-history-access",
						))
						.size(12.0)
						.color(colors.muted),
					);
				}
			}
			Some(view) if view.loading => {
				ui.label(
					RichText::new(crate::i18n::translate(
						"forum-archive-footer-loading-archived-posts",
					))
					.size(13.0)
					.color(colors.muted),
				);
			}
			Some(view) => {
				if let Some(error) = view.error {
					ui.label(RichText::new(error).size(13.0).color(colors.danger));
					if design::compact_button_enabled(
						ui,
						allowed,
						"forum-archive-footer-retry",
						design::ButtonKind::Outline,
					)
					.clicked()
					{
						request = Some(view.before);
					}
				} else if let Some(page) = &view.page {
					if let Some(next) = page.next {
						if design::compact_button_enabled(
							ui,
							allowed,
							"forum-archive-footer-older-archived-posts",
							design::ButtonKind::Outline,
						)
						.clicked()
						{
							request = Some(Some(next));
						}
					} else {
						ui.label(
							RichText::new(crate::i18n::translate(
								"forum-archive-footer-no-older-archived-posts-reported",
							))
							.size(12.0)
							.color(colors.muted),
						);
					}
				}
			}
		}
	});
	request
}

// Discord snowflakes carry milliseconds since 2015-01-01; all u64 IDs fit time's range.
fn ago(id: Id, now: time::OffsetDateTime) -> String {
	let created =
		time::OffsetDateTime::from_unix_timestamp(((id.0 >> 22) / 1000) as i64 + 1_420_070_400)
			.expect("snowflake timestamp is in range");
	let seconds = (now - created).whole_seconds().max(0);
	match seconds {
		0..60 => "just now".to_owned(),
		60..3_600 => format!("{}m ago", seconds / 60),
		3_600..86_400 => format!("{}h ago", seconds / 3_600),
		86_400..2_592_000 => format!("{}d ago", seconds / 86_400),
		2_592_000..31_536_000 => format!("{}mo ago", seconds / 2_592_000),
		_ => format!("{}y ago", seconds / 31_536_000),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn search_enter_keeps_the_filter_and_new_post_is_explicit() {
		let state = test_support::demo_state();
		let forum = state
			.channels
			.iter()
			.find(|channel| state.is_forum(channel.id))
			.unwrap()
			.id;
		assert!(state.can_create_post(forum));
		let ctx = egui::Context::default();
		let mut view = ForumUi {
			query: "synthetic topic".into(),
			..Default::default()
		};
		let render = |view: &mut ForumUi, events| {
			let output = ctx.run_ui(
				egui::RawInput {
					events,
					focused: true,
					..Default::default()
				},
				|ui| {
					view.toolbar(ui, &state, forum);
				},
			);
			let mut text = vec![];
			for shape in &output.shapes {
				crate::test_ui::logical_text(&shape.shape, &mut text);
			}
			output.drop_without_applying_deltas();
			text
		};
		let click = |view: &mut ForumUi, label: &str| {
			let pos = render(view, vec![])
				.into_iter()
				.find(|(s, _)| s == label)
				.unwrap()
				.1
				.center();
			for pressed in [true, false] {
				render(
					view,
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
		click(&mut view, "synthetic topic");
		assert!(ctx.memory(|memory| memory.focused().is_some()));
		render(
			&mut view,
			vec![egui::Event::Key {
				key: egui::Key::Enter,
				physical_key: None,
				pressed: true,
				repeat: false,
				modifiers: egui::Modifiers::NONE,
			}],
		);
		assert!(view.draft.is_none());
		assert_eq!(view.query, "synthetic topic");
		click(&mut view, &crate::i18n::translate("forum-toolbar-new-post"));
		assert!(view.draft.is_some());
		assert_eq!(view.query, "synthetic topic");
	}

	/// Nothing is staged in these fixtures; the tray lives in the messaging view.
	#[derive(Default)]
	struct Scratch {
		toggle_spoiler: Option<usize>,
		preview: Option<(u64, egui::Id)>,
		choose: bool,
		remove: Option<usize>,
		clear: bool,
	}
	fn staged(scratch: &mut Scratch) -> Staged<'_> {
		Staged {
			files: &[],
			textures: &[],
			spoilers: &[],
			toggle_spoiler: &mut scratch.toggle_spoiler,
			preview: &mut scratch.preview,
			choose: &mut scratch.choose,
			remove: &mut scratch.remove,
			clear: &mut scratch.clear,
			busy: false,
		}
	}

	fn frame(ctx: &egui::Context, draw: impl FnMut(&mut egui::Ui)) {
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(720.0, 640.0),
				)),
				..Default::default()
			},
			draw,
		);
		output.drop_without_applying_deltas();
	}

	fn paste_frame(
		ctx: &egui::Context,
		view: &mut crate::MessagingUi,
		state: &mut State,
		events: Vec<egui::Event>,
	) {
		paste_frame_with_shapes(ctx, view, state, events, |_| {});
	}

	fn paste_frame_with_shapes(
		ctx: &egui::Context,
		view: &mut crate::MessagingUi,
		state: &mut State,
		events: Vec<egui::Event>,
		inspect: impl FnOnce(&[egui::epaint::ClippedShape]),
	) {
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(1000.0, 760.0),
				)),
				events,
				focused: true,
				..Default::default()
			},
			|ui| {
				view.show(ui, state);
			},
		);
		inspect(&output.shapes);
		output.drop_without_applying_deltas();
		ctx.input_mut(|input| input.keys_down.clear());
	}

	fn paste_fixture() -> (egui::Context, crate::MessagingUi, State) {
		let ctx = egui::Context::default();
		let mut state = test_support::demo_state();
		state.gateway_connected = true;
		state.auth = client_core::auth::AuthState::Authenticated;
		state.select(Id(26));
		let mut view = crate::MessagingUi::default();
		paste_frame(&ctx, &mut view, &mut state, vec![]);
		view.forum.start_draft("Title".into());
		view.forum.draft.as_mut().unwrap().body = "Body".into();
		for _ in 0..2 {
			paste_frame(&ctx, &mut view, &mut state, vec![]);
		}
		(ctx, view, state)
	}

	fn escape(repeat: bool) -> egui::Event {
		egui::Event::Key {
			key: egui::Key::Escape,
			physical_key: None,
			pressed: true,
			repeat,
			modifiers: egui::Modifiers::NONE,
		}
	}

	#[test]
	fn preview_and_tray_escape_preserve_the_post_and_selection() {
		let (ctx, mut view, mut state) = paste_fixture();
		view.preview_attachment(
			"trip.png",
			10,
			Some(egui::ColorImage::filled([32, 24], egui::Color32::WHITE)),
		);
		view.preview_staged_image(&ctx, &state, 0);
		let target = view
			.staged_image_target(&state)
			.expect("permitted forum attachment");
		for _ in 0..2 {
			paste_frame(&ctx, &mut view, &mut state, vec![]);
		}
		paste_frame(&ctx, &mut view, &mut state, vec![escape(false)]);
		assert!(view.staged_image_target(&state).is_none());
		assert_eq!(view.forum.paste_text(title_id()), Some("Title"));
		assert!(!view.remove_attachment_requested);
		paste_frame(&ctx, &mut view, &mut state, vec![]);

		view.forum.draft.as_mut().unwrap().media_tray =
			MediaTray::Open(egui::Id::unique("forum-test-anchor"));
		paste_frame(&ctx, &mut view, &mut state, vec![escape(false)]);
		assert!(!view.forum.draft.as_ref().unwrap().media_tray.is_open());
		// The older fixture clears keys_down between frames; seed a held Escape so
		// egui derives repeat=true from the key state rather than the event field.
		ctx.input_mut(|input| {
			input.keys_down.insert(egui::Key::Escape);
		});
		paste_frame(&ctx, &mut view, &mut state, vec![escape(true)]);
		assert_eq!(view.forum.paste_text(body_id()), Some("Body"));
		assert_eq!(view.attachment_files, [("trip.png".to_owned(), 10)]);
		assert!(!view.remove_attachment_requested);

		view.preview_staged_image(&ctx, &state, 0);
		assert_eq!(view.staged_image_target(&state), Some(target));
		view.forum.draft = None;
		assert!(view.staged_image_target(&state).is_none());
	}

	#[test]
	fn forum_context_copy_restores_either_field_before_space_input() {
		fn copy_rect(shape: &egui::Shape) -> Option<egui::Rect> {
			match shape {
				egui::Shape::Text(text) if text.galley.job.text == "Copy" => {
					Some(text.galley.rect.translate(text.pos.to_vec2()))
				}
				egui::Shape::Vec(shapes) => shapes.iter().find_map(copy_rect),
				_ => None,
			}
		}
		let click = |pos, button| {
			let mut events = vec![egui::Event::PointerMoved(pos)];
			for pressed in [true, false] {
				events.push(egui::Event::PointerButton {
					pos,
					button,
					pressed,
					modifiers: Default::default(),
				});
			}
			events
		};
		for (field, before, after) in [(title_id(), "Title", " tle"), (body_id(), "Body", " dy")] {
			let (ctx, mut view, mut state) = paste_fixture();
			ctx.memory_mut(|memory| memory.request_focus(field));
			let mut editor = egui::TextEdit::load_state(&ctx, field).unwrap();
			editor
				.cursor
				.set_char_range(Some(egui::text::CCursorRange::two(
					egui::text::CCursor::new(0),
					egui::text::CCursor::new(2),
				)));
			editor.store(&ctx, field);
			let rect = ctx.read_response(field).unwrap().rect;
			paste_frame(
				&ctx,
				&mut view,
				&mut state,
				click(
					rect.left_center() + egui::vec2(1.0, 0.0),
					egui::PointerButton::Secondary,
				),
			);
			let mut copy = None;
			paste_frame_with_shapes(&ctx, &mut view, &mut state, vec![], |shapes| {
				copy = shapes.iter().find_map(|shape| copy_rect(&shape.shape));
			});
			paste_frame(
				&ctx,
				&mut view,
				&mut state,
				click(
					copy.expect("Copy menu item").center(),
					egui::PointerButton::Primary,
				),
			);
			assert_eq!(
				view.forum.paste_text(field),
				Some(before),
				"Copy preserves the selected source"
			);
			paste_frame(
				&ctx,
				&mut view,
				&mut state,
				vec![egui::Event::Text(" ".into())],
			);
			assert_eq!(
				view.forum.paste_text(field),
				Some(after),
				"Immediate space replaces the preserved selection"
			);
			assert!(ctx.memory(|memory| memory.has_focus(field)));
			assert_eq!(
				view.forum.paste_text(if field == title_id() {
					body_id()
				} else {
					title_id()
				}),
				Some(if field == title_id() { "Body" } else { "Title" })
			);
		}
	}

	#[test]
	fn forum_native_paste_keeps_recent_typing_when_undoing_in_either_field() {
		for field in [title_id(), body_id()] {
			let (ctx, mut view, mut state) = paste_fixture();
			ctx.memory_mut(|memory| memory.request_focus(field));
			let before = view.forum.paste_text(field).unwrap().to_owned();
			let mut editor = egui::TextEdit::load_state(&ctx, field).unwrap();
			editor
				.cursor
				.set_char_range(Some(egui::text::CCursorRange::one(
					egui::text::CCursor::end_of_str(&before),
				)));
			editor.store(&ctx, field);
			paste_frame(
				&ctx,
				&mut view,
				&mut state,
				vec![egui::Event::Text("!".into())],
			);
			paste_frame(
				&ctx,
				&mut view,
				&mut state,
				vec![egui::Event::Paste(" pasted".into())],
			);
			assert_eq!(
				view.forum.paste_text(field).unwrap(),
				format!("{before}! pasted")
			);
			assert!(view.attachment_paste_requested.is_none());
			paste_frame(
				&ctx,
				&mut view,
				&mut state,
				vec![egui::Event::Key {
					key: egui::Key::Z,
					physical_key: None,
					pressed: true,
					repeat: false,
					modifiers: egui::Modifiers {
						command: true,
						ctrl: true,
						..Default::default()
					},
				}],
			);
			assert_eq!(view.forum.paste_text(field).unwrap(), format!("{before}!"));
		}
	}

	#[test]
	fn forum_native_title_paste_rejects_overflow_without_attaching_or_truncating_it() {
		let (ctx, mut view, mut state) = paste_fixture();
		ctx.memory_mut(|memory| memory.request_focus(title_id()));
		paste_frame(
			&ctx,
			&mut view,
			&mut state,
			vec![egui::Event::Paste("x".repeat(MAX_TITLE + 1))],
		);
		assert_eq!(view.forum.paste_text(title_id()), Some("Title"));
		assert_eq!(view.forum.paste_text(body_id()), Some("Body"));
		assert_eq!(state.status, "Pasted text exceeds the draft limit");
		assert!(view.attachment_paste_requested.is_none());
	}

	#[test]
	fn forum_native_body_paste_keeps_its_attachment_fallback_for_premium_accounts() {
		let (ctx, mut view, mut state) = paste_fixture();
		state.premium_type = 2;
		assert!(state.content_limit() > MAX_CONTENT);
		ctx.memory_mut(|memory| memory.request_focus(body_id()));
		paste_frame(
			&ctx,
			&mut view,
			&mut state,
			vec![egui::Event::Paste("x".repeat(MAX_CONTENT + 1))],
		);
		let request = view
			.attachment_paste_requested
			.take()
			.expect("A 2001-character body paste still becomes message.txt");
		assert_eq!(request.text.as_ref().unwrap().len(), MAX_CONTENT + 1);
		assert!(request.target.text_attachment);
		assert_eq!(view.forum.paste_text(body_id()), Some("Body"));
	}

	#[test]
	fn forum_async_paste_cannot_follow_focus_into_the_other_field() {
		let (ctx, mut view, mut state) = paste_fixture();
		ctx.memory_mut(|memory| memory.request_focus(title_id()));
		view.forum.paste = Some((state.generation, Id(26), title_id()));
		paste_frame(&ctx, &mut view, &mut state, vec![]);
		let request = view.attachment_paste_requested.take().unwrap();
		assert!(
			!request.target.text_attachment,
			"A title never uses the message.txt fallback"
		);
		view.upload_busy = false;
		ctx.memory_mut(|memory| memory.request_focus(body_id()));
		view.pasted_text = Some((request.target, "stale title paste".into()));
		paste_frame(&ctx, &mut view, &mut state, vec![]);
		assert_eq!(view.forum.paste_text(title_id()), Some("Title"));
		assert_eq!(view.forum.paste_text(body_id()), Some("Body"));
		assert_eq!(
			state.status,
			"Paste cancelled; focus the message and paste again"
		);
		assert!(view.attachment_paste_requested.is_none());
	}

	#[test]
	fn forum_list_and_gallery_show_mention_counts_even_for_long_titles() {
		for gallery in [false, true] {
			let ctx = egui::Context::default();
			let mut state = test_support::demo_state();
			state.apply(client_core::Envelope {
				generation: state.generation,
				event: client_core::Event::ReadState(client_core::read_state::Event::Snapshot {
					entries: Some(vec![(Id(27), Some(Id(27)), 123)]),
					version: None,
					partial: true,
				}),
			});
			let mut post = state.channel(Id(27)).unwrap().clone();
			post.name =
				"A long synthetic post title that must leave room for its mentions".repeat(3);
			let mut images = Avatars::default();
			let mut reaction_click = None;
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(320.0, 600.0),
					)),
					..Default::default()
				},
				|ui| {
					if gallery {
						tile(
							ui,
							&state,
							&mut images,
							&post,
							(false, true),
							(280.0, crate::local_time::now()),
							&mut reaction_click,
						);
					} else {
						card(
							ui,
							&state,
							&mut images,
							&post,
							(false, true),
							crate::local_time::now(),
							&mut reaction_click,
						);
					}
				},
			);
			assert!(
				painted_text(&output.shapes)
					.iter()
					.any(|text| text == "99+"),
				"missing mention badge, gallery={gallery}"
			);
			output.drop_without_applying_deltas();
		}
	}

	#[test]
	fn post_composer_stages_images_and_sends_them_with_the_first_message() {
		let ctx = egui::Context::default();
		let mut state = test_support::demo_state();
		state.gateway_connected = true;
		state.auth = client_core::auth::AuthState::Authenticated;
		assert!(state.select(Id(26)).is_none());
		assert!(
			state.can_attach_post(Id(26)),
			"the fixture forum allows files"
		);
		let mut forum = ForumUi::default();
		let mut commands = Vec::new();
		let mut scratch = Scratch::default();
		let files = [("synthetic.png".to_owned(), 2_048)];
		let textures = [None];
		let render = |forum: &mut ForumUi,
		              state: &mut client_core::State,
		              commands: &mut Vec<Command>,
		              scratch: &mut Scratch| {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(720.0, 640.0),
					)),
					..Default::default()
				},
				|ui| {
					let mut staged = Staged {
						files: &files,
						textures: &textures,
						spoilers: &[],
						toggle_spoiler: &mut None,
						preview: &mut None,
						choose: &mut scratch.choose,
						remove: &mut scratch.remove,
						clear: &mut scratch.clear,
						busy: false,
					};
					forum.show(
						ui,
						state,
						Id(26),
						commands,
						(
							&mut crate::scroll::Session::default(),
							&mut staged,
							&mut crate::avatars::Avatars::default(),
						),
						(
							&mut crate::channel_menu::ChannelMenu::default(),
							crate::shortcuts::ShortcutView::new(&Default::default(), true),
						),
					);
				},
			);
			output.drop_without_applying_deltas();
		};
		render(&mut forum, &mut state, &mut commands, &mut scratch);
		forum.start_draft("Roadmap ideas".into());
		render(&mut forum, &mut state, &mut commands, &mut scratch);
		assert!(commands.is_empty(), "rendering never posts by itself");
		// An image without text is still a post; Discord accepts an empty starter body.
		let draft = forum.draft.as_ref().expect("composer stays open");
		let command = state
			.create_post_with_attachments(
				Id(26),
				&draft.title,
				&draft.body,
				&["synthetic.png"],
				&[],
			)
			.expect("staged files travel with the post");
		let Command::CreatePost {
			parent,
			attachments,
			..
		} = &command
		else {
			panic!("post creation command expected");
		};
		assert_eq!(
			(*parent, attachments.as_slice()),
			(Id(26), &["synthetic.png".to_owned()][..])
		);
		// Discarding the draft releases the selection instead of leaving it staged.
		state.posting.pending = None;
		forum.discard_draft(&mut staged(&mut scratch));
		assert!(forum.draft.is_none());
	}

	#[test]
	fn forum_pane_lists_posts_and_creates_then_opens_one() {
		for dark in [false, true] {
			let ctx = egui::Context::default();
			ctx.set_visuals(if dark {
				egui::Visuals::dark()
			} else {
				egui::Visuals::light()
			});
			let mut state = test_support::demo_state();
			state.gateway_connected = true;
			state.auth = client_core::auth::AuthState::Authenticated;
			assert!(state.select(Id(26)).is_none());
			assert!(state.is_forum(Id(26)));
			let posts = state.forum_posts(Id(26));
			assert!(posts.len() >= 3, "fixture ships several posts");
			assert!(posts.iter().all(|post| post.parent_id == Some(Id(26))));
			let mut forum = ForumUi::default();
			let mut scratch = Scratch::default();
			let mut commands = Vec::new();
			frame(&ctx, |ui| {
				forum.show(
					ui,
					&mut state,
					Id(26),
					&mut commands,
					(
						&mut crate::scroll::Session::default(),
						&mut staged(&mut scratch),
						&mut crate::avatars::Avatars::default(),
					),
					(
						&mut crate::channel_menu::ChannelMenu::default(),
						crate::shortcuts::ShortcutView::new(&Default::default(), true),
					),
				)
			});
			assert!(
				commands.is_empty(),
				"Rendering never requests history or archives"
			);
			forum.query = "synthetic".into();
			frame(&ctx, |ui| {
				forum.show(
					ui,
					&mut state,
					Id(26),
					&mut commands,
					(
						&mut crate::scroll::Session::default(),
						&mut staged(&mut scratch),
						&mut crate::avatars::Avatars::default(),
					),
					(
						&mut crate::channel_menu::ChannelMenu::default(),
						crate::shortcuts::ShortcutView::new(&Default::default(), true),
					),
				)
			});
			assert!(commands.is_empty());
			forum.start_draft("Roadmap ideas".into());
			forum.draft.as_mut().unwrap().body = "First message".into();
			frame(&ctx, |ui| {
				forum.show(
					ui,
					&mut state,
					Id(26),
					&mut commands,
					(
						&mut crate::scroll::Session::default(),
						&mut staged(&mut scratch),
						&mut crate::avatars::Avatars::default(),
					),
					(
						&mut crate::channel_menu::ChannelMenu::default(),
						crate::shortcuts::ShortcutView::new(&Default::default(), true),
					),
				)
			});
			let draft = forum.draft.as_mut().unwrap();
			let command = state
				.create_post(Id(26), &draft.title, &draft.body)
				.expect("fixture permissions allow posting");
			draft.submitted = true;
			let Command::CreatePost {
				parent,
				request,
				title,
				..
			} = &command
			else {
				panic!("post creation command expected");
			};
			assert_eq!((*parent, title.as_str()), (Id(26), "Roadmap ideas"));
			state.apply_post(
				Id(26),
				*request,
				Ok(Channel {
					nsfw: false,
					last_pin_timestamp: None,
					topic: None,
					rate_limit_per_user: 0,
					user_limit: 0,
					id: Id(1_548_000_000_000_000_000),
					guild: Some(Id(10)),
					parent_id: Some(Id(26)),
					position: 0,
					name: title.clone(),
					kind: 11,
					recipients: vec![],
					last_message: None,
					member_list_id: None,
					tags: None,
					message_count: Some(0),
					icon: None,
				}),
			);
			assert_eq!(state.posting.created, Some(Id(1_548_000_000_000_000_000)));
			frame(&ctx, |ui| {
				forum.show(
					ui,
					&mut state,
					Id(26),
					&mut commands,
					(
						&mut crate::scroll::Session::default(),
						&mut staged(&mut scratch),
						&mut crate::avatars::Avatars::default(),
					),
					(
						&mut crate::channel_menu::ChannelMenu::default(),
						crate::shortcuts::ShortcutView::new(&Default::default(), true),
					),
				)
			});
			assert!(
				forum.draft.is_none(),
				"A confirmed post closes the composer"
			);
			assert!(
				commands.is_empty(),
				"Opening the created post is the layout's job"
			);
			assert_eq!(
				state.forum_posts(Id(26))[0].id,
				Id(1_548_000_000_000_000_000)
			);
			assert!(matches!(
				state.select(Id(1_548_000_000_000_000_000)),
				Some(Command::History {
					channel: Id(1_548_000_000_000_000_000),
					..
				})
			));
			// A live session fetches the posts the gateway never delivered, exactly once.
			state.demo = false;
			let mut forum = ForumUi::default();
			frame(&ctx, |ui| {
				forum.show(
					ui,
					&mut state,
					Id(26),
					&mut commands,
					(
						&mut crate::scroll::Session::default(),
						&mut staged(&mut scratch),
						&mut crate::avatars::Avatars::default(),
					),
					(
						&mut crate::channel_menu::ChannelMenu::default(),
						crate::shortcuts::ShortcutView::new(&Default::default(), true),
					),
				)
			});
			let Some(Command::ForumPosts {
				parent: Id(26),
				offset: 0,
				request,
				..
			}) = commands.pop()
			else {
				panic!("the post list loads itself");
			};
			assert!(commands.is_empty());
			frame(&ctx, |ui| {
				forum.show(
					ui,
					&mut state,
					Id(26),
					&mut commands,
					(
						&mut crate::scroll::Session::default(),
						&mut staged(&mut scratch),
						&mut crate::avatars::Avatars::default(),
					),
					(
						&mut crate::channel_menu::ChannelMenu::default(),
						crate::shortcuts::ShortcutView::new(&Default::default(), true),
					),
				)
			});
			assert!(commands.is_empty(), "A pending page is never re-requested");
			state.apply_forum_posts(
				Id(26),
				request,
				Ok(model::forum::Page {
					threads: vec![Channel {
						nsfw: false,
						last_pin_timestamp: None,
						topic: None,
						rate_limit_per_user: 0,
						user_limit: 0,
						id: Id(1_549_000_000_000_000_000),
						guild: Some(Id(10)),
						parent_id: Some(Id(26)),
						position: 0,
						name: "Fetched post".into(),
						kind: 11,
						recipients: vec![],
						last_message: None,
						member_list_id: None,
						tags: None,
						message_count: Some(2),
						icon: None,
					}],
					more: false,
					previews: Vec::new(),
				}),
			);
			forum.query.clear();
			frame(&ctx, |ui| {
				forum.show(
					ui,
					&mut state,
					Id(26),
					&mut commands,
					(
						&mut crate::scroll::Session::default(),
						&mut staged(&mut scratch),
						&mut crate::avatars::Avatars::default(),
					),
					(
						&mut crate::channel_menu::ChannelMenu::default(),
						crate::shortcuts::ShortcutView::new(&Default::default(), true),
					),
				)
			});
			assert!(commands.is_empty(), "A loaded forum stays quiet");
			assert!(
				state
					.forum_posts(Id(26))
					.iter()
					.any(|post| post.id == Id(1_549_000_000_000_000_000)),
				"Fetched posts join the list"
			);
		}
	}

	fn painted_text(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
		fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
			match shape {
				egui::Shape::Text(text) => out.push(text.galley.job.text.clone()),
				egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, out)),
				_ => {}
			}
		}
		let mut out = Vec::new();
		shapes.iter().for_each(|shape| walk(&shape.shape, &mut out));
		out
	}

	/// One frame of the media box at the right edge; returns its rect, painted text and any
	/// removed index.
	fn media_frame(
		ctx: &egui::Context,
		pointer: Option<egui::Pos2>,
		click: bool,
		tray: &mut MediaTray,
	) -> (egui::Rect, Vec<String>, Option<usize>) {
		let files = vec![("a.png".to_owned(), 10), ("a.png".to_owned(), 10)];
		let textures = vec![None, None];
		let (mut choose, mut remove, mut clear) = (false, None, false);
		let mut events = Vec::new();
		if let Some(pos) = pointer {
			events.push(egui::Event::PointerMoved(pos));
			if click {
				for pressed in [true, false] {
					events.push(egui::Event::PointerButton {
						pos,
						button: egui::PointerButton::Primary,
						pressed,
						modifiers: Default::default(),
					});
				}
			}
		}
		let mut staged = Staged {
			files: &files,
			textures: &textures,
			spoilers: &[],
			toggle_spoiler: &mut None,
			preview: &mut None,
			choose: &mut choose,
			remove: &mut remove,
			clear: &mut clear,
			busy: false,
		};
		let mut rect = egui::Rect::NOTHING;
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(800.0, 400.0),
				)),
				events,
				..Default::default()
			},
			|ui| {
				ui.add_space(100.0);
				ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
					media_box(ui, &mut staged, true, true, tray);
					rect = ui.min_rect();
				});
			},
		);
		let text = painted_text(&output.shapes);
		output.drop_without_applying_deltas();
		(rect, text, remove)
	}

	#[test]
	fn post_media_box_counts_files_and_hover_shows_each_with_remove() {
		let ctx = egui::Context::default();
		let mut tray = MediaTray::default();
		let (area, text, _) = media_frame(&ctx, None, false, &mut tray);
		assert!(text.iter().any(|text| text == "2"), "count badge: {text:?}");
		assert!(!tray.is_open());
		let center = area.center();
		for _ in 0..2 {
			media_frame(&ctx, Some(center), false, &mut tray);
		}
		assert!(tray.is_open(), "hovering the box opens the tray");
		// The tray grows leftwards from the box: two files, then the add button.
		let first = area.right() - 3.0 * THUMB - 2.0 * 8.0;
		let remove = egui::pos2(first + THUMB - 15.0, area.top() + 15.0);
		media_frame(&ctx, Some(remove), false, &mut tray);
		let (_, _, removed) = media_frame(&ctx, Some(remove), true, &mut tray);
		assert_eq!(removed, Some(0));
		assert!(tray.is_open());
		media_frame(&ctx, Some(egui::pos2(5.0, 390.0)), false, &mut tray);
		assert!(!tray.is_open(), "leaving both closes the tray");
	}

	#[test]
	fn forum_tray_keyboard_preview_names_the_selection_by_key_and_respects_spoilers() {
		for (spoiler, allowed, busy) in [
			(false, true, false),
			(true, true, false),
			(false, false, false),
			(false, true, true),
		] {
			let ctx = egui::Context::default();
			let texture = ctx.load_texture(
				"forum-local-image",
				egui::ColorImage::filled([12, 8], egui::Color32::WHITE),
				egui::TextureOptions::default(),
			);
			let files = [
				("same-name.png".to_owned(), 10),
				("same-name.png".to_owned(), 10),
			];
			let textures = [None, Some(texture)];
			let mut tray = MediaTray::default();
			let mut preview = None;
			let mut remove = None;
			let draw = |ui: &mut egui::Ui,
			            preview: &mut Option<(u64, egui::Id)>,
			            remove: &mut Option<usize>,
			            tray: &mut MediaTray,
			            focus_preview: bool| {
				ui.add_space(100.0);
				ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
					let id = if focus_preview {
						ui.scope_id()
							.with("post-media-tray")
							.with(("preview", 42_u64))
					} else {
						ui.scope_id().with("forum-media-summary")
					};
					ui.memory_mut(|memory| memory.request_focus(id));
					media_box(
						ui,
						&mut Staged {
							files: &files,
							textures: &textures,
							spoilers: &[(3, false), (42, spoiler)],
							toggle_spoiler: &mut None,
							preview,
							remove,
							choose: &mut false,
							clear: &mut false,
							busy,
						},
						false,
						allowed,
						tray,
					);
				});
			};
			frame(&ctx, |ui| {
				draw(ui, &mut preview, &mut remove, &mut tray, false)
			});
			assert!(tray.is_open());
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
				|ui| draw(ui, &mut preview, &mut remove, &mut tray, true),
			)
			.drop_without_applying_deltas();
			assert_eq!(
				preview.map(|(key, _)| key),
				(!spoiler && allowed && !busy).then_some(42)
			);
			assert_eq!(remove, None);
		}
	}

	#[test]
	fn post_media_tray_wraps_and_keeps_focused_controls_reachable() {
		for width in [320.0, 760.0, 800.0] {
			for count in [9, 10] {
				let ctx = egui::Context::default();
				let files = vec![("file.png".to_owned(), 10); count];
				let textures = vec![None; count];
				let mut tray = MediaTray::Open(egui::Id::NULL);
				let mut tray_id = egui::Id::NULL;
				let mut choose = false;
				let mut frame = |events: Vec<egui::Event>, reopen: bool| {
					if reopen {
						tray = MediaTray::Open(egui::Id::NULL);
					}
					let (mut remove, mut clear) = (None, false);
					let output = ctx.run_ui(
						egui::RawInput {
							screen_rect: Some(egui::Rect::from_min_size(
								egui::Pos2::ZERO,
								egui::vec2(width, 400.0),
							)),
							events,
							focused: true,
							..Default::default()
						},
						|ui| {
							ui.add_space(100.0);
							ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
								tray_id = ui.scope_id().with("post-media-tray");
								media_box(
									ui,
									&mut Staged {
										files: &files,
										textures: &textures,
										spoilers: &[],
										toggle_spoiler: &mut None,
										preview: &mut None,
										choose: &mut choose,
										remove: &mut remove,
										clear: &mut clear,
										busy: false,
									},
									count < 10,
									true,
									&mut tray,
								);
							});
						},
					);
					output.drop_without_applying_deltas();
					(remove, tray_id, tray.is_open())
				};
				let (_, tray, _) = frame(vec![], true);
				ctx.memory_mut(|memory| memory.request_focus(tray.with(("remove", 0))));
				frame(vec![], true);
				for index in 0..count {
					let id = tray.with(("remove", index));
					ctx.memory_mut(|memory| memory.request_focus(id));
					assert!(
						frame(vec![], false).2,
						"focused remove {index} must keep the tray open"
					);
					let button = ctx.read_response(id).unwrap();
					assert!(
						ctx.viewport_rect().contains_rect(button.rect),
						"{width}: {index}: {:?}",
						button.rect
					);
					let pos = button.rect.center();
					let events = vec![
						egui::Event::PointerMoved(pos),
						egui::Event::PointerButton {
							pos,
							button: egui::PointerButton::Primary,
							pressed: true,
							modifiers: Default::default(),
						},
						egui::Event::PointerButton {
							pos,
							button: egui::PointerButton::Primary,
							pressed: false,
							modifiers: Default::default(),
						},
					];
					assert_eq!(frame(events, false).0, Some(index));
					frame(vec![egui::Event::PointerGone], false);
				}
				if count == 9 {
					assert!(
						frame(
							vec![egui::Event::Key {
								key: egui::Key::Tab,
								physical_key: None,
								pressed: true,
								repeat: false,
								modifiers: Default::default(),
							}],
							false
						)
						.2
					);
					assert!(
						frame(vec![], false).2,
						"focused add must keep the tray open"
					);
					let id = ctx.memory(|memory| memory.focused()).unwrap();
					assert_ne!(id, tray.with(("remove", count - 1)));
					assert!(
						ctx.viewport_rect()
							.contains_rect(ctx.read_response(id).unwrap().rect)
					);
				}
			}
		}
	}

	#[test]
	fn forum_cards_and_tiles_render_starter_previews_without_no_message_preview() {
		let ctx = egui::Context::default();
		let state = test_support::demo_state();
		let post = state.channel(Id(27)).unwrap();
		let no_preview = crate::i18n::translate("forum-post-no-message-preview");
		for gallery in [false, true] {
			let mut images = Avatars::default();
			let mut reaction_click = None;
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(520.0, 400.0),
					)),
					..Default::default()
				},
				|ui| {
					if gallery {
						tile(
							ui,
							&state,
							&mut images,
							post,
							(false, true),
							(320.0, crate::local_time::now()),
							&mut reaction_click,
						);
					} else {
						card(
							ui,
							&state,
							&mut images,
							post,
							(false, true),
							crate::local_time::now(),
							&mut reaction_click,
						);
					}
				},
			);
			let text = painted_text(&output.shapes);
			assert!(
				text.iter()
					.any(|s| s.contains("Welcome to the ideas forum")),
				"missing starter preview text, gallery={gallery}: {text:?}"
			);
			assert!(
				!text.iter().any(|s| s == &no_preview),
				"unexpected no-message-preview fallback, gallery={gallery}: {text:?}"
			);
			output.drop_without_applying_deltas();
		}
	}

	#[test]
	fn forum_container_hides_member_sidebar_and_post_header_navigates_back_to_parent() {
		let ctx = egui::Context::default();
		let mut state = test_support::demo_state();
		state.gateway_connected = true;
		state.auth = client_core::auth::AuthState::Authenticated;
		let mut view = crate::MessagingUi::default();

		// Selecting a forum container must not render the right-hand member sidebar.
		state.select(Id(26));
		let mut forum_text = Vec::new();
		paste_frame_with_shapes(&ctx, &mut view, &mut state, vec![], |shapes| {
			forum_text = painted_text(shapes);
		});
		assert!(
			!forum_text.iter().any(|s| s == "Loading people..."),
			"forum container should not show member list sidebar: {forum_text:?}"
		);

		// Opening a forum post renders the parent breadcrumb, applied tags, and `#`-free placeholder.
		state.select(Id(27));
		let mut post_text = Vec::new();
		let mut back_pos = None;
		paste_frame_with_shapes(&ctx, &mut view, &mut state, vec![], |shapes| {
			post_text = painted_text(shapes);
			let mut items = Vec::new();
			for shape in shapes {
				crate::test_ui::logical_text(&shape.shape, &mut items);
			}
			// Find the header breadcrumb ("ideas") in the central pane (past the 72px rail
			// + 240px sidebar; Windows renders a 36px custom title bar above the header).
			back_pos = items
				.into_iter()
				.find(|(s, r)| s == "ideas" && r.center().x > 312.0 && r.center().y < 100.0)
				.map(|(_, r)| r.center());
		});
		let back_pos = back_pos.expect("parent forum back breadcrumb in post header");
		assert!(
			post_text.iter().any(|s| s == "Announcement"),
			"opened forum post should show applied tag strip: {post_text:?}"
		);
		assert!(
			post_text.iter().any(|s| s.contains("Message")
				&& s.contains("A synthetic forum post")
				&& !s.contains('#')
				&& !s.contains('@')),
			"forum post composer placeholder should omit '#' and '@': {post_text:?}"
		);

		// Clicking the header breadcrumb navigates directly back to the parent forum.
		let mut events = vec![egui::Event::PointerMoved(back_pos)];
		for pressed in [true, false] {
			events.push(egui::Event::PointerButton {
				pos: back_pos,
				button: egui::PointerButton::Primary,
				pressed,
				modifiers: egui::Modifiers::NONE,
			});
		}
		paste_frame(&ctx, &mut view, &mut state, events);
		assert_eq!(state.selected, Some(Id(26)));
	}
}
