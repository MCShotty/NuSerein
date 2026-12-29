use crate::{MessagingUi, design, dialog, i18n, icons};
use client_core::{Command, State, inbox::Action};
use model::Id;

/// Preferred popover width; narrow windows clamp it through `design::clamped_popup_width`.
const POPOVER_WIDTH: f32 = 520.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tab {
	#[default]
	Unread,
	Mentions,
	Saved,
}
impl Tab {
	const ALL: [Tab; 3] = [Tab::Unread, Tab::Mentions, Tab::Saved];
}
const MAX_INBOX_REVEALED_SPOILERS: usize = 128;

pub(super) struct Controls {
	restricted: crate::restricted::Visibility,
	pub tab: Tab,
	/// The Inbox icon reopens this tab; Bookmarks (`Tab::Saved`) has its own icon.
	pub last_inbox_tab: Tab,
	filter: String,
	include_muted: bool,
	guild_only: bool,
	mentions_everyone: bool,
	mentions_roles: bool,
	expanded_unread: Vec<Id>,
	formats: crate::markdown::FormatCache,
	revealed_spoilers: std::collections::BTreeSet<Id>,
	generation: Option<u64>,
	reminder: Option<ReminderDraft>,
}

impl Default for Controls {
	fn default() -> Self {
		Self {
			restricted: Default::default(),
			tab: Tab::default(),
			last_inbox_tab: Tab::default(),
			filter: String::new(),
			include_muted: false,
			guild_only: false,
			mentions_everyone: true,
			mentions_roles: true,
			expanded_unread: Vec::new(),
			formats: Default::default(),
			revealed_spoilers: Default::default(),
			generation: None,
			reminder: None,
		}
	}
}
struct ReminderDraft {
	popup: egui::Id,
	custom: String,
}
impl Controls {
	fn mentions_filter(&self, current_guild: Option<Id>) -> client_core::inbox::MentionsFilter {
		client_core::inbox::MentionsFilter {
			roles: self.mentions_roles,
			everyone: self.mentions_everyone,
			guild: self.guild_only.then_some(current_guild).flatten(),
		}
	}
	fn reminder_picker(
		&mut self,
		ui: &mut egui::Ui,
		(channel, message): (Id, Id),
		has_due: bool,
		enabled: bool,
		action: &mut Option<Action>,
	) -> bool {
		let trigger = ui
			.push_id((channel, message), |ui| {
				design::compact_button_enabled(
					ui,
					enabled,
					&i18n::translate("inbox-remind"),
					design::ButtonKind::Outline,
				)
			})
			.inner;
		let ctx = ui.ctx();
		let popup = egui::Popup::default_response_id(&trigger);
		let was_open = egui::Popup::is_id_open(ctx, popup);
		let escape = was_open && ctx.input(|input| input.key_pressed(egui::Key::Escape));
		if !trigger.enabled() {
			egui::Popup::close_id(ctx, popup);
		} else {
			egui::Popup::from_toggle_button_response(&trigger)
				.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
				.show(|ui| {
					let now_utc = time::OffsetDateTime::now_utc();
					if self
						.reminder
						.as_ref()
						.is_none_or(|draft| draft.popup != popup)
					{
						self.close_reminder(ui.ctx());
						let default_at =
							crate::local_time::local(now_utc + time::Duration::hours(1));
						self.reminder = Some(ReminderDraft {
							popup,
							custom: format!(
								"{:04}-{:02}-{:02} {:02}:{:02}",
								default_at.year(),
								u8::from(default_at.month()),
								default_at.day(),
								default_at.hour(),
								default_at.minute(),
							),
						});
					}
					let draft = self.reminder.as_mut().expect("open reminder draft");
					let now = now_utc.unix_timestamp_nanos();
					let mut due = None;
					for (seconds, label) in [
						(3600, "inbox-in-hour"),
						(86400, "inbox-in-day"),
						(604800, "inbox-in-week"),
					] {
						if design::button(ui, &i18n::translate(label), design::ButtonKind::Neutral)
							.clicked()
						{
							due = Some(Some(now + seconds * 1_000_000_000));
						}
					}
					ui.separator();
					let label = ui.label(i18n::translate("inbox-custom-reminder"));
					let input = ui
						.add(
							egui::TextEdit::singleline(&mut draft.custom)
								.id(popup.with("custom"))
								.desired_width(
									(ui.ctx().content_rect().width() - 20.0).clamp(1.0, 180.0),
								)
								.char_limit(16)
								.hint_text(i18n::translate("inbox-custom-reminder-hint")),
						)
						.labelled_by(label.id);
					if !was_open && trigger.clicked() {
						input.request_focus();
					}
					let at = custom_reminder(&draft.custom, now);
					if ui
						.add_enabled_ui(at.is_some(), |ui| {
							design::button(
								ui,
								&i18n::translate("inbox-set-reminder"),
								design::ButtonKind::Primary,
							)
						})
						.inner
						.clicked()
					{
						due = at.map(Some);
					}
					if has_due
						&& design::button(
							ui,
							&i18n::translate("inbox-clear-reminder"),
							design::ButtonKind::Neutral,
						)
						.clicked()
					{
						due = Some(None);
					}
					if let Some(due_at) = due {
						*action = Some(Action::Save {
							channel,
							message,
							due_at,
						});
						trigger.request_focus();
						ui.close();
					}
				});
		}
		let open = egui::Popup::is_id_open(ctx, popup);
		if !open
			&& self
				.reminder
				.as_ref()
				.is_some_and(|draft| draft.popup == popup)
		{
			self.reminder = None;
			if escape && trigger.enabled() {
				trigger.request_focus();
			}
		}
		open
	}
	fn close_reminder(&mut self, ctx: &egui::Context) {
		if let Some(draft) = self.reminder.take() {
			egui::Popup::close_id(ctx, draft.popup);
		}
	}
	fn loaded(&self, state: &State) -> bool {
		match self.tab {
			Tab::Unread => true,
			Tab::Mentions => state.inbox.loaded,
			Tab::Saved => state.inbox.saved_loaded,
		}
	}
	fn allows(&self, state: &State, channel: &model::Channel, guild: Option<Id>) -> bool {
		state.can_read_history(channel.id)
			&& (!self.guild_only || channel.guild == guild)
			&& (self.include_muted
				|| !if channel.guild.is_some() {
					state.muted_for_guild_rail(channel)
				} else {
					state.dm_muted(channel.id) == Some(true)
				}) && (self.filter.is_empty()
			|| channel
				.name
				.to_lowercase()
				.contains(&self.filter.to_lowercase())
			|| channel
				.guild
				.and_then(|id| state.guild(id))
				.is_some_and(|row| {
					row.name
						.to_lowercase()
						.contains(&self.filter.to_lowercase())
				}))
	}
}
fn custom_reminder(value: &str, now: i128) -> Option<i128> {
	if value.len() != 16 {
		return None;
	}
	let format =
		time::format_description::parse_borrowed::<2>("[year]-[month]-[day] [hour]:[minute]")
			.ok()?;
	let _ = time::PrimitiveDateTime::parse(value, &format).ok()?;
	let candidates = crate::local_time::wall_time(value);
	let [at] = candidates.as_slice() else {
		return None;
	};
	let at = at.unix_timestamp_nanos();
	(at > now && at - now <= 366 * 86400 * 1_000_000_000_i128).then_some(at)
}

