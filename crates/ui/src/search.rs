use crate::{design, icons};
use client_core::{Command, State};
use egui::RichText;
use model::Id;

/// Width of the results pane when the window is wide enough to keep the timeline readable.
pub const PANE_WIDTH: f32 = 420.0;
const FILTER_WIDTH: f32 = 380.0;
#[path = "search_date_picker.rs"]
pub(super) mod date_picker;
#[path = "search_filters.rs"]
mod filters;

#[derive(Clone, Copy)]
struct PendingJump {
	generation: u64,
	channel: Id,
	search_request: u64,
	history_request: u64,
	target: Id,
}

#[derive(Default)]
pub struct SearchUi {
	pub(super) workspace_full: bool,
	return_to_results: Option<(u64, Id, u64)>,
	pending_jump: Option<PendingJump>,
	jump_failed: Option<u64>,
	restricted: crate::restricted::Visibility,
	pub open: bool,
	page_input: String,
	page_request: Option<u64>,
	pins: bool,
	query: String,
	query_error: Option<&'static str>,
	channel: Option<Id>,
	focus: bool,
	composing: bool,
	ime_frame: bool,
	pending_submit: bool,
	filters_open: bool,
	hide_highlight: bool,
	filter_draft: Option<filters::Draft>,
	/// Names behind the readable `from:`/`mentions:`/`in:` tokens in `query`.
	labels: filters::Labels,
	/// Replace IDs in an externally supplied query with names on the next frame.
	relabel: bool,
	search_anchor: Option<egui::Rect>,
	input_id: Option<egui::Id>,
	pins_trigger: Option<(u64, Id, egui::Id)>,
	suggestion_index: usize,
	/// Recent searches as sent (wire IDs, newest first), bounded and persisted via preferences.
	history: Vec<String>,
	history_dirty: bool,
	formats: crate::markdown::FormatCache,
	/// Active `(generation, channel, search_request)` scope for current-page card caches.
	results_scope: Option<(u64, Option<Id>, u64)>,
	/// Previous-frame result card geometry, bounded to the current page's hits.
	card_rects: std::collections::HashMap<(u64, Id, Id), (u64, egui::Rect)>,
	/// Revealed spoiler masks for the current page, keyed by hit and excerpt hash.
	revealed_spoilers: std::collections::HashMap<(u64, Id, Id), (u64, u32)>,

	/// Bounded message shells for the current page so the chat media renderers can draw hits.
	previews: std::collections::HashMap<Id, model::Message>,
	/// Per-card media spoiler reveal set (bounded to 128 IDs).
	revealed_media_spoilers: std::collections::BTreeSet<Id>,
	/// Attachment viewer open on a result: (message, attachment).
	viewing: Option<(Id, Id)>,
	/// Embed image/gallery viewer open on a result: (message, attachments, active id).
	embed_viewing: Option<(Id, Vec<model::Attachment>, Id)>,
	pub(crate) suppress_embeds_request: Option<(Id, Id)>,
	pub opening: Option<String>,
	pub channel_reference: Option<Id>,
	pub channel_reference_load: Option<Id>,
}

const MAX_SEARCH_HISTORY: usize = 20;
const MAX_SEARCH_HISTORY_ENTRY_BYTES: usize = 256;
const MAX_SEARCH_HISTORY_TOTAL_BYTES: usize = 4096;
const MAX_REVEALED_SPOILERS: usize = 128;

impl SearchUi {
	pub(super) fn has_focus(&self, ctx: &egui::Context) -> bool {
		self.open
			&& (self.filters_open
				|| self.filter_draft.is_some()
				|| self
					.input_id
					.is_some_and(|id| ctx.memory(|m| m.has_focus(id))))
	}
	pub fn history(&self) -> &[String] {
		&self.history
	}
	pub fn set_history(&mut self, entries: Vec<String>) {
		self.history.clear();
		let mut total = 0usize;
		for entry in entries {
			let trimmed = entry.trim();
			if trimmed.is_empty()
				|| trimmed.len() > MAX_SEARCH_HISTORY_ENTRY_BYTES
				|| self.history.iter().any(|known| known == trimmed)
			{
				continue;
			}
			if self.history.len() >= MAX_SEARCH_HISTORY
				|| total + trimmed.len() > MAX_SEARCH_HISTORY_TOTAL_BYTES
			{
				break;
			}
			total += trimmed.len();
			self.history.push(trimmed.to_owned());
		}
		self.history_dirty = false;
	}
	pub fn take_history_dirty(&mut self) -> bool {
		std::mem::take(&mut self.history_dirty)
	}
	/// Refocus the current query without dropping its page or scroll position.
	pub fn focus_conversation(&mut self, channel: Id, state: &State) {
		let retained = self.can_return_to_results(state) && state.selected == Some(channel);
		self.return_to_results = None;
		if self.open
			&& (self.composing
				|| self.filter_draft.is_some()
				|| self.viewing.is_some()
				|| self.embed_viewing.is_some())
		{
			return;
		}
		if !retained && (self.channel != Some(channel) || !self.open || self.pins) {
			self.query.clear();
			self.query_error = None;
			if state
				.channel(channel)
				.is_some_and(|entry| entry.guild.is_some())
			{
				self.query = filters::display(&format!("in:{channel}"), state, &mut self.labels);
				self.query.push(' ');
			}
			self.relabel = false;
		}
		self.channel = Some(channel);
		self.open = true;
		self.pins = false;
		self.focus = true;
		self.filters_open = false;
		self.filter_draft = None;
		self.viewing = None;
		self.embed_viewing = None;
	}
	pub(super) fn open_extension(&mut self, channel: Id, pins: bool, query: Option<String>) {
		self.return_to_results = None;
		self.channel = Some(channel);
		self.open = true;
		self.pins = pins;
		self.query = query.unwrap_or_default();
		self.query_error = None;
		self.relabel = true;
		self.focus = !pins;
		self.filters_open = false;
		self.filter_draft = None;
		self.pending_submit = false;
		self.viewing = None;
		self.embed_viewing = None;
	}

	pub fn toggle(&mut self, pins: bool) -> bool {
		self.return_to_results = None;
		self.open = !self.open || self.pins != pins;
		self.pins = pins;
		self.focus = self.open;
		self.filters_open = self.open && !pins;
		self.open
	}
	/// Fixture-only: open a text search for `query` and submit it on the next frame.
	#[cfg(any(test, feature = "demo"))]
	pub fn preview(&mut self, query: &str) {
		self.open = true;
		self.pins = false;
		self.query = query.to_owned();
		self.relabel = true;
		self.pending_submit = true;
		self.filters_open = filters::active_token(query).is_some();
		self.focus = self.filters_open;
	}
	/// Fixture-only: open the pins popout and request the first page on the next frame.
	#[cfg(any(test, feature = "demo"))]
	pub fn preview_pins(&mut self) {
		self.open = true;
		self.pins = true;
		self.pending_submit = true;
	}
	/// True while the pane shows pinned messages rather than query results.
	pub fn pins(&self) -> bool {
		self.pins
	}
	pub(super) fn remember_pins_trigger(&mut self, state: &State, trigger: egui::Id) {
		self.pins_trigger = state
			.selected
			.map(|channel| (state.generation, channel, trigger));
	}
	fn restore_pins_focus(&self, ctx: &egui::Context, state: &State) {
		if let Some((generation, channel, trigger)) = self.pins_trigger
			&& generation == state.generation
			&& self.channel == Some(channel)
			&& state.selected == Some(channel)
		{
			ctx.memory_mut(|memory| memory.request_focus(trigger));
		}
	}
	pub(super) fn can_return_to_results(&self, state: &State) -> bool {
		!self.open
			&& state.can_search()
			&& self
				.return_to_results
				.is_some_and(|(generation, channel, request)| {
					generation == state.generation
						&& state.selected == Some(channel)
						&& state.search.as_ref().is_some_and(|view| {
							!view.pins && view.request == request && view.page.is_some()
						})
				})
	}

	pub(super) fn return_to_results(&mut self, state: &State) {
		if self.can_return_to_results(state) {
			self.return_to_results = None;
			self.open = true;
			self.pins = false;
			self.focus = false;
			self.filters_open = false;
		}
	}

	/// Per-frame bookkeeping: Escape closes, navigation resets and closed views cancel requests.
	#[cfg(test)]
	pub fn sync(&mut self, ctx: &egui::Context, state: &mut State, commands: &mut Vec<Command>) {
		self.sync_with_escape(ctx, state, commands, true);
	}

