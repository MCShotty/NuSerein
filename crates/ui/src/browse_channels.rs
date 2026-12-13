//! Account channel selection and Channels & Roles customization in the main pane; browsing never
//! acknowledges messages.
use crate::{
	MessagingUi, channel_menu::ChannelMenu, design, i18n, icons, onboarding::OnboardingUi,
	shortcuts::ShortcutView,
};
use client_core::{Command, State, channel_actions::Action, preferences_sync::Status};
use egui::{RichText, Vec2};
use model::Id;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(super) enum Tab {
	Customize,
	#[default]
	Browse,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Filter {
	#[default]
	All,
	Shown,
	Hidden,
}
impl Filter {
	const ALL: [Filter; 3] = [Filter::All, Filter::Shown, Filter::Hidden];
}
#[derive(Clone, Copy)]
enum Row {
	Category(Option<Id>, usize, usize),
	Channel(Id),
}
impl Row {
	fn identity(self) -> (bool, Option<Id>) {
		match self {
			Self::Category(id, ..) => (true, id),
			Self::Channel(id) => (false, Some(id)),
		}
	}
}
#[derive(PartialEq)]
struct Key {
	revision: u64,
	search: String,
	filter: Filter,
	muted: bool,
	locked: bool,
	mute_deadline: Option<std::time::SystemTime>,
}
#[derive(Default)]
pub(super) struct Browser {
	scope: Option<(u64, Id)>,
	tab: Tab,
	search: String,
	filter: Filter,
	muted_only: bool,
	key: Option<Key>,
	rows: Vec<Row>,
	mentions: BTreeMap<Id, u32>,
	attempted: Vec<Id>,
	import: bool,
	focus_search: bool,
	preferences_requested: bool,
	edit_error: Option<&'static str>,
	heights: Vec<f32>,
	row_height: f32,
	anchor: Option<((bool, Option<Id>), f32)>,
	restore_offset: Option<f32>,
}
impl Browser {
	pub fn open(&mut self, state: &mut State, guild: Id) {
		self.open_tab(state, guild, Tab::Browse);
	}
	pub fn open_tab(&mut self, state: &mut State, guild: Id, tab: Tab) {
		if !state.open_channel_browser(guild) {
			return;
		}
		self.sync(state, Some(guild));
		let tab = if tab == Tab::Customize && state.has_member_onboarding(guild) {
			state.open_channels_roles(guild);
			Tab::Customize
		} else {
			Tab::Browse
		};
		self.tab = tab;
		self.focus_search = tab == Tab::Browse;
	}
	pub fn sync(&mut self, state: &mut State, active: Option<Id>) {
		let Some(guild) = state.browse_channels else {
			state.close_channels_roles();
			return;
		};
		if state.guild(guild).is_none() || Some(guild) != active {
			state.browse_channels = None;
			state.close_channels_roles();
			state.flush_channel_preferences();
			*self = Self::default();
			return;
		}
		if self.scope != Some((state.generation, guild)) {
			*self = Self {
				scope: Some((state.generation, guild)),
				tab: Tab::Browse,
				focus_search: true,
				..Default::default()
			};
		}
		if self.tab == Tab::Customize && !state.has_member_onboarding(guild) {
			self.tab = Tab::Browse;
			state.close_channels_roles();
		}
	}
	pub fn focus_search(&mut self) {
		if self.tab == Tab::Browse {
			self.focus_search = true;
		}
	}
	#[allow(clippy::too_many_arguments)]
	pub fn show(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		active: Option<Id>,
		(view, show_locked): (ShortcutView<'_>, bool),
		menu: &mut ChannelMenu,
		onboarding: &mut OnboardingUi,
		avatars: &mut crate::avatars::Avatars,
		commands: &mut Vec<Command>,
	) {
		self.sync(state, active);
		let Some((generation, guild)) = self.scope else {
			return;
		};
		if generation != state.generation || state.browse_channels != Some(guild) {
			return;
		}
		let has_onboarding = state.has_member_onboarding(guild);
		if self.tab == Tab::Browse
			&& !state.channel_preferences_known(guild)
			&& !self.preferences_requested
		{
			commands.extend(state.refresh_channel_preferences(guild));
			self.preferences_requested = true;
		}
		let available = ui.available_rect_before_wrap();
		ui.set_min_size(available.size());
		let margin = if available.width() < 500.0 {
			16.0
		} else {
			28.0
		};
		let width = (available.width() - margin * 2.0).clamp(120.0, 1000.0);
		let rect = egui::Rect::from_min_max(
			egui::pos2(available.center().x - width * 0.5, available.top() + 20.0),
			egui::pos2(
				available.center().x + width * 0.5,
				available.bottom() - 12.0,
			),
		);
		let mut action = None;
		let mut navigate = None;
		let mut back = false;
		ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
			let colors = design::palette(ui);
			let (header, _) = ui
				.allocate_exact_size(egui::vec2(ui.available_width(), 36.0), egui::Sense::hover());
			ui.scope_builder(
				egui::UiBuilder::new()
					.max_rect(egui::Rect::from_min_max(
						header.min,
						egui::pos2(header.right() - 80.0, header.bottom()),
					))
					.layout(egui::Layout::left_to_right(egui::Align::Center)),
				|ui| {
					if icons::button(
						ui,
						icons::Icon::ArrowLeft,
						32.0,
						&i18n::translate("browse-channels-back"),
					)
					.clicked()
					{
						back = true;
					}
					let title_key = if has_onboarding {
						"sidebar-channels-roles"
					} else {
						"browse-channels-title"
					};
					ui.add(
						egui::Label::new(
							design::semibold(ui, i18n::translate(title_key), 24.0)
								.color(colors.text_strong),
						)
						.truncate(),
					);
				},
			);
			ui.scope_builder(
				egui::UiBuilder::new()
					.max_rect(egui::Rect::from_min_max(
						egui::pos2(header.right() - 72.0, header.top()),
						header.max,
					))
					.layout(egui::Layout::right_to_left(egui::Align::Center)),
				|ui| {
					if self.tab == Tab::Browse {
						let more = icons::button(
							ui,
							icons::Icon::More,
							32.0,
							&i18n::translate("browse-channels-more"),
						);
						egui::Popup::menu(&more).show(|ui| {
							if ui
								.button(i18n::translate("browse-channels-import-device"))
								.clicked()
							{
								self.import = true;
								ui.close();
							}
						});
						if icons::button(
							ui,
							icons::Icon::Reload,
							32.0,
							&i18n::translate("browse-channels-refresh-preferences"),
						)
						.clicked()
						{
							commands.extend(state.refresh_channel_preferences(guild));
						}
					} else if icons::button(
						ui,
						icons::Icon::Reload,
						32.0,
						&i18n::translate("channels-roles-refresh"),
					)
					.clicked()
					{
						state.close_channels_roles();
						state.open_channels_roles(guild);
					}
				},
			);
			if has_onboarding {
				ui.add_space(10.0);
				let selected = usize::from(self.tab == Tab::Browse);
				if let Some(index) = design::tab_bar(
					ui,
					("channels-roles-tabs", guild),
					&["channels-roles-tab-customize", "browse-channels-title"],
					&[],
					selected,
				) {
					self.tab = if index == 0 {
						state.open_channels_roles(guild);
						Tab::Customize
					} else {
						self.focus_search = true;
						Tab::Browse
					};
				}
				ui.add_space(4.0);
				ui.separator();
			}
			let (slide_y, alpha) = design::destination_transition(
				ui,
				egui::Id::unique(("channels-roles-body", guild)),
				egui::Id::unique(self.tab),
			);
			ui.multiply_opacity(alpha);
			ui.add_space(8.0 + slide_y);
			if self.tab == Tab::Customize && has_onboarding {
				if onboarding.show_customize(ui, state, guild, avatars, commands) {
					self.tab = Tab::Browse;
					self.focus_search = true;
				}
				return;
			}
			ui.add(
				egui::Label::new(
					RichText::new(i18n::translate("browse-channels-description"))
						.size(14.0)
						.color(colors.muted),
				)
				.wrap(),
			);
			ui.add_space(16.0);
			let response = design::search_input(
				ui,
				("browse-channel-search", guild),
				&mut self.search,
				"browse-channels-search",
			);
			if self.focus_search {
				response.request_focus();
				self.focus_search = false;
			}
			if response.changed() {
				self.anchor = None;
				self.restore_offset = Some(0.0);
			}
			ui.add_space(10.0);
			ui.horizontal_wrapped(|ui| {
				ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
				let before = (self.filter, self.muted_only);
				let selected = Filter::ALL
					.iter()
					.position(|filter| *filter == self.filter)
					.unwrap_or(0);
				if ui.available_width() >= 460.0 {
					if let Some(index) = design::tab_bar(
						ui,
						("browse-channels-filter", guild),
						&[
							"browse-channels-all",
							"browse-channels-shown",
							"browse-channels-hidden",
						],
						&[],
						selected,
					) && let Some(&filter) = Filter::ALL.get(index)
					{
						self.filter = filter;
					}
					ui.separator();
				} else {
					for (filter, key) in [
						(Filter::All, "browse-channels-all"),
						(Filter::Shown, "browse-channels-shown"),
						(Filter::Hidden, "browse-channels-hidden"),
					] {
						if design::button(
							ui,
							key,
							if self.filter == filter {
								design::ButtonKind::Primary
							} else {
								design::ButtonKind::Outline
							},
						)
						.clicked()
						{
							self.filter = filter;
						}
					}
				}
				if design::button(
					ui,
					"browse-channels-muted",
					if self.muted_only {
						design::ButtonKind::Primary
					} else {
						design::ButtonKind::Outline
					},
				)
				.clicked()
				{
					self.muted_only = !self.muted_only;
				}
				if before != (self.filter, self.muted_only) {
					self.anchor = None;
					self.restore_offset = Some(0.0);
				}
			});
			ui.add_space(12.0);
			egui::Frame::new()
				.fill(colors.raised)
				.stroke(egui::Stroke::new(1.0, colors.border))
				.corner_radius(design::RADIUS_CONTROL)
				.inner_margin(egui::Margin::symmetric(12, 10))
				.show(ui, |ui| {
					ui.set_width(ui.available_width());
					// The page's two independent switches need a visible unchecked state.
					ui.visuals_mut().widgets.inactive.bg_stroke =
						egui::Stroke::new(1.0, colors.muted);
					ui.horizontal_wrapped(|ui| {
						let mut all = state.personally_shows_all_channels(guild);
						let enabled = state.personal_channel_controls_available(guild);
						if ui
							.add_enabled(
								enabled,
								egui::Checkbox::new(
									&mut all,
									i18n::translate("browse-channels-show-all"),
								),
							)
							.changed()
						{
							action = state.personal_show_all_change(guild, all);
						}
						ui.add_space(16.0);
						let mut muted = state.hides_muted_channels(guild) == Some(true);
						if ui
							.add_enabled(
								enabled && state.hides_muted_channels(guild).is_some(),
								egui::Checkbox::new(
									&mut muted,
									i18n::translate("browse-channels-hide-muted"),
								),
							)
							.changed()
						{
							action = Some(Action::HideMuted(muted));
						}
					});
					if state.hides_muted_channels(guild).is_none() {
						ui.small(i18n::translate("browse-channels-muted-unavailable"));
					}
					if state.personally_shows_all_channels(guild) {
						ui.label(
							RichText::new(i18n::translate("browse-channels-showing-all"))
								.size(12.0)
								.color(colors.muted),
						);
					}
				});
			preference_feedback(ui, state, guild, None, commands);
			if let Some(error) = self.edit_error {
				ui.add_space(6.0);
				design::notice(ui, design::Level::Error, error);
				ui.horizontal_wrapped(|ui| {
					if design::text_action(ui, "screen-body-refresh").clicked() {
						commands.extend(state.refresh_channel_preferences(guild));
						self.edit_error = None;
					}
					if design::text_action(ui, "channel-menu-show-feedback-dismiss").clicked() {
						self.edit_error = None;
					}
				});
			}
			if !state.channel_preferences_known(guild) {
				ui.add_space(8.0);
				design::notice(
					ui,
					design::Level::Warning,
					"browse-channels-preferences-unavailable",
				);
			}
			if self.import {
				ui.add_space(8.0);
				egui::Frame::new()
					.fill(colors.raised)
					.stroke(egui::Stroke::new(1.0, colors.border))
					.corner_radius(design::RADIUS_CONTROL)
					.inner_margin(egui::Margin::same(12))
					.show(ui, |ui| {
						ui.set_width(ui.available_width());
						ui.label(i18n::translate("browse-channels-import-confirm"));
						ui.add_space(6.0);
						ui.horizontal(|ui| {
							if design::compact_button_enabled(
								ui,
								state.personal_channel_controls_available(guild),
								"browse-channels-import-favorites",
								design::ButtonKind::Primary,
							)
							.clicked()
							{
								action = state.personal_import_favorites(
									guild,
									view.ids(model::Shortcut::Favorite),
								);
								self.import = false;
							}
							if design::compact_button(
								ui,
								"channel-menu-show-cancel",
								design::ButtonKind::Neutral,
							)
							.clicked()
							{
								self.import = false;
							}
						});
					});
			}
			ui.add_space(12.0);
			self.prepare_rows(state, guild, show_locked);
			if self.rows.is_empty() {
				ui.add_space(28.0);
				ui.label(design::semibold(
					ui,
					i18n::translate("browse-channels-empty-title"),
					18.0,
				));
				ui.weak(i18n::translate("browse-channels-empty-help"));
				return;
			}
			let body = ui.text_style_height(&egui::TextStyle::Body);
			let stacked = ui.available_width() < 520.0;
			let channel_height = if stacked {
				(body * 6.5).max(104.0)
			} else {
				(body * 3.5).max(60.0)
			};
			if self.heights.len() != self.rows.len() + 1 || self.row_height != channel_height {
				self.heights.clear();
				self.heights.push(0.0);
				for row in &self.rows {
					let height = if let Row::Category(id, ..) = row {
						if id.is_some_and(|id| {
							state.channel_preference_status(guild, Some(id)).is_some()
						}) {
							(body * 5.0).max(80.0)
						} else {
							(body * 2.4).max(40.0)
						}
					} else if let Row::Channel(id) = row {
						let feedback = state.channel_preference_status(guild, Some(*id)).is_some();
						let base = if feedback && stacked {
							(body * 9.0).max(144.0)
						} else if feedback {
							(body * 5.5).max(88.0)
						} else {
							channel_height
						};
						// A third reason needs its own line without overlapping the next row.
						if self
							.channel_detail_keys(state, guild, *id)
							.iter()
							.flatten()
							.count() == 3
						{
							base + (body * 1.15).max(16.0)
						} else {
							base
						}
					} else {
						channel_height
					};
					self.heights
						.push(self.heights.last().copied().unwrap_or(0.0) + height);
				}
				self.row_height = channel_height;
				if let Some((identity, offset)) = self.anchor
					&& let Some(index) = self.rows.iter().position(|row| row.identity() == identity)
				{
					self.restore_offset = Some((self.heights[index] - offset).max(0.0));
				}
			}
			let mut scroll = egui::ScrollArea::vertical()
				.id_salt(("browse-channel-rows", guild))
				.auto_shrink([false, false]);
			if let Some(offset) = self.restore_offset.take() {
				scroll = scroll.vertical_scroll_offset(offset);
			}
			let mut description = None;
			scroll.show_viewport(ui, |ui, viewport| {
				let total = self.heights.last().copied().unwrap_or(0.0);
				ui.set_min_height(total);
				let start = self
					.heights
					.partition_point(|offset| *offset <= viewport.top())
					.saturating_sub(1)
					.min(self.rows.len());
				let end = self
					.heights
					.partition_point(|offset| *offset < viewport.bottom())
					.min(self.rows.len());
				if let Some(row) = self.rows.get(start) {
					self.anchor = Some((row.identity(), self.heights[start] - viewport.top()));
				}
				let origin = ui.min_rect().min;
				let width = ui.available_width();
				for index in start..end {
					let rect = egui::Rect::from_min_size(
						origin + egui::vec2(0.0, self.heights[index]),
						egui::vec2(width, self.heights[index + 1] - self.heights[index]),
					);
					// Keep keyboard focus independent of visible-row order and save
					// feedback inserted above the list. Automatic child IDs include
					// their allocation position even when an id_salt is supplied.
					let row_scope = ui.scope_id().with((
						"browse-row",
						state.generation,
						guild,
						self.rows[index].identity(),
					));
					ui.scope_builder(
						egui::UiBuilder::new().scope_id(row_scope).max_rect(rect),
						|ui| match self.rows[index] {
							Row::Category(id, selected, total) => self.category_row(
								ui,
								state,
								guild,
								id,
								selected,
								total,
								view,
								menu,
								&mut action,
								commands,
							),
							Row::Channel(id) => {
								self.channel_row(
									ui,
									state,
									guild,
									id,
									view,
									menu,
									commands,
									&mut action,
									&mut navigate,
								);
								if description.is_none()
									&& state.can_view(id) && state.channel_description(id).is_none()
									&& !self.attempted.contains(&id)
								{
									description = Some(id);
								}
							}
						},
					);
				}
			});
			if action.is_none()
				&& !state.channel_action_pending()
				&& let Some(id) = description
				&& let Some(command) = state.request_channel_action(id, Action::Description)
			{
				if self.attempted.len() >= 64 {
					self.attempted.remove(0);
				}
				self.attempted.push(id);
				commands.push(command);
			}
		});
		if let Some(action) = action {
			let revision = state.revision;
			commands.extend(state.request_personal_channel_action(guild, action));
			self.edit_error =
				(state.revision == revision).then_some("browse-channels-queue-failed");
		}
		if let Some(channel) = navigate {
			commands.extend(state.select(channel));
		}
		if back && let Some(step) = state.navigate_back() {
			commands.extend(step.command);
		}
	}
	fn prepare_rows(&mut self, state: &State, guild: Id, show_locked: bool) {
		let key = Key {
			revision: state.channel_list_revision(),
			search: self.search.clone(),
			filter: self.filter,
			muted: self.muted_only,
			locked: show_locked,
			mute_deadline: state.next_mute_deadline(),
		};
		if self.key.as_ref() == Some(&key) {
			return;
		}
		let query = self.search.trim().to_lowercase();
		let mut channels: Vec<_> = state
			.channels
			.iter()
			.filter(|channel| {
				channel.guild == Some(guild)
					&& !matches!(channel.kind, 4 | 10..=12)
					&& (show_locked || state.can_view(channel.id))
					&& (!self.muted_only
						|| state.guild_channel_effectively_muted(channel.id) == Some(true))
					&& (query.is_empty()
						|| channel.name.to_lowercase().contains(&query)
						|| channel
							.parent_id
							.and_then(|id| state.channel(id))
							.is_some_and(|category| category.name.to_lowercase().contains(&query))
						|| state
							.channel_description(channel.id)
							.is_some_and(|description| description.to_lowercase().contains(&query)))
					&& (match self.filter {
						Filter::All => true,
						Filter::Shown => state.channel_in_custom_list(channel.id) == Some(true),
						Filter::Hidden => state.channel_in_custom_list(channel.id) == Some(false),
					} || state
						.channel_preference_status(guild, Some(channel.id))
						.is_some())
			})
			.take(client_core::MAX_NAV)
			.collect();
		channels.sort_unstable_by_key(|channel| {
			(
				channel
					.parent_id
					.and_then(|id| state.channel(id))
					.filter(|category| category.kind == 4 && category.guild == Some(guild))
					.map_or((-1, Id(0)), |category| (category.position, category.id)),
				channel.position,
				channel.id,
			)
		});
		self.rows.clear();
		let mut index = 0;
		while index < channels.len() {
			let parent = channels[index].parent_id.filter(|id| {
				state
					.channel(*id)
					.is_some_and(|category| category.kind == 4 && category.guild == Some(guild))
			});
			let end = index
				+ channels[index..]
					.iter()
					.take_while(|channel| {
						channel.parent_id.filter(|id| {
							state.channel(*id).is_some_and(|category| {
								category.kind == 4 && category.guild == Some(guild)
							})
						}) == parent
					})
					.count();
			let (selected, total) = state
				.channels
				.iter()
				.filter(|channel| {
					channel.guild == Some(guild)
						&& channel.parent_id == parent
						&& !matches!(channel.kind, 4 | 10..=12)
						&& state.can_view(channel.id)
				})
				.fold((0, 0), |(selected, total), channel| {
					(
						selected
							+ usize::from(state.channel_in_custom_list(channel.id) == Some(true)),
						total + 1,
					)
				});
			self.rows.push(Row::Category(parent, selected, total));
			self.rows.extend(
				channels[index..end]
					.iter()
					.map(|channel| Row::Channel(channel.id)),
			);
			index = end;
		}
		self.mentions = state.channel_mention_counts();
		self.heights.clear();
		self.key = Some(key);
	}

	// Keep the displayed reasons and their reserved virtualized row height in sync.
	fn channel_detail_keys(&self, state: &State, guild: Id, id: Id) -> [Option<&'static str>; 3] {
		let Some(channel) = state.channel(id) else {
			return [None; 3];
		};
		let allowed = state.can_view(id);
		let membership = state.channel_in_custom_list(id);
		let mut details = [None; 3];
		let mut count = 0;
		let mut push = |key| {
			details[count] = Some(key);
			count += 1;
		};
		if allowed && state.guild_channel_effectively_muted(id) == Some(true) {
			push(if state.guild_channel_muted(id) == Some(true) {
				"browse-channels-muted"
			} else {
				"browse-channels-muted-category"
			});
		}
		if allowed && membership.is_none() {
			push("browse-channels-selection-unavailable");
		} else if allowed && membership == Some(false) {
			push(
				if state
					.voice
					.active
					.as_ref()
					.is_some_and(|call| call.channel == id)
				{
					"browse-channels-visible-call"
				} else if state.selected == Some(id)
					|| state
						.selected
						.and_then(|selected| state.channel(selected))
						.is_some_and(|selected| selected.parent_id == Some(id))
				{
					"browse-channels-visible-open"
				} else if self.mentions.contains_key(&id) {
					"browse-channels-visible-mentions"
				} else if state.personally_shows_all_channels(guild) {
					"browse-channels-visible-show-all"
				} else {
					"browse-channels-not-in-list"
				},
			);
		} else if membership == Some(true)
			&& channel
				.parent_id
				.and_then(|parent| state.personal_channel_flags(parent))
				.is_some_and(|flags| flags & model::channel_visibility::OPT_IN_ENABLED != 0)
			&& !state
				.personal_channel_flags(id)
				.is_some_and(|flags| flags & model::channel_visibility::OPT_IN_ENABLED != 0)
		{
			push("browse-channels-included-category");
		}
		if state.hides_muted_channels(guild) == Some(true)
			&& state.guild_channel_effectively_muted(id) == Some(true)
		{
			push("browse-channels-hide-muted-on");
		}
		details
	}

	#[allow(clippy::too_many_arguments)]
	fn category_row(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		id: Option<Id>,
		selected: usize,
		total: usize,
		view: ShortcutView<'_>,
		menu: &mut ChannelMenu,
		action: &mut Option<Action>,
		commands: &mut Vec<Command>,
	) {
		let colors = design::palette(ui);
		ui.spacing_mut().icon_width = 20.0;
		ui.horizontal(|ui| {
			if let Some(category) = id.and_then(|id| state.channel(id)) {
				let mut checked = total > 0 && selected == total;
				let response = membership_checkbox(
					ui,
					&mut checked,
					selected > 0 && selected < total,
					state.personal_channel_controls_available(guild)
						&& state.can_personally_manage_channel(category.id),
				);
				response.widget_info(|| {
					if selected > 0 && selected < total {
						egui::WidgetInfo::labeled(
							egui::Role::CheckBox,
							response.enabled(),
							i18n::translate_args(
								"browse-channels-include-category-partial",
								&[("name", &category.name)],
							),
						)
					} else {
						egui::WidgetInfo::selected(
							egui::Role::CheckBox,
							response.enabled(),
							checked,
							i18n::translate_args(
								"browse-channels-include-category",
								&[("name", &category.name)],
							),
						)
					}
				});
				if response.changed() {
					*action = state.personal_visibility_change(category.id, checked);
					self.edit_error = action
						.is_none()
						.then_some("browse-channels-category-change-failed");
				}
				let name = ui
					.allocate_ui_with_layout(
						egui::vec2(
							(ui.available_width() - 80.0).max(20.0),
							ui.text_style_height(&egui::TextStyle::Body),
						),
						egui::Layout::left_to_right(egui::Align::Center),
						|ui| {
							ui.add(
								egui::Label::new(
									design::semibold(ui, &category.name, 14.0).color(colors.text),
								)
								.truncate(),
							)
						},
					)
					.inner;
				menu.context(&name, state, category, view);
			} else {
				ui.add_space(30.0);
				ui.label(
					design::semibold(ui, i18n::translate("browse-channels-channels"), 14.0)
						.color(colors.text),
				);
			}
			ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
				ui.label(
					RichText::new(format!("{selected} / {total}"))
						.size(12.0)
						.color(colors.muted),
				);
			});
		});
		if let Some(id) = id {
			preference_feedback(ui, state, guild, Some(id), commands);
		}
	}
	#[allow(clippy::too_many_arguments)]
	fn channel_row(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		id: Id,
		view: ShortcutView<'_>,
		menu: &mut ChannelMenu,
		commands: &mut Vec<Command>,
		action: &mut Option<Action>,
		navigate: &mut Option<Id>,
	) {
		let Some(channel) = state.channel(id) else {
			return;
		};
		let allowed = state.can_view(id);
		let membership = state.channel_in_custom_list(id);
		let colors = design::palette(ui);
		let rect = ui.max_rect();
		let hover = ui.interact(
			rect,
			ui.scope_id().with(("browse-hover", id)),
			egui::Sense::hover(),
		);
		if hover.hovered() {
			ui.painter()
				.rect_filled(rect.shrink2(egui::vec2(0.0, 2.0)), 6, colors.hover);
		}
		let enabled =
			state.personal_channel_controls_available(guild) && allowed && membership.is_some();
		let mut checked = membership == Some(true);
		let check_rect = egui::Rect::from_center_size(
			egui::pos2(rect.left() + 17.0, rect.top() + 30.0),
			egui::vec2(30.0, 34.0),
		);
		ui.scope_builder(
			egui::UiBuilder::new()
				.max_rect(check_rect)
				.layout(egui::Layout::left_to_right(egui::Align::Center)),
			|ui| {
				ui.spacing_mut().icon_width = 20.0;
				let response = membership_checkbox(ui, &mut checked, false, enabled);
				response.widget_info(|| {
					egui::WidgetInfo::selected(
						egui::Role::CheckBox,
						enabled,
						checked,
						i18n::translate_args(
							"browse-channels-include-channel",
							&[("name", &channel.name)],
						),
					)
				});
				if response.changed() {
					*action = state.personal_visibility_change(id, checked);
					self.edit_error = action
						.is_none()
						.then_some("browse-channels-channel-change-failed");
				}
			},
		);
		let stacked = rect.width() < 520.0;
		let status_width = if stacked {
			0.0
		} else {
			(rect.width() * 0.3).clamp(150.0, 230.0)
		};
		let content = egui::Rect::from_min_max(
			egui::pos2(rect.left() + 44.0, rect.top() + 8.0),
			egui::pos2(
				(rect.right() - status_width - 8.0).max(rect.left() + 90.0),
				rect.bottom() - 6.0,
			),
		);
		let content_response = ui.scope_builder(egui::UiBuilder::new().max_rect(content), |ui| {
			ui.horizontal(|ui| {
				let icon = if !allowed {
					icons::Icon::Lock
				} else {
					match channel.kind {
						2 | 13 => icons::Icon::Speaker,
						15 | 16 => icons::Icon::Forum,
						5 => icons::Icon::Megaphone,
						_ => icons::Icon::Hash,
					}
				};
				let (icon_rect, _) =
					ui.allocate_exact_size(Vec2::splat(19.0), egui::Sense::hover());
				icons::paint(ui.painter(), icon, icon_rect, colors.muted);
				ui.add(
					egui::Label::new(design::semibold(ui, &channel.name, 15.0).color(if allowed {
						colors.text_strong
					} else {
						colors.muted
					}))
					.truncate()
					.selectable(false),
				);
			});
			let unavailable = i18n::translate("browse-channels-permissions-unavailable");
			let description =
				state
					.channel_description(id)
					.unwrap_or(if allowed { "" } else { &unavailable });
			if !description.is_empty() {
				ui.add(
					egui::Label::new(RichText::new(description).size(12.0).color(colors.muted))
						.truncate()
						.selectable(false),
				);
			}
		});
		let link_rect = egui::Rect::from_min_max(
			content.min,
			egui::pos2(
				content.max.x,
				(content_response.response.rect.bottom() + 4.0).min(content.bottom()),
			),
		);
		let response = ui.interact(
			link_rect,
			ui.scope_id().with(("browse-open", id)),
			if allowed {
				egui::Sense::click()
			} else {
				egui::Sense::CLICK
			},
		);
		response
			.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, allowed, &channel.name));
		if allowed && response.has_focus() {
			ui.painter().rect_stroke(
				link_rect.shrink(1.0),
				6,
				egui::Stroke::new(1.5, colors.accent),
				egui::StrokeKind::Inside,
			);
		}
		menu.context(&response, state, channel, view);
		if allowed && response.clicked() {
			*navigate = Some(id);
		}
		let details = self.channel_detail_keys(state, guild, id);
		let status_rect = egui::Rect::from_min_max(
			if stacked {
				egui::pos2(
					rect.left() + 44.0,
					content_response.response.rect.bottom() + 6.0,
				)
			} else {
				egui::pos2(rect.right() - status_width, rect.top() + 7.0)
			},
			rect.right_bottom() - egui::vec2(2.0, 5.0),
		);
		ui.scope_builder(
			egui::UiBuilder::new()
				.max_rect(status_rect)
				.layout(egui::Layout::top_down(if stacked {
					egui::Align::LEFT
				} else {
					egui::Align::RIGHT
				})),
			|ui| {
				ui.spacing_mut().item_spacing.y = 2.0;
				preference_feedback(ui, state, guild, Some(id), commands);
				for key in details.into_iter().flatten() {
					let text = i18n::translate(key);
					ui.add(
						egui::Label::new(RichText::new(&text).size(11.0).color(colors.muted))
							.truncate()
							.selectable(false),
					)
					.on_hover_text(text);
				}
			},
		);
	}
}