#[allow(clippy::too_many_arguments)]
fn preview(
	ui: &mut egui::Ui,
	state: &State,
	controls: &mut Controls,
	avatars: &mut crate::avatars::Avatars,
	profile: &mut crate::profiles::ProfileSession,
	opening: &mut Option<String>,
	channel_ref: &mut Option<Id>,
	message: &model::Message,
) {
	if !controls
		.restricted
		.show(ui, state, crate::restricted::Key::message(message))
	{
		return;
	}
	let colors = design::palette(ui);
	let mentions_me = message.mention_everyone
		|| state
			.user
			.as_ref()
			.is_some_and(|me| message.mentions.iter().any(|u| u.id == me.id));
	let author_name = if message.author.webhook {
		&message.author.name
	} else {
		state
			.member_nickname(message.channel, message.author.id)
			.flatten()
			.unwrap_or_else(|| state.user_display_name(&message.author))
	};
	let frame = egui::Frame::new()
		.fill(if mentions_me {
			colors.accent.gamma_multiply(0.08)
		} else {
			colors.base
		})
		.stroke(egui::Stroke::new(
			1.0,
			if mentions_me {
				colors.accent.gamma_multiply(0.45)
			} else {
				colors.border
			},
		))
		.corner_radius(8)
		.inner_margin(egui::Margin::symmetric(10, 8));
	frame.show(ui, |ui| {
		ui.set_width(ui.available_width());
		ui.horizontal_top(|ui| {
			ui.spacing_mut().item_spacing.x = 8.0;
			avatars.show_plain(ui, &message.author, 28.0, state.demo);
			ui.vertical(|ui| {
				ui.set_width(ui.available_width());
				ui.spacing_mut().item_spacing.y = 3.0;
				ui.horizontal_wrapped(|ui| {
					ui.spacing_mut().item_spacing.x = 6.0;
					crate::account_badge::name(
						ui,
						&message.author,
						author_name,
						13.5,
						(
							colors.text_strong,
							state.forum_author_colors(
								message.channel,
								message.author.id,
								message.author.webhook,
								&message.author_roles,
							),
							colors.base,
						),
						egui::Sense::hover(),
						0.0,
					);
					if message.id.0 >= (1 << 22) {
						let seconds = ((message.id.0 >> 22) + 1_420_070_400_000) / 1000;
						if let Ok(utc) = time::OffsetDateTime::from_unix_timestamp(seconds as i64) {
							ui.label(
								egui::RichText::new(crate::local_time::calendar(utc))
									.size(11.0)
									.color(colors.muted),
							);
						}
					}
				});

				let has_media_spoilers = crate::embeds::has_media_spoilers(message);
				let media_revealed = controls.revealed_spoilers.contains(&message.id);
				let spoiler_id = ui.scope_id().with(("inbox-spoilers", message.id));
				let mut revealed_mask =
					ui.data(|data| data.get_temp::<u32>(spoiler_id).unwrap_or(0));

				if !message.content.is_empty() {
					let mut surface = crate::select::Surface::new(ui, "inbox-card");
					let source = crate::mentions::MentionSource {
						state,
						channel: message.channel,
					};
					let formatted = controls.formats.get(message.id, &message.content);
					formatted.show_search(
						ui,
						opening,
						&message.mentions,
						Some(&source),
						profile,
						(
							&state.channels,
							channel_ref,
							&state.guilds,
							crate::mentions::known_roles(state, message.channel),
						),
						(avatars, state.demo, &mut revealed_mask),
						&mut surface,
						"",
						crate::design::MessageCardSurface::Opaque,
					);
					surface.finish(ui);
				}
				if revealed_mask != 0 {
					ui.data_mut(|data| data.insert_temp(spoiler_id, revealed_mask));
				}

				if !message.attachments.is_empty()
					|| !message.embeds.is_empty()
					|| !message.sticker_items.is_empty()
				{
					ui.horizontal_wrapped(|ui| {
						ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
						if has_media_spoilers && !media_revealed {
							if ui
								.small_button(i18n::translate("inbox-reveal-spoiler"))
								.clicked()
							{
								if controls.revealed_spoilers.len() >= MAX_INBOX_REVEALED_SPOILERS {
									controls.revealed_spoilers.pop_first();
								}
								controls.revealed_spoilers.insert(message.id);
							}
						} else {
							if has_media_spoilers
								&& ui
									.small_button(i18n::translate("inbox-hide-spoiler"))
									.clicked()
							{
								controls.revealed_spoilers.remove(&message.id);
							}
							for attachment in message.attachments.iter().take(4) {
								let icon = if attachment
									.content_type
									.as_deref()
									.is_some_and(|t| t.starts_with("image/"))
								{
									icons::Icon::Image
								} else if attachment
									.content_type
									.as_deref()
									.is_some_and(|t| t.starts_with("video/"))
								{
									icons::Icon::Video
								} else {
									icons::Icon::Attach
								};
								summary_chip(ui, icon, &attachment.filename);
							}
							if message.attachments.len() > 4 {
								summary_chip(
									ui,
									icons::Icon::Attach,
									&format!("+{}", message.attachments.len() - 4),
								);
							}
							for embed in message.embeds.iter().take(2) {
								let label = embed
									.title
									.as_deref()
									.or(embed
										.provider
										.as_ref()
										.map(|provider| provider.name.as_str()))
									.unwrap_or("Embed");
								summary_chip(ui, icons::Icon::FileText, label);
							}
							for sticker in message.sticker_items.iter().take(2) {
								summary_chip(ui, icons::Icon::Smile, &sticker.name);
							}
						}
					});
				}
			});
		});
	});
}

fn summary_chip(ui: &mut egui::Ui, icon: icons::Icon, label: &str) {
	let colors = design::palette(ui);
	egui::Frame::new()
		.fill(colors.raised)
		.stroke(egui::Stroke::new(1.0, colors.border))
		.corner_radius(6)
		.inner_margin(egui::Margin::symmetric(6, 2))
		.show(ui, |ui| {
			ui.horizontal(|ui| {
				ui.spacing_mut().item_spacing.x = 4.0;
				icons::inline(ui, icon, 12.0, colors.muted);
				let short: String = label.chars().take(36).collect();
				let display = if short.len() < label.len() {
					format!("{short}…")
				} else {
					short
				};
				ui.label(egui::RichText::new(display).size(11.5).color(colors.text));
			});
		});
}

impl MessagingUi {
	/// Whether the popover is open on the surface an icon represents: Bookmarks is the
	/// Saved tab, Inbox is every other tab.
	pub(super) fn inbox_surface_active(&self, bookmarks: bool) -> bool {
		self.inbox_open && (self.inbox_controls.tab == Tab::Saved) == bookmarks
	}

	/// Opens the Inbox on its last non-Bookmarks tab, or Bookmarks directly, and requests
	/// that tab's page the same way the in-popover tab switch does.
	pub(super) fn open_inbox_surface(
		&mut self,
		state: &mut State,
		commands: &mut Vec<Command>,
		bookmarks: bool,
	) {
		let tab = if bookmarks {
			Tab::Saved
		} else {
			self.inbox_controls.last_inbox_tab
		};
		if self.inbox_open && self.inbox_controls.tab == tab {
			return;
		}
		self.inbox_controls.tab = tab;
		self.inbox_open = true;
		commands.push(state.clear_mentions());
		let command = match tab {
			Tab::Unread => None,
			Tab::Mentions => {
				let filter = self.inbox_controls.mentions_filter(self.guild);
				state.request_mentions_filtered(None, filter)
			}
			Tab::Saved => state.request_inbox_action(Action::Saved),
		};
		commands.extend(command);
	}

	pub(super) fn close_inbox_surface(&mut self, state: &mut State, commands: &mut Vec<Command>) {
		if self.inbox_open {
			self.inbox_open = false;
			self.inbox_opened_at = None;
			self.inbox_controls.expanded_unread.clear();
			self.inbox_controls.revealed_spoilers.clear();
			self.inbox_controls.formats.retain(|_| false);
			commands.push(state.clear_mentions());
		}
	}

	/// An icon closes its own open surface and otherwise opens (or switches to) it.
	pub(super) fn toggle_inbox_surface(
		&mut self,
		state: &mut State,
		commands: &mut Vec<Command>,
		bookmarks: bool,
	) {
		if self.inbox_surface_active(bookmarks) {
			self.close_inbox_surface(state, commands);
		} else {
			self.open_inbox_surface(state, commands, bookmarks);
		}
	}

	#[cfg(feature = "demo")]
	pub fn preview_inbox(&mut self, state: &mut State, bookmarks: bool) {
		let mut commands = Vec::new();
		self.open_inbox_surface(state, &mut commands, bookmarks);
		state.inbox.loading = false;
		if bookmarks {
			state.inbox.saved_loaded = true;
			if state.inbox.saved.is_empty() {
				let channel = state.selected.unwrap_or(Id(20));
				state.inbox.saved = state
					.timeline
					.iter()
					.rev()
					.take(2)
					.cloned()
					.map(|body| model::inbox::SavedMessage {
						channel,
						message: body.id,
						guild: state.channel(channel).and_then(|c| c.guild),
						due_at: None,
						body: Some(body),
					})
					.collect();
			}
		} else {
			state.inbox.loaded = true;
		}
	}