	pub(crate) fn sync_with_escape(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		commands: &mut Vec<Command>,
		allow_escape: bool,
	) {
		if allow_escape
			&& self.open
			&& self.filter_draft.is_none()
			&& self.viewing.is_none()
			&& self.embed_viewing.is_none()
			&& ctx.memory(|m| m.top_modal_layer().is_none())
			&& !egui::Popup::is_any_open(ctx)
			&& ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
		{
			if self.pins {
				self.restore_pins_focus(ctx, state);
			}
			self.open = false;
			self.filters_open = false;
		}
		if let Some(jump) = self.pending_jump {
			let in_scope = self.open
				&& !self.pins
				&& jump.generation == state.generation
				&& state.selected == Some(jump.channel)
				&& state
					.search
					.as_ref()
					.is_some_and(|v| !v.pins && v.request == jump.search_request);
			if !in_scope || !state.history_pending || state.request != jump.history_request {
				self.pending_jump = None;
				if in_scope {
					if state.request == jump.history_request
						&& !state.history_pending
						&& state.search_target == Some(jump.target)
						&& state
							.timeline
							.get(jump.target)
							.is_some_and(|m| m.channel == jump.channel)
					{
						self.return_to_results =
							Some((jump.generation, jump.channel, jump.search_request));
						self.open = false;
					} else {
						self.jump_failed = Some(jump.search_request);
					}
				}
			}
		}
		if !self.open || self.pins || state.search.as_ref().map(|v| v.request) != self.jump_failed {
			self.jump_failed = None;
		}
		if self.channel != state.selected {
			self.channel = state.selected;
			// A fixture preview adopts the initial selection instead of closing.
			if !self.pending_submit {
				self.query.clear();
				self.query_error = None;
				self.filter_draft = None;
				self.open = false;
			}
		}
		if !self.can_return_to_results(state) {
			self.return_to_results = None;
		}
		if !self.open {
			self.restricted = Default::default();
			self.formats.retain(|_| false);
			self.previews.clear();
			self.revealed_media_spoilers.clear();
			self.results_scope = None;
			self.card_rects.clear();
			self.revealed_spoilers.clear();
			self.viewing = None;
			self.embed_viewing = None;
			self.filters_open = false;
			self.filter_draft = None;
			if self.return_to_results.is_none() && state.search.is_some() {
				commands.push(state.clear_search());
			}
			return;
		}
		if state
			.search
			.as_ref()
			.is_some_and(|view| view.pins != self.pins)
			|| (!state.can_search() && state.search.is_some())
		{
			commands.push(state.clear_search());
		}
		let on_page = |id: Id| {
			state
				.search
				.as_ref()
				.and_then(|view| view.page.as_ref())
				.is_some_and(|page| page.hits.iter().any(|hit| hit.id == id))
		};
		if std::mem::take(&mut self.relabel) {
			self.query = filters::display(&self.query, state, &mut self.labels);
		}
		self.formats.retain(on_page);
		self.revealed_media_spoilers.retain(|id| on_page(*id));
		self.restricted.sync(state, |id| {
			state
				.search
				.as_ref()
				.and_then(|view| view.page.as_ref())
				.and_then(|page| page.hits.iter().find(|hit| hit.id == id))
				.map(crate::restricted::Key::hit)
		});
		self.previews.retain(|id, _| {
			state
				.search
				.as_ref()
				.and_then(|view| view.page.as_ref())
				.and_then(|page| page.hits.iter().find(|hit| hit.id == *id))
				.is_some_and(|hit| {
					self.restricted
						.allows(state, crate::restricted::Key::hit(hit))
				})
		});
		let scope = state
			.search
			.as_ref()
			.map(|view| (state.generation, self.channel, view.request));
		if self.results_scope != scope {
			self.results_scope = scope;
			self.card_rects.clear();
			self.revealed_spoilers.clear();
		}
		let hit_on_page = |generation: u64, channel: Id, id: Id| {
			generation == state.generation
				&& state
					.search
					.as_ref()
					.and_then(|view| view.page.as_ref())
					.is_some_and(|page| {
						page.hits
							.iter()
							.any(|hit| hit.channel == channel && hit.id == id)
					})
		};
		self.card_rects
			.retain(|&(generation, channel, id), _| hit_on_page(generation, channel, id));
		self.revealed_spoilers
			.retain(|&(generation, channel, id), _| hit_on_page(generation, channel, id));
		if self.viewing.is_some_and(|(message, _)| !on_page(message)) {
			self.viewing = None;
		}
		if self
			.embed_viewing
			.as_ref()
			.is_some_and(|(message, _, _)| !on_page(*message))
		{
			self.embed_viewing = None;
		}
		self.ime_frame = self.composing;
		ctx.input(|i| {
			for event in &i.events {
				if let egui::Event::Ime(event) = event {
					self.ime_frame = true;
					self.composing =
						matches!(event, egui::ImeEvent::Preedit { text,.. } if !text.is_empty());
				}
			}
		});
	}
	/// Query field shown in the conversation header while a text search is open.
	pub fn header_input(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		let colors = design::palette(ui);
		let allowed = state.can_search();
		let mut submit = false;
		// Servers are searched as a whole, like Discord; `in:` narrows to channels.
		let scope = state
			.selected
			.and_then(|id| state.channel(id))
			.map(|channel| {
				channel
					.guild
					.and_then(|guild| state.guilds.iter().find(|entry| entry.id == guild))
					.map_or_else(
						|| state.conversation_name(channel).to_owned(),
						|guild| guild.name.clone(),
					)
			});
		let hint = scope.map_or_else(
			|| crate::i18n::translate("search-header-input-search"),
			|name| crate::i18n::translate_args("search-header-input-search-in", &[("name", &name)]),
		);
		let frame = egui::Frame::new()
			.fill(colors.raised)
			.corner_radius(8)
			.stroke(egui::Stroke::new(1.0, colors.border))
			.inner_margin(egui::Margin::symmetric(8, 0))
			.show(ui, |ui| {
				ui.set_height(28.0);
				ui.horizontal_centered(|ui| {
					ui.spacing_mut().item_spacing.x = 6.0;
					let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, width: f32| {
						let job = filters::highlight(ui, text.as_str(), width);
						ui.fonts_mut(|fonts| fonts.layout_job(job))
					};
					let output = egui::TextEdit::singleline(&mut self.query)
						.align(egui::Align2::LEFT_CENTER)
						.id_salt("conversation-search-query")
						.char_limit(256)
						.frame(egui::Frame::NONE)
						.hint_text(RichText::new(hint).color(colors.muted))
						.layouter(&mut layouter)
						.desired_width((ui.available_width() - 28.0).max(30.0))
						.show(ui);
					let input = output
						.response
						.response
						.accessible_name(crate::i18n::translate(
							"search-pane-search-this-conversation",
						));
					self.input_id = Some(input.id);
					if self.focus {
						input.request_focus();
						self.focus = false;
						// Selecting a filter appends to the query; keep the caret at the end
						// instead of leaving it at its stale position from before the change.
						let mut cursor_state = output.state;
						let end = egui::text::CCursor::end_of_str(&self.query);
						cursor_state
							.cursor
							.set_char_range(Some(egui::text::CCursorRange::one(end)));
						cursor_state.store(ui.ctx(), input.id);
					}
					if input.changed() {
						self.query_error = None;
					}
					if input.clicked() || input.changed() {
						self.filters_open = true;
						self.suggestion_index = 0;
					}
					// Enter picks the highlighted suggestion while a filter is being typed.
					submit = allowed
						&& filters::active_token(&self.query).is_none()
						&& input.lost_focus()
						&& ui.input(|i| i.key_pressed(egui::Key::Enter))
						&& !self.ime_frame;
					if icons::button(
						ui,
						icons::Icon::Close,
						22.0,
						&crate::i18n::translate("search-header-input-close-search"),
					)
					.clicked()
					{
						// Like Discord, the X clears the query and its results, then closes.
						self.query.clear();
						self.open = false;
						self.filters_open = false;
						if state.search.as_ref().is_some_and(|view| !view.pins) {
							commands.push(state.clear_search());
						}
					}
				});
			});
		self.search_anchor = Some(frame.response.rect);
		if submit {
			self.submit(state, commands);
		}
	}
	/// The typed query with readable filter labels resolved to the IDs Discord expects.
	fn wire(&self, state: &State) -> Result<String, &'static str> {
		let query = filters::wire(self.query.trim(), state, &self.labels)?;
		model::search_terms(&query)?;
		Ok(query)
	}
	fn submit(&mut self, state: &mut State, commands: &mut Vec<Command>) {
		match self.wire(state) {
			Ok(query) => {
				self.query_error = None;
				self.search(state, commands, query);
			}
			Err(error) => {
				self.query_error = Some(error);
				self.filters_open = true;
				self.focus = true;
			}
		}
	}
	/// Searches for a wire `query`, as typed or as remembered in the history.
	fn search(&mut self, state: &mut State, commands: &mut Vec<Command>, query: String) {
		let trailing_separator = self.query.ends_with(char::is_whitespace);
		if let Some(command) = state.request_search(query.clone(), None) {
			commands.push(command);
			self.query = filters::display(&query, state, &mut self.labels);
			// IDs, not names: two people can share a display name.
			self.remember(query.trim().to_owned());
			if trailing_separator {
				self.query.push(' ');
			}
			self.filters_open = false;
		}
	}
	/// Keeps up to 20 recent distinct searches (bounded in bytes), persisted locally.
	fn remember(&mut self, query: String) {
		if query.is_empty() || query.len() > MAX_SEARCH_HISTORY_ENTRY_BYTES {
			return;
		}
		self.history.retain(|known| *known != query);
		self.history.insert(0, query);
		self.history.truncate(MAX_SEARCH_HISTORY);
		while self.history.iter().map(String::len).sum::<usize>() > MAX_SEARCH_HISTORY_TOTAL_BYTES {
			self.history.pop();
		}
		self.history_dirty = true;
	}

	/// Recent searches stay above the filter list so they remain visible in short windows.
	fn history_suggestions(&mut self, ui: &mut egui::Ui, state: &State) -> Option<String> {
		let colors = design::palette(ui);
		let mut clear = false;
		let mut remove_index: Option<usize> = None;
		ui.horizontal(|ui| {
			ui.add_space(10.0);
			ui.label(
				design::semibold(ui, crate::i18n::translate("search-overlays-history"), 12.0)
					.color(colors.muted),
			);
			ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
				clear = icons::button(
					ui,
					icons::Icon::Trash,
					22.0,
					&crate::i18n::translate("search-overlays-clear-history"),
				)
				.clicked();
			});
		});
		let mut repeat = None;
		let history_snapshot = self.history.clone();
		egui::ScrollArea::vertical()
			.id_salt("search-history-scroll")
			.max_height(180.0)
			.auto_shrink([false, true])
			.show(ui, |ui| {
				for (index, query) in history_snapshot.into_iter().enumerate() {
					let label = filters::display(&query, state, &mut self.labels);
					ui.push_id(("search-history-row", index), |ui| {
						ui.horizontal(|ui| {
							let row_w = (ui.available_width() - 26.0).max(40.0);
							let clicked = ui
								.allocate_ui(egui::vec2(row_w, 36.0), |ui| {
									filters::suggestion_row(ui, "history", &label, "").clicked()
								})
								.inner;
							if clicked {
								repeat = Some(query);
							}
							if icons::button(
								ui,
								icons::Icon::Close,
								20.0,
								&crate::i18n::translate("search-overlays-remove-history-entry"),
							)
							.clicked()
							{
								remove_index = Some(index);
							}
						});
					});
				}
			});
		if clear {
			self.history.clear();
			self.history_dirty = true;
		} else if let Some(index) = remove_index {
			if index < self.history.len() {
				self.history.remove(index);
				self.history_dirty = true;
			}
		} else if repeat.is_some() {
			self.focus = true;
		}
		repeat
	}
	pub fn results_visible(&self, state: &State) -> bool {
		self.open && !self.pins && (self.pending_submit || state.search.is_some())
	}
	fn open_filters(&mut self, state: &State) {
		let query = filters::without_partial(&self.query);
		let query = filters::wire(query, state, &self.labels).unwrap_or_else(|_| query.to_owned());
		self.filter_draft = Some(filters::Draft::new(&query, state.search_include_nsfw));
		self.filters_open = false;
	}
	pub fn overlays(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		avatars: &mut crate::avatars::Avatars,
		commands: &mut Vec<Command>,
	) {
		if !self.open || self.pins {
			return;
		}
		let mut submit = false;
		let mut repeat = None;
		if let Some(draft) = &mut self.filter_draft {
			match draft.show(ctx, state, avatars) {
				filters::Action::Apply {
					query,
					include_nsfw,
				} => {
					state.search_include_nsfw = include_nsfw;
					self.query = filters::display(&query, state, &mut self.labels);
					self.filter_draft = None;
					submit = true;
				}
				filters::Action::Cancel => {
					self.filter_draft = None;
					self.focus = true;
					ctx.request_repaint();
				}
				filters::Action::None => {}
			}
		} else if self.filters_open
			&& let Some(anchor) = self.search_anchor
		{
			let colors = design::palette_for(ctx);
			let bounds = ctx.content_rect().shrink(8.0);
			let width = FILTER_WIDTH.min(bounds.width());
			let below = (bounds.bottom() - (anchor.bottom() + 8.0) - 20.0).max(0.0);
			let above = ((anchor.top() - 8.0) - bounds.top() - 20.0).max(0.0);
			let flip_above = below < 160.0 && above > below;
			let side_space = if flip_above { above } else { below };
			let max_height = side_space.max(1.0).min((bounds.height() - 32.0).max(1.0));
			let x = (anchor.right() - width).max(bounds.left());
			let (pos, pivot) = if flip_above {
				(
					egui::pos2(x, (anchor.top() - 8.0).max(bounds.top())),
					egui::Align2::LEFT_BOTTOM,
				)
			} else {
				(egui::pos2(x, anchor.bottom() + 8.0), egui::Align2::LEFT_TOP)
			};
			let popup = egui::Area::new(egui::Id::unique("search-filters"))
				.order(egui::Order::Foreground)
				.pivot(pivot)
				.fixed_pos(pos)
				.constrain_to(bounds)
				.show(ctx, |ui| {
					egui::Frame::popup(ui.style())
						.fill(colors.raised)
						.stroke(egui::Stroke::new(1.0, colors.border))
						.corner_radius(design::RADIUS_OVERLAY)
						.inner_margin(10)
						.show(ui, |ui| {
							ui.set_width((width - 20.0).max(1.0));
							// Clamp popup height to the side of the anchor so constrain_to never
							// pushes it back over the search input.
							ui.set_max_height(max_height);
							egui::ScrollArea::vertical()
								.id_salt((
									"search-suggestions",
									filters::active_token(&self.query).map(|(_, key, _)| key),
								))
								.max_height(max_height)
								.auto_shrink([false, true])
								.show(ui, |ui| {
									ui.spacing_mut().item_spacing.y = 4.0;
									if let Some(error) = self.query_error {
										design::notice(ui, design::Level::Error, error);
									}
									if let Some((start, key, typed)) =
										filters::active_token(&self.query)
										&& key == "has"
									{
										// Discord's "Message Contains" list; a pick searches at once.
										let typed = typed.to_lowercase();
										let values: Vec<&str> = filters::HAS
											.iter()
											.copied()
											.filter(|value| value.starts_with(typed.as_str()))
											.collect();
										ui.label(
											design::semibold(
												ui,
												crate::i18n::translate(
													"search-overlays-message-contains",
												),
												12.0,
											)
											.color(colors.muted),
										);
										let down = ctx.input_mut(|i| {
											i.consume_key(
												egui::Modifiers::NONE,
												egui::Key::ArrowDown,
											)
										});
										let up = ctx.input_mut(|i| {
											i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
										});
										if down {
											self.suggestion_index =
												self.suggestion_index.saturating_add(1);
										}
										if up {
											self.suggestion_index =
												self.suggestion_index.saturating_sub(1);
										}
										self.suggestion_index = self
											.suggestion_index
											.min(values.len().saturating_sub(1));
										let enter = !self.ime_frame
											&& ctx.input_mut(|i| {
												i.consume_key(
													egui::Modifiers::NONE,
													egui::Key::Enter,
												)
											});
										let mut chosen = None;
										for (index, value) in values.iter().enumerate() {
											let selected = index == self.suggestion_index;
											// The highlighted row is filled, like the user and channel lists.
											let background = ui.painter().add(egui::Shape::Noop);
											let row = filters::suggestion_row(
												ui,
												&format!("has-{value}"),
												value,
												"",
											);
											if selected && !row.hovered() {
												ui.painter().set(
													background,
													egui::Shape::rect_filled(
														row.rect,
														design::RADIUS_CONTROL,
														colors.hover,
													),
												);
											}
											if row.clicked() || (enter && selected) {
												chosen = Some(*value);
											}
										}
										if values.is_empty() {
											ui.label(crate::i18n::translate(
												"search-overlays-no-matching-content-types",
											));
											if enter {
												submit = true;
											}
										}
										if let Some(value) = chosen {
											let query =
												format!("{}has:{value} ", &self.query[..start]);
											if model::valid_search_query(&query) {
												self.query = query;
												self.filters_open = false;
												self.focus = true;
												submit = state.can_search();
											}
										}
									} else if let Some((start, key, typed)) =
										filters::active_token(&self.query)
										&& matches!(
											key,
											"pinned"
												| "author_type" | "before" | "after" | "during"
										) {
										let typed_lower = typed.to_lowercase();
										let items: Vec<(String, String)> = match key {
											"pinned" => filters::PINNED
												.iter()
												.copied()
												.filter(|v| v.starts_with(typed_lower.as_str()))
												.map(|v| (v.to_owned(), String::new()))
												.collect(),
											"author_type" => filters::AUTHOR_TYPES
												.iter()
												.copied()
												.filter(|v| v.starts_with(typed_lower.as_str()))
												.map(|v| (v.to_owned(), String::new()))
												.collect(),
											_ => filters::date_suggestions(typed),
										};
										ui.label(
											design::semibold(
												ui,
												crate::i18n::translate_if_key(match key {
													"pinned" => "search-filters-pinned-heading",
													"author_type" => {
														"search-filters-author-type-heading"
													}
													_ => "search-date-heading",
												}),
												12.0,
											)
											.color(colors.muted),
										);
										let down = ctx.input_mut(|i| {
											i.consume_key(
												egui::Modifiers::NONE,
												egui::Key::ArrowDown,
											)
										});
										let up = ctx.input_mut(|i| {
											i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
										});
										if down {
											self.suggestion_index =
												self.suggestion_index.saturating_add(1);
										}
										if up {
											self.suggestion_index =
												self.suggestion_index.saturating_sub(1);
										}
										self.suggestion_index = self
											.suggestion_index
											.min(items.len().saturating_sub(1));
										let enter = !self.ime_frame
											&& ctx.input_mut(|i| {
												i.consume_key(
													egui::Modifiers::NONE,
													egui::Key::Enter,
												)
											});
										let mut chosen = None;
										for (index, (value, detail)) in items.iter().enumerate() {
											let selected = index == self.suggestion_index;
											let background = ui.painter().add(egui::Shape::Noop);
											let row =
												filters::suggestion_row(ui, key, value, detail);
											if selected && !row.hovered() {
												ui.painter().set(
													background,
													egui::Shape::rect_filled(
														row.rect,
														6,
														colors.raised,
													),
												);
											}
											if row.clicked() || (enter && selected) {
												chosen = Some(value.clone());
											}
										}
										if items.is_empty() {
											ui.label(crate::i18n::translate_if_key(
												if matches!(key, "before" | "after" | "during") {
													"search-date-hint-format"
												} else {
													"search-overlays-no-matching-content-types"
												},
											));
											if enter {
												submit = true;
											}
										}
										if let Some(value) = chosen {
											let query =
												format!("{}{key}:{value} ", &self.query[..start]);
											if model::valid_search_query(&query) {
												self.query = query;
												self.filters_open = false;
												self.focus = true;
												submit = state.can_search();
											}
										}
									} else if let Some((start, key, typed)) =
										filters::active_token(&self.query)
									{
										let typed = typed.to_lowercase();
										let users = filters::users(state);
										let channels = filters::channels(state);
										// (label, id) per suggestion; users and channels share the list.
										let matching: Vec<(String, Id)> = if key == "in" {
											channels
												.iter()
												.filter(|channel| {
													filters::label(&channel.name)
														.to_lowercase()
														.contains(typed.trim_start_matches('#'))
												})
												.take(100)
												.map(|channel| {
													(filters::label(&channel.name), channel.id)
												})
												.collect()
										} else {
											users
												.iter()
												.filter(|user| {
													filters::user_matches(state, user, &typed)
												})
												.take(100)
												.map(|user| {
													(
														filters::label(filters::user_name(
															state, user,
														)),
														user.id,
													)
												})
												.collect()
										};
										ui.label(
											design::semibold(
												ui,
												crate::i18n::translate_if_key(match key {
													"from" => "search-overlays-from-user",
													"in" => "search-overlays-in-channel",
													_ => "search-overlays-mentions-user",
												}),
												12.0,
											)
											.color(colors.muted),
										);
										let down = ctx.input_mut(|i| {
											i.consume_key(
												egui::Modifiers::NONE,
												egui::Key::ArrowDown,
											)
										});
										let up = ctx.input_mut(|i| {
											i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
										});
										if down {
											self.suggestion_index =
												self.suggestion_index.saturating_add(1);
										}
										if up {
											self.suggestion_index =
												self.suggestion_index.saturating_sub(1);
										}
										self.suggestion_index = self
											.suggestion_index
											.min(matching.len().saturating_sub(1));
										let enter = !self.ime_frame
											&& ctx.input_mut(|i| {
												i.consume_key(
													egui::Modifiers::NONE,
													egui::Key::Enter,
												)
											});
										let mut chosen = None;
										egui::ScrollArea::vertical().max_height(260.0).show(
											ui,
											|ui| {
												for (index, (label, id)) in
													matching.iter().enumerate()
												{
													let selected = index == self.suggestion_index;
													let row = if key == "in" {
														let channel = channels
															.iter()
															.find(|channel| channel.id == *id);
														channel.map(|channel| {
															filters::channel_row(
																ui, state, channel, selected,
															)
														})
													} else {
														let user = users
															.iter()
															.find(|user| user.id == *id);
														user.map(|user| {
															filters::user_row(
																ui, state, user, avatars,
																state.demo, selected,
															)
														})
													};
													let Some(row) = row else {
														continue;
													};
													if selected && (up || down) {
														row.scroll_to_me(None);
													}
													if row.clicked() || (enter && selected) {
														chosen = Some((label.clone(), *id));
													}
												}
												if matching.is_empty() {
													ui.label(crate::i18n::translate_if_key(
														if key == "in" {
															"search-overlays-no-matching-channels"
														} else {
															"search-overlays-no-matching-users-in-this-conversation"
														},
													));
													if enter {
														submit = true;
													}
												}
											},
										);
										if let Some((label, id)) = chosen {
											let query =
												format!("{}{key}:{label} ", &self.query[..start]);
											if model::valid_search_query(&query) {
												self.labels.remember(
													if key == "in" { "channel" } else { "user" },
													&label,
													id,
												);
												self.query = query;
												self.filters_open = false;
												self.focus = true;
												// Like Discord, picking someone shows their messages at once.
												submit = state.can_search();
											}
										}
									} else {
										if !self.query.trim().is_empty() {
											submit = ui
												.add_enabled_ui(
													state.can_search() && self.wire(state).is_ok(),
													|ui| {
														filters::suggestion_row(
															ui,
															"search",
															&format!(
																"{} {}",
																crate::i18n::translate(
																	"search-overlays-search-for"
																),
																self.query.trim()
															),
															"",
														)
													},
												)
												.inner
												.clicked();
											ui.separator();
										}
										if !self.history.is_empty() {
											repeat = self.history_suggestions(ui, state);
											ui.separator();
										}
										ui.add_space(6.0);
										ui.horizontal(|ui| {
											ui.add_space(10.0);
											ui.label(
												design::semibold(
													ui,
													crate::i18n::translate(
														"search-overlays-filters",
													),
													12.0,
												)
												.color(colors.muted),
											);
										});
										let server = filters::guild(state).is_some();
										for (title, detail, key) in [
											(
												"search-open-filters-from-a-specific-user",
												"search-open-filters-from-user",
												"from",
											),
											(
												"search-open-filters-in-a-specific-channel",
												"search-open-filters-in-channel",
												"in",
											),
											(
												"search-open-filters-includes-a-specific-type-of-data",
												"search-open-filters-has-link-embed-or-file",
												"has",
											),
											(
												"search-open-filters-mentions-a-specific-user",
												"search-open-filters-mentions-user",
												"mentions",
											),
											(
												"search-open-filters-more-filters",
												"search-open-filters-dates-author-type-and-more",
												"",
											),
										] {
											if key == "in" && !server {
												continue;
											}
											let row = filters::suggestion_row(
												ui,
												key,
												&crate::i18n::translate_if_key(title),
												&crate::i18n::translate_if_key(detail),
											);
											if row.clicked() {
												if matches!(key, "from" | "mentions" | "in" | "has")
												{
													let query =
														format!("{} {key}:", self.query.trim());
													if query.len() <= 1024
														&& query.chars().count() <= 256
													{
														self.query = query.trim_start().to_owned();
														self.focus = true;
													}
												} else {
													self.open_filters(state);
												}
											}
										}
									}
								});
						});
				});
			let outside = ctx.input(|i| {
				i.pointer.any_pressed()
					&& i.pointer
						.interact_pos()
						.is_some_and(|p| !anchor.contains(p) && !popup.response.rect.contains(p))
			});
			if outside {
				self.filters_open = false;
			}
		}
		if let Some(query) = repeat {
			// The remembered IDs are searched as they were; names could now mean someone else.
			self.query.clear();
			self.query_error = None;
			self.search(state, commands, query);
			self.filters_open = false;
		} else if submit {
			if self.query.trim().is_empty() {
				commands.push(state.clear_search());
			} else {
				self.submit(state, commands);
			}
			if self.query_error.is_none() {
				self.filters_open = false;
			}
		}
	}
	/// Anchored pinned-messages popout under the header pin button, like Discord's.
	#[allow(clippy::too_many_arguments)]
	pub fn pins_popout(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		anchor: egui::Rect,
		dm: bool,
		commands: &mut Vec<Command>,
		avatars: &mut crate::avatars::Avatars,
		mut media: MediaUi<'_>,
		profile: &mut crate::profiles::ProfileSession,
	) {
		if !(self.open && self.pins) {
			return;
		}
		let Some(channel) = self
			.channel
			.filter(|channel| Some(*channel) == state.selected)
		else {
			self.open = false;
			return;
		};
		if std::mem::take(&mut self.pending_submit)
			&& let Some(command) = state.request_pins()
		{
			commands.push(command);
		}
		let ctx = ui.ctx().clone();
		let viewing = self.viewing.is_some() || self.embed_viewing.is_some();
		let colors = design::palette_for(&ctx);
		let bounds = ctx.content_rect().shrink(8.0);
		let width = PANE_WIDTH.min(bounds.width());
		let max_height = (bounds.height() * 0.7).clamp(240.0, 560.0);
		let x = (anchor.right() - width)
			.min(bounds.right() - width)
			.max(bounds.left());
		let y = (anchor.bottom() + 8.0).min(bounds.bottom() - 120.0);
		let area = egui::Area::new(egui::Id::unique(("pins-popout", state.generation, channel)))
			.kind(egui::UiKind::Popup)
			.order(egui::Order::Foreground)
			.fixed_pos(egui::pos2(x, y))
			.constrain_to(bounds)
			.interactable(true)
			.show(&ctx, |ui| {
				egui::Frame::popup(ui.style())
					.fill(colors.sidebar)
					.stroke(egui::Stroke::new(1.0, colors.border))
					.corner_radius(design::RADIUS_OVERLAY)
					.inner_margin(0)
					.show(ui, |ui| {
						ui.set_width(width);
						ui.set_max_height(max_height);
						ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);
						// Header.
						egui::Frame::new()
							.fill(colors.base)
							.corner_radius(egui::CornerRadius {
								nw: design::RADIUS_OVERLAY,
								ne: design::RADIUS_OVERLAY,
								..Default::default()
							})
							.inner_margin(egui::Margin::symmetric(16, 0))
							.show(ui, |ui| {
								ui.set_width(ui.available_width());
								ui.set_height(48.0);
								ui.horizontal_centered(|ui| {
									ui.spacing_mut().item_spacing.x = 8.0;
									icons::inline(ui, icons::Icon::Pin, 20.0, colors.muted);
									ui.label(
										design::semibold(
											ui,
											crate::i18n::translate(
												"search-pins-popout-pinned-messages",
											),
											16.0,
										)
										.color(colors.text_strong),
									);
									ui.with_layout(
										egui::Layout::right_to_left(egui::Align::Center),
										|ui| {
											if icons::button(
												ui,
												icons::Icon::Close,
												28.0,
												&crate::i18n::translate("search-pins-popout-close"),
											)
											.clicked()
											{
												self.restore_pins_focus(&ctx, state);
												self.open = false;
											}
											let reload = ui
												.add_enabled_ui(state.can_search(), |ui| {
													icons::button(
														ui,
														icons::Icon::Reload,
														28.0,
														&crate::i18n::translate(
															"search-pins-popout-reload-pins",
														),
													)
												})
												.inner;
											if self.focus {
												reload.request_focus();
												self.focus = false;
											}
											if reload.clicked()
												&& let Some(command) = state.request_pins()
											{
												commands.push(command);
											}
										},
									);
								});
							});
						ui.painter().hline(
							ui.max_rect().x_range(),
							ui.cursor().top(),
							egui::Stroke::new(1.0, colors.border),
						);
						if Self::known_empty_pins(state, channel) {
							Self::pins_empty(ui, dm);
						} else {
							egui::Frame::new()
								.inner_margin(egui::Margin::symmetric(12, 12))
								.show(ui, |ui| {
									ui.set_width(ui.available_width());
									self.pins_content(
										ui, state, commands, avatars, &mut media, profile,
									);
								});
						}
					});
			});
		let clicked_outside = ctx.input(|i| i.pointer.any_pressed())
			&& !area.response.rect.contains(
				ctx.input(|i| i.pointer.interact_pos())
					.unwrap_or(area.response.rect.center()),
			) && !anchor.contains(
			ctx.input(|i| i.pointer.interact_pos())
				.unwrap_or(anchor.center()),
		);
		if clicked_outside && !viewing {
			self.open = false;
		}
		self.viewer(ui, state, avatars, media.download);
	}
	fn known_empty_pins(state: &State, channel: Id) -> bool {
		state.can_search()
			&& state.search.as_ref().is_some_and(|view| {
				view.pins
					&& view.channel == channel
					&& !view.loading
					&& !view.changed
					&& view.error.is_none()
					&& view.page.as_ref().is_some_and(|page| {
						!page.partial
							&& page.pin_cursor.is_none()
							&& page
								.hits
								.iter()
								.all(|hit| !state.is_pinned(hit.channel, hit.id))
					})
			})
	}
	fn pins_empty(ui: &mut egui::Ui, dm: bool) {
		let colors = design::palette(ui);
		egui::Frame::new()
			.inner_margin(egui::Margin::symmetric(24, 36))
			.show(ui, |ui| {
				ui.set_width(ui.available_width());
				ui.vertical_centered(|ui| {
					let (rect, _) =
						ui.allocate_exact_size(egui::Vec2::splat(64.0), egui::Sense::hover());
					let face = colors.muted.gamma_multiply(0.35);
					ui.painter().circle_filled(rect.center(), 32.0, face);
					icons::paint(
						ui.painter(),
						icons::Icon::Pin,
						rect.shrink(16.0),
						colors.text,
					);
					ui.add_space(20.0);
					ui.label(
						design::medium(
							ui,
							crate::i18n::translate_if_key(if dm {
								"search-pins-empty-this-direct-message-doesn-t-have-any-pinned-messages-yet"
							} else {
								"search-pins-empty-this-channel-doesn-t-have-any-pinned-messages-yet"
							}),
							15.0,
						)
						.color(colors.text_strong),
					);
				});
			});
	}
	/// Pinned message cards, load-more control and status lines.
	fn pins_content(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
		avatars: &mut crate::avatars::Avatars,
		media: &mut MediaUi<'_>,
		profile: &mut crate::profiles::ProfileSession,
	) {
		let colors = design::palette(ui);
		let allowed = state.can_search();
		let mut older_pins = false;
		let mut reload_pins = false;
		let mut target = None;
		let mut unpin = None;
		ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
		if !allowed {
			design::notice(
				ui,
				design::Level::Info,
				&crate::i18n::translate(
					"search-pins-content-pinned-messages-are-unavailable-while-disconnected-or-without-channel-ac",
				),
			);
		}
		if let Some(view) = state
			.search
			.as_ref()
			.filter(|view| view.pins && Some(view.channel) == state.selected)
		{
			if view.loading {
				design::skeleton_rows(ui, 3, 72.0, true);
			}
			if let Some(error) = view.error {
				design::notice(ui, design::Level::Error, error);
			}
			if view.changed && view.error.is_none() {
				design::notice(
					ui,
					design::Level::Warning,
					&crate::i18n::translate("search-results-changed"),
				);
			}
			if (view.changed || (view.error.is_some() && view.pin_before.is_none()))
				&& design::compact_button_enabled(
					ui,
					allowed && !view.loading,
					&crate::i18n::translate("search-pane-reload-pins"),
					design::ButtonKind::Outline,
				)
				.clicked()
			{
				reload_pins = true;
			}
			let retry = view.error.is_some() && view.pin_before.is_some();
			if retry
				|| view
					.page
					.as_ref()
					.is_some_and(|page| page.pin_cursor.is_some())
			{
				older_pins = ui
					.push_id("older-pins", |ui| {
						design::compact_button_enabled(
							ui,
							allowed && !view.loading,
							&crate::i18n::translate(if retry {
								"search-pins-content-retry-older-pins"
							} else {
								"search-pins-content-older-pins"
							}),
							design::ButtonKind::Outline,
						)
					})
					.inner
					.clicked();
			}
			if let Some(page) = &view.page {
				let dm = state
					.selected
					.and_then(|id| state.channel(id))
					.is_some_and(|channel| channel.guild.is_none());
				let has_pins = page
					.hits
					.iter()
					.any(|hit| !view.pins || state.is_pinned(hit.channel, hit.id));
				if !has_pins && !view.loading && view.error.is_none() {
					Self::pins_empty(ui, dm);
				} else {
					egui::ScrollArea::vertical()
						.id_salt(("pins", view.request))
						.auto_shrink([false, true])
						.show(ui, |ui| {
							ui.spacing_mut().item_spacing.y = 8.0;
							for hit in &page.hits {
								if view.pins && !state.is_pinned(hit.channel, hit.id) {
									continue;
								}
								ui.push_id(hit.id, |ui| {
									self.result_card(
										ui,
										state,
										hit,
										"",
										avatars,
										media,
										profile,
										&mut target,
										Some(&mut unpin),
									);
								});
							}
						});
				}
				if page.pin_cursor.is_none() && !view.loading && page.partial {
					ui.label(
						RichText::new(crate::i18n::translate(
							"search-pins-content-more-pins-may-exist-but-this-page-has-no-usable",
						))
						.small()
						.color(colors.muted),
					);
				}
			}
		} else if allowed {
			ui.weak(crate::i18n::translate("search-pins-not-loaded"));
		}
		if older_pins && let Some(command) = state.request_older_pins() {
			commands.push(command);
		}
		if reload_pins && let Some(command) = state.request_pins() {
			commands.push(command);
		}
		if let Some((channel, message)) = unpin
			&& let Some(command) = state.prepare_unpin_hit(channel, message)
		{
			commands.push(command);
		}
		if let Some(target) = target
			&& let Some(command) = state.open_search_hit(target)
		{
			commands.push(command);
			self.open = false;
		}
	}
	/// Results pane rendered where the member list normally lives.
	pub fn pane(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
		avatars: &mut crate::avatars::Avatars,
		media: MediaUi<'_>,
		profile: &mut crate::profiles::ProfileSession,
	) {
		let colors = design::palette(ui);
		let allowed = state.can_search();
		let mut submit = std::mem::take(&mut self.pending_submit) && !self.pins;
		let mut media = media;
		let mut target = None;
		let mut retry_page = None;
		ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
		if self.pins {
			ui.horizontal(|ui| {
				ui.label(
					design::semibold(
						ui,
						crate::i18n::translate("search-pane-pinned-messages"),
						16.0,
					)
					.color(colors.text_strong),
				);
				ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
					if icons::button(
						ui,
						icons::Icon::Close,
						28.0,
						&crate::i18n::translate("search-pane-close"),
					)
					.clicked()
					{
						self.open = false;
					}
					let reload = design::compact_button_enabled(
						ui,
						allowed,
						&crate::i18n::translate("search-pane-reload-pins"),
						design::ButtonKind::Outline,
					);
					if self.focus {
						reload.request_focus();
						self.focus = false;
					}
					submit = reload.clicked();
				});
			});
			ui.separator();
			if submit && let Some(command) = state.request_pins() {
				commands.push(command);
			}
			self.pins_content(ui, state, commands, avatars, &mut media, profile);
			self.viewer(ui, state, avatars, media.download);
			return;
		}
		if submit {
			self.submit(state, commands);
		}
		let loading = state.search.as_ref().is_some_and(|view| view.loading);
		let title = match state.search.as_ref().and_then(|view| view.page.as_ref()) {
			Some(page) if !loading => crate::i18n::translate_args(
				if page.total == 1 {
					"search-pane-one-result"
				} else {
					"search-pane-many-results"
				},
				&[("count", &page.total.to_string())],
			),
			_ if loading => crate::i18n::translate("search-pane-searching"),
			_ => crate::i18n::translate("search-header-input-search"),
		};
		let active_query = state.search.as_ref().map_or_else(
			|| self.wire(state).unwrap_or_default(),
			|view| view.query.clone(),
		);
		let filter_count = model::search_terms(&active_query).map_or(0, |(_, filters)| {
			if date_picker::during_date(&active_query).is_some() {
				1 + filters
					.iter()
					.filter(|(key, _)| !matches!(*key, "min_id" | "max_id"))
					.count()
			} else {
				filters.len()
			}
		});
		let compact_header = ui.available_width() < 310.0;
		if compact_header {
			ui.label(design::semibold(ui, &title, design::FONT_BODY).color(colors.text_strong));
		}
		ui.allocate_ui_with_layout(
			egui::vec2(ui.available_width(), CHIP_HEIGHT),
			egui::Layout::left_to_right(egui::Align::Center),
			|ui| {
				if !compact_header {
					ui.label(
						design::semibold(ui, title, design::FONT_BODY).color(colors.text_strong),
					);
				}
				ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
					ui.spacing_mut().item_spacing.x = if compact_header { 4.0 } else { 8.0 };
					if icons::button(ui, icons::Icon::Close, 28.0, "search-pane-close").clicked() {
						self.open = false;
					}
					let settings_label = crate::i18n::translate("search-pane-settings");
					let settings = chip(ui, Chip::icon(icons::Icon::Gear, &settings_label));
					egui::Popup::menu(&settings).show(|ui| {
						ui.set_min_width(240.0);
						design::switch(
							ui,
							&crate::i18n::translate("search-pane-hide-matching-text-highlight"),
							None,
							&mut self.hide_highlight,
						);
						let mut include_nsfw = state.search_include_nsfw;
						design::switch(
							ui,
							&crate::i18n::translate("search-pane-include-nsfw"),
							None,
							&mut include_nsfw,
						);
						if include_nsfw != state.search_include_nsfw {
							state.search_include_nsfw = include_nsfw;
							if let Some(query) = state
								.search
								.as_ref()
								.filter(|view| !view.pins)
								.map(|view| view.query.clone())
								&& let Some(command) = state.request_search(query, None)
							{
								commands.push(command);
							}
						}
					});
					let sort_label = crate::i18n::translate("search-pane-sort");
					let sort = chip(
						ui,
						if compact_header {
							Chip::icon(icons::Icon::SortArrows, &sort_label)
						} else {
							Chip::new(icons::Icon::SortArrows, &sort_label)
						},
					);
					egui::Popup::menu(&sort).show(|ui| {
						let mut current_sort = state.search_sort;
						ui.radio_value(
							&mut current_sort,
							model::SearchSort::Newest,
							crate::i18n::translate("search-pane-newest-first"),
						);
						ui.radio_value(
							&mut current_sort,
							model::SearchSort::Oldest,
							crate::i18n::translate("search-pane-oldest-first"),
						);
						ui.radio_value(
							&mut current_sort,
							model::SearchSort::Relevant,
							crate::i18n::translate("search-pane-most-relevant"),
						);
						if current_sort != state.search_sort {
							state.search_sort = current_sort;
							if let Some(query) = state
								.search
								.as_ref()
								.filter(|view| !view.pins)
								.map(|view| view.query.clone())
								&& let Some(command) = state.request_search(query, None)
							{
								commands.push(command);
							}
						}
					});
					let label = if filter_count > 0 {
						crate::i18n::translate_args(
							"search-pane-filter-count",
							&[("count", &filter_count.to_string())],
						)
					} else {
						crate::i18n::translate("search-overlays-filters")
					};
					let filters = if compact_header {
						Chip::icon(icons::Icon::Sliders, &label)
					} else {
						Chip::new(icons::Icon::Sliders, &label)
					};
					if chip(ui, filters).clicked() {
						self.open_filters(state);
					}
				});
			},
		);
		hairline(ui);
		if !allowed {
			design::notice(
				ui,
				design::Level::Warning,
				&crate::i18n::translate(
					"search-pane-messages-are-unavailable-while-disconnected-or-without-channel-access",
				),
			);
		}
		if self.pending_jump.is_some() {
			ui.horizontal_wrapped(|ui| {
				ui.add(design::Busy::new());
				ui.label(crate::i18n::translate("search-jump-loading"));
			});
		} else if self.jump_failed.is_some() {
			design::notice(ui, design::Level::Warning, "search-jump-failed");
		}
		let Some(view) = &state.search else {
			design::empty_state(
				ui,
				icons::Icon::Search,
				&crate::i18n::translate("search-pane-search-this-conversation"),
				&crate::i18n::translate("search-pane-type-a-query-above-and-press-enter"),
			);
			return;
		};
		if let Some(error) = view.error {
			design::notice(ui, design::Level::Error, error);
		}
		if view.changed && view.error.is_none() {
			design::notice(
				ui,
				design::Level::Warning,
				&crate::i18n::translate("search-results-changed"),
			);
		}
		if (view.error.is_some() || view.changed)
			&& design::compact_button_enabled(
				ui,
				allowed && !view.loading,
				&crate::i18n::translate("search-page-retry"),
				design::ButtonKind::Outline,
			)
			.clicked()
		{
			retry_page = Some(view.offset / model::SEARCH_PAGE_SIZE as u32);
		}
		match &view.page {
			None if view.loading => {
				egui::ScrollArea::vertical()
					.id_salt(("search-loading", view.request))
					.auto_shrink([false, false])
					.max_height((ui.available_height() - PAGER_HEIGHT).max(1.0))
					.show(ui, |ui| {
						design::skeleton_rows(ui, 4, 72.0, true);
					});
			}
			None => {}
			Some(page) => {
				let content_query = model::search_terms(&view.query)
					.map(|(content, _)| content)
					.unwrap_or_default();
				let footer_height = PAGER_HEIGHT;
				egui::ScrollArea::vertical()
					.id_salt(("search-results", view.request))
					.auto_shrink([false, false])
					.max_height((ui.available_height() - footer_height).max(1.0))
					.show(ui, |ui| {
						ui.spacing_mut().item_spacing.y = 8.0;
						if page.partial {
							ui.label(
								RichText::new(crate::i18n::translate(
									"search-pane-indexing-is-incomplete-results-may-be-missing",
								))
								.small()
								.color(colors.muted),
							);
						}
						if page.hits.is_empty() {
							design::empty_state(
								ui,
								icons::Icon::Search,
								&crate::i18n::translate("search-pane-no-results"),
								&crate::i18n::translate(
									"search-pane-nothing-on-this-page-matches-the-query",
								),
							);
						}
						let mut previous = None;
						for index in 0..page.hits.len() {
							let hit = &page.hits[index];
							// Consecutive hits from one channel share its heading, as in Discord.
							if previous != Some(hit.channel) {
								if previous.is_some() {
									ui.add_space(8.0);
								}
								previous = Some(hit.channel);
								if let Some(channel) = state.channel(hit.channel) {
									channel_heading(ui, state, channel);
								}
							}
							ui.push_id(hit.id, |ui| {
								self.result_card(
									ui,
									state,
									hit,
									if self.hide_highlight {
										""
									} else {
										&content_query
									},
									avatars,
									&mut media,
									profile,
									&mut target,
									None,
								);
							});
						}
						ui.add_space(4.0);
					});
			}
		}
		// Loading or failed pages have no result list; keep the pager at the pane's foot anyway.
		if state.search.is_some() {
			let gap = ui.spacing().item_spacing.y;
			ui.add_space((ui.available_height() - PAGER_HEIGHT + gap).max(0.0));
		}
		let requested_page = state
			.search
			.as_ref()
			.and_then(|view| self.pager(ui, view, allowed))
			.or(retry_page);
		self.viewer(ui, state, avatars, media.download);
		if let Some(page) = requested_page
			&& let Some(command) = state.request_search_page(page)
		{
			commands.push(command);
		}
		if let Some(target) = target
			&& self.pending_jump.is_none()
		{
			let navigation = state.open_search_hit(target);
			self.jump_failed = None;
			if self.workspace_full
				&& let Some(view) = state.search.as_ref()
			{
				match &navigation {
					Some(Command::HistoryAround {
						channel,
						request,
						target,
					}) => {
						self.pending_jump = Some(PendingJump {
							generation: state.generation,
							channel: *channel,
							search_request: view.request,
							history_request: *request,
							target: *target,
						});
					}
					_ if state.search_target == Some(target) && !state.history_pending => {
						self.return_to_results =
							state.selected.map(|c| (state.generation, c, view.request));
						self.open = false;
					}
					_ => self.jump_failed = Some(view.request),
				}
			}
			commands.extend(navigation);
			self.channel = state.selected;
		}
	}
	/// Discord's pager: Previous, numbered pages with gaps, Next. A gap opens a jump field.
	fn pager(
		&mut self,
		ui: &mut egui::Ui,
		view: &client_core::search::SearchView,
		allowed: bool,
	) -> Option<u32> {
		let colors = design::palette(ui);
		let current = view.offset / model::SEARCH_PAGE_SIZE as u32;
		if self.page_request != Some(view.request) {
			self.page_request = Some(view.request);
			self.page_input = (current + 1).to_string();
		}
		let pages = view.page_count();
		let mut requested = None;
		hairline(ui);
		let previous_label = crate::i18n::translate("search-page-previous-short");
		let next_label = crate::i18n::translate("search-page-next-short");
		let font = egui::FontId::new(14.0, design::medium_family(ui.ctx()));
		let text_width = |text: &str| {
			ui.painter()
				.layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::WHITE)
				.size()
				.x
		};
		const SLOT: f32 = 30.0;
		const GAP: f32 = 4.0;
		let arrows = |labels: bool| {
			2.0 * (16.0 + 16.0)
				+ if labels {
					text_width(&previous_label) + text_width(&next_label) + 12.0
				} else {
					0.0
				}
		};
		let fits = |slots: usize, labels: bool| {
			slots.min(pages as usize) as f32 * (SLOT + GAP) + arrows(labels) + 2.0 * GAP
		};
		let available = ui.available_width();
		let retry = view.error.is_some();
		let reserve = if retry { SLOT + GAP } else { 0.0 };
		let (slots, labels) = [(7, true), (5, true), (5, false), (0, false)]
			.into_iter()
			.find(|(slots, labels)| *slots == 0 || fits(*slots, *labels) + reserve <= available)
			.unwrap_or((0, false));
		let used = if slots == 0 {
			arrows(false) + text_width(&format!("{} / {pages}", current + 1)) + 4.0 * GAP
		} else {
			fits(slots, labels)
		} + reserve;
		ui.add_space(2.0);
		ui.horizontal(|ui| {
			ui.spacing_mut().item_spacing.x = GAP;
			ui.add_space(((available - used) * 0.5).max(0.0));
			ui.add_enabled_ui(allowed && !view.loading, |ui| {
				let arrow = |ui: &mut egui::Ui, next: bool, enabled: bool| {
					let label = if next { &next_label } else { &previous_label };
					let galley = labels.then(|| {
						ui.painter().layout_no_wrap(
							label.to_owned(),
							font.clone(),
							egui::Color32::WHITE,
						)
					});
					let width = 32.0 + galley.as_ref().map_or(0.0, |g| g.size().x + 6.0);
					let (rect, response) = ui.allocate_exact_size(
						egui::vec2(width, SLOT),
						if enabled {
							egui::Sense::click()
						} else {
							egui::Sense::hover()
						},
					);
					let enabled = enabled && ui.is_enabled();
					response.widget_info(|| {
						egui::WidgetInfo::labeled(
							egui::Role::Button,
							enabled,
							crate::i18n::translate(if next {
								"search-page-next"
							} else {
								"search-page-previous"
							}),
						)
					});
					let color = if !enabled {
						colors.muted.gamma_multiply(0.5)
					} else if response.hovered() || response.has_focus() {
						colors.text_strong
					} else {
						colors.text
					};
					let icon = egui::Rect::from_center_size(
						egui::pos2(
							if next {
								rect.right() - 12.0
							} else {
								rect.left() + 12.0
							},
							rect.center().y,
						),
						egui::Vec2::splat(14.0),
					);
					icons::paint(
						ui.painter(),
						if next {
							icons::Icon::ChevronRight
						} else {
							icons::Icon::CaretLeft
						},
						icon,
						color,
					);
					if let Some(galley) = galley {
						let x = if next {
							icon.left() - 4.0 - galley.size().x
						} else {
							icon.right() + 4.0
						};
						ui.painter().galley_with_override_text_color(
							egui::pos2(x, rect.center().y - galley.size().y * 0.5),
							galley,
							color,
						);
					}
					enabled && response.clicked()
				};
				if arrow(ui, false, current > 0) {
					requested = Some((current - 1).min(pages - 1));
				}
				if slots == 0 {
					let summary = ui.add(
						egui::Button::new(
							RichText::new(format!("{} / {pages}", current + 1))
								.font(font.clone())
								.color(colors.text),
						)
						.frame(false),
					);
					requested = requested.or(self.page_jump(&summary, pages));
				} else {
					for slot in page_slots(current, pages, slots) {
						match slot {
							Some(page) => {
								if page_button(ui, page, page == current).clicked()
									&& page != current
								{
									requested = Some(page);
								}
							}
							None => {
								let gap = page_gap(ui);
								requested = requested.or(self.page_jump(&gap, pages));
							}
						}
					}
				}
				if arrow(ui, true, current + 1 < pages) {
					requested = Some(current + 1);
				}
				if retry
					&& icons::button(
						ui,
						icons::Icon::Reload,
						24.0,
						&crate::i18n::translate("search-page-retry"),
					)
					.clicked()
				{
					requested = Some(current);
				}
			});
		});
		requested
	}
	/// Jump-to-page field opened from a pager gap.
	fn page_jump(&mut self, response: &egui::Response, pages: u32) -> Option<u32> {
		let mut requested = None;
		egui::Popup::menu(response).show(|ui| {
			ui.horizontal(|ui| {
				ui.label(crate::i18n::translate("search-page-label"));
				let input = ui
					.add(
						egui::TextEdit::singleline(&mut self.page_input)
							.align(egui::Align2::LEFT_CENTER)
							.id_salt("search-page-number")
							.desired_width(40.0)
							.char_limit(3),
					)
					.accessible_name(crate::i18n::translate("search-page-label"));
				if response.clicked() {
					input.request_focus();
				}
				self.page_input
					.retain(|character| character.is_ascii_digit());
				ui.label(format!("/ {pages}"));
				let page = self
					.page_input
					.parse::<u32>()
					.ok()
					.filter(|page| (1..=pages).contains(page));
				let go = ui
					.add_enabled_ui(page.is_some(), |ui| {
						icons::button(
							ui,
							icons::Icon::ArrowRight,
							24.0,
							&crate::i18n::translate("search-page-go"),
						)
					})
					.inner
					.clicked();
				let enter = input.lost_focus()
					&& ui.input(|input| input.key_pressed(egui::Key::Enter))
					&& !self.ime_frame;
				if (go || enter)
					&& let Some(page) = page
				{
					requested = Some(page - 1);
					ui.close();
				}
			});
		});
		requested
	}
	fn viewer(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		avatars: &mut crate::avatars::Avatars,
		download: &mut crate::attachments::DownloadUi,
	) {
		if let Some((message, _, _)) = &download.embed_view_request
			&& self.previews.contains_key(message)
			&& let Some((message, items, index)) = download.embed_view_request.take()
			&& !items.is_empty()
		{
			self.viewing = None;
			let attachments: Vec<model::Attachment> = items
				.into_iter()
				.enumerate()
				.map(|(i, media)| crate::attachments::embed_attachment(Id(i as u64 + 1), media))
				.collect();
			let selected = attachments
				.get(index)
				.map_or(Id(1), |attachment| attachment.id);
			self.embed_viewing = Some((message, attachments, selected));
		}
		if let Some((message, attachments, current)) = &mut self.embed_viewing {
			let preview_allowed = self.previews.get(message).is_some_and(|preview| {
				!preview.embeds_suppressed
					&& (state.user_content_restriction(preview.author.id).is_none()
						|| state
							.search
							.as_ref()
							.and_then(|view| view.page.as_ref())
							.and_then(|page| page.hits.iter().find(|hit| hit.id == *message))
							.is_some_and(|hit| {
								self.restricted
									.allows(state, crate::restricted::Key::hit(hit))
							}))
			});
			let channel = self
				.previews
				.get(message)
				.map_or(state.selected.unwrap_or(Id(0)), |p| p.channel);
			crate::message_menu::set_owner(
				ui.ctx(),
				crate::message_menu::Owner {
					generation: state.generation,
					channel,
					message: *message,
				},
			);
			let next = preview_allowed
				.then(|| {
					crate::attachments::embed_viewer(
						ui,
						attachments,
						*current,
						avatars,
						download,
						&mut self.opening,
						state.demo,
					)
				})
				.flatten();
			if let Some(next_id) = next {
				*current = next_id;
			} else {
				self.embed_viewing = None;
			}
		}
		if let Some((message, attachment)) = self.viewing {
			self.viewing = self
				.previews
				.get(&message)
				.filter(|preview| {
					state.user_content_restriction(preview.author.id).is_none()
						|| state
							.search
							.as_ref()
							.and_then(|view| view.page.as_ref())
							.and_then(|page| page.hits.iter().find(|hit| hit.id == message))
							.is_some_and(|hit| {
								self.restricted
									.allows(state, crate::restricted::Key::hit(hit))
							})
				})
				.and_then(|preview| {
					crate::attachments::viewer(
						ui,
						&preview.attachments,
						attachment,
						avatars,
						download,
						&mut self.opening,
						state.demo,
					)
					.map(|id| (message, id))
				});
		}
	}
	/// Validate an active search source even while its result row is outside the viewport.
	pub(super) fn playback_message<'a>(
		&'a self,
		state: &State,
		video: &crate::video::VideoUi,
	) -> Option<&'a model::Message> {
		if !self.open || self.channel != state.selected || (!state.demo && !state.can_search()) {
			return None;
		}
		let (channel, id) = video
			.active
			.as_ref()
			.map(|(c, id, _)| (*c, *id))
			.or_else(|| video.provider.as_ref().map(|p| (p.channel, p.message)))?;
		let view = state.search.as_ref()?;
		if view.pins != self.pins {
			return None;
		}
		let hit = view
			.page
			.as_ref()?
			.hits
			.iter()
			.find(|hit| hit.id == id && hit.channel == channel)?;
		let preview = self.previews.get(&id)?;
		if !self
			.restricted
			.allows(state, crate::restricted::Key::hit(hit))
			|| preview.author != hit.author
			|| preview.content != hit.excerpt
			|| preview.attachments != hit.attachments
			|| preview.embeds != hit.embeds
			|| (crate::embeds::has_media_spoilers(preview)
				&& !self.revealed_media_spoilers.contains(&id))
		{
			return None;
		}
		let matches = if let Some((_, _, attachment)) = &video.active {
			preview.attachments.contains(attachment)
				|| preview.embeds.iter().enumerate().any(|(index, e)| {
					crate::embeds::native_video_at(e, index).as_ref() == Some(attachment)
				})
		} else {
			let provider = video.provider.as_ref()?;
			provider.generation == state.generation
				&& preview.embeds.iter().any(|e| {
					crate::embeds::youtube_video(e).as_ref() == Some(&provider.target)
						&& crate::embeds::provider_source(e).as_deref()
							== Some(provider.source.as_str())
				})
		};
		matches.then_some(preview)
	}

	/// Bounded message shell that lets the chat attachment and embed renderers draw a hit.
	fn shell(&mut self, hit: &model::SearchHit) {
		let preview = self
			.previews
			.entry(hit.id)
			.or_insert_with(|| model::Message {
				reply_preview: hit.reply_preview.clone(),
				forward_origin: None,
				call: None,
				poll: None,
				sticker_items: hit.sticker_items.clone(),
				flags: 0,
				ephemeral: false,
				components: vec![],
				application_id: None,
				reactions: (!hit.reactions.is_empty()).then(|| hit.reactions.clone()),
				id: hit.id,
				channel: hit.channel,
				author: hit.author.clone(),
				author_roles: vec![],
				author_nick: None,
				content: hit.excerpt.clone(),
				mentions: hit.mentions.clone(),
				mention_roles: vec![],
				mention_everyone: false,
				tts: false,
				suppress_notifications: false,
				edited: false,
				edited_at: None,
				revision: 0,
				nonce: None,
				reply_to: hit.reply_to,
				kind: 0,
				reply_deleted: hit.reply_deleted,
				interaction: None,
				forwarded: hit.forwarded,
				unsupported: false,
				extra_content: Default::default(),
				embeds: hit.embeds.clone(),
				embeds_suppressed: hit.embeds_suppressed,
				attachments: hit.attachments.clone(),
			});
		// Source-link detection shares the displayed excerpt's markdown cache entry.
		if preview.content != hit.excerpt {
			preview.content.clone_from(&hit.excerpt);
		}
		preview.author.clone_from(&hit.author);
		preview.mentions.clone_from(&hit.mentions);
		preview.attachments.clone_from(&hit.attachments);
		preview.embeds.clone_from(&hit.embeds);
		preview.embeds_suppressed = hit.embeds_suppressed;
		preview.forwarded = hit.forwarded;
		preview.sticker_items.clone_from(&hit.sticker_items);
		preview.reactions = (!hit.reactions.is_empty()).then(|| hit.reactions.clone());
		preview.reply_to = hit.reply_to;
		preview.reply_deleted = hit.reply_deleted;
		preview.reply_preview.clone_from(&hit.reply_preview);
	}
	#[allow(clippy::too_many_arguments)]
	fn result_card(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		hit: &model::SearchHit,
		query: &str,
		avatars: &mut crate::avatars::Avatars,
		media: &mut MediaUi<'_>,
		profile: &mut crate::profiles::ProfileSession,
		target: &mut Option<Id>,
		unpin: Option<&mut Option<(Id, Id)>>,
	) {
		let colors = design::palette(ui);
		let author_name = if hit.author.webhook {
			&hit.author.name
		} else {
			state
				.member_nickname(hit.channel, hit.author.id)
				.flatten()
				.unwrap_or_else(|| state.user_display_name(&hit.author))
		};
		let card_key = (state.generation, hit.channel, hit.id);
		if state.user_content_restriction(hit.author.id).is_some() {
			let key = crate::restricted::Key::hit(hit);
			let visible = egui::Frame::new()
				.fill(colors.base)
				.corner_radius(8)
				.inner_margin(egui::Margin::symmetric(12, 8))
				.show(ui, |ui| self.restricted.show(ui, state, key))
				.inner;
			if !visible {
				self.previews.remove(&hit.id);
				self.card_rects.remove(&card_key);
				self.revealed_spoilers.remove(&card_key);
				if self.viewing.is_some_and(|(id, _)| id == hit.id) {
					self.viewing = None;
				}
				if self
					.embed_viewing
					.as_ref()
					.is_some_and(|(id, _, _)| *id == hit.id)
				{
					self.embed_viewing = None;
				}
				if media
					.audio
					.active
					.as_ref()
					.is_some_and(|(_, id, _)| *id == hit.id)
				{
					media.audio.stop();
				}
				if media
					.video
					.active
					.as_ref()
					.is_some_and(|(_, id, _)| *id == hit.id)
				{
					media.video.stop();
				}
				if design::compact_button_enabled(
					ui,
					state.can_search(),
					&crate::i18n::translate("inbox-open-message"),
					design::ButtonKind::Outline,
				)
				.clicked()
				{
					*target = Some(hit.id);
				}
				return;
			}
		}
		// Result text sits a step below the timeline's, as in Discord's narrower results pane.
		if let Some(font) = ui.style_mut().text_styles.get_mut(&egui::TextStyle::Body) {
			font.size = (font.size - 1.0).max(12.0);
		}
		// The card senses clicks on its previous-frame rect so child widgets keep priority.
		let card_id = ui
			.scope_id()
			.with(("card", state.generation, hit.channel, hit.id));
		let frame_nr = ui.ctx().cumulative_frame_nr();
		let previous = self.card_rects.get(&card_key).copied();
		let background = previous
			.filter(|(seen, rect)| frame_nr.saturating_sub(*seen) <= 1 && ui.is_rect_visible(*rect))
			.map(|(_, rect)| ui.interact(rect, card_id, egui::Sense::click()));
		let jumpable = state.can_search() && hit.id.0 < u64::MAX;
		let hot = background.as_ref().is_some_and(|response| {
			ui.rect_contains_pointer(response.rect) || response.has_focus()
		});
		if let Some(response) = &background {
			response.widget_info(|| {
				egui::WidgetInfo::labeled(
					egui::Role::Button,
					jumpable,
					format!(
						"{} {}",
						crate::i18n::translate("search-result-card-jump-to-message-from"),
						author_name
					),
				)
			});
		}
		let frame = egui::Frame::new()
			.fill(if hot { colors.hover } else { colors.raised })
			.stroke(
				if background.as_ref().is_some_and(egui::Response::has_focus) {
					egui::Stroke::new(2.0, colors.accent)
				} else {
					egui::Stroke::NONE
				},
			)
			.corner_radius(design::RADIUS_CONTROL)
			.inner_margin(egui::Margin::symmetric(12, 10))
			.show(ui, |ui| {
				ui.set_width(ui.available_width());
				if hit.reply_preview.is_some() || hit.reply_deleted || hit.reply_to.is_some() {
					ui.horizontal(|ui| {
						ui.spacing_mut().item_spacing.x = 4.0;
						icons::inline(ui, icons::Icon::Reply, 12.0, colors.muted);
						let summary = if let Some(preview) = hit.reply_preview.as_ref() {
							let replied = preview.message();
							let replied_name = state
								.member_nickname(hit.channel, replied.author.id)
								.flatten()
								.unwrap_or_else(|| state.user_display_name(&replied.author));
							let snippet = replied.content.trim();
							if snippet.is_empty() {
								format!(
									"@{replied_name}: {}",
									crate::i18n::translate("search-result-reply-attachment")
								)
							} else {
								format!("@{replied_name}: {snippet}")
							}
						} else if hit.reply_deleted {
							crate::i18n::translate("search-result-reply-deleted")
						} else {
							crate::i18n::translate("search-result-reply-reference")
						};
						ui.add(
							egui::Label::new(
								RichText::new(summary)
									.size(design::FONT_CAPTION)
									.color(colors.muted),
							)
							.truncate(),
						);
					});
					ui.add_space(2.0);
				}
				ui.horizontal_top(|ui| {
					ui.spacing_mut().item_spacing.x = 10.0;
					avatars.show_plain(ui, &hit.author, 32.0, state.demo);
					ui.vertical(|ui| {
						ui.set_width(ui.available_width());
						ui.spacing_mut().item_spacing.y = 3.0;
						let width = ui.available_width().max(0.0);
						let compact = width < 250.0;
						let stamp = if hit.id.0 >= (1 << 22) {
							let seconds = ((hit.id.0 >> 22) + 1_420_070_400_000) / 1000;
							time::OffsetDateTime::from_unix_timestamp(seconds as i64)
								.ok()
								.map(sent_at)
						} else {
							None
						};
						// The header reserves one row, not the remaining height of the result.
						ui.allocate_ui_with_layout(
							egui::vec2(width, 28.0),
							egui::Layout::right_to_left(egui::Align::Center),
							|ui| {
								if let Some(unpin_out) = unpin
									&& state.can_unpin_hit(hit.channel, hit.id)
								{
									let label = crate::i18n::translate("search-pins-unpin");
									if icons::button(ui, icons::Icon::Close, 22.0, &label).clicked()
									{
										*unpin_out = Some((hit.channel, hit.id));
									}
								}
								if jumpable {
									let label = crate::i18n::translate("search-result-jump");
									let jump = if compact {
										icons::button(ui, icons::Icon::ArrowRight, 26.0, &label)
									} else {
										design::compact_button(
											ui,
											&label,
											design::ButtonKind::Outline,
										)
									};
									if jump.clicked() {
										*target = Some(hit.id);
									}
								}
								ui.with_layout(
									egui::Layout::left_to_right(egui::Align::Center),
									|ui| {
										ui.spacing_mut().item_spacing.x = 6.0;
										crate::name_styles::in_row(
											background
												.as_ref()
												.is_some_and(egui::Response::contains_pointer),
											|| {
												crate::account_badge::name(
													ui,
													&hit.author,
													author_name,
													design::FONT_BODY,
													(
														colors.text_strong,
														state.forum_author_colors(
															hit.channel,
															hit.author.id,
															hit.author.webhook,
															&[],
														),
														colors.raised,
													),
													egui::Sense::hover(),
													0.0,
												)
											},
										);
										if !compact && let Some(stamp) = &stamp {
											ui.add(
												egui::Label::new(
													RichText::new(stamp)
														.size(design::FONT_CAPTION)
														.color(colors.muted),
												)
												.truncate(),
											)
											.on_hover_text(stamp);
										}
									},
								);
							},
						);
						if compact && let Some(stamp) = &stamp {
							ui.add(
								egui::Label::new(
									RichText::new(stamp)
										.size(design::FONT_CAPTION)
										.color(colors.muted),
								)
								.truncate(),
							)
							.on_hover_text(stamp);
						}

						if hit.forwarded {
							ui.horizontal(|ui| {
								ui.spacing_mut().item_spacing.x = 4.0;
								icons::inline(ui, icons::Icon::Forward, 12.0, colors.muted);
								ui.label(
									RichText::new(crate::i18n::translate(
										"search-result-forwarded",
									))
									.size(design::FONT_CAPTION)
									.italics()
									.color(colors.muted),
								);
							});
						}
						let excerpt_hash = excerpt_hash(&hit.excerpt);
						let mut revealed = self
							.revealed_spoilers
							.get(&card_key)
							.filter(|(hash, _)| *hash == excerpt_hash)
							.map_or(0, |(_, mask)| *mask);
						let mut surface = crate::select::Surface::new(ui, "search-result");
						let source = crate::mentions::MentionSource {
							state,
							channel: hit.channel,
						};
						let formatted = self.formats.get(hit.id, &hit.excerpt);
						if self.channel_reference_load.is_none() {
							self.channel_reference_load =
								formatted.missing_channel_reference(state, revealed);
						}
						formatted.show_search(
							ui,
							&mut self.opening,
							&hit.mentions,
							Some(&source),
							profile,
							(
								&state.channels,
								&mut self.channel_reference,
								&state.guilds,
								crate::mentions::known_roles(state, hit.channel),
							),
							(avatars, state.demo, &mut revealed),
							&mut surface,
							query,
							crate::design::MessageCardSurface::Opaque,
						);
						if revealed != 0 {
							if !self.revealed_spoilers.contains_key(&card_key)
								&& self.revealed_spoilers.len() >= model::SEARCH_PAGE_SIZE
							{
								self.revealed_spoilers.clear();
							}
							self.revealed_spoilers
								.insert(card_key, (excerpt_hash, revealed));
						} else {
							self.revealed_spoilers.remove(&card_key);
						}
						if !hit.sticker_items.is_empty() {
							ui.add_space(4.0);
							ui.horizontal_wrapped(|ui| {
								ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
								for sticker in hit.sticker_items.iter().take(4) {
									egui::Frame::new()
										.fill(colors.base)
										.corner_radius(design::inner_radius(
											design::RADIUS_CONTROL,
											2,
										))
										.inner_margin(egui::Margin::symmetric(8, 3))
										.show(ui, |ui| {
											ui.horizontal(|ui| {
												ui.spacing_mut().item_spacing.x = 4.0;
												icons::inline(
													ui,
													icons::Icon::Smile,
													13.0,
													colors.muted,
												);
												ui.label(
													RichText::new(&sticker.name)
														.size(design::FONT_CAPTION)
														.color(colors.text),
												);
											});
										});
								}
							});
						}
						if !hit.attachments.is_empty() || !hit.embeds.is_empty() {
							ui.add_space(4.0);
							self.shell(hit);
							let has_spoilers =
								crate::embeds::has_media_spoilers(&self.previews[&hit.id]);
							let spoiler_revealed = self.revealed_media_spoilers.contains(&hit.id);
							if has_spoilers && !spoiler_revealed {
								if design::compact_button(
									ui,
									&crate::i18n::translate("search-result-card-reveal-spoiler"),
									design::ButtonKind::Outline,
								)
								.clicked()
								{
									if self.revealed_media_spoilers.len() >= MAX_REVEALED_SPOILERS {
										self.revealed_media_spoilers.pop_first();
									}
									self.revealed_media_spoilers.insert(hit.id);
								}
							} else {
								if has_spoilers
									&& design::compact_button(
										ui,
										&crate::i18n::translate("search-result-card-hide-spoiler"),
										design::ButtonKind::Outline,
									)
									.clicked()
								{
									self.revealed_media_spoilers.remove(&hit.id);
								}
								let preview = &self.previews[&hit.id];
								let previous_origin = media.video.rendering;
								media.video.rendering = crate::video::Origin::Search;
								if !preview.embeds.is_empty() {
									if crate::embeds::poll_result(ui, preview, jumpable) {
										*target = Some(hit.id);
									}
									let embed_actions = crate::embeds::show(
										ui,
										preview,
										&mut self.formats,
										avatars,
										&mut self.opening,
										&mut self.channel_reference,
										media.download,
										profile,
										media.video,
										state,
										crate::design::MessageCardSurface::Opaque,
										false,
									);
									if let Some(gif) = embed_actions.gif_favorite {
										media.download.gif_favorite_request = Some(gif);
									}
									if embed_actions.suppress_embeds {
										self.suppress_embeds_request = Some((hit.channel, hit.id));
									}
								}
								if !preview.attachments.is_empty() {
									let previous_view = self.viewing;
									crate::attachments::show(
										ui,
										preview,
										avatars,
										&mut self.viewing,
										&mut self.opening,
										media.download,
										media.audio,
										media.video,
										state.demo,
										&mut surface,
										crate::design::MessageCardSurface::Opaque,
									);
									if self.viewing != previous_view {
										self.embed_viewing = None;
									}
								}
								media.video.rendering = previous_origin;
							}
						}
						if !hit.reactions.is_empty() {
							ui.add_space(4.0);
							ui.horizontal_wrapped(|ui| {
								ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
								for reaction in hit.reactions.iter().take(12) {
									let fill = if reaction.me {
										colors.accent.gamma_multiply(0.2)
									} else {
										colors.base
									};
									egui::Frame::new()
										.fill(fill)
										.stroke(if reaction.me {
											egui::Stroke::new(1.0, colors.accent)
										} else {
											egui::Stroke::NONE
										})
										.corner_radius(design::inner_radius(
											design::RADIUS_CONTROL,
											2,
										))
										.inner_margin(egui::Margin::symmetric(6, 2))
										.show(ui, |ui| {
											ui.label(
												RichText::new(format!(
													"{} {}",
													reaction.emoji.label(),
													reaction.count
												))
												.size(design::FONT_CAPTION)
												.color(if reaction.me {
													colors.text_strong
												} else {
													colors.text
												}),
											);
										});
								}
							});
						}
						surface.finish(ui);
					});
				});
			});
		let current = frame.response.rect.intersect(ui.clip_rect());
		if jumpable
			&& let Some(response) = background
			&& response.clicked()
			&& (if response.clicked_by(egui::PointerButton::Primary) {
				response
					.interact_pointer_pos()
					.is_some_and(|pos| current.contains(pos))
			} else {
				current.is_positive()
			}) {
			*target = Some(hit.id);
		}
		if !self.card_rects.contains_key(&card_key)
			&& self.card_rects.len() >= model::SEARCH_PAGE_SIZE
		{
			self.card_rects
				.retain(|_, (seen, _)| frame_nr.saturating_sub(*seen) <= 1);
			if self.card_rects.len() >= model::SEARCH_PAGE_SIZE {
				self.card_rects.clear();
			}
		}
		self.card_rects
			.insert(card_key, (frame_nr, frame.response.rect));
	}
}