// Keep native focus/click semantics and accessible identities, with an explicit
// outline so unchecked membership remains visible in both themes.
fn membership_checkbox(
	ui: &mut egui::Ui,
	checked: &mut bool,
	mixed: bool,
	enabled: bool,
) -> egui::Response {
	let enabled = enabled && ui.is_enabled();
	ui.add_enabled_ui(enabled, |ui| {
		let (rect, mut response) =
			ui.allocate_exact_size(egui::vec2(30.0, 32.0), egui::Sense::click());
		if response.clicked() {
			*checked = !*checked;
			response.mark_changed();
		}
		let p = design::palette(ui);
		let marker = egui::Rect::from_center_size(rect.center(), Vec2::splat(20.0));
		let selected = *checked || mixed;
		let fill = if selected {
			p.accent
		} else if response.hovered() {
			p.hover
		} else {
			p.raised
		};
		let opacity = if enabled { 1.0 } else { 0.5 };
		ui.painter()
			.rect_filled(marker, 4, fill.gamma_multiply(opacity));
		ui.painter().rect_stroke(
			marker,
			4,
			egui::Stroke::new(
				1.5,
				if selected { p.accent } else { p.muted }.gamma_multiply(opacity),
			),
			egui::StrokeKind::Inside,
		);
		if mixed {
			ui.painter().hline(
				marker.shrink(5.0).x_range(),
				marker.center().y,
				egui::Stroke::new(2.0, p.accent_text.gamma_multiply(opacity)),
			);
		} else if *checked {
			icons::paint(
				ui.painter(),
				icons::Icon::Check,
				marker.shrink(3.0),
				p.accent_text.gamma_multiply(opacity),
			);
		}
		if response.has_focus() {
			ui.painter().rect_stroke(
				marker.expand(3.0),
				6,
				egui::Stroke::new(1.5, p.accent),
				egui::StrokeKind::Inside,
			);
		}
		response
	})
	.inner
}