	pub(super) fn mentions_inbox(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		// Icons repaint their rects every frame they are visible; stale rects never anchor.
		let triggers = std::mem::take(&mut self.inbox_icons);
		if !self.inbox_open {
			self.inbox_controls.close_reminder(ctx);
			self.inbox_controls.restricted = Default::default();
			self.inbox_controls.expanded_unread.clear();
			self.inbox_controls.revealed_spoilers.clear();
			self.inbox_controls.formats.retain(|_| false);
			self.inbox_opened_at = None;
			return;
		}
		self.inbox_controls.restricted.sync(state, |id| {
			state
				.inbox
				.messages
				.iter()
				.find(|message| message.id == id)
				.or_else(|| {
					state
						.inbox
						.saved
						.iter()
						.filter_map(|saved| saved.body.as_ref())
						.find(|message| message.id == id)
				})
				.or_else(|| {
					state
						.inbox
						.unread_previews
						.values()
						.flat_map(|preview| preview.messages.iter())
						.find(|message| message.id == id)
				})
				.map(crate::restricted::Key::message)
		});
		self.inbox_controls.formats.retain(|id| {
			state.inbox.messages.iter().any(|m| m.id == id)
				|| state
					.inbox
					.saved
					.iter()
					.any(|s| s.body.as_ref().is_some_and(|m| m.id == id))
				|| state
					.inbox
					.unread_previews
					.values()
					.any(|p| p.messages.iter().any(|m| m.id == id))
		});
		if self.inbox_controls.generation != Some(state.generation) {
			self.inbox_controls.close_reminder(ctx);
			self.inbox_controls = Controls {
				generation: Some(state.generation),
				tab: self.inbox_controls.tab,
				last_inbox_tab: self.inbox_controls.last_inbox_tab,
				..Default::default()
			};
		}
		// A closed panel can outlive its accepted write. Load the requested tab once
		// that write settles; failed reads wait for an explicit retry.
		if !state.inbox.loading && state.inbox.error.is_none() {
			let command = match self.inbox_controls.tab {
				Tab::Mentions if !state.inbox.loaded => {
					let filter = self.inbox_controls.mentions_filter(self.guild);
					state.request_mentions_filtered(None, filter)
				}
				Tab::Saved if !state.inbox.saved_loaded => {
					state.request_inbox_action(Action::Saved)
				}
				_ => None,
			};
			commands.extend(command);
		}
		let mut load: Option<(Option<Id>, client_core::inbox::MentionsFilter)> = None;
		let mut preview_request: Option<Id> = None;
		let mut action = None;
		let mut open = None;
		let mut mark_read = None;
		let mut mark_page = None;
		let mut changed_tab = false;
		let mut reminder_open = false;
		let mut opening_link: Option<String> = None;
		let mut channel_ref: Option<Id> = None;
		// An open reminder picker owns Escape and outside clicks until it closes.
		let reminder_was_open = self.inbox_controls.reminder.is_some();
		let escape = !reminder_was_open
			&& !egui::Popup::is_any_open(ctx)
			&& ctx.memory(|memory| memory.top_modal_layer().is_none())
			&& ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
		// The popover hangs right-aligned under whichever icons painted this frame; the last
		// known anchor (or the content area's top-right corner) stands in otherwise.
		if let Some(anchor) = triggers
			.iter()
			.flatten()
			.map(|(rect, _)| *rect)
			.reduce(|a, b| a.union(b))
		{
			self.inbox_anchor = Some(anchor);
		}
		let screen = ctx.content_rect();
		let anchor = self
			.inbox_anchor
			.filter(|rect| screen.intersects(*rect))
			.unwrap_or_else(|| {
				egui::Rect::from_min_size(
					egui::pos2(screen.right() - 16.0, screen.top() + 40.0),
					egui::Vec2::ZERO,
				)
			});
		let width = design::clamped_popup_width(ctx, POPOVER_WIDTH);
		let left = (anchor.right() - width)
			.min(screen.right() - 16.0 - width)
			.max(screen.left() + 16.0);
		let top = anchor.bottom() + 6.0;
		let height = (screen.height() * 0.7)
			.min(screen.bottom() - top - 12.0)
			.max(160.0);
		let (now, focused, any_click, pointer) = ctx.input(|input| {
			(
				input.time,
				input.focused,
				input.pointer.any_click(),
				input.pointer.interact_pos(),
			)
		});
		let just_opened = self.inbox_opened_at.is_none();
		self.inbox_opened_at.get_or_insert(now);
		let _ = focused;
		// A click on an enabled icon is that icon's own toggle, not an outside click.
		let clicked_trigger = any_click
			&& pointer.is_some_and(|pos| {
				triggers
					.iter()
					.flatten()
					.any(|(rect, enabled)| *enabled && rect.contains(pos))
			});
		let area = egui::Area::new(egui::Id::unique("mentions-inbox"))
			.kind(egui::UiKind::Popup)
			.order(egui::Order::Foreground)
			.fixed_pos(egui::pos2(left, top))
			.constrain(true)
			.fade_in(false)
			.show(ctx, |ui| {
				egui::Frame::popup(ui.style())
					.inner_margin(14)
					.corner_radius(design::RADIUS_OVERLAY)
					.show(ui, |ui| {
						ui.set_width((width - 28.0).max(1.0));
						ui.set_max_height((height - 28.0).max(1.0));
						let colors = design::palette(ui);
						let saved = self.inbox_controls.tab == Tab::Saved;
						ui.horizontal(|ui| {
							ui.spacing_mut().item_spacing.x = 8.0;
							icons::inline(
								ui,
								if saved {
									icons::Icon::Bookmark
								} else {
									icons::Icon::Inbox
								},
								20.0,
								colors.muted,
							);
							ui.add(
								egui::Label::new(
									design::semibold(
										ui,
										i18n::translate(if saved {
											"inbox-saved"
										} else {
											"inbox-title"
										}),
										design::FONT_TITLE,
									)
									.color(colors.text_strong),
								)
								.selectable(false),
							)
							.on_hover_text(i18n::translate("inbox-description"));
						});
						ui.add_space(6.0);
						let selected = Tab::ALL
							.iter()
							.position(|tab| *tab == self.inbox_controls.tab)
							.unwrap_or(0);
						if let Some(index) = design::tab_bar(
							ui,
							"inbox-tabs",
							&["inbox-unread", "inbox-mentions", "inbox-saved"],
							&[],
							selected,
						) && index != selected && let Some(&tab) = Tab::ALL.get(index)
						{
							self.inbox_controls.tab = tab;
							if tab != Tab::Saved {
								self.inbox_controls.last_inbox_tab = tab;
							}
							changed_tab = true;
						}
						ui.add_space(8.0);
						let prev_mentions_filter = self.inbox_controls.mentions_filter(self.guild);
						let filter_count = usize::from(self.inbox_controls.include_muted)
							+ usize::from(self.inbox_controls.guild_only)
							+ usize::from(
								self.inbox_controls.tab == Tab::Mentions
									&& !self.inbox_controls.mentions_everyone,
							) + usize::from(
							self.inbox_controls.tab == Tab::Mentions
								&& !self.inbox_controls.mentions_roles,
						);
						ui.allocate_ui_with_layout(
							egui::vec2(ui.available_width(), design::ROW_HEIGHT),
							egui::Layout::right_to_left(egui::Align::Center),
							|ui| {
								ui.spacing_mut().item_spacing.x = 6.0;
								let filter_label = if filter_count > 0 {
									i18n::translate_args(
										"search-pane-filter-count",
										&[("count", &filter_count.to_string())],
									)
								} else {
									i18n::translate("search-overlays-filters")
								};
								let trigger = design::compact_button(
									ui,
									&filter_label,
									design::ButtonKind::Outline,
								);
								egui::Popup::menu(&trigger).show(|ui| {
									ui.set_min_width(220.0);
									design::switch(
										ui,
										&i18n::translate("inbox-include-muted"),
										None,
										&mut self.inbox_controls.include_muted,
									);
									design::switch(
										ui,
										&i18n::translate("inbox-current-place"),
										None,
										&mut self.inbox_controls.guild_only,
									);
									if self.inbox_controls.tab == Tab::Mentions {
										design::switch(
											ui,
											&i18n::translate("inbox-include-everyone"),
											None,
											&mut self.inbox_controls.mentions_everyone,
										);
										design::switch(
											ui,
											&i18n::translate("inbox-include-roles"),
											None,
											&mut self.inbox_controls.mentions_roles,
										);
									}
								});
								design::search_input(
									ui,
									"inbox-filter",
									&mut self.inbox_controls.filter,
									"inbox-filter",
								);
							},
						);
						if self.inbox_controls.filter.chars().count() > 128 {
							self.inbox_controls.filter =
								self.inbox_controls.filter.chars().take(128).collect();
						}
						let next_mentions_filter = self.inbox_controls.mentions_filter(self.guild);
						if self.inbox_controls.tab == Tab::Mentions
							&& next_mentions_filter != prev_mentions_filter
						{
							load = Some((None, next_mentions_filter));
						}
						ui.add_space(6.0);
						design::card_divider(ui);
						ui.add_space(6.0);
						let footer = self.inbox_controls.tab != Tab::Unread || state.inbox.stale;
						// Budget strictly inside remaining height so short viewports never overflow.
						let list_height =
							(ui.available_height() - if footer { 56.0 } else { 0.0 }).max(0.0);
						egui::ScrollArea::vertical()
							.id_salt("inbox-items")
							.auto_shrink([false, true])
							.max_height(list_height)
							.show(ui, |ui| {
								let colors = design::palette(ui);
								ui.spacing_mut().item_spacing.y = 6.0;
								if state.inbox.loading {
									design::skeleton_rows(ui, 3, 64.0, true);
								}
								if let Some(error) = state.inbox.error {
									design::notice(ui, design::Level::Error, error);
								}
								let item_card =
									|ui: &mut egui::Ui,
									 id: egui::Id,
									 a11y_label: Option<&str>,
									 add: &mut dyn FnMut(&mut egui::Ui)| {
										let rect_key = id.with("rect");
										let bg = a11y_label.and_then(|_| {
											let prev_rect =
												ui.data(|d| d.get_temp::<egui::Rect>(rect_key));
											prev_rect
												.filter(|r| ui.is_rect_visible(*r))
												.map(|r| ui.interact(r, id, egui::Sense::click()))
										});
										let hot = bg.as_ref().is_some_and(|r| {
											ui.rect_contains_pointer(r.rect) || r.has_focus()
										});
										let frame = egui::Frame::new()
											.fill(if hot {
												design::row_highlight(ui, colors.hover, 1.0)
											} else {
												colors.chat
											})
											.corner_radius(design::inner_radius(
												design::RADIUS_OVERLAY,
												4,
											))
											.inner_margin(egui::Margin::symmetric(10, 8))
											.show(ui, |ui| {
												ui.set_width(ui.available_width());
												ui.spacing_mut().item_spacing.y = 6.0;
												add(ui);
											});
										if a11y_label.is_some() {
											ui.data_mut(|d| {
												d.insert_temp(rect_key, frame.response.rect)
											});
										}
										if let (Some(bg), Some(label)) = (bg, a11y_label) {
											bg.widget_info(|| {
												egui::WidgetInfo::labeled(
													egui::Role::Button,
													true,
													label,
												)
											});
											design::focus_outline(
												ui,
												&bg,
												design::inner_radius(design::RADIUS_OVERLAY, 4),
											);
											bg.clicked()
										} else {
											false
										}
									};
								let mut shown = 0;
								match self.inbox_controls.tab {
									Tab::Unread => {
										let mut rows: Vec<_> = state
											.channels
											.iter()
											.filter(|row| {
												self.inbox_controls.allows(state, row, self.guild)
													&& !state.spam_direct(row.id) && !state
													.message_request(row.id) && state
													.channel_unread(row)
													== Some(true)
											})
											.collect();
										rows.sort_unstable_by_key(|row| {
											std::cmp::Reverse((row.last_message, row.id))
										});
										let total = rows.len();
										let shown_rows = &rows[..rows
											.len()
											.min(client_core::read_state::INBOX_PAGE_LIMIT)];
										if !shown_rows.is_empty() {
											let can_mark_any = shown_rows.iter().any(|channel| {
												state.can_mark_channel_read(channel.id)
											});
											if design::compact_button_enabled(
												ui,
												can_mark_any,
												&i18n::translate("inbox-mark-shown-read"),
												design::ButtonKind::Outline,
											)
											.clicked()
											{
												mark_page = Some(
													shown_rows
														.iter()
														.map(|channel| channel.id)
														.collect::<Vec<_>>(),
												);
											}
										}
										for &channel in shown_rows {
											shown += 1;
											let mut action_hit = false;
											let expanded = self
												.inbox_controls
												.expanded_unread
												.contains(&channel.id);
											let mut toggle_expand = false;
											let card_clicked =
												item_card(
													ui,
													ui.scope_id()
														.with(("inbox-unread", channel.id)),
													Some(channel.name.as_str()),
													&mut |ui| {
														ui.horizontal(|ui| {
															if icons::button(
																ui,
																if expanded {
																	icons::Icon::ChevronDown
																} else {
																	icons::Icon::ChevronRight
																},
																22.0,
																&i18n::translate(
																	"inbox-toggle-preview",
																),
															)
															.clicked()
															{
																toggle_expand = true;
																action_hit = true;
															}
															place(ui, state, channel);
														});
														if let Some(error) =
															state.read_state.status(channel.id)
														{
															dialog::notice(
																ui,
																dialog::Level::Warning,
																error,
															);
														}
														if expanded {
															ui.indent(
																("unread-preview", channel.id),
																|ui| {
																	if state
																.inbox
																.preview_loading
																.is_some_and(|(c, _)| {
																	c == channel.id
																}) {
																design::skeleton_rows(
																	ui, 2, 40.0, true,
																);
															} else if let Some(entry) = state
																.inbox
																.unread_previews
																.get(&channel.id)
															{
																if let Some(err) = entry.error {
																	ui.horizontal_wrapped(|ui| {
																		ui.spacing_mut()
																			.item_spacing = egui::vec2(6.0, 6.0);
																		ui.colored_label(
																			colors.danger,
																			err,
																		);
																		if design::compact_button(
																			ui,
																			&i18n::translate(
																				"inbox-refresh",
																			),
																			design::ButtonKind::Outline,
																		)
																		.clicked()
																		{
																			preview_request =
																				Some(channel.id);
																			action_hit = true;
																		}
																	});
																} else if entry.messages.is_empty()
																{
																	ui.weak(i18n::translate(
																		"inbox-preview-empty",
																	));
																} else {
																	for message in entry
																		.messages
																		.iter()
																		.take(client_core::inbox::MAX_PREVIEW_MESSAGES)
																	{
																		ui.push_id(
																			(
																				"unread-msg",
																				message.id,
																			),
																			|ui| {
																				preview(
																					ui,
																					state,
																					&mut self.inbox_controls,
																					&mut self.avatars,
																					&mut self.profile,
																					&mut opening_link,
																					&mut channel_ref,
																					message,
																				);
																			},
																		);
																		ui.add_space(4.0);
																	}
																}
															} else if design::compact_button(
																ui,
																&i18n::translate(
																	"inbox-load-preview",
																),
																design::ButtonKind::Outline,
															)
															.clicked()
															{
																preview_request = Some(channel.id);
																action_hit = true;
															}
																},
															);
														}
														ui.horizontal_wrapped(|ui| {
															ui.spacing_mut().item_spacing =
																egui::vec2(6.0, 6.0);
															ui.style_mut().wrap_mode =
																Some(egui::TextWrapMode::Extend);
															if design::compact_button(
																ui,
																&i18n::translate(
																	"inbox-open-conversation",
																),
																design::ButtonKind::Outline,
															)
															.clicked()
															{
																open = Some((
																	channel.guild,
																	channel.id,
																	None,
																));
																action_hit = true;
															}
															if design::compact_button_enabled(
																ui,
																state.can_mark_channel_read(
																	channel.id,
																),
																&i18n::translate("inbox-mark-read"),
																design::ButtonKind::Neutral,
															)
															.clicked()
															{
																mark_read = Some(channel.id);
																action_hit = true;
															}
														});
													},
												);
											if toggle_expand || (card_clicked && !action_hit) {
												if expanded {
													self.inbox_controls
														.expanded_unread
														.retain(|id| *id != channel.id);
												} else {
													if self.inbox_controls.expanded_unread.len()
														>= client_core::inbox::MAX_PREVIEW_CHANNELS
													{
														self.inbox_controls
															.expanded_unread
															.remove(0);
													}
													self.inbox_controls
														.expanded_unread
														.push(channel.id);
													if !state
														.inbox
														.unread_previews
														.contains_key(&channel.id) && state
														.inbox
														.preview_loading
														.is_none_or(|(c, _)| c != channel.id)
													{
														preview_request = Some(channel.id);
													}
												}
											}
										}
										if total > shown {
											ui.label(
												egui::RichText::new(i18n::translate(
													"inbox-more-unread",
												))
												.size(design::FONT_CAPTION)
												.color(colors.muted),
											);
										}
									}
									Tab::Mentions => {
										for message in &state.inbox.messages {
											let Some(channel) =
												state.channel(message.channel).filter(|row| {
													self.inbox_controls
														.allows(state, row, self.guild)
												})
											else {
												continue;
											};
											shown += 1;
											let mut action_hit = false;
											let card_clicked = item_card(
												ui,
												ui.scope_id().with(("inbox-mention", message.id)),
												Some(message.author.name.as_str()),
												&mut |ui| {
													place(ui, state, channel);
													ui.push_id(("mention-msg", message.id), |ui| {
														preview(
															ui,
															state,
															&mut self.inbox_controls,
															&mut self.avatars,
															&mut self.profile,
															&mut opening_link,
															&mut channel_ref,
															message,
														);
													});
													ui.horizontal_wrapped(|ui| {
														ui.spacing_mut().item_spacing =
															egui::vec2(6.0, 6.0);
														ui.style_mut().wrap_mode =
															Some(egui::TextWrapMode::Extend);
														if design::compact_button(
															ui,
															&i18n::translate("inbox-open-message"),
															design::ButtonKind::Outline,
														)
														.clicked()
														{
															open = Some((
																channel.guild,
																channel.id,
																Some(message.id),
															));
															action_hit = true;
														}
														if design::compact_button_enabled(
															ui,
															!state.inbox.loading,
															&i18n::translate("inbox-dismiss"),
															design::ButtonKind::Neutral,
														)
														.clicked()
														{
															action = Some(Action::Dismiss {
																channel: channel.id,
																message: message.id,
															});
															action_hit = true;
														}
														if design::compact_button_enabled(
															ui,
															!state.inbox.loading,
															&i18n::translate("inbox-bookmark"),
															design::ButtonKind::Outline,
														)
														.clicked()
														{
															action = Some(Action::Save {
																channel: channel.id,
																message: message.id,
																due_at: None,
															});
															action_hit = true;
														}
													});
												},
											);
											if card_clicked && !action_hit {
												open = Some((
													channel.guild,
													channel.id,
													Some(message.id),
												));
											}
										}
									}
									Tab::Saved => {
										for saved in &state.inbox.saved {
											// A stale saved body must never reveal a now-inaccessible channel.
											if let Some(channel) =
												state.channel(saved.channel).filter(|row| {
													self.inbox_controls
														.allows(state, row, self.guild)
												}) {
												shown += 1;
												let mut action_hit = false;
												let card_clicked = item_card(
													ui,
													ui.scope_id()
														.with(("inbox-saved", saved.message)),
													Some(channel.name.as_str()),
													&mut |ui| {
														place(ui, state, channel);
														if let Some(message) = &saved.body {
															ui.push_id(
																("saved-msg", message.id),
																|ui| {
																	preview(
																		ui,
																		state,
																		&mut self.inbox_controls,
																		&mut self.avatars,
																		&mut self.profile,
																		&mut opening_link,
																		&mut channel_ref,
																		message,
																	);
																},
															);
														} else {
															ui.weak(i18n::translate(
																"inbox-message-unavailable",
															));
														}
														if let Some(due) =
															saved.due_at.and_then(|at| {
																crate::local_time::discord_timestamp(
																	(at / 1_000_000_000) as i64,
																	b'f',
																)
															}) {
															ui.weak(due);
														}
														ui.horizontal_wrapped(|ui| {
															ui.spacing_mut().item_spacing =
																egui::vec2(6.0, 6.0);
															ui.style_mut().wrap_mode =
																Some(egui::TextWrapMode::Extend);
															if design::compact_button(
																ui,
																&i18n::translate(
																	"inbox-open-message",
																),
																design::ButtonKind::Outline,
															)
															.clicked()
															{
																open = Some((
																	channel.guild,
																	channel.id,
																	Some(saved.message),
																));
																action_hit = true;
															}
															if design::compact_button_enabled(
																ui,
																!state.inbox.loading,
																&i18n::translate("inbox-unsave"),
																design::ButtonKind::Neutral,
															)
															.clicked()
															{
																action = Some(Action::Unsave {
																	channel: saved.channel,
																	message: saved.message,
																});
																action_hit = true;
															}
															let prev_action = action.is_some();
															let picked = self
																.inbox_controls
																.reminder_picker(
																	ui,
																	(saved.channel, saved.message),
																	saved.due_at.is_some(),
																	!state.inbox.loading,
																	&mut action,
																);
															reminder_open |= picked;
															if picked
																|| (!prev_action
																	&& action.is_some())
															{
																action_hit = true;
															}
														});
													},
												);
												if card_clicked && !action_hit {
													open = Some((
														channel.guild,
														channel.id,
														Some(saved.message),
													));
												}
											} else if self.inbox_controls.filter.is_empty()
												&& !self.inbox_controls.guild_only && state
												.channel(saved.channel)
												.is_none_or(|channel| {
													!state.can_read_history(channel.id)
												}) {
												shown += 1;
												item_card(
													ui,
													ui.scope_id().with((
														"inbox-saved-unavail",
														saved.message,
													)),
													None,
													&mut |ui| {
														ui.weak(i18n::translate(
															"inbox-message-unavailable",
														));
														if design::compact_button_enabled(
															ui,
															!state.inbox.loading,
															&i18n::translate("inbox-unsave"),
															design::ButtonKind::Neutral,
														)
														.clicked()
														{
															action = Some(Action::Unsave {
																channel: saved.channel,
																message: saved.message,
															});
														}
													},
												);
											}
										}
									}
								}
								if shown == 0 && !state.inbox.loading && state.inbox.error.is_none()
								{
									design::empty_state(
										ui,
										if saved {
											icons::Icon::Bookmark
										} else {
											icons::Icon::Inbox
										},
										&i18n::translate(if self.inbox_controls.loaded(state) {
											"inbox-empty"
										} else {
											"inbox-refresh-needed"
										}),
										"",
									);
								}
							});
						if footer {
							ui.add_space(4.0);
							design::card_divider(ui);
							ui.add_space(4.0);
							ui.horizontal_wrapped(|ui| {
								ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
								if state.inbox.stale {
									ui.weak(i18n::translate("inbox-refresh-needed"));
								}
								let enabled = state.can_load_mentions() && !state.inbox.loading;
								if self.inbox_controls.tab != Tab::Unread
									&& design::compact_button_enabled(
										ui,
										enabled,
										&i18n::translate("inbox-refresh"),
										design::ButtonKind::Outline,
									)
									.clicked()
								{
									if self.inbox_controls.tab == Tab::Saved {
										action = Some(Action::Saved);
									} else {
										load = Some((
											None,
											self.inbox_controls.mentions_filter(self.guild),
										));
									}
								}
								if self.inbox_controls.tab == Tab::Mentions
									&& design::compact_button_enabled(
										ui,
										enabled && state.inbox.next.is_some(),
										&i18n::translate("inbox-older"),
										design::ButtonKind::Neutral,
									)
									.clicked()
								{
									load = Some((
										state.inbox.next,
										self.inbox_controls.mentions_filter(self.guild),
									));
								}
								if self.inbox_controls.tab == Tab::Saved {
									ui.weak(i18n::translate("inbox-service-availability"));
								}
							});
						}
					});
			});
		if let Some(link) = opening_link {
			self.timeline.opening = Some(link);
		}
		if let Some(channel) = channel_ref {
			self.search.channel_reference = Some(channel);
		}
		// The open frame's own click (on an icon) and clicks inside the reminder picker's
		// separate layer are not outside clicks.
		let outside = !just_opened
			&& !clicked_trigger
			&& !reminder_was_open
			&& !reminder_open
			&& area.response.clicked_elsewhere();
		let close = escape || outside;
		if changed_tab || !reminder_open {
			self.inbox_controls.close_reminder(ctx);
		}
		if changed_tab {
			commands.push(state.clear_mentions());
			match self.inbox_controls.tab {
				Tab::Unread => {}
				Tab::Mentions => {
					load = Some((None, self.inbox_controls.mentions_filter(self.guild)))
				}
				Tab::Saved => action = Some(Action::Saved),
			}
		}
		if let Some((guild, channel, message)) = open {
			let unread = self.inbox_controls.tab == Tab::Unread;
			let result = if unread {
				state.open_channel_unread(guild, channel)
			} else {
				state.open_chat_link(guild, channel, message)
			};
			match result {
				Ok(command) => {
					if unread {
						self.timeline.browse_away();
					}
					commands.extend(command);
					self.guild = guild;
					self.search.open = false;
					self.inbox_open = false;
				}
				Err(error) => state.status = error,
			}
		}
		if let Some(shown) = mark_page {
			commands.extend(state.prepare_mark_inbox_read(&shown));
		} else if let Some(channel) = mark_read
			&& let Some(command) = state.prepare_mark_channel_read(channel)
		{
			commands.push(command);
		}
		if let Some(channel) = preview_request
			&& let Some(command) = state.request_unread_preview(channel)
		{
			commands.push(command);
		}
		if close || !self.inbox_open {
			self.inbox_controls.close_reminder(ctx);
			self.inbox_open = false;
			self.inbox_opened_at = None;
			self.inbox_controls.expanded_unread.clear();
			self.inbox_controls.revealed_spoilers.clear();
			self.inbox_controls.formats.retain(|_| false);
			commands.push(state.clear_mentions());
		} else if let Some(action) = action
			&& let Some(command) = state.request_inbox_action(action)
		{
			commands.push(command);
		} else if let Some((before, filter)) = load
			&& let Some(command) = state.request_mentions_filtered(before, filter)
		{
			commands.push(command);
		}
	}
}
fn place(ui: &mut egui::Ui, state: &State, channel: &model::Channel) {
	let place = channel
		.guild
		.and_then(|guild| state.guild(guild))
		.map_or_else(
			|| channel.name.clone(),
			|guild| format!("{} · #{}", guild.name, channel.name),
		);
	let colors = design::palette(ui);
	ui.label(design::semibold(ui, &place, 14.0).color(colors.text_strong));
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn ignored_inbox_previews_hide_identity_and_body_until_revealed() {
		let ctx = egui::Context::default();
		let mut state = test_support::demo_state();
		let mut message = test_support::message(500, state.selected.unwrap());
		message.author.id = Id(900);
		message.author.name = "Hidden inbox author".into();
		message.content = "Hidden Inbox body".into();
		state.apply(client_core::Envelope {
			generation: state.generation,
			event: client_core::Event::UserAction(client_core::user_actions::Event::Restriction {
				user: message.author.id,
				ignored: Some(true),
				profile: Some((message.author.clone(), "synthetic".into())),
			}),
		});
		let mut controls = Controls::default();
		let mut avatars = crate::avatars::Avatars::default();
		let mut profile = crate::profiles::ProfileSession::default();
		let mut opening = None;
		let mut channel_ref = None;
		let output = ctx.run_ui(egui::RawInput::default(), |ui| {
			preview(
				ui,
				&state,
				&mut controls,
				&mut avatars,
				&mut profile,
				&mut opening,
				&mut channel_ref,
				&message,
			)
		});
		fn hidden(shape: &egui::Shape) -> bool {
			match shape {
				egui::Shape::Text(text) => {
					text.galley.job.text.contains("Hidden inbox author")
						|| text.galley.job.text.contains("Hidden Inbox body")
				}
				egui::Shape::Vec(shapes) => shapes.iter().any(hidden),
				_ => false,
			}
		}
		assert!(!output.shapes.iter().any(|shape| hidden(&shape.shape)));
		output.drop_without_applying_deltas();
	}
	use model::Id;

	#[test]
	fn mentions_and_bookmarks_have_independent_load_state() {
		let mut state = test_support::demo_state();
		state.inbox.loaded = true;
		state.inbox.saved_loaded = false;
		let mut controls = Controls {
			tab: Tab::Saved,
			..Default::default()
		};
		assert!(!controls.loaded(&state));
		controls.tab = Tab::Mentions;
		assert!(controls.loaded(&state));
		state.inbox.loaded = false;
		state.inbox.saved_loaded = true;
		assert!(!controls.loaded(&state));
	}

	#[test]
	fn leaving_the_inbox_discards_the_unsubmitted_reminder() {
		let ctx = egui::Context::default();
		let mut state = test_support::demo_state();
		let mut commands = Vec::new();
		let mut view = MessagingUi::default();
		view.inbox_controls.reminder = Some(ReminderDraft {
			popup: egui::Id::unique("old-reminder"),
			custom: "2030-01-01 12:00".into(),
		});
		view.mentions_inbox(&ctx, &mut state, &mut commands);
		assert!(view.inbox_controls.reminder.is_none());
		assert!(commands.is_empty());
	}

	#[test]
	fn custom_reminders_reject_invalid_dates_and_past_deadlines() {
		let now = time::OffsetDateTime::parse(
			"2026-10-17T12:00:00Z",
			&time::format_description::well_known::Rfc3339,
		)
		.unwrap()
		.unix_timestamp_nanos();
		assert_eq!(
			custom_reminder("2026-10-18 12:00", now),
			Some(now + 86400 * 1_000_000_000)
		);
		for text in [
			"2026-10-17 12:00",
			"2026-02-30 12:00",
			"2028-10-17 12:00",
			"2026-10-18 25:00",
			"2026-10-18 12:00 extra",
		] {
			assert_eq!(custom_reminder(text, now), None);
		}
		let _zone = crate::local_time::pin_timezone("America/New_York");
		assert_eq!(
			custom_reminder("2026-10-18 12:00", now),
			Some(now + (86400 + 4 * 3600) * 1_000_000_000)
		);
		// DST spring-forward gap and fall-back fold are rejected rather than guessed.
		let march_now = time::OffsetDateTime::parse(
			"2026-03-01T12:00:00Z",
			&time::format_description::well_known::Rfc3339,
		)
		.unwrap()
		.unix_timestamp_nanos();
		assert_eq!(custom_reminder("2026-03-08 02:30", march_now), None);
		assert_eq!(custom_reminder("2026-11-01 01:30", now), None);
	}

	#[test]
	fn unread_tab_filters_without_acknowledging_or_replacing_drafts() {
		let ctx = egui::Context::default();
		crate::design::apply(&ctx);
		let mut state = test_support::demo_state();
		let channel = state
			.channels
			.iter()
			.find(|row| state.can_read_history(row.id))
			.unwrap()
			.clone();
		state
			.drafts
			.insert(channel.id, "Keep draft while reading Inbox".into());
		let controls = Controls {
			include_muted: true,
			..Default::default()
		};
		assert!(controls.allows(&state, &channel, channel.guild));
		let controls = Controls {
			filter: "nonexistent synthetic conversation".into(),
			..controls
		};
		assert!(!controls.allows(&state, &channel, channel.guild));
		let mut view = MessagingUi {
			inbox_open: true,
			inbox_controls: Controls {
				tab: Tab::Unread,
				..Default::default()
			},
			..Default::default()
		};
		let selected = state.selected;
		let before = state.read_marker(channel.id);
		let mut commands = Vec::new();
		ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(760.0, 520.0),
				)),
				..Default::default()
			},
			|_| view.mentions_inbox(&ctx, &mut state, &mut commands),
		)
		.drop_without_applying_deltas();
		assert!(
			commands.is_empty(),
			"opening Inbox must not acknowledge or load history"
		);
		assert_eq!(state.read_marker(channel.id), before);
		assert_eq!(state.selected, selected);
		assert_eq!(state.drafts[&channel.id], "Keep draft while reading Inbox");
	}

	#[test]
	fn inbox_over_live_chat_never_automatically_acknowledges() {
		for (width, dark) in [(760.0, false), (1120.0, true)] {
			let ctx = egui::Context::default();
			crate::design::apply(&ctx);
			ctx.set_visuals(if dark {
				egui::Visuals::dark()
			} else {
				egui::Visuals::light()
			});
			let mut state = test_support::demo_state();
			let channel = state.selected.unwrap();
			let latest = state.timeline.iter().last().unwrap().id;
			state
				.channels
				.iter_mut()
				.find(|row| row.id == channel)
				.unwrap()
				.last_message = Some(latest);
			state
				.apply_read_state(client_core::read_state::Event::Snapshot {
					entries: Some(vec![(channel, Some(Id(1)), 1)]),
					version: Some(1),
					partial: false,
				})
				.unwrap();
			state.drafts.insert(channel, "Draft behind Inbox".into());
			let marker = state.read_marker(channel);
			let drafts = state.drafts.clone();
			let mut view = MessagingUi {
				inbox_open: true,
				..Default::default()
			};
			for _ in 0..4 {
				let mut commands = Vec::new();
				ctx.run_ui(
					egui::RawInput {
						focused: true,
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(width, 720.0),
						)),
						..Default::default()
					},
					|ui| commands = view.show(ui, &mut state),
				)
				.drop_without_applying_deltas();
				assert!(
					!commands.iter().any(|command| matches!(
						command,
						Command::MarkRead { .. }
							| Command::MarkGuildRead { .. }
							| Command::MarkAllRead { .. }
							| Command::Send { .. }
							| Command::Edit { .. }
					)),
					"Inbox must isolate the live chat below it"
				);
			}
			assert_eq!(state.read_marker(channel), marker);
			assert_eq!(state.drafts, drafts);
		}
	}

	#[test]
	fn saved_entries_retire_inaccessible_bodies_but_can_be_removed() {
		use client_core::inbox::{Action, Outcome};
		let mut state = test_support::demo_state();
		let Command::InboxAction { request, .. } =
			state.request_inbox_action(Action::Saved).unwrap()
		else {
			panic!()
		};
		let row = model::inbox::SavedMessage {
			channel: Id(9999),
			message: Id(80),
			guild: None,
			due_at: None,
			body: Some(test_support::message(80, Id(9999))),
		};
		state.apply_inbox_action(request, Ok(Outcome::Saved(vec![row])));
		assert_eq!(state.inbox.saved.len(), 1);
		assert!(state.inbox.saved[0].body.is_none());
		assert!(state.inbox_action_allowed(&Action::Unsave {
			channel: Id(9999),
			message: Id(80)
		}));
		assert!(!state.inbox_action_allowed(&Action::Save {
			channel: Id(9999),
			message: Id(80),
			due_at: None
		}));
		state.apply(client_core::Envelope {
			generation: state.generation,
			event: client_core::Event::InboxInvalidated,
		});
		assert_eq!(state.inbox.saved.len(), 1);
		assert!(state.inbox.saved[0].body.is_none());
		assert!(state.inbox.stale && state.inbox.error.is_none());
	}

	#[test]
	fn saved_writes_are_explicit_correlated_and_preserve_drafts_on_failure() {
		use client_core::inbox::{Action, Outcome};
		let mut state = test_support::demo_state();
		let message = state.timeline.iter().next().unwrap().clone();
		state
			.drafts
			.insert(message.channel, "Keep this draft".into());
		let action = Action::Save {
			channel: message.channel,
			message: message.id,
			due_at: None,
		};
		let Command::InboxAction { request, .. } =
			state.request_inbox_action(action.clone()).unwrap()
		else {
			panic!()
		};
		assert!(state.request_inbox_action(action.clone()).is_none());
		state.apply_inbox_action(request + 1, Err(client_core::auth::Failure::Network));
		assert!(state.inbox.loading);
		state.apply_inbox_action(request, Err(client_core::auth::Failure::Ambiguous));
		assert!(state.inbox.error.is_some());
		assert_eq!(state.drafts[&message.channel], "Keep this draft");
		let Command::InboxAction { request, .. } =
			state.request_inbox_action(action.clone()).unwrap()
		else {
			panic!()
		};
		let saved = model::inbox::SavedMessage {
			channel: message.channel,
			message: message.id,
			guild: state
				.channel(message.channel)
				.and_then(|channel| channel.guild),
			body: Some(message.clone()),
			due_at: None,
		};
		state.apply_inbox_action(request, Ok(Outcome::SavedOne(Box::new(saved))));
		assert_eq!(state.inbox.saved.len(), 1);
		let Command::InboxAction { request, .. } = state
			.request_inbox_action(Action::Unsave {
				channel: message.channel,
				message: message.id,
			})
			.unwrap()
		else {
			panic!()
		};
		state.clear_mentions();
		state.apply_inbox_action(request, Ok(Outcome::Done));
		assert!(state.inbox.saved.is_empty() && !state.inbox.loading);
		assert!(!state.inbox_action_allowed(&Action::Save {
			channel: Id(99999),
			message: message.id,
			due_at: None
		}));
	}
	#[test]
	fn service_echoes_and_closing_the_inbox_do_not_retire_accepted_writes() {
		use client_core::inbox::{Action, Outcome};
		let mut state = test_support::demo_state();
		let message = state.timeline.iter().next().unwrap().clone();
		let saved = model::inbox::SavedMessage {
			channel: message.channel,
			message: message.id,
			guild: state
				.channel(message.channel)
				.and_then(|channel| channel.guild),
			body: Some(message.clone()),
			due_at: None,
		};
		let echo = |state: &mut State| {
			state.apply(client_core::Envelope {
				generation: state.generation,
				event: client_core::Event::InboxInvalidated,
			})
		};
		let action = Action::Save {
			channel: message.channel,
			message: message.id,
			due_at: None,
		};
		let Some(Command::InboxAction { request, .. }) = state.request_inbox_action(action.clone())
		else {
			panic!()
		};
		echo(&mut state);
		assert!(state.inbox.loading && state.inbox.stale);
		assert_eq!(state.inbox.request, request);
		state.apply_inbox_action(request, Ok(Outcome::SavedOne(Box::new(saved.clone()))));
		assert_eq!(state.status, "Inbox updated");
		echo(&mut state);
		assert_eq!(state.inbox.saved.len(), 1);
		assert!(state.inbox.error.is_none());
		let Some(Command::InboxAction { request, .. }) = state.request_inbox_action(action) else {
			panic!()
		};
		state.clear_mentions();
		assert!(state.inbox.loading && state.inbox.detached_write);
		assert!(state.request_mentions(None).is_none());
		state.demo = false;
		state.auth = client_core::auth::AuthState::Authenticated;
		state.gateway_connected = false;
		state.apply_inbox_action(request, Ok(Outcome::SavedOne(Box::new(saved))));
		assert!(!state.inbox.loading);
		assert!(
			state.inbox.saved.is_empty(),
			"retired message content stays retired"
		);
		assert_eq!(state.status, "Inbox updated");
		state.demo = true;
		assert!(state.request_mentions(None).is_some());
		state.clear_mentions();
		let Some(Command::InboxAction { request, .. }) = state.request_inbox_action(Action::Save {
			channel: message.channel,
			message: message.id,
			due_at: None,
		}) else {
			panic!()
		};
		state.apply(client_core::Envelope {
			generation: state.generation,
			event: client_core::Event::Failure(client_core::auth::Failure::Network),
		});
		assert!(!state.inbox.loading && state.inbox.operation.is_none());
		assert_eq!(
			state.inbox.error,
			Some("Inbox outcome unknown; refresh before retrying")
		);
		state.apply_inbox_action(request, Ok(Outcome::Done));
		assert!(state.inbox.saved.is_empty());
	}

	#[test]
	fn saved_bodies_retire_after_deletion_and_a_late_save_cannot_restore_removed_channels() {
		use client_core::inbox::{Action, Outcome};
		let mut state = test_support::demo_state();
		let message = state.timeline.iter().next().unwrap().clone();
		let row = model::inbox::SavedMessage {
			channel: message.channel,
			message: message.id,
			guild: None,
			due_at: None,
			body: Some(message.clone()),
		};
		state.inbox.saved = vec![row.clone()];
		state.inbox.saved_loaded = true;
		state.apply(client_core::Envelope {
			generation: state.generation,
			event: client_core::Event::Delete {
				channel: message.channel,
				id: message.id,
			},
		});
		assert!(state.inbox.saved.is_empty() && !state.inbox.saved_loaded);
		state.inbox.saved = vec![row.clone()];
		let Some(Command::InboxAction { request, .. }) = state.request_inbox_action(Action::Save {
			channel: message.channel,
			message: message.id,
			due_at: None,
		}) else {
			panic!()
		};
		state
			.channels
			.retain(|channel| channel.id != message.channel);
		state.apply_inbox_action(request, Ok(Outcome::SavedOne(Box::new(row))));
		assert_eq!(state.inbox.saved.len(), 1);
		assert!(state.inbox.saved[0].body.is_none());
	}

	#[test]
	fn mentions_filter_and_bounded_unread_previews_work() {
		let mut state = test_support::demo_state();
		let channel = state.selected.unwrap();
		let guild = state.channel(channel).unwrap().guild;
		let controls = Controls {
			guild_only: true,
			mentions_everyone: false,
			mentions_roles: true,
			..Default::default()
		};
		let filter = controls.mentions_filter(guild);
		assert!(!filter.everyone);
		assert!(filter.roles);
		assert_eq!(filter.guild, guild);
		let Command::Mentions { filter: sent, .. } =
			state.request_mentions_filtered(None, filter).unwrap()
		else {
			panic!("mentions command");
		};
		assert_eq!(sent, filter);

		// Demo mode populates bounded synthetic previews locally without networking.
		assert!(state.request_unread_preview(channel).is_none());
		assert!(state.inbox.unread_previews.contains_key(&channel));

		// Live authenticated mode emits Command::UnreadPreview and bounds stored messages.
		state.demo = false;
		state.inbox.unread_previews.clear();
		let Command::UnreadPreview {
			channel: preview_ch,
			request,
		} = state.request_unread_preview(channel).unwrap()
		else {
			panic!("unread preview command");
		};
		assert_eq!(preview_ch, channel);
		let msgs: Vec<_> = (1..=10)
			.map(|i| test_support::message(i, channel))
			.collect();
		state.apply_unread_preview(channel, request, Ok(msgs));
		let entry = state.inbox.unread_previews.get(&channel).unwrap();
		assert_eq!(
			entry.messages.len(),
			client_core::inbox::MAX_PREVIEW_MESSAGES
		);
	}

	#[test]
	fn mentions_pages_bound_cursors_reject_stale_results_and_clear_on_close() {
		let mut state = test_support::demo_state();
		let Command::Mentions {
			request,
			before: None,
			..
		} = state.request_mentions(None).unwrap()
		else {
			panic!()
		};
		let page = || {
			(76..=100)
				.rev()
				.map(|id| test_support::message(id, Id(20)))
				.collect()
		};
		state.apply_mentions(request + 1, Ok(page()));
		assert!(state.inbox.loading && state.inbox.messages.is_empty());
		state.apply_mentions(request, Ok(page()));
		assert_eq!(state.inbox.messages.len(), 25);
		assert_eq!(state.inbox.next, Some(Id(76)));
		assert!(state.request_mentions(Some(Id(999))).is_none());
		let Command::Mentions {
			request,
			before: Some(Id(76)),
			..
		} = state.request_mentions(Some(Id(76))).unwrap()
		else {
			panic!()
		};
		state.apply_mentions(request, Ok(vec![test_support::message(100, Id(20))]));
		assert!(state.inbox.error.is_some());
		let Command::Mentions { request, .. } = state.request_mentions(Some(Id(76))).unwrap()
		else {
			panic!()
		};
		state.apply_mentions(request, Err(client_core::auth::Failure::Network));
		assert!(!state.inbox.loading && state.inbox.error.is_some());
		let Command::Mentions { request, .. } = state.request_mentions(None).unwrap() else {
			panic!()
		};
		state.apply_mentions(
			request,
			Ok((1..=26)
				.rev()
				.map(|id| test_support::message(id, Id(20)))
				.collect()),
		);
		assert!(state.inbox.error.is_some() && state.inbox.messages.is_empty());
		let Command::Mentions { request, .. } = state.request_mentions(None).unwrap() else {
			panic!()
		};
		state.clear_mentions();
		state.apply_mentions(request, Ok(page()));
		assert!(state.inbox.messages.is_empty() && !state.inbox.loading);
		let Command::Mentions { request, .. } = state.request_mentions(None).unwrap() else {
			panic!()
		};
		state.apply_mentions(request, Ok(page()));
		state.apply(client_core::Envelope {
			generation: state.generation,
			event: client_core::Event::Delete {
				channel: Id(20),
				id: Id(999),
			},
		});
		assert_eq!(
			state.inbox.messages.len(),
			25,
			"unrelated messages must not erase the page"
		);
		state.apply(client_core::Envelope {
			generation: state.generation,
			event: client_core::Event::Delete {
				channel: Id(20),
				id: Id(100),
			},
		});
		assert!(state.inbox.messages.is_empty() && !state.inbox.loaded);
	}

	#[test]
	fn narrow_inbox_actions_remain_inside_the_popover_and_do_not_stack_letters() {
		for (tab, light) in [(Tab::Mentions, false), (Tab::Saved, true)] {
			let ctx = egui::Context::default();
			design::apply(&ctx);
			ctx.set_theme(if light {
				egui::Theme::Light
			} else {
				egui::Theme::Dark
			});
			let mut state = test_support::demo_state();
			let message = test_support::message(80, Id(20));
			state.inbox.messages = vec![message.clone()];
			state.inbox.loaded = true;
			state.inbox.saved = vec![model::inbox::SavedMessage {
				channel: Id(20),
				message: Id(80),
				guild: None,
				due_at: None,
				body: Some(message),
			}];
			state.inbox.saved_loaded = true;
			let mut view = MessagingUi {
				inbox_open: true,
				inbox_controls: Controls {
					tab,
					generation: Some(state.generation),
					..Default::default()
				},
				..Default::default()
			};
			for pass in 0..4 {
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(390.0, 760.0),
						)),
						..Default::default()
					},
					|_| view.mentions_inbox(&ctx, &mut state, &mut Vec::new()),
				);
				if pass == 3 {
					let mut labels = 0;
					for shape in &output.shapes {
						if let egui::Shape::Text(text) = &shape.shape
							&& [
								"Inbox",
								"Bookmarks",
								"Open message",
								"Dismiss",
								"Bookmark message",
								"Remove bookmark",
								"Remind me",
							]
							.contains(&text.galley.job.text.as_str())
						{
							let rect = text.galley.rect.translate(text.pos.to_vec2());
							assert!(
								rect.left() >= 0.0 && rect.right() <= 390.0,
								"action outside viewport: {rect:?}"
							);
							assert!(
								rect.height() < 35.0,
								"action label wrapped vertically: {rect:?}"
							);
							labels += 1;
						}
					}
					assert!(labels >= 4, "native dialog actions must be rendered");
				}
				output.drop_without_applying_deltas();
			}
		}
	}
	#[test]
	fn mentions_dialog_opens_target_message_and_escape_clears_its_page() {
		let ctx = egui::Context::default();
		crate::design::apply(&ctx);
		let mut state = test_support::demo_state();
		let mut message = test_support::message(80, Id(20));
		message.content = "Visible ||concealed private spoiler||".into();
		state.inbox.messages = vec![message];
		state.inbox.loaded = true;
		let mut view = MessagingUi {
			inbox_open: true,
			inbox_controls: Controls {
				tab: Tab::Mentions,
				..Default::default()
			},
			..Default::default()
		};
		let frame = |view: &mut MessagingUi, state: &mut State, events| {
			let mut commands = vec![];
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(900.0, 700.0),
					)),
					events,
					..Default::default()
				},
				|_| view.mentions_inbox(&ctx, state, &mut commands),
			);
			assert!(!output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text.contains("concealed private spoiler"))));
			let open = output.shapes.iter().find_map(|shape| match &shape.shape {
				egui::Shape::Text(text) if text.galley.job.text == "Open message" => {
					Some(text.galley.rect.translate(text.pos.to_vec2()).center())
				}
				_ => None,
			});
			output.drop_without_applying_deltas();
			(open, commands)
		};
		frame(&mut view, &mut state, vec![]);
		let point = frame(&mut view, &mut state, vec![]).0.unwrap();
		for pressed in [true, false] {
			frame(
				&mut view,
				&mut state,
				vec![
					egui::Event::PointerMoved(point),
					egui::Event::PointerButton {
						pos: point,
						button: egui::PointerButton::Primary,
						pressed,
						modifiers: egui::Modifiers::NONE,
					},
				],
			);
		}
		assert!(!view.inbox_open && state.inbox.messages.is_empty());
		assert_eq!(state.selected, Some(Id(20)));
		assert!(
			state.search_target.is_none(),
			"Keep the source window until the centred page succeeds"
		);
		assert!(state.history_pending);
		view.inbox_open = true;
		state.inbox.loaded = true;
		frame(&mut view, &mut state, vec![]);
		frame(
			&mut view,
			&mut state,
			vec![egui::Event::Key {
				key: egui::Key::Escape,
				physical_key: None,
				pressed: true,
				repeat: false,
				modifiers: egui::Modifiers::NONE,
			}],
		);
		assert!(!view.inbox_open && !state.inbox.loaded);
	}

	#[test]
	fn bookmarks_icon_opens_saved_and_inbox_icon_restores_its_last_tab() {
		let mut state = test_support::demo_state();
		let mut view = MessagingUi::default();
		view.inbox_controls.last_inbox_tab = Tab::Mentions;
		let mut commands = Vec::new();
		view.toggle_inbox_surface(&mut state, &mut commands, true);
		assert!(view.inbox_open);
		assert_eq!(view.inbox_controls.tab, Tab::Saved);
		assert!(view.inbox_surface_active(true) && !view.inbox_surface_active(false));
		assert!(
			commands
				.iter()
				.any(|command| matches!(command, Command::InboxAction { .. })),
			"Bookmarks requests the saved page"
		);
		commands.clear();
		// The other icon switches surfaces in place instead of closing the popover.
		view.toggle_inbox_surface(&mut state, &mut commands, false);
		assert!(view.inbox_open);
		assert_eq!(view.inbox_controls.tab, Tab::Mentions);
		assert!(view.inbox_surface_active(false) && !view.inbox_surface_active(true));
		// Clicking the active icon again closes it.
		view.toggle_inbox_surface(&mut state, &mut commands, false);
		assert!(!view.inbox_open);
		assert!(!view.inbox_surface_active(false) && !view.inbox_surface_active(true));
		// Reopening a closed popover needs no stale tab state.
		commands.clear();
		view.open_inbox_surface(&mut state, &mut commands, false);
		assert_eq!(view.inbox_controls.tab, Tab::Mentions);
		assert!(!commands.is_empty());
	}

	#[test]
	fn popover_closes_on_escape_and_outside_clicks_but_not_its_own_icons() {
		let ctx = egui::Context::default();
		crate::design::apply(&ctx);
		let mut state = test_support::demo_state();
		let mut view = MessagingUi {
			inbox_open: true,
			..Default::default()
		};
		let icon = egui::Rect::from_min_size(egui::pos2(840.0, 4.0), egui::vec2(28.0, 28.0));
		let frame = |view: &mut MessagingUi, state: &mut State, events| {
			// Simulate the title strip painting its Inbox icon before the popover.
			view.inbox_icons = [Some((icon, true)), None];
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(900.0, 700.0),
					)),
					events,
					..Default::default()
				},
				|_| view.mentions_inbox(&ctx, state, &mut Vec::new()),
			);
			output.drop_without_applying_deltas();
		};
		let click = |pos: egui::Pos2, pressed: bool| {
			vec![
				egui::Event::PointerMoved(pos),
				egui::Event::PointerButton {
					pos,
					button: egui::PointerButton::Primary,
					pressed,
					modifiers: egui::Modifiers::NONE,
				},
			]
		};
		frame(&mut view, &mut state, vec![]);
		frame(&mut view, &mut state, vec![]);
		assert_eq!(view.inbox_anchor, Some(icon));
		for pressed in [true, false] {
			frame(&mut view, &mut state, click(icon.center(), pressed));
		}
		assert!(view.inbox_open, "an icon click is the icon's own toggle");
		for pressed in [true, false] {
			frame(
				&mut view,
				&mut state,
				click(egui::pos2(40.0, 600.0), pressed),
			);
		}
		assert!(!view.inbox_open, "a click outside the popover closes it");
		view.open_inbox_surface(&mut state, &mut Vec::new(), true);
		frame(&mut view, &mut state, vec![]);
		let escape = egui::Event::Key {
			key: egui::Key::Escape,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: egui::Modifiers::NONE,
		};
		let popup_id = egui::Id::unique("synthetic-inbox-popup");
		egui::Popup::open_id(&ctx, popup_id);
		frame(&mut view, &mut state, vec![escape.clone()]);
		assert!(
			view.inbox_open,
			"an open popup must prevent Escape from closing the inbox popover"
		);
		egui::Popup::close_id(&ctx, popup_id);
		let mut modal_frame = |events| {
			view.inbox_icons = [Some((icon, true)), None];
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(900.0, 700.0),
					)),
					events,
					..Default::default()
				},
				|_| {
					egui::Modal::new(egui::Id::unique("synthetic-inbox-modal")).show(&ctx, |ui| {
						ui.label("Foreground modal");
					});
					view.mentions_inbox(&ctx, &mut state, &mut Vec::new());
				},
			);
			output.drop_without_applying_deltas();
		};
		modal_frame(vec![]);
		modal_frame(vec![escape.clone()]);
		assert!(
			view.inbox_open,
			"a foreground modal must prevent Escape from closing the inbox popover"
		);
		frame(&mut view, &mut state, vec![]);
		frame(&mut view, &mut state, vec![escape]);
		assert!(!view.inbox_open, "Escape closes the popover");
	}
}