const CHIP_HEIGHT: f32 = 30.0;
/// Space the pager claims below the results: hairline, spacing and one row of page buttons.
const PAGER_HEIGHT: f32 = 50.0;

/// Discord-style send time: "Today at 14:18", "Yesterday at 23:17", or the full date.
fn sent_at(utc: time::OffsetDateTime) -> String {
	crate::local_time::calendar(utc)
}

fn excerpt_hash(excerpt: &str) -> u64 {
	use std::hash::{Hash, Hasher};
	let mut hasher = std::collections::hash_map::DefaultHasher::new();
	excerpt.hash(&mut hasher);
	hasher.finish()
}

/// Shared download, audio and video controllers borrowed from the timeline for one frame.
pub struct MediaUi<'a> {
	pub download: &'a mut crate::attachments::DownloadUi,
	pub audio: &'a mut crate::audio::AudioUi,
	pub video: &'a mut crate::video::VideoUi,
}

/// Compact raised control used by the results header, pager and hover "Jump" action.
struct Chip<'a> {
	icon: Option<icons::Icon>,
	label: Option<&'a str>,
	/// Accessible name when there is no visible label.
	tooltip: &'a str,
	/// Paint the icon after the label instead of before it.
	trailing: bool,
	height: f32,
}
impl<'a> Chip<'a> {
	fn new(icon: icons::Icon, label: &'a str) -> Self {
		Self {
			icon: Some(icon),
			label: Some(label),
			tooltip: label,
			trailing: false,
			height: CHIP_HEIGHT,
		}
	}
	fn icon(icon: icons::Icon, tooltip: &'a str) -> Self {
		Self {
			icon: Some(icon),
			label: None,
			tooltip,
			trailing: false,
			height: CHIP_HEIGHT,
		}
	}
}
fn chip(ui: &mut egui::Ui, chip: Chip<'_>) -> egui::Response {
	let colors = design::palette(ui);
	let icon_size = (chip.height * 0.5).round();
	let padding = (chip.height * 0.3).round();
	let font = egui::FontId::new(
		if chip.height < CHIP_HEIGHT {
			12.0
		} else {
			13.0
		},
		design::medium_family(ui.ctx()),
	);
	let galley = chip.label.map(|label| {
		ui.painter()
			.layout_no_wrap(label.to_owned(), font, egui::Color32::WHITE)
	});
	let mut width = padding * 2.0;
	if chip.icon.is_some() {
		width += icon_size;
	}
	if let Some(galley) = &galley {
		width += galley.size().x;
		if chip.icon.is_some() {
			width += 6.0;
		}
	}
	let (rect, response) =
		ui.allocate_exact_size(egui::vec2(width, chip.height), egui::Sense::click());
	let enabled = ui.is_enabled();
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, chip.tooltip));
	let hot = response.hovered() || response.has_focus();
	let fill = if !enabled {
		colors.raised.gamma_multiply(0.5)
	} else if response.is_pointer_button_down_on() {
		colors.selected
	} else if hot {
		colors.hover
	} else {
		colors.raised
	};
	let text = if enabled {
		colors.text_strong
	} else {
		colors.text_strong.gamma_multiply(0.45)
	};
	let painter = ui.painter();
	painter.rect(
		rect,
		design::RADIUS_CONTROL,
		fill,
		egui::Stroke::new(1.0, colors.border),
		egui::StrokeKind::Inside,
	);
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	let mut x = rect.left() + padding;
	let icon_rect = |x: f32| {
		egui::Rect::from_center_size(
			egui::pos2(x + icon_size * 0.5, rect.center().y),
			egui::Vec2::splat(icon_size),
		)
	};
	if let Some(icon) = chip.icon.filter(|_| !chip.trailing) {
		icons::paint(painter, icon, icon_rect(x), text);
		x += icon_size + 6.0;
	}
	if let Some(galley) = galley {
		painter.galley_with_override_text_color(
			egui::pos2(x, rect.center().y - galley.size().y * 0.5),
			galley.clone(),
			text,
		);
		x += galley.size().x + 6.0;
	}
	if let Some(icon) = chip.icon.filter(|_| chip.trailing) {
		icons::paint(painter, icon, icon_rect(x), text);
	}
	if chip.label.is_none() {
		response.on_hover_text(chip.tooltip)
	} else {
		response
	}
}
/// Zero-based pages to show in at most `slots` places; `None` marks a gap.
fn page_slots(current: u32, pages: u32, slots: usize) -> Vec<Option<u32>> {
	let slots = slots.max(5) as u32;
	if pages <= slots {
		return (0..pages).map(Some).collect();
	}
	let half = (slots - 4) / 2;
	let (start, end) = (current.saturating_sub(half), current + half);
	let mut out = Vec::new();
	if start <= 2 {
		out.extend((0..slots - 2).map(Some));
		out.extend([None, Some(pages - 1)]);
	} else if end + 3 >= pages {
		out.extend([Some(0), None]);
		out.extend((pages - (slots - 2)..pages).map(Some));
	} else {
		out.extend([Some(0), None]);
		out.extend((start..=end).map(Some));
		out.extend([None, Some(pages - 1)]);
	}
	out
}