pub(super) fn preference_feedback(
	ui: &mut egui::Ui,
	state: &mut State,
	guild: Id,
	channel: Option<Id>,
	commands: &mut Vec<Command>,
) {
	let colors = design::palette(ui);
	match state.channel_preference_status(guild, channel) {
		Some(Status::Saving) => {
			ui.horizontal(|ui| {
				ui.add(crate::design::Busy::new().size(12.0));
				ui.label(
					RichText::new(i18n::translate("contact-editor-show-saving"))
						.size(12.0)
						.color(colors.muted),
				);
			});
		}
		Some(Status::Failed(error)) => {
			ui.horizontal_wrapped(|ui| {
				ui.colored_label(
					colors.danger,
					RichText::new(i18n::translate("browse-channels-not-saved")).size(12.0),
				)
				.on_hover_text(error);
				if ui
					.small_button(i18n::translate("channel-menu-show-retry"))
					.clicked()
				{
					state.retry_channel_preference(guild, channel);
				}
			});
		}
		Some(Status::Conflict) => {
			ui.horizontal_wrapped(|ui| {
				ui.colored_label(
					colors.warning,
					RichText::new(i18n::translate("browse-channels-changed-discord")).size(12.0),
				);
				if ui
					.small_button(i18n::translate("browse-channels-apply-again"))
					.clicked()
				{
					state.retry_channel_preference(guild, channel);
				}
			});
		}
		Some(Status::Unconfirmed) => {
			ui.horizontal_wrapped(|ui| {
				ui.colored_label(
					colors.warning,
					RichText::new(i18n::translate("browse-channels-not-confirmed")).size(12.0),
				);
				if ui
					.small_button(i18n::translate("screen-body-refresh"))
					.clicked()
				{
					commands.extend(state.refresh_channel_preferences(guild));
				}
			});
		}
		None => {}
	}
}
impl MessagingUi {
	#[cfg(feature = "demo")]
	pub fn preview_browse_channels(&mut self, state: &mut State, guild: Id) {
		self.guild = Some(guild);
		self.browse_channels.open(state, guild);
	}
	#[cfg(feature = "demo")]
	pub fn preview_channels_roles(
		&mut self,
		state: &mut State,
		guild: Id,
		browse: bool,
		form: Option<model::onboarding::Form>,
	) {
		self.guild = Some(guild);
		self.browse_channels.open_tab(
			state,
			guild,
			if browse { Tab::Browse } else { Tab::Customize },
		);
		if !browse
			&& let Some(form) = form
			&& let Some(Command::Onboarding {
				guild,
				request,
				action: _,
			}) = state.load_onboarding()
		{
			state.apply(client_core::Envelope {
				generation: state.generation,
				event: client_core::Event::Onboarding(client_core::onboarding::Event::Loaded {
					guild,
					request,
					result: Ok(Box::new(form)),
				}),
			});
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use egui::{Event, Modifiers, PointerButton, Pos2, Rect};
	struct Harness {
		state: State,
		browser: Browser,
		menu: ChannelMenu,
		onboarding: OnboardingUi,
		local: model::ChannelPreferences,
		commands: Vec<Command>,
		copied: Vec<String>,
		focused: Option<String>,
		focus_outlines: Vec<Rect>,
		show_locked: bool,
	}
	impl Harness {
		fn new() -> Self {
			crate::i18n::set_current(crate::i18n::Language::English);
			let mut state = test_support::chat_demo_state();
			state
				.permissions
				.replace(test_support::permission_snapshot(&state))
				.unwrap();
			state.apply(client_core::Envelope {
				generation: state.generation,
				event: client_core::Event::NotificationPreferences(
					client_core::notifications::Event::Settings {
						entries: vec![client_core::notifications::Setting {
							guild: Some(Id(10)),
							flags: Some(0),
							hide_muted_channels: Some(false),
							overrides_known: true,
							..Default::default()
						}],
						replace: false,
					},
				),
			});
			let mut browser = Browser::default();
			browser.open(&mut state, Id(10));
			// Description retrieval is independent of the explicit menu action under test.
			browser.attempted = state.channels.iter().map(|channel| channel.id).collect();
			Self {
				state,
				browser,
				menu: ChannelMenu::default(),
				onboarding: OnboardingUi::default(),
				local: Default::default(),
				commands: vec![],
				copied: vec![],
				focused: None,
				focus_outlines: vec![],
				show_locked: false,
			}
		}
		fn frame(&mut self, ctx: &egui::Context, events: Vec<Event>) -> Vec<(String, Rect)> {
			self.frame_size(ctx, events, egui::vec2(1100.0, 1100.0))
		}
		fn frame_size(
			&mut self,
			ctx: &egui::Context,
			events: Vec<Event>,
			size: Vec2,
		) -> Vec<(String, Rect)> {
			let mut accent = egui::Color32::TRANSPARENT;
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
					events,
					..Default::default()
				},
				|ui| {
					accent = design::palette(ui).accent;
					let mut avatars = crate::avatars::Avatars::default();
					self.browser.show(
						ui,
						&mut self.state,
						Some(Id(10)),
						(ShortcutView::new(&self.local, true), self.show_locked),
						&mut self.menu,
						&mut self.onboarding,
						&mut avatars,
						&mut self.commands,
					);
					self.menu.show(
						ui.ctx(),
						&mut self.state,
						Some(Id(10)),
						&mut avatars,
						&mut self.commands,
					);
				},
			);
			fn text(shape: &egui::Shape, labels: &mut Vec<(String, Rect)>) {
				match shape {
					egui::Shape::Text(value) => labels.push((
						value.galley.job.text.clone(),
						value.galley.rect.translate(value.pos.to_vec2()),
					)),
					egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| text(shape, labels)),
					_ => {}
				}
			}
			let mut labels = vec![];
			self.focus_outlines.clear();
			fn outlines(shape: &egui::Shape, accent: egui::Color32, result: &mut Vec<Rect>) {
				match shape {
					egui::Shape::Rect(value)
						if value.stroke.width == 1.5 && value.stroke.color == accent =>
					{
						result.push(value.rect)
					}
					egui::Shape::Vec(shapes) => shapes
						.iter()
						.for_each(|shape| outlines(shape, accent, result)),
					_ => {}
				}
			}
			for shape in &output.shapes {
				text(&shape.shape, &mut labels);
				outlines(&shape.shape, accent, &mut self.focus_outlines);
			}
			for command in &output.platform_output.commands {
				if let egui::OutputCommand::CopyText(value) = command {
					self.copied.push(value.clone());
				}
			}
			for event in &output.platform_output.events {
				if let egui::output::OutputEvent::FocusGained(info) = event {
					self.focused.clone_from(&info.label);
				}
			}
			output.drop_without_applying_deltas();
			labels
		}
		fn click(&mut self, ctx: &egui::Context, position: Pos2, button: PointerButton) {
			for pressed in [true, false] {
				self.frame(
					ctx,
					vec![
						Event::PointerMoved(position),
						Event::PointerButton {
							pos: position,
							button,
							pressed,
							modifiers: Modifiers::NONE,
						},
					],
				);
			}
		}
		fn key(&mut self, ctx: &egui::Context, key: egui::Key) {
			for pressed in [true, false] {
				self.frame(
					ctx,
					vec![Event::Key {
						key,
						physical_key: None,
						pressed,
						repeat: false,
						modifiers: Modifiers::NONE,
					}],
				);
			}
		}
		fn open_menu(&mut self, ctx: &egui::Context) -> Vec<(String, Rect)> {
			self.frame(ctx, vec![]);
			let labels = self.frame(ctx, vec![]);
			let name = self.state.channel(Id(20)).unwrap().name.clone();
			let row = labels.iter().find(|(label, _)| label == &name).unwrap().1;
			self.click(ctx, row.center(), PointerButton::Secondary);
			self.frame(ctx, vec![])
		}
	}
	#[test]
	fn browse_rows_reuse_personal_menus_and_dispatch_the_exact_channel_once() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut h = Harness::new();
		let selected = h.state.selected;
		let labels = h.open_menu(&ctx);
		for key in [
			"channel-menu-context-mark-as-read",
			"channel-menu-context-add-to-favorites",
			"channel-menu-context-mute-channel",
			"channel-menu-context-notification-settings",
			"channel-menu-context-copy-channel-id",
		] {
			let label = crate::i18n::translate(key);
			assert!(
				labels.iter().any(|(text, _)| text == &label),
				"missing {label}"
			);
		}
		let copy = crate::i18n::translate("channel-menu-context-copy-link");
		let position = labels
			.iter()
			.find(|(label, _)| label == &copy)
			.unwrap()
			.1
			.center();
		h.click(&ctx, position, PointerButton::Primary);
		assert_eq!(h.copied, ["https://discord.com/channels/10/20"]);
		assert_eq!(h.state.selected, selected);
		assert!(h.commands.is_empty());
		let labels = h.open_menu(&ctx);
		let position = labels
			.iter()
			.find(|(label, _)| label == "Hide Channel")
			.unwrap()
			.1
			.center();
		h.click(&ctx, position, PointerButton::Primary);
		assert!(h.commands.is_empty(), "preference edits are debounced");
		assert!(!h.state.channel_personally_selected(Id(20)));
		assert_eq!(
			h.state.channel_preference_status(Id(10), None),
			Some(Status::Saving),
			"the first hide saves the list-wide customization plus sibling selections"
		);
		h.state.flush_channel_preferences();
		assert!(
			matches!(h.state.poll_channel_preferences(std::time::Instant::now()), Some(Command::ChannelPreferences(request)) if request.guild == Id(10))
		);
		assert_eq!(h.state.selected, selected);
	}
	#[test]
	fn browse_menu_rechecks_channel_access_before_hiding() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut h = Harness::new();
		let labels = h.open_menu(&ctx);
		let position = labels
			.iter()
			.find(|(label, _)| label == "Hide Channel")
			.unwrap()
			.1
			.center();
		h.state.permissions.channels.remove(&Id(20));
		h.state.permissions.clear_cache();
		assert!(!h.state.can_view(Id(20)));
		h.click(&ctx, position, PointerButton::Primary);
		assert!(h.commands.is_empty());
	}
	#[test]
	fn membership_checkbox_never_navigates_or_acknowledges_and_other_rows_stay_usable() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut h = Harness::new();
		h.frame(&ctx, vec![]);
		let labels = h.frame(&ctx, vec![]);
		let name = &h.state.channel(Id(20)).unwrap().name;
		let text = labels.iter().find(|(label, _)| label == name).unwrap().1;
		let selected = h.state.selected;
		let request = h.state.request;
		let rows_left = text.left() - 71.0;
		h.click(
			&ctx,
			egui::pos2(rows_left + 17.0, text.center().y),
			PointerButton::Primary,
		);
		assert_eq!(h.state.channel_in_custom_list(Id(20)), Some(false));
		assert_eq!(h.state.browse_channels, Some(Id(10)));
		assert_eq!(h.state.selected, selected);
		assert_eq!(h.state.request, request);
		assert!(h.commands.is_empty());
		let labels = h.frame(&ctx, vec![]);
		assert!(labels.iter().any(|(label, _)| label == "Saving…"));
		assert!(
			labels
				.iter()
				.any(|(label, _)| label == "Visible while open")
		);
		h.state.flush_channel_preferences();
		let Command::ChannelPreferences(request) = h
			.state
			.poll_channel_preferences(std::time::Instant::now())
			.unwrap()
		else {
			panic!()
		};
		assert!(
			h.state.personal_channel_controls_available(Id(10)),
			"a pending write does not lock the browser"
		);
		let result = h.state.demo_channel_preferences(&request);
		h.state.apply(client_core::Envelope {
			generation: h.state.generation,
			event: client_core::Event::ChannelPreferences(result),
		});
		assert_eq!(h.state.channel_in_custom_list(Id(20)), Some(false));
	}

	#[test]
	fn selecting_a_channel_leaves_the_page_without_reloading_the_current_conversation() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut h = Harness::new();
		h.frame(&ctx, vec![]);
		let labels = h.frame(&ctx, vec![]);
		let name = &h.state.channel(Id(20)).unwrap().name;
		let rect = labels.iter().find(|(label, _)| label == name).unwrap().1;
		let request = h.state.request;
		h.click(&ctx, rect.center(), PointerButton::Primary);
		assert_eq!(h.state.browse_channels, None);
		assert_eq!(h.state.selected, Some(Id(20)));
		assert_eq!(h.state.request, request);
		assert!(h.commands.is_empty());
		assert!(h.state.navigate_back().unwrap().command.is_none());
		assert_eq!(h.state.browse_channels, Some(Id(10)));
	}

	#[test]
	fn keyboard_membership_survives_row_reflow_and_never_opens_or_acknowledges() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut h = Harness::new();
		h.frame(&ctx, vec![]);
		h.frame(&ctx, vec![]);
		let target = i18n::translate_args(
			"browse-channels-include-channel",
			&[("name", &h.state.channel(Id(20)).unwrap().name)],
		);
		let mut reached = false;
		for step in 1..=24 {
			h.key(&ctx, egui::Key::Tab);
			if h.focused.as_deref() == Some(target.as_str()) {
				eprintln!("First channel checkbox: {step} Tab presses from the search field");
				reached = true;
				break;
			}
		}
		assert!(
			reached,
			"membership must be reachable through ordinary keyboard navigation: {:?}",
			h.focused
		);
		let selected = h.state.selected;
		let request = h.state.request;
		h.key(&ctx, egui::Key::Space);
		assert_eq!(h.state.channel_in_custom_list(Id(20)), Some(false));
		h.key(&ctx, egui::Key::Space);
		assert_eq!(
			h.state.channel_in_custom_list(Id(20)),
			Some(true),
			"the same focused checkbox survives membership/layout changes"
		);
		assert_eq!(h.state.browse_channels, Some(Id(10)));
		assert_eq!(h.state.selected, selected);
		assert_eq!(h.state.request, request);
		assert!(h.commands.is_empty());
	}

	#[test]
	fn keyboard_channel_link_has_a_focus_outline_and_opens_without_changing_membership() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut h = Harness::new();
		h.frame(&ctx, vec![]);
		h.frame(&ctx, vec![]);
		let target = h.state.channel(Id(20)).unwrap().name.clone();
		let mut reached = false;
		for _ in 0..24 {
			h.key(&ctx, egui::Key::Tab);
			if h.focused.as_deref() == Some(target.as_str()) {
				reached = true;
				break;
			}
		}
		assert!(
			reached,
			"channel link must be reachable by keyboard: {:?}",
			h.focused
		);
		let labels = h.frame(&ctx, vec![]);
		let text = labels.iter().find(|(label, _)| label == &target).unwrap().1;
		assert!(
			h.focus_outlines
				.iter()
				.any(|rect| rect.contains(text.center())),
			"focused channel link must paint an outline around its label"
		);
		let membership = h.state.channel_in_custom_list(Id(20));
		let request = h.state.request;
		h.key(&ctx, egui::Key::Enter);
		assert_eq!(h.state.browse_channels, None);
		assert_eq!(h.state.selected, Some(Id(20)));
		assert_eq!(h.state.channel_in_custom_list(Id(20)), membership);
		assert_eq!(h.state.request, request);
		assert!(h.commands.is_empty());
	}

	#[test]
	fn inaccessible_channel_is_skipped_by_keyboard_but_keeps_its_copy_menu() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut h = Harness::new();
		h.show_locked = true;
		h.state.permissions.channels.remove(&Id(20));
		h.state.permissions.clear_cache();
		assert!(!h.state.can_view(Id(20)));
		h.frame(&ctx, vec![]);
		let labels = h.frame(&ctx, vec![]);
		let name = h.state.channel(Id(20)).unwrap().name.clone();
		let row = labels.iter().find(|(label, _)| label == &name).unwrap().1;
		for _ in 0..32 {
			h.key(&ctx, egui::Key::Tab);
			assert_ne!(
				h.focused.as_deref(),
				Some(name.as_str()),
				"unavailable link must not take keyboard focus"
			);
		}
		assert_eq!(h.state.browse_channels, Some(Id(10)));
		h.click(&ctx, row.center(), PointerButton::Secondary);
		let labels = h.frame(&ctx, vec![]);
		let copy_label = i18n::translate("channel-menu-context-copy-link");
		let copy = labels
			.iter()
			.find(|(label, _)| label == &copy_label)
			.expect("copy action remains available")
			.1
			.center();
		h.click(&ctx, copy, PointerButton::Primary);
		assert_eq!(h.copied, ["https://discord.com/channels/10/20"]);
		assert_eq!(h.state.browse_channels, Some(Id(10)));
		assert!(h.commands.is_empty());
	}

	#[test]
	fn narrow_status_label_does_not_open_its_channel() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut h = Harness::new();
		let channel = Id(21);
		let selected = h.state.selected;
		h.state.request_channel_action(
			channel,
			Action::Mute(client_core::channel_actions::Mute::Forever),
		);
		let size = egui::vec2(500.0, 1100.0);
		h.frame_size(&ctx, vec![], size);
		let labels = h.frame_size(&ctx, vec![], size);
		let name = h.state.channel(channel).unwrap().name.clone();
		let row = labels.iter().find(|(label, _)| label == &name).unwrap().1;
		let muted = labels
			.iter()
			.find(|(label, rect)| label == "Muted" && rect.top() > row.top())
			.unwrap()
			.1;
		for pressed in [true, false] {
			h.frame_size(
				&ctx,
				vec![
					Event::PointerMoved(muted.center()),
					Event::PointerButton {
						pos: muted.center(),
						button: PointerButton::Primary,
						pressed,
						modifiers: Modifiers::NONE,
					},
				],
				size,
			);
		}
		assert_eq!(h.state.browse_channels, Some(Id(10)));
		assert_eq!(h.state.selected, selected);
		for pressed in [true, false] {
			h.frame_size(
				&ctx,
				vec![
					Event::PointerMoved(row.center()),
					Event::PointerButton {
						pos: row.center(),
						button: PointerButton::Primary,
						pressed,
						modifiers: Modifiers::NONE,
					},
				],
				size,
			);
		}
		assert_eq!(h.state.selected, Some(channel));
	}

	#[test]
	fn all_three_channel_visibility_reasons_fit_before_the_next_row() {
		for width in [500.0, 1100.0] {
			for scale in [1.0, 2.0] {
				let ctx = egui::Context::default();
				design::apply(&ctx);
				ctx.set_zoom_factor(scale);
				let mut h = Harness::new();
				h.state
					.request_channel_action(Id(20), Action::HideMuted(true));
				h.state.request_channel_action(
					Id(20),
					Action::Mute(client_core::channel_actions::Mute::Forever),
				);
				let remove = h.state.personal_visibility_change(Id(20), false).unwrap();
				h.state.request_personal_channel_action(Id(10), remove);
				assert_eq!(h.state.hides_muted_channels(Id(10)), Some(true));
				assert_eq!(h.state.guild_channel_effectively_muted(Id(20)), Some(true));
				assert_eq!(h.state.channel_in_custom_list(Id(20)), Some(false));
				let size = egui::vec2(width, 1100.0);
				h.frame_size(&ctx, vec![], size);
				let labels = h.frame_size(&ctx, vec![], size);
				let name = h.state.channel(Id(20)).unwrap().name.as_str();
				let row = labels.iter().find(|(text, _)| text == name).unwrap().1;
				let find = |text: &str| {
					labels
						.iter()
						.find(|(label, rect)| label == text && rect.top() >= row.top())
						.unwrap_or_else(|| panic!("missing {text}: {labels:?}"))
						.1
				};
				let muted = find("Muted");
				let visible = find("Visible while open");
				let hidden = find("Hide Muted Channels is on");
				let next = find(&h.state.channel(Id(21)).unwrap().name);
				assert!(
					muted.bottom() <= visible.top()
						&& visible.bottom() <= hidden.top()
						&& hidden.bottom() < next.top(),
					"overlapping channel reasons at width {width}, scale {scale}: {muted:?} {visible:?} {hidden:?} {next:?}"
				);
			}
		}
	}

	#[test]
	fn translated_conflict_and_three_reasons_stay_within_the_channel_row() {
		use model::{
			Patch,
			guild_preferences::{Fields, Row, Update},
		};
		for language in [i18n::Language::German, i18n::Language::Russian] {
			for scale in [1.0, 2.0] {
				let ctx = egui::Context::default();
				design::apply(&ctx);
				ctx.set_zoom_factor(scale);
				let mut h = Harness::new();
				i18n::set_current(language);
				h.state
					.request_channel_action(Id(20), Action::HideMuted(true));
				h.state.request_channel_action(
					Id(20),
					Action::Mute(client_core::channel_actions::Mute::Forever),
				);
				let remove = h.state.personal_visibility_change(Id(20), false).unwrap();
				h.state.request_personal_channel_action(Id(10), remove);
				h.state
					.request_channel_action(Id(20), Action::Notifications(1));
				h.state.flush_channel_preferences();
				let Some(Command::ChannelPreferences(_request)) =
					h.state.poll_channel_preferences(std::time::Instant::now())
				else {
					panic!("queued preference write")
				};
				h.state.apply(client_core::Envelope {
					generation: h.state.generation,
					event: client_core::Event::NotificationPreferences(
						client_core::notifications::Event::Updates {
							entries: vec![Update {
								guild: Some(Id(10)),
								channels: Some(vec![Row {
									channel: Id(20),
									fields: Fields {
										level: Patch::Value(0),
										..Default::default()
									},
								}]),
								..Default::default()
							}],
							replace: false,
						},
					),
				});
				assert_eq!(
					h.state.channel_preference_status(Id(10), Some(Id(20))),
					Some(Status::Conflict)
				);
				assert_eq!(h.state.guild_channel_effectively_muted(Id(20)), Some(true));
				assert_eq!(h.state.channel_in_custom_list(Id(20)), Some(false));
				assert_eq!(h.state.hides_muted_channels(Id(10)), Some(true));
				let size = egui::vec2(260.0, 1600.0);
				h.frame_size(&ctx, vec![], size);
				let labels = h.frame_size(&ctx, vec![], size);
				let name = h.state.channel(Id(20)).unwrap().name.as_str();
				let row = labels.iter().find(|(text, _)| text == name).unwrap().1;
				let find = |key| {
					let text = i18n::translate(key);
					labels
						.iter()
						.find(|(label, rect)| label == &text && rect.top() >= row.top())
						.unwrap_or_else(|| panic!("missing {key}: {labels:?}"))
						.1
				};
				let conflict = find("browse-channels-changed-discord");
				let retry = find("browse-channels-apply-again");
				let muted = find("browse-channels-muted");
				let visible = find("browse-channels-visible-open");
				let filtered = find("browse-channels-hide-muted-on");
				let next_name = &h.state.channel(Id(21)).unwrap().name;
				let next = labels
					.iter()
					.find(|(label, _)| label == next_name)
					.expect("following channel")
					.1;
				assert!(
					conflict.bottom() <= muted.top()
						&& retry.bottom() <= muted.top()
						&& muted.bottom() <= visible.top()
						&& visible.bottom() <= filtered.top()
						&& filtered.bottom() < next.top(),
					"{language:?} at {scale}x: {conflict:?}, {retry:?}, {muted:?}, {visible:?}, {filtered:?}, {next:?}"
				);
			}
		}
		i18n::set_current(i18n::Language::English);
	}

	#[test]
	fn row_height_changes_preserve_the_scroll_anchor_after_save_and_mute_expiry() {
		use model::{
			Patch,
			guild_preferences::{Fields, Row as PreferenceRow, Update},
		};
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut h = Harness::new();
		let template = h.state.channel(Id(21)).unwrap().clone();
		for index in 0..20 {
			let mut channel = template.clone();
			channel.id = Id(1_000 + index);
			channel.name = format!("synthetic-scroll-{index}");
			channel.position = i32::try_from(index).unwrap() + 2;
			h.state.channels.push(channel);
			h.browser.attempted.push(Id(1_000 + index));
		}
		h.state
			.permissions
			.replace(test_support::permission_snapshot(&h.state))
			.unwrap();
		h.state.revision += 1;
		let now = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.unwrap()
			.as_secs() as i64;
		let update = |until| client_core::notifications::Event::Updates {
			entries: vec![Update {
				guild: Some(Id(10)),
				fields: Fields {
					hide_muted: Patch::Value(true),
					..Default::default()
				},
				channels: Some(vec![PreferenceRow {
					channel: Id(20),
					fields: Fields {
						muted: Patch::Value(true),
						mute_until: Patch::Value(until),
						..Default::default()
					},
				}]),
				..Default::default()
			}],
			replace: false,
		};
		h.state.apply(client_core::Envelope {
			generation: h.state.generation,
			event: client_core::Event::NotificationPreferences(update(now + 3600)),
		});
		let remove = h.state.personal_visibility_change(Id(20), false).unwrap();
		h.state.request_personal_channel_action(Id(10), remove);
		h.state
			.request_channel_action(Id(20), Action::Notifications(1));
		assert_eq!(
			h.state.channel_preference_status(Id(10), Some(Id(20))),
			Some(Status::Saving)
		);
		assert_eq!(h.state.guild_channel_effectively_muted(Id(20)), Some(true));
		let size = egui::vec2(500.0, 650.0);
		h.browser.restore_offset = Some(240.0);
		for _ in 0..3 {
			h.frame_size(&ctx, vec![], size);
		}
		let before_save = h.browser.anchor.expect("visible scroll anchor");
		assert_ne!(
			before_save.0,
			Row::Channel(Id(20)).identity(),
			"anchor must be below the row changing height"
		);
		h.state.flush_channel_preferences();
		let Some(Command::ChannelPreferences(request)) =
			h.state.poll_channel_preferences(std::time::Instant::now())
		else {
			panic!("queued preference write")
		};
		let result = h.state.demo_channel_preferences(&request);
		h.state.apply(client_core::Envelope {
			generation: h.state.generation,
			event: client_core::Event::ChannelPreferences(result),
		});
		assert_eq!(
			h.state.channel_preference_status(Id(10), Some(Id(20))),
			None
		);
		h.frame_size(&ctx, vec![], size);
		let after_save = h.browser.anchor.unwrap();
		assert_eq!(after_save.0, before_save.0);
		assert!(
			(after_save.1 - before_save.1).abs() <= 1.0,
			"save shifted the anchor: {before_save:?} -> {after_save:?}"
		);
		h.state.apply(client_core::Envelope {
			generation: h.state.generation,
			event: client_core::Event::NotificationPreferences(update(now - 1)),
		});
		assert_eq!(h.state.guild_channel_effectively_muted(Id(20)), Some(false));
		h.frame_size(&ctx, vec![], size);
		let after_expiry = h.browser.anchor.unwrap();
		assert_eq!(after_expiry.0, after_save.0);
		assert!(
			(after_expiry.1 - after_save.1).abs() <= 1.0,
			"mute expiry shifted the anchor: {after_save:?} -> {after_expiry:?}"
		);
		assert_eq!(h.state.selected, Some(Id(20)));
	}

	#[test]
	fn browser_labels_and_accessible_names_are_available_in_every_language() {
		let ordinary = [
			"all",
			"shown",
			"hidden",
			"back",
			"title",
			"more",
			"import-device",
			"refresh-preferences",
			"description",
			"search",
			"muted",
			"show-all",
			"hide-muted",
			"muted-unavailable",
			"showing-all",
			"preferences-unavailable",
			"import-confirm",
			"import-favorites",
			"empty-title",
			"empty-help",
			"queue-failed",
			"category-change-failed",
			"channels",
			"channel-change-failed",
			"permissions-unavailable",
			"muted-category",
			"selection-unavailable",
			"visible-call",
			"visible-open",
			"visible-mentions",
			"visible-show-all",
			"not-in-list",
			"included-category",
			"hide-muted-on",
			"not-saved",
			"changed-discord",
			"apply-again",
			"not-confirmed",
		];
		for language in i18n::Language::ALL {
			i18n::set_current(language);
			for suffix in ordinary {
				let key = format!("browse-channels-{suffix}");
				let label = i18n::translate(&key);
				assert!(
					!label.is_empty() && !label.starts_with("Unknown localization key:"),
					"{language:?}: {key}"
				);
			}
			for suffix in [
				"include-category-partial",
				"include-category",
				"include-channel",
			] {
				let key = format!("browse-channels-{suffix}");
				let label = i18n::translate_args(&key, &[("name", "synthetic-channel")]);
				assert!(
					label.contains("synthetic-channel")
						&& !label.starts_with("Unknown localization key:"),
					"{language:?}: {key}: {label}"
				);
			}
		}
		assert_ne!(
			i18n::Language::Japanese.text("browse-channels-title"),
			i18n::Language::English.text("browse-channels-title")
		);
		i18n::set_current(i18n::Language::English);
	}
	#[test]
	fn filters_use_saved_membership_not_show_all_or_temporary_reveals() {
		let mut h = Harness::new();
		let action = h.state.personal_visibility_change(Id(20), false).unwrap();
		h.state.request_personal_channel_action(Id(10), action);
		h.state.flush_channel_preferences();
		let Command::ChannelPreferences(request) = h
			.state
			.poll_channel_preferences(std::time::Instant::now())
			.unwrap()
		else {
			panic!()
		};
		let result = h.state.demo_channel_preferences(&request);
		h.state.apply(client_core::Envelope {
			generation: h.state.generation,
			event: client_core::Event::ChannelPreferences(result),
		});
		h.browser.filter = Filter::Hidden;
		h.browser.prepare_rows(&h.state, Id(10), false);
		assert!(
			h.browser
				.rows
				.iter()
				.any(|row| matches!(row, Row::Channel(Id(20))))
		);
		assert!(
			!h.browser
				.rows
				.iter()
				.any(|row| matches!(row, Row::Channel(Id(21))))
		);
		let all = h.state.personal_show_all_change(Id(10), true).unwrap();
		h.state.request_personal_channel_action(Id(10), all);
		h.browser.prepare_rows(&h.state, Id(10), false);
		assert!(h.state.channel_personally_selected(Id(20)));
		assert!(
			h.browser
				.rows
				.iter()
				.any(|row| matches!(row, Row::Channel(Id(20))))
		);
	}

	#[test]
	fn descriptions_and_pending_muted_status_do_not_overlap_in_stacked_rows() {
		for light in [false, true] {
			for scale in [1.0, 2.0] {
				let ctx = egui::Context::default();
				design::apply(&ctx);
				ctx.set_zoom_factor(scale);
				ctx.set_visuals(if light {
					egui::Visuals::light()
				} else {
					egui::Visuals::dark()
				});
				let mut h = Harness::new();
				let Some(Command::ChannelAction {
					guild,
					channel,
					request,
					..
				}) = h.state.request_channel_action(Id(20), Action::Description)
				else {
					panic!("description request")
				};
				h.state.apply(client_core::Envelope {
					generation: h.state.generation,
					event: client_core::Event::ChannelAction(
						client_core::channel_actions::Event::Finished {
							guild,
							channel,
							request,
							result: Ok(client_core::channel_actions::Outcome::Description(
								"Description remains readable".into(),
							)),
						},
					),
				});
				h.state.request_channel_action(
					Id(20),
					Action::Mute(client_core::channel_actions::Mute::Forever),
				);
				let size = egui::vec2(500.0, 1100.0);
				h.frame_size(&ctx, vec![], size);
				let labels = h.frame_size(&ctx, vec![], size);
				let description = labels
					.iter()
					.find(|(text, _)| text == "Description remains readable")
					.expect("description")
					.1;
				let muted = labels
					.iter()
					.find(|(text, rect)| text == "Muted" && rect.top() > description.bottom())
					.expect("muted status")
					.1;
				let saving = labels
					.iter()
					.find(|(text, rect)| text == "Saving…" && rect.top() > description.bottom())
					.expect("pending save")
					.1;
				assert!(
					description.bottom() < saving.top(),
					"description and saving overlap at {scale}: {description:?}, {saving:?}"
				);
				assert!(
					saving.bottom() < muted.top(),
					"saving and muted overlap at {scale}: {saving:?}, {muted:?}"
				);
				let next_name = &h.state.channel(Id(21)).expect("next channel").name;
				let next = labels
					.iter()
					.find(|(text, _)| text == next_name)
					.expect("next row")
					.1;
				assert!(
					muted.bottom() < next.top(),
					"status overlaps next row at {scale}: {muted:?}, {next:?}"
				);
			}
		}
	}
	#[test]
	fn main_page_controls_remain_inside_narrow_scaled_viewports() {
		for light in [false, true] {
			for scale in [1.0, 2.0] {
				let ctx = egui::Context::default();
				design::apply(&ctx);
				ctx.set_zoom_factor(scale);
				ctx.set_visuals(if light {
					egui::Visuals::light()
				} else {
					egui::Visuals::dark()
				});
				let mut h = Harness::new();
				let size = egui::vec2(500.0, 900.0);
				h.frame_size(&ctx, vec![], size);
				let labels = h.frame_size(&ctx, vec![], size);
				for text in [
					"Browse Channels",
					"Show All Channels",
					"Hide Muted Channels",
					"Not In My Channel List",
				] {
					let rect = labels
						.iter()
						.find(|(label, _)| label == text)
						.unwrap_or_else(|| panic!("missing {text}: {labels:?}"))
						.1;
					assert!(
						Rect::from_min_size(Pos2::ZERO, size).contains_rect(rect),
						"{text} clips at {scale}: {rect:?}"
					);
				}
			}
		}
	}
	#[test]
	fn main_pane_browsing_keeps_the_sidebar_and_never_acknowledges_the_conversation() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut state = test_support::chat_demo_state();
		let selected = state.selected;
		let request = state.request;
		let mut view = MessagingUi {
			guild: Some(Id(10)),
			..Default::default()
		};
		view.browse_channels.open(&mut state, Id(10));
		let name = state.channel(Id(20)).unwrap().name.clone();
		fn occurrences(shape: &egui::Shape, text: &str) -> usize {
			match shape {
				egui::Shape::Text(value) => usize::from(value.galley.job.text == text),
				egui::Shape::Vec(shapes) => {
					shapes.iter().map(|shape| occurrences(shape, text)).sum()
				}
				_ => 0,
			}
		}
		let mut copies = 0;
		for _ in 0..3 {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 900.0))),
					..Default::default()
				},
				|ui| {
					let commands = view.show(ui, &mut state);
					assert!(
						!commands.iter().any(|command| matches!(
							command,
							Command::MarkRead { .. }
								| Command::MarkGuildRead { .. }
								| Command::MarkAllRead { .. }
						)),
						"browsing never acknowledges conversation rows"
					);
				},
			);
			let footer = output
				.shapes
				.iter()
				.enumerate()
				.find_map(|(index, shape)| {
					if let egui::Shape::Text(text) = &shape.shape
						&& text.galley.job.text.starts_with("Offline preview")
					{
						Some((index, text.visual_bounding_rect().center()))
					} else {
						None
					}
				})
				.expect("account controls remain on the page");
			for shape in output.shapes.iter().skip(footer.0 + 1) {
				if let egui::Shape::Rect(rect) = &shape.shape {
					assert!(
						!(rect.fill.a() == 255
							&& rect.rect.contains(footer.1)
							&& shape.clip_rect.contains(footer.1)),
						"navigation must not paint over account controls"
					);
				}
			}
			copies = output
				.shapes
				.iter()
				.map(|shape| occurrences(&shape.shape, &name))
				.sum::<usize>();
			output.drop_without_applying_deltas();
		}
		assert_eq!(state.selected, selected);
		assert_eq!(state.request, request);
		assert_eq!(state.browse_channels, Some(Id(10)));
		assert_eq!(view.guild, Some(Id(10)));
		assert!(
			copies >= 2,
			"the channel appears in both the sidebar and browser, not a detached popup"
		);
	}
}