/// Round page number; the current page is filled with the accent like Discord's.
fn page_button(ui: &mut egui::Ui, page: u32, current: bool) -> egui::Response {
	let colors = design::palette(ui);
	let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(30.0), egui::Sense::click());
	let label = (page + 1).to_string();
	response.widget_info(|| {
		egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), current, &label)
	});
	let hot = response.hovered() || response.has_focus();
	if current {
		ui.painter()
			.circle_filled(rect.center(), 15.0, colors.accent);
	} else if hot {
		ui.painter()
			.circle_filled(rect.center(), 15.0, colors.hover);
	}
	design::focus_outline(ui, &response, 15);
	ui.painter().text(
		rect.center(),
		egui::Align2::CENTER_CENTER,
		label,
		egui::FontId::new(14.0, design::semibold_family(ui.ctx())),
		if current {
			colors.accent_text
		} else if hot {
			colors.text_strong
		} else {
			colors.text
		},
	);
	response
}

/// Gap between page numbers; opens the jump-to-page field.
fn page_gap(ui: &mut egui::Ui) -> egui::Response {
	let colors = design::palette(ui);
	let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(30.0), egui::Sense::click());
	response.widget_info(|| {
		egui::WidgetInfo::labeled(
			egui::Role::Button,
			ui.is_enabled(),
			crate::i18n::translate("search-page-go"),
		)
	});
	let hot = response.hovered() || response.has_focus();
	if hot {
		ui.painter()
			.circle_filled(rect.center(), 15.0, colors.hover);
	}
	design::focus_outline(ui, &response, 15);
	ui.painter().text(
		rect.center(),
		egui::Align2::CENTER_CENTER,
		"…",
		egui::FontId::new(14.0, design::semibold_family(ui.ctx())),
		if hot {
			colors.text_strong
		} else {
			colors.muted
		},
	);
	response.on_hover_text(crate::i18n::translate("search-page-go"))
}

/// One-pixel separator without the default spacing.
fn hairline(ui: &mut egui::Ui) {
	let colors = design::palette(ui);
	let (rect, _) =
		ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
	ui.painter().hline(
		rect.x_range(),
		rect.center().y,
		egui::Stroke::new(1.0, colors.border),
	);
}
/// Section heading above a result: where the message lives, and its thread parent or category.
fn channel_heading(ui: &mut egui::Ui, state: &State, channel: &model::Channel) {
	let colors = design::palette(ui);
	let context = channel
		.parent_id
		.and_then(|parent| state.channel(parent))
		.map(|parent| {
			(
				if parent.kind == 4 {
					icons::Icon::Folder
				} else {
					icons::channel(parent.kind)
				},
				parent.name.as_str(),
			)
		});
	ui.allocate_ui_with_layout(
		egui::vec2(ui.available_width(), 20.0),
		egui::Layout::left_to_right(egui::Align::Center),
		|ui| {
			ui.spacing_mut().item_spacing.x = 6.0;
			let total = ui.available_width();
			icons::inline(ui, icons::channel(channel.kind), 16.0, colors.text);
			ui.scope(|ui| {
				ui.set_max_width(if context.is_some() {
					total * 0.58
				} else {
					total - 24.0
				});
				ui.add(
					egui::Label::new(
						design::semibold(ui, channel.name.as_str(), 14.0).color(colors.text_strong),
					)
					.truncate(),
				);
			});
			if let Some((icon, name)) = context {
				ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
					ui.add(
						egui::Label::new(RichText::new(name).size(12.0).color(colors.muted))
							.truncate(),
					);
					icons::inline(ui, icon, 13.0, colors.muted);
				});
			}
		},
	);
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn compact_jump_waits_and_rejected_history_keeps_results() {
		let mut state = test_support::demo_state();
		let channel = state.selected.unwrap();
		state.request_search("example".into(), None).unwrap();
		let request = state.search.as_ref().unwrap().request;
		let jump = PendingJump {
			generation: state.generation,
			channel,
			search_request: request,
			history_request: state.request,
			target: Id(8_000_000),
		};
		let mut search = SearchUi {
			channel: Some(channel),
			pending_jump: Some(jump),
			open: true,
			..Default::default()
		};
		let ctx = egui::Context::default();
		let mut commands = Vec::new();
		state.history_pending = true;
		search.sync(&ctx, &mut state, &mut commands);
		assert!(search.open && search.pending_jump.is_some());
		state.history_pending = false;
		state.request = state.request.wrapping_add(1);
		search.sync(&ctx, &mut state, &mut commands);
		assert!(search.open && search.pending_jump.is_none());
		assert_eq!(search.jump_failed, Some(request));
		assert!(state.search.is_some());
	}

	#[test]
	fn compact_jump_keeps_the_completed_results_until_scope_changes() {
		let mut state = test_support::demo_state();
		let channel = state.selected.unwrap();
		state.request_search("has:video".into(), None).unwrap();
		let results = state.search.as_mut().unwrap();
		results.page = Some(model::SearchPage {
			hits: vec![],
			total: 0,
			partial: false,
			pin_cursor: None,
		});
		let marker = (state.generation, channel, results.request);
		let mut search = SearchUi {
			channel: Some(channel),
			return_to_results: Some(marker),
			..Default::default()
		};
		let ctx = egui::Context::default();
		let mut commands = Vec::new();
		search.sync(&ctx, &mut state, &mut commands);
		assert!(commands.is_empty());
		assert!(search.can_return_to_results(&state));
		search.return_to_results(&state);
		assert!(search.results_visible(&state));
		search.open = false;
		search.return_to_results = Some(marker);
		state.generation += 1;
		assert!(!search.can_return_to_results(&state));
	}

	#[test]
	fn search_playback_survives_outside_the_timeline_and_retires_with_its_source() {
		let mut state = test_support::demo_state();
		let channel = state.selected.unwrap();
		state.timeline.clear();
		let embed = model::Embed {
			url: Some("https://cdn.discordapp.com/attachments/1/2/clip.mov".into()),
			..Default::default()
		};
		let attachment = crate::embeds::native_video(&embed).unwrap();
		let source = test_support::message(500, channel);
		let hit = model::SearchHit {
			id: source.id,
			channel,
			author: source.author.clone(),
			mentions: vec![],
			excerpt: "A video result".into(),
			attachments: vec![attachment.clone()],
			embeds: vec![],
			embeds_suppressed: false,
			forwarded: false,
			reactions: vec![],
			sticker_items: vec![],
			reply_to: None,
			reply_deleted: false,
			reply_preview: None,
		};
		state.request_search("has:video".into(), None).unwrap();
		let mut search = SearchUi {
			open: true,
			channel: Some(channel),
			..Default::default()
		};
		search.shell(&hit);
		state.search.as_mut().unwrap().page = Some(model::SearchPage {
			hits: vec![hit],
			total: 1,
			partial: false,
			pin_cursor: None,
		});
		let mut timeline = crate::timeline::TimelineView::default();
		timeline.video.origin = crate::video::Origin::Search;
		timeline.video.active = Some((channel, source.id, attachment));
		assert!(search.playback_message(&state, &timeline.video).is_some());
		assert!(!timeline.show_fullscreen_video(&egui::Context::default(), &state));
		assert!(
			timeline.video.active.is_some(),
			"search playback must not depend on a timeline row"
		);
		search.open = false;
		assert!(search.playback_message(&state, &timeline.video).is_none());
		search.open = true;
		state.search.as_mut().unwrap().page.as_mut().unwrap().hits[0]
			.attachments
			.clear();
		assert!(search.playback_message(&state, &timeline.video).is_none());
		timeline.show_search_video(&egui::Context::default(), None, true);
		assert!(timeline.video.active.is_none());
	}

	#[test]
	fn restricted_search_and_pin_cards_never_preload_media_and_close_existing_playback() {
		for pins in [false, true] {
			let ctx = egui::Context::default();
			crate::design::apply(&ctx);
			let mut state = test_support::demo_state();
			state.demo = false;
			let channel = state.selected.unwrap();
			let mut source = test_support::message(500, channel);
			source.author.id = Id(900);
			let attachment = model::Attachment {
				id: Id(800),
				filename: "restricted-image.png".into(),
				description: None,
				content_type: Some("image/png".into()),
				size: 128,
				spoiler: false,
				duration_ms: None,
				waveform: vec![],
				media: model::EmbedMedia {
					url: Some(
						"https://cdn.discordapp.com/attachments/10/800/restricted-image.png".into(),
					),
					width: 120,
					height: 80,
					..Default::default()
				},
			};
			let hit = model::SearchHit {
				id: source.id,
				channel,
				author: source.author.clone(),
				mentions: vec![],
				excerpt: "Sensitive result excerpt".into(),
				attachments: vec![attachment.clone()],
				embeds: vec![],
				embeds_suppressed: false,
				forwarded: false,
				reactions: vec![],
				sticker_items: vec![],
				reply_to: None,
				reply_deleted: false,
				reply_preview: None,
			};
			let mut view = SearchUi {
				pins,
				..Default::default()
			};
			view.shell(&hit);
			view.viewing = Some((hit.id, attachment.id));
			state.apply(client_core::Envelope {
				generation: state.generation,
				event: client_core::Event::UserAction(
					client_core::user_actions::Event::Relationship {
						user: hit.author.id,
						blocked: true,
					},
				),
			});
			let mut avatars = crate::avatars::Avatars::default();
			let mut download = crate::attachments::DownloadUi::default();
			let mut audio = crate::audio::AudioUi {
				active: Some((channel, hit.id, attachment.clone())),
				..Default::default()
			};
			let mut video = crate::video::VideoUi::default();
			video.active = Some((channel, hit.id, attachment));
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(360.0, 500.0),
					)),
					..Default::default()
				},
				|ui| {
					view.result_card(
						ui,
						&state,
						&hit,
						"",
						&mut avatars,
						&mut MediaUi {
							download: &mut download,
							audio: &mut audio,
							video: &mut video,
						},
						&mut crate::profiles::ProfileSession::default(),
						&mut None,
						None,
					);
					view.viewer(ui, &state, &mut avatars, &mut download);
				},
			);
			fn sensitive(shape: &egui::Shape) -> bool {
				match shape {
					egui::Shape::Text(text) => {
						text.galley.job.text.contains("Sensitive result excerpt")
					}
					egui::Shape::Vec(shapes) => shapes.iter().any(sensitive),
					_ => false,
				}
			}
			assert!(!output.shapes.iter().any(|shape| sensitive(&shape.shape)));
			assert!(avatars.take_requests().is_empty());
			assert!(view.viewing.is_none() && view.previews.is_empty());
			assert!(audio.active.is_none() && video.active.is_none());
			output.drop_without_applying_deltas();
		}
	}

	#[test]
	fn conversation_shortcut_prefills_channel_and_focuses_query_without_searching() {
		let mut state = test_support::demo_state();
		let channel = state
			.channels
			.iter()
			.find(|entry| entry.guild.is_some() && entry.supports_text())
			.unwrap()
			.id;
		state.selected = Some(channel);
		let mut view = SearchUi::default();
		view.focus_conversation(channel, &state);
		assert!(view.query.starts_with("in:"));
		assert!(view.query.ends_with(' '));
		assert_eq!(view.wire(&state).unwrap(), format!("in:{channel}"));
		let ctx = egui::Context::default();
		let mut commands = Vec::new();
		for events in [vec![], vec![egui::Event::Text("weather".into())]] {
			ctx.run_ui(
				egui::RawInput {
					focused: true,
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(800.0, 600.0),
					)),
					events,
					..Default::default()
				},
				|ui| {
					view.sync(&ctx, &mut state, &mut commands);
					view.header_input(ui, &mut state, &mut commands);
				},
			)
			.drop_without_applying_deltas();
		}
		assert_eq!(view.wire(&state).unwrap(), format!("in:{channel} weather"));
		assert!(commands.is_empty());
		view.submit(&mut state, &mut commands);
		assert!(
			matches!(&commands[..], [Command::Search { query, .. }] if query == &format!("in:{channel} weather"))
		);
		let request = state.search.as_ref().unwrap().request;
		let query = view.query.clone();
		view.focus_conversation(channel, &state);
		assert_eq!(view.query, query);
		assert_eq!(state.search.as_ref().unwrap().request, request);
	}

	#[test]
	fn numeric_channel_prefill_keeps_its_target_and_separator_after_submission() {
		let mut state = test_support::demo_state();
		let entry = state
			.channels
			.iter_mut()
			.find(|entry| entry.guild.is_some() && entry.supports_text())
			.unwrap();
		entry.name = "123".into();
		let channel = entry.id;
		assert_ne!(channel, Id(123));
		state.selected = Some(channel);
		let mut view = SearchUi::default();
		view.focus_conversation(channel, &state);
		assert_eq!(view.query, "in:123 ");
		assert_eq!(view.wire(&state).unwrap(), format!("in:{channel}"));
		let mut commands = Vec::new();
		view.submit(&mut state, &mut commands);
		assert!(
			matches!(&commands[..], [Command::Search { query, .. }] if query == &format!("in:{channel}"))
		);
		let request = state.search.as_ref().unwrap().request;
		view.focus_conversation(channel, &state);
		assert_eq!(state.search.as_ref().unwrap().request, request);
		let ctx = egui::Context::default();
		for events in [vec![], vec![egui::Event::Text("weather".into())]] {
			ctx.run_ui(
				egui::RawInput {
					focused: true,
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(800.0, 600.0),
					)),
					events,
					..Default::default()
				},
				|ui| view.header_input(ui, &mut state, &mut commands),
			)
			.drop_without_applying_deltas();
		}
		assert_eq!(view.query, "in:123 weather");
		assert_eq!(view.wire(&state).unwrap(), format!("in:{channel} weather"));
	}

	#[test]
	fn remembered_channel_labels_do_not_override_another_guilds_typed_names() {
		let mut state = test_support::demo_state();
		let mut original = state
			.channels
			.iter()
			.find(|entry| entry.guild.is_some() && entry.supports_text())
			.unwrap()
			.clone();
		original.name = "123".into();
		let mut labels = filters::Labels::default();
		labels.remember("channel", "123", original.id);
		let other_old = state
			.channels
			.iter()
			.find(|entry| entry.guild == original.guild && entry.id != original.id)
			.unwrap()
			.id;
		labels.remember("channel", "old-only", other_old);
		let mut selected = original.clone();
		selected.id = Id(800);
		selected.guild = Some(Id(700));
		selected.name = "other".into();
		let mut target = selected.clone();
		target.id = Id(801);
		target.name = "123".into();
		state.selected = Some(selected.id);
		state.channels.push(selected);
		state.channels.push(target);
		let mut guild = state.guilds[0].clone();
		guild.id = Id(700);
		state.guilds.push(guild);
		state
			.permissions
			.replace(test_support::permission_snapshot(&state))
			.unwrap();
		// The old label remains remembered when the user manually types in another guild.
		let mut view = SearchUi {
			labels,
			query: "in:123 weather".into(),
			..Default::default()
		};
		assert_eq!(view.wire(&state).unwrap(), "in:801 weather");
		let mut commands = Vec::new();
		view.submit(&mut state, &mut commands);
		assert!(
			matches!(&commands[..], [Command::Search { query, .. }] if query == "in:801 weather")
		);
		assert!(filters::wire("in:old-only", &state, &view.labels).is_err());
		assert_eq!(
			filters::wire("in:9999", &state, &view.labels).unwrap(),
			"in:9999"
		);
	}

	#[test]
	fn remembered_channel_labels_require_current_text_and_history_access() {
		let mut state = test_support::demo_state();
		let original = state
			.channels
			.iter()
			.find(|entry| entry.guild.is_some() && entry.supports_text())
			.unwrap()
			.clone();
		let mut target = original.clone();
		target.id = Id(801);
		target.name = "123".into();
		state.selected = Some(target.id);
		state.channels.push(target);
		let mut labels = filters::Labels::default();
		labels.remember("channel", "123", original.id);
		for denied_history in [false, true] {
			state
				.channels
				.iter_mut()
				.find(|entry| entry.id == original.id)
				.unwrap()
				.kind = if denied_history { original.kind } else { 4 };
			let mut snapshot = test_support::permission_snapshot(&state);
			if denied_history {
				let channel = snapshot
					.channels
					.iter_mut()
					.find(|entry| entry.id == original.id)
					.unwrap();
				channel.overwrites = Some(vec![model::permissions::Overwrite {
					id: original.guild.unwrap(),
					kind: 0,
					allow: 0,
					deny: model::permissions::READ_MESSAGE_HISTORY,
				}]);
			}
			state.permissions.replace(snapshot).unwrap();
			assert_eq!(filters::wire("in:123", &state, &labels).unwrap(), "in:801");
		}
	}

	#[test]
	fn direct_message_shortcut_keeps_implicit_scope_and_does_not_interrupt_composition() {
		let state = test_support::demo_state();
		let channel = state
			.channels
			.iter()
			.find(|entry| entry.guild.is_none() && entry.kind == 1)
			.unwrap()
			.id;
		let mut view = SearchUi::default();
		view.focus_conversation(channel, &state);
		assert!(view.open && view.focus && view.query.is_empty());
		view.query = "existing draft".into();
		view.composing = true;
		view.focus = false;
		view.focus_conversation(channel, &state);
		assert_eq!(view.query, "existing draft");
		assert!(!view.focus);
	}
	fn run(ui: &mut egui::Ui, view: &mut SearchUi, state: &mut State, commands: &mut Vec<Command>) {
		view.sync(ui.ctx(), state, commands);
		if view.open {
			if !view.pins {
				view.header_input(ui, state, commands);
			}
			view.pane(
				ui,
				state,
				commands,
				&mut crate::avatars::Avatars::default(),
				MediaUi {
					download: &mut crate::attachments::DownloadUi::default(),
					audio: &mut crate::audio::AudioUi::default(),
					video: &mut crate::video::VideoUi::default(),
				},
				&mut crate::profiles::ProfileSession::default(),
			);
		}
	}
	#[test]
	fn pins_reload_is_keyboard_operable_and_close_cancels_at_narrow_width() {
		for dark in [false, true] {
			let mut state = State {
				auth: client_core::auth::AuthState::Authenticated,
				gateway_connected: true,
				selected: Some(Id(1)),
				channels: vec![model::Channel {
					topic: None,
					rate_limit_per_user: 0,
					user_limit: 0,
					id: Id(1),
					guild: None,
					parent_id: None,
					position: 0,
					name: "Synthetic".into(),
					kind: 3,
					recipients: vec![],
					member_list_id: None,
					tags: None,
					message_count: None,
					icon: None,
					last_message: None,
					nsfw: false,
					last_pin_timestamp: None,
				}],
				..State::default()
			};
			let ctx = egui::Context::default();
			ctx.set_visuals(if dark {
				egui::Visuals::dark()
			} else {
				egui::Visuals::light()
			});
			let mut view = SearchUi {
				channel: Some(Id(1)),
				..SearchUi::default()
			};
			assert!(view.toggle(true));
			let mut commands = Vec::new();
			for frame in 0..3 {
				let events = if frame == 2 {
					vec![egui::Event::Key {
						key: egui::Key::Enter,
						physical_key: None,
						pressed: true,
						repeat: false,
						modifiers: egui::Modifiers::NONE,
					}]
				} else {
					vec![]
				};
				let mut output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(420.0, 480.0),
						)),
						events,
						..Default::default()
					},
					|ui| run(ui, &mut view, &mut state, &mut commands),
				);
				assert!(output.platform_output.commands.is_empty());
				output.textures_delta.clear();
				if frame < 2 {
					assert!(commands.is_empty());
				}
			}
			assert_eq!(
				commands
					.iter()
					.filter(|c| matches!(c, Command::Pins { .. }))
					.count(),
				1
			);
			assert!(state.search.as_ref().unwrap().pins);
			let mut output = ctx.run_ui(
				egui::RawInput {
					events: vec![egui::Event::Key {
						key: egui::Key::Escape,
						physical_key: None,
						pressed: true,
						repeat: false,
						modifiers: egui::Modifiers::NONE,
					}],
					..Default::default()
				},
				|ui| run(ui, &mut view, &mut state, &mut commands),
			);
			output.textures_delta.clear();
			assert!(!view.open);
			assert!(state.search.is_none());
			assert!(matches!(commands.last(), Some(Command::CancelSearch)));
			assert!(
				!SearchUi::known_empty_pins(&state, Id(1)),
				"not loaded is not empty"
			);
			state.request_pins().unwrap();
			assert!(
				!SearchUi::known_empty_pins(&state, Id(1)),
				"loading is not empty"
			);
			let page = state.search.as_mut().unwrap();
			page.loading = false;
			page.page = Some(model::SearchPage {
				hits: vec![],
				total: 0,
				partial: false,
				pin_cursor: None,
			});
			assert!(SearchUi::known_empty_pins(&state, Id(1)));
			assert!(!SearchUi::known_empty_pins(&state, Id(2)));
			state
				.search
				.as_mut()
				.unwrap()
				.page
				.as_mut()
				.unwrap()
				.partial = true;
			assert!(
				!SearchUi::known_empty_pins(&state, Id(1)),
				"partial is not empty"
			);
			let cursor = 1_700_000_000_000_000_000i128;
			for (loading, continuation, available, retry, expected) in [
				(false, Some(cursor), true, false, true),
				(false, None, true, true, true),
				(true, Some(cursor), true, false, false),
				(false, None, true, false, false),
				(false, Some(cursor), false, false, false),
			] {
				state.gateway_connected = true;
				state.request_pins().unwrap();
				let page = state.search.as_mut().unwrap();
				page.loading = loading;
				page.pin_before = retry.then_some(cursor);
				page.error = retry.then_some("Synthetic pin request failed");
				page.page = (!retry).then(|| model::SearchPage {
					hits: vec![model::SearchHit {
						id: Id(10),
						channel: Id(1),
						author: model::User {
							member_avatar: None,
							username: None,
							kind: model::AccountKind::Human,
							webhook: false,
							id: Id(7),
							name: "Synthetic".into(),
							avatar: None,
							discriminator: 0,
							primary_guild: None,
							cosmetics: None,
						},
						mentions: vec![],
						excerpt: "Synthetic pinned message".into(),
						attachments: vec![],
						embeds: vec![],
						embeds_suppressed: false,
						forwarded: false,
						reactions: vec![],
						sticker_items: vec![],
						reply_to: None,
						reply_deleted: false,
						reply_preview: None,
					}],
					total: 1,
					partial: continuation.is_some(),
					pin_cursor: continuation,
				});
				state.gateway_connected = available;
				let ctx = egui::Context::default();
				ctx.set_visuals(if dark {
					egui::Visuals::dark()
				} else {
					egui::Visuals::light()
				});
				let mut view = SearchUi {
					channel: Some(Id(1)),
					pins: true,
					open: true,
					focus: true,
					..SearchUi::default()
				};
				let mut commands = Vec::new();
				// Focus starts on Reload; Tab reaches Older (or Retry older) when enabled.
				// Disabled/exhausted states must not submit another pin-page request.
				for key in [None, None, Some(egui::Key::Tab), Some(egui::Key::Enter)] {
					let output = ctx.run_ui(
						egui::RawInput {
							screen_rect: Some(egui::Rect::from_min_size(
								egui::Pos2::ZERO,
								egui::vec2(420.0, 480.0),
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
						|ui| run(ui, &mut view, &mut state, &mut commands),
					);
					assert!(output.platform_output.commands.is_empty());
					output.drop_without_applying_deltas();
				}
				assert_eq!(
					commands
						.iter()
						.filter(|c| matches!(c, Command::Pins { .. }))
						.count(),
					usize::from(expected)
				);
				if expected {
					assert!(
						matches!(commands.last(), Some(Command::Pins { before: Some(value), .. }) if *value == cursor)
					);
					let page = state.search.as_ref().unwrap();
					assert_eq!(page.pin_before, Some(cursor));
					assert!(page.loading && page.page.is_none());
				}
			}
		}
	}
	/// Picking a `from:` user or a `has:` type searches at once, history keeps four searches,
	/// and Oldest asks Discord for the whole result set ascending.
	#[test]
	fn suggestions_search_at_once_history_keeps_four_and_oldest_sorts_on_the_service() {
		let mut state = test_support::demo_state();
		state.auth = client_core::auth::AuthState::Authenticated;
		state.gateway_connected = true;
		state.demo = false;
		let ctx = egui::Context::default();
		let mut view = SearchUi {
			channel: state.selected,
			open: true,
			..SearchUi::default()
		};
		let frame = |view: &mut SearchUi, state: &mut State, enter: bool| {
			let mut commands = Vec::new();
			let mut painted = Vec::new();
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(900.0, 700.0),
					)),
					events: if enter {
						vec![egui::Event::Key {
							key: egui::Key::Enter,
							physical_key: None,
							pressed: true,
							repeat: false,
							modifiers: egui::Modifiers::NONE,
						}]
					} else {
						vec![]
					},
					..Default::default()
				},
				|ui| {
					view.header_input(ui, state, &mut commands);
					view.overlays(
						ui.ctx(),
						state,
						&mut crate::avatars::Avatars::default(),
						&mut commands,
					);
				},
			);
			for shape in &output.shapes {
				if let egui::Shape::Text(text) = &shape.shape
					&& shape
						.clip_rect
						.intersects(egui::Rect::from_min_size(text.pos, text.galley.size()))
				{
					painted.push(text.galley.job.text.clone());
				}
			}
			output.drop_without_applying_deltas();
			(commands, painted)
		};
		let searched = |commands: &[Command]| {
			commands.iter().find_map(|command| match command {
				Command::Search { query, sort, .. } => Some((query.clone(), *sort)),
				_ => None,
			})
		};
		// from: — Enter picks the highlighted person and their messages are requested.
		view.query = "from:".into();
		view.filters_open = true;
		frame(&mut view, &mut state, false);
		let (commands, _) = frame(&mut view, &mut state, true);
		let (query, sort) = searched(&commands).expect("picking a user searches");
		assert!(
			query.starts_with("from:") && sort == model::SearchSort::Newest,
			"{query}"
		);
		// History keeps the ID that was searched, not the name it shows.
		assert_eq!(view.history[0], query.trim());
		// has: — the type list, then an immediate search.
		view.query = "has:".into();
		view.filters_open = true;
		let (_, painted) = frame(&mut view, &mut state, false);
		for value in filters::HAS {
			assert!(painted.iter().any(|text| text == value), "{value} listed");
		}
		assert!(painted.iter().any(|text| text == "Message Contains"));
		let (commands, _) = frame(&mut view, &mut state, true);
		assert_eq!(
			searched(&commands).map(|(q, _)| q),
			Some("has:image".into())
		);
		view.query = "has:not-a-type".into();
		view.filters_open = true;
		frame(&mut view, &mut state, false);
		let (commands, _) = frame(&mut view, &mut state, true);
		assert!(searched(&commands).is_none());
		assert!(view.query_error.is_some() && view.filters_open);
		// History: bounded to MAX_SEARCH_HISTORY (20), deduplicated, newest first.
		view.history.clear();
		for query in ["one", "two", "three", "two", "four", "five"] {
			view.remember(query.into());
		}
		assert_eq!(view.history, ["five", "four", "two", "three", "one"]);
		for idx in 0..25 {
			view.remember(format!("entry-{idx}"));
		}
		assert_eq!(view.history.len(), MAX_SEARCH_HISTORY);
		assert_eq!(view.history[0], "entry-24");
		view.query.clear();
		view.query_error = None;
		view.filters_open = true;
		let (_, painted) = frame(&mut view, &mut state, false);
		assert!(
			painted.iter().any(|text| text == "History"),
			"visible labels: {painted:?}"
		);
		assert!(painted.iter().any(|text| text == "entry-24"));
		assert!(
			painted.iter().any(|text| text == "More filters"),
			"visible labels: {painted:?}"
		);
		// Sort mode is sent to Discord with the search, not applied to one page.
		state.search_sort = model::SearchSort::Oldest;
		let command = state.request_search("synthetic".into(), None).unwrap();
		assert!(matches!(
			command,
			Command::Search {
				sort: model::SearchSort::Oldest,
				..
			}
		));
		let Command::Search { request, .. } = command else {
			unreachable!()
		};
		state.apply_search(
			state.selected.unwrap(),
			request,
			Ok(client_core::search::Outcome::Page(model::SearchPage {
				hits: vec![],
				total: 60,
				partial: false,
				pin_cursor: None,
			})),
		);
		assert!(matches!(
			state.request_search_page(2),
			Some(Command::Search {
				sort: model::SearchSort::Oldest,
				offset: 50,
				..
			})
		));
		state.search_sort = model::SearchSort::Relevant;
		state.search_include_nsfw = true;
		assert!(matches!(
			state.request_search("synthetic".into(), None),
			Some(Command::Search {
				sort: model::SearchSort::Relevant,
				include_nsfw: true,
				..
			})
		));
	}
	#[test]
	fn invalid_queries_show_an_error_and_recover_after_correction() {
		let mut state = test_support::demo_state();
		state.auth = client_core::auth::AuthState::Authenticated;
		state.gateway_connected = true;
		let mut view = SearchUi {
			open: true,
			channel: state.selected,
			query: "before:not-a-date".into(),
			..Default::default()
		};
		let mut commands = Vec::new();
		view.submit(&mut state, &mut commands);
		assert_eq!(
			view.query_error,
			Some("Enter dates as YYYY-MM-DD, after January 1, 2015.")
		);
		assert!(view.filters_open && view.focus);
		assert!(commands.is_empty());
		view.query = "synthetic".into();
		view.submit(&mut state, &mut commands);
		assert!(view.query_error.is_none());
		assert!(matches!(commands.last(), Some(Command::Search { .. })));
	}

	#[test]
	fn keyboard_search_is_explicit_and_ime_commit_does_not_submit() {
		for ime in [false, true] {
			let mut state = State {
				auth: client_core::auth::AuthState::Authenticated,
				gateway_connected: true,
				selected: Some(Id(1)),
				..State::default()
			};
			state.channels.push(model::Channel {
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				id: Id(1),
				guild: None,
				parent_id: None,
				position: 0,
				name: "Synthetic".into(),
				kind: 1,
				recipients: vec![],
				member_list_id: None,
				tags: None,
				message_count: None,
				icon: None,
				last_message: None,
				nsfw: false,
				last_pin_timestamp: None,
			});
			let ctx = egui::Context::default();
			let mut view = SearchUi {
				channel: Some(Id(1)),
				open: true,
				focus: true,
				query: "synthetic".into(),
				..SearchUi::default()
			};
			let mut commands = Vec::new();
			for frame in 0..3 {
				let mut events = Vec::new();
				if frame == 2 {
					if ime {
						events.push(egui::Event::Ime(egui::ImeEvent::Commit("語".into())));
					}
					events.push(egui::Event::Key {
						key: egui::Key::Enter,
						physical_key: None,
						pressed: true,
						repeat: false,
						modifiers: egui::Modifiers::NONE,
					});
				}
				let mut output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(640.0, 480.0),
						)),
						events,
						..Default::default()
					},
					|ui| run(ui, &mut view, &mut state, &mut commands),
				);
				assert!(output.platform_output.commands.is_empty());
				output.textures_delta.clear();
				if frame < 2 {
					assert!(commands.is_empty());
				}
			}
			assert_eq!(
				commands
					.iter()
					.filter(|c| matches!(c, Command::Search { .. }))
					.count(),
				usize::from(!ime)
			);
			view.open = false;
			let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
				run(ui, &mut view, &mut state, &mut commands)
			});
			output.textures_delta.clear();
			assert!(state.search.is_none());
		}
	}
	#[test]
	fn search_results_resolve_payload_mentions_and_queue_unknown_channels() {
		let channel = model::Channel {
			topic: None,
			rate_limit_per_user: 0,
			user_limit: 0,
			id: Id(1),
			guild: Some(Id(10)),
			parent_id: None,
			position: 0,
			name: "Synthetic".into(),
			kind: 0,
			recipients: vec![],
			member_list_id: None,
			tags: None,
			message_count: None,
			icon: None,
			last_message: None,
			nsfw: false,
			last_pin_timestamp: None,
		};
		let user = model::User {
			member_avatar: None,
			username: None,
			kind: model::AccountKind::Human,
			webhook: false,
			id: Id(42),
			name: "Mentioned".into(),
			avatar: None,
			discriminator: 0,
			primary_guild: None,
			cosmetics: None,
		};
		let state = State {
			demo: true,
			channels: vec![channel],
			..State::default()
		};
		let mut hit = model::SearchHit {
			id: Id(1 << 22),
			channel: Id(1),
			author: user.clone(),
			mentions: vec![user],
			excerpt: "Hello <@42> in <#99> https://example.com/source".into(),
			attachments: vec![],
			embeds: vec![model::Embed {
				url: Some("https://example.com/source".into()),
				..model::Embed::default()
			}],
			embeds_suppressed: false,
			forwarded: false,
			reactions: vec![],
			sticker_items: vec![],
			reply_to: None,
			reply_deleted: false,
			reply_preview: None,
		};
		let ctx = egui::Context::default();
		let mut view = SearchUi {
			pins: true,
			..SearchUi::default()
		};
		let mut render = |hit: &model::SearchHit| {
			let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 540.0));
			let mut output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(screen),
					..Default::default()
				},
				|ui| {
					view.result_card(
						ui,
						&state,
						hit,
						"",
						&mut crate::avatars::Avatars::default(),
						&mut MediaUi {
							download: &mut crate::attachments::DownloadUi::default(),
							audio: &mut crate::audio::AudioUi::default(),
							video: &mut crate::video::VideoUi::default(),
						},
						&mut crate::profiles::ProfileSession::default(),
						&mut None,
						None,
					);
				},
			);
			let mut labels = Vec::new();
			for shape in &output.shapes {
				let mut text = Vec::new();
				crate::test_ui::visual_text(&shape.shape, &mut text);
				labels.extend(text.into_iter().filter_map(|(text, rect)| {
					(screen.intersects(rect) && shape.clip_rect.intersects(rect)).then_some(text)
				}));
			}
			output.textures_delta.clear();
			labels.concat()
		};
		let text = render(&hit);
		assert!(text.contains("@Mentioned"), "rendered text: {text}");
		assert!(!text.contains("@42"), "rendered text: {text}");
		assert!(
			text.contains("https://example.com/source"),
			"rendered text: {text}"
		);
		assert!(
			!text.contains(&crate::i18n::translate("embeds-link-open-link")),
			"a source already visible in the search excerpt must not gain a duplicate action: {text}"
		);
		hit.excerpt = "Hello <@42> in <#99>".into();
		let text = render(&hit);
		assert!(
			text.contains(&crate::i18n::translate("embeds-link-open-link")),
			"a changed search excerpt without the source must restore its action: {text}"
		);
		assert_eq!(view.channel_reference_load, Some(Id(99)));
	}

	#[test]
	fn search_embed_click_opens_local_embed_viewer_and_keeps_context_menu_open() {
		let mut state = test_support::chat_demo_state();
		let channel = state.selected.unwrap();
		let media = model::EmbedMedia {
			url: Some("https://cdn.discordapp.com/attachments/1/2/search-photo.png".into()),
			width: 320,
			height: 200,
			..Default::default()
		};
		let hit_id = Id(9_999_999 << 22);
		let make_hit = || model::SearchHit {
			id: hit_id,
			channel,
			author: test_support::message(1, channel).author,
			mentions: vec![],
			excerpt: "Pinned item".into(),
			attachments: vec![],
			embeds: vec![model::Embed {
				kind: "image".into(),
				url: Some("https://example.org/pinned".into()),
				image: Some(media.clone()),
				..Default::default()
			}],
			embeds_suppressed: false,
			forwarded: true,
			reactions: vec![],
			sticker_items: vec![],
			reply_to: None,
			reply_deleted: false,
			reply_preview: None,
		};
		let hit = make_hit();
		state.search = Some(client_core::search::SearchView {
			pins: true,
			channel,
			guild: None,
			query: String::new(),
			before: None,
			sort: model::SearchSort::Newest,
			include_nsfw: false,
			offset: 0,
			total: Some(1),
			pin_before: None,
			request: 1,
			loading: false,
			error: None,
			page: Some(model::SearchPage {
				hits: vec![make_hit()],
				total: 1,
				partial: false,
				pin_cursor: None,
			}),
			changed: false,
			mutations: Vec::new(),
		});
		let owner = crate::message_menu::Owner {
			generation: state.generation,
			channel,
			message: hit_id,
		};
		assert!(
			crate::message_menu::valid_owner(&state, owner),
			"open Search/Pins hit must be recognized as a valid context-menu owner"
		);

		let ctx = egui::Context::default();
		let mut view = SearchUi {
			open: true,
			pins: true,
			..SearchUi::default()
		};
		let mut avatars = crate::avatars::Avatars::default();
		let mut download = crate::attachments::DownloadUi::default();
		let mut audio = crate::audio::AudioUi::default();
		let mut video = crate::video::VideoUi::default();
		let mut profile = crate::profiles::ProfileSession::default();
		let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420.0, 640.0));
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(screen),
				..Default::default()
			},
			|ui| {
				view.result_card(
					ui,
					&state,
					&hit,
					"",
					&mut avatars,
					&mut MediaUi {
						download: &mut download,
						audio: &mut audio,
						video: &mut video,
					},
					&mut profile,
					&mut None,
					None,
				);
				download.view_embed(hit.id, &media);
				view.viewer(ui, &state, &mut avatars, &mut download);
			},
		);
		let mut labels = Vec::new();
		for shape in &output.shapes {
			crate::test_ui::visual_text(&shape.shape, &mut labels);
		}
		output.drop_without_applying_deltas();
		let joined: String = labels.iter().map(|(t, _)| t.as_str()).collect();
		assert!(
			joined.contains(&crate::i18n::translate("search-result-forwarded")),
			"forwarded hit must display Forwarded indicator: {joined}"
		);
		assert!(
			view.embed_viewing.is_some(),
			"SearchUi must open embed lightbox locally for hits outside state.timeline"
		);
		assert!(download.embed_view_request.is_none());
	}

	#[test]
	fn unread_pins_indicator_tracks_last_pin_timestamp_and_bounds_entries() {
		let mut state = test_support::demo_state();
		let channel_id = state.selected.unwrap();
		let mut ui = crate::MessagingUi::default();

		// No last_pin_timestamp means no unread pins indicator.
		state
			.channels
			.iter_mut()
			.find(|c| c.id == channel_id)
			.unwrap()
			.last_pin_timestamp = None;
		assert!(!ui.has_unread_pins(state.channel(channel_id).unwrap()));

		// A channel with a pin timestamp newer than viewed shows unread pins.
		let pin_ts_ns = 1_750_000_000_000_000_000i128;
		state
			.channels
			.iter_mut()
			.find(|c| c.id == channel_id)
			.unwrap()
			.last_pin_timestamp = Some(pin_ts_ns);
		assert!(ui.has_unread_pins(state.channel(channel_id).unwrap()));

		// Marking pins viewed clears the indicator and marks persistence dirty.
		ui.mark_pins_viewed(channel_id, &state);
		assert!(ui.take_pins_viewed_dirty());
		assert!(!ui.has_unread_pins(state.channel(channel_id).unwrap()));

		// A newer pin later re-triggers the indicator.
		let newer_ns = (ui.pins_viewed_entries()[0].1 as i128 + 10_000) * 1_000_000;
		state
			.channels
			.iter_mut()
			.find(|c| c.id == channel_id)
			.unwrap()
			.last_pin_timestamp = Some(newer_ns);
		assert!(ui.has_unread_pins(state.channel(channel_id).unwrap()));

		// Persisted entries stay strictly bounded to 128 channels.
		ui.set_pins_viewed_at((1..=200u64).map(|i| (i, i as i64 * 1000)).collect());
		assert_eq!(ui.pins_viewed_entries().len(), 128);
	}

	#[test]
	fn card_rects_and_spoilers_stay_bounded_and_clear_on_page_and_close() {
		let ctx = egui::Context::default();
		let mut state = test_support::demo_state();
		let channel = state.selected.unwrap();
		state.request_search("secret".into(), None).unwrap();
		let request = state.search.as_ref().unwrap().request;
		let make_hit = || model::SearchHit {
			id: Id(901),
			channel,
			author: test_support::message(901, channel).author,
			mentions: vec![],
			excerpt: "||hidden secret||".into(),
			attachments: vec![],
			embeds: vec![],
			embeds_suppressed: false,
			forwarded: false,
			reactions: vec![],
			sticker_items: vec![],
			reply_to: None,
			reply_deleted: false,
			reply_preview: None,
		};
		let hit = make_hit();
		state.apply_search(
			channel,
			request,
			Ok(client_core::search::Outcome::Page(model::SearchPage {
				hits: vec![make_hit()],
				total: 50,
				partial: false,
				pin_cursor: None,
			})),
		);
		let mut view = SearchUi {
			open: true,
			channel: Some(channel),
			..SearchUi::default()
		};
		let mut commands = Vec::new();
		let mut avatars = crate::avatars::Avatars::default();
		let mut download = crate::attachments::DownloadUi::default();
		let mut audio = crate::audio::AudioUi::default();
		let mut video = crate::video::VideoUi::default();
		let mut profile = crate::profiles::ProfileSession::default();
		let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420.0, 640.0));
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(screen),
				..Default::default()
			},
			|ui| {
				view.sync(ui.ctx(), &mut state, &mut commands);
				view.result_card(
					ui,
					&state,
					&hit,
					"secret",
					&mut avatars,
					&mut MediaUi {
						download: &mut download,
						audio: &mut audio,
						video: &mut video,
					},
					&mut profile,
					&mut None,
					None,
				);
			},
		);
		output.drop_without_applying_deltas();
		let key = (state.generation, channel, hit.id);
		assert!(view.card_rects.contains_key(&key));
		view.revealed_spoilers
			.insert(key, (excerpt_hash(&hit.excerpt), 1));
		// Changing search page clears previous-page card rects and spoiler masks.
		state.request_search_page(1).unwrap();
		view.sync(&ctx, &mut state, &mut commands);
		assert!(view.card_rects.is_empty());
		assert!(view.revealed_spoilers.is_empty());

		// Closing search also clears any retained card rects and spoiler masks.
		view.card_rects.insert(key, (1, screen));
		view.revealed_spoilers
			.insert(key, (excerpt_hash(&hit.excerpt), 1));
		view.open = false;
		view.sync(&ctx, &mut state, &mut commands);
		assert!(view.card_rects.is_empty());
		assert!(view.revealed_spoilers.is_empty());
		assert!(view.results_scope.is_none());
	}
}
