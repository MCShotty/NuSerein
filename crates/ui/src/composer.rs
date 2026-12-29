//! Composer input, edits, replies and attachment staging.
use super::{
	AttachmentPaste, Command, Freshness, Id, MAX_DRAFT_BYTES, MentionWrite, MessagingUi,
	PasteTarget, RichText, State, SubmittedEdit, TextEdit, attachments, composer_cap, design,
	dialog, emoji_picker, emoticons, formatting, icons, mention_switch, mentions, oversized_text,
	text_menu, user_menu,
};

fn paste_shortcut(
	os: egui::os::OperatingSystem,
	key: egui::Key,
	modifiers: egui::Modifiers,
) -> bool {
	match key {
		egui::Key::Paste => true,
		egui::Key::V => {
			!modifiers.alt
				&& !modifiers.shift
				&& if os == egui::os::OperatingSystem::Mac {
					modifiers.command || modifiers.mac_cmd
				} else {
					modifiers.command || modifiers.ctrl
				}
		}
		egui::Key::Insert => {
			os == egui::os::OperatingSystem::Windows
				&& modifiers.shift
				&& !modifiers.alt
				&& !modifiers.ctrl
				&& !modifiers.command
		}
		_ => false,
	}
}

fn changes_paste_target(event: &egui::Event) -> bool {
	matches!(
		event,
		egui::Event::Text(_)
			| egui::Event::Paste(_)
			| egui::Event::PasteImage(_)
			| egui::Event::Cut
			| egui::Event::Ime(_)
			| egui::Event::PointerButton { pressed: true, .. }
			| egui::Event::Key { pressed: true, .. }
	)
}

pub(super) fn paste_replacement(
	text: &str,
	cursor: Option<egui::text::CCursorRange>,
	pasted: &str,
) -> String {
	let (start, end) = cursor.map_or((text.len(), text.len()), |range| {
		let [start, end] = range.sorted_cursors();
		let byte = |index| {
			text.char_indices()
				.nth(index)
				.map_or(text.len(), |(byte, _)| byte)
		};
		(byte(start.index.0), byte(end.index.0))
	});
	let mut result = String::with_capacity(text.len() - (end - start) + pasted.len());
	result.push_str(&text[..start]);
	result.push_str(pasted);
	result.push_str(&text[end..]);
	result
}

// Match the native editor's deletion helpers when a key and paste share a frame.
fn project_delete_key(
	os: egui::os::OperatingSystem,
	key: egui::Key,
	modifiers: egui::Modifiers,
	galley: &egui::Galley,
	text: &mut String,
	range: &mut egui::text::CCursorRange,
) {
	use egui::{
		Key, TextBuffer as _,
		text::{CCursor, CCursorRange},
	};
	let cursor = match key {
		Key::Backspace => {
			if modifiers.mac_cmd {
				text.delete_paragraph_before_cursor(galley, range)
			} else if let Some(cursor) = range.single() {
				if modifiers.alt || modifiers.ctrl {
					text.delete_previous_word(cursor)
				} else {
					text.delete_previous_char(cursor)
				}
			} else {
				text.delete_selected(range)
			}
		}
		Key::Delete if !modifiers.shift || os != egui::os::OperatingSystem::Windows => {
			let cursor = if modifiers.mac_cmd {
				text.delete_paragraph_after_cursor(galley, range)
			} else if let Some(cursor) = range.single() {
				if modifiers.alt || modifiers.ctrl {
					text.delete_next_word(cursor)
				} else {
					text.delete_next_char(cursor)
				}
			} else {
				text.delete_selected(range)
			};
			CCursor {
				prefer_next_row: true,
				..cursor
			}
		}
		Key::H if modifiers.ctrl => text.delete_previous_char(range.primary),
		Key::K if modifiers.ctrl => text.delete_paragraph_after_cursor(galley, range),
		Key::U if modifiers.ctrl => text.delete_paragraph_before_cursor(galley, range),
		Key::W if modifiers.ctrl => {
			if let Some(cursor) = range.single() {
				text.delete_previous_word(cursor)
			} else {
				text.delete_selected(range)
			}
		}
		_ => return,
	};
	*range = CCursorRange::one(cursor);
}

/// One viewer; identity is independent of the attachment's position in the tray.
pub(super) struct StagedImage {
	target: (u64, Id, u64),
	trigger: Option<egui::Id>,
	preview: egui::TextureHandle,
	full: Option<Option<egui::TextureHandle>>,
}

/// Modal draft for renaming a staged attachment, editing its alt text (<= 1024 chars),
/// and toggling its spoiler flag prior to upload.
pub(super) struct AttachmentEditDraft {
	pub(super) generation: u64,
	pub(super) channel: Id,
	pub(super) key: u64,
	pub(super) filename: String,
	pub(super) description: String,
	pub(super) spoiler: bool,
	pub(super) error: Option<String>,
}

fn validate_attachment_filename(raw: &str) -> Result<String, &'static str> {
	let trimmed = raw.trim();
	if trimmed.is_empty()
		|| trimmed == "."
		|| trimmed == ".."
		|| trimmed.len() > 256
		|| trimmed
			.chars()
			.any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
	{
		return Err("attachments-edit-invalid-filename");
	}
	Ok(trimmed.to_owned())
}

impl MessagingUi {
	fn staged_image_index(&self, state: &State, target: (u64, Id, u64)) -> Option<usize> {
		let (generation, channel, key) = target;
		let allowed = if state.is_forum(channel) {
			self.forum.can_preview_draft(channel) && state.can_attach_post(channel)
		} else {
			state.can_attach(channel)
		};
		if generation != state.generation
			|| state.selected != Some(channel)
			|| !allowed
			|| state.browse_channels.is_some()
		{
			return None;
		}
		let index = self
			.attachment_spoilers
			.iter()
			.position(|entry| *entry == (key, false))?;
		(index < self.attachment_files.len()).then_some(index)
	}

	pub(super) fn open_staged_image(
		&mut self,
		ctx: &egui::Context,
		target: (u64, Id, u64),
		trigger: egui::Id,
		preview: &egui::TextureHandle,
	) {
		self.staged_image = Some(StagedImage {
			target,
			trigger: Some(trigger),
			preview: preview.clone(),
			full: None,
		});
		ctx.request_repaint();
	}

	/// Target for the desktop's one bounded local preview worker. No path leaves the desktop.
	pub fn staged_image_target(&self, state: &State) -> Option<(u64, Id, u64)> {
		let image = self.staged_image.as_ref()?;
		self.staged_image_index(state, image.target)?;
		Some(image.target)
	}

	pub fn set_staged_image_result(
		&mut self,
		ctx: &egui::Context,
		state: &State,
		target: (u64, Id, u64),
		pixels: Option<egui::ColorImage>,
	) {
		if self.staged_image_target(state) != Some(target) {
			return;
		}
		if let Some(image) = &mut self.staged_image {
			image.full = Some(pixels.map(|pixels| {
				ctx.load_texture("staged-full-image", pixels, egui::TextureOptions::LINEAR)
			}));
			ctx.request_repaint();
		}
	}

	/// Fixture-only: display a staged selection using synthetic pixels, not a file or request.
	#[cfg(any(test, feature = "demo"))]
	pub fn preview_staged_image(&mut self, ctx: &egui::Context, state: &State, index: usize) {
		let Some(&(key, false)) = self.attachment_spoilers.get(index) else {
			return;
		};
		let Some(channel) = state.selected else {
			return;
		};
		let target = (state.generation, channel, key);
		if self.staged_image_index(state, target).is_some()
			&& let Some(preview) = self.attachment_textures(ctx).get(index).cloned().flatten()
		{
			self.staged_image = Some(StagedImage {
				target,
				trigger: None,
				preview: preview.clone(),
				full: Some(Some(preview)),
			});
		}
	}

	pub(super) fn show_staged_image(&mut self, ctx: &egui::Context, state: &State) -> bool {
		let Some(image) = self.staged_image.take() else {
			return false;
		};
		let Some(index) = self.staged_image_index(state, image.target) else {
			return false;
		};
		let filename = &self.attachment_files[index].0;
		let texture = image
			.full
			.as_ref()
			.and_then(Option::as_ref)
			.unwrap_or(&image.preview);
		let width = (ctx.content_rect().width() - 72.0).clamp(1.0, 1000.0);
		let height = (ctx.content_rect().height() - 160.0).clamp(1.0, 720.0);
		let size = texture.size_vec2();
		let fit = (width / size.x).min(height / size.y).min(1.0);
		let status = match &image.full {
			None => Some("attachments-pending-viewer-loading"),
			Some(None) => Some("attachments-pending-viewer-full-size-unavailable"),
			Some(Some(_)) => None,
		};
		let mut preview =
			dialog::Dialog::new(("staged-image", image.target), filename).width(width + 24.0);
		if let Some(status) = status {
			preview = preview.subtitle(crate::i18n::translate(status));
		}
		let result = preview.show(ctx, |body| {
			body.content(|ui| {
				let (stage, _) = ui.allocate_exact_size(
					egui::vec2(ui.available_width(), height),
					egui::Sense::hover(),
				);
				let rect = egui::Rect::from_center_size(stage.center(), size * fit);
				ui.painter().image(
					texture.id(),
					rect,
					egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
					egui::Color32::WHITE,
				);
			});
		});
		if result.close {
			if let Some(trigger) = image.trigger {
				ctx.memory_mut(|memory| memory.request_focus(trigger));
			}
			ctx.request_repaint();
			false
		} else {
			self.staged_image = Some(image);
			true
		}
	}

	pub(super) fn retire_menu_paste(&mut self, state: &mut State) {
		let stale = |(generation, channel, _)| {
			generation != state.generation || Some(channel) != state.selected
		};
		let composer = self.menu_paste.is_some_and(stale);
		let forum = self.forum.paste.is_some_and(stale);
		if composer {
			self.menu_paste = None;
		}
		if forum {
			self.forum.paste = None;
		}
		if composer || forum {
			self.cancel_paste(state);
		}
	}

	pub fn paste_target_current(
		&self,
		ctx: &egui::Context,
		state: &State,
		origin: &PasteTarget,
	) -> bool {
		origin.generation == state.generation
			&& Some(origin.channel) == state.selected
			&& ctx.memory(|memory| {
				memory.has_focus(origin.widget) && memory.top_modal_layer().is_none()
			}) && !egui::Popup::is_any_open(ctx)
			&& origin.text == self.paste_field(state, origin.channel, origin.widget)
			&& origin.cursor
				== egui::TextEdit::load_state(ctx, origin.widget)
					.and_then(|editor| editor.cursor.char_range())
			&& !ctx.input(|input| input.events.iter().any(changes_paste_target))
	}

	pub fn cancel_paste(&mut self, state: &mut State) {
		self.composer_notice(
			state,
			"Paste cancelled; focus the message and paste again",
			"composer-paste-cancelled",
			design::Level::Warning,
		);
	}

	// `State::status` is retained for callers that inspect the last outcome. In the
	// signed-in UI it is not a visible status line, so an explicit composer action
	// also needs a transient notice. Toasts coalesce repeated identical notices.
	fn composer_notice(
		&mut self,
		state: &mut State,
		status: &'static str,
		key: &'static str,
		level: design::Level,
	) {
		state.status = status;
		self.toasts.push(level, crate::i18n::translate(key));
	}

	// Core retains static status strings for its callers. Translate the known
	// admission failures only at the presentation boundary.
	pub(super) fn composer_send_failure(&mut self, state: &State) {
		if state.status == "Slowmode is active in this channel; wait before sending again" {
			let text = if let Some(remaining) = state
				.selected
				.and_then(|channel| state.slowmode_remaining(channel, std::time::Instant::now()))
			{
				let secs = (remaining.as_millis().div_ceil(1000) as u32).max(1);
				let formatted = format_slowmode_duration(secs);
				crate::i18n::translate_args(
					"composer-slowmode-cooldown",
					&[("remaining", &formatted)],
				)
			} else {
				state.status.to_owned()
			};
			self.toasts.push(design::Level::Warning, text);
			return;
		}
		let key = match state.status {
			"Nitro is required to use this sticker outside its server" => "composer-sticker-nitro",
			"This sticker is unavailable in this conversation" => "composer-sticker-unavailable",
			"Sending is unavailable with the current connection or permissions" => {
				"composer-gif-unavailable"
			}
			"Attach up to 10 files per message" => "composer-attachment-count",
			"Attachment filename is invalid or too long" => "composer-attachment-name",
			"Send exceeds the session input budget" => "composer-send-budget",
			_ => "composer-send-failed",
		};
		self.toasts
			.push(design::Level::Warning, crate::i18n::translate(key));
	}

	fn paste_field<'a>(&'a self, state: &'a State, channel: Id, target: egui::Id) -> &'a str {
		if self.edit_widget_id == Some(target)
			&& let Some((edit_channel, _, text)) = &self.editing
			&& *edit_channel == channel
		{
			text
		} else if let Some(text) = self.forum.paste_text(target) {
			text
		} else {
			state.drafts.get(&channel).map_or("", String::as_str)
		}
	}

	/// Native text stays in this frame's editor event stream. Only attachment preparation
	/// and a menu/file-only clipboard read need the worker.
	pub(super) fn clipboard_paste(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		channel: Id,
		target: egui::Id,
		allowed: bool,
	) {
		let menu = match self.menu_paste.take() {
			Some((generation, paste_channel, widget))
				if generation == state.generation
					&& paste_channel == channel
					&& widget == target =>
			{
				true
			}
			Some(_) => {
				self.cancel_paste(state);
				false
			}
			None => false,
		};
		let enabled = allowed && (menu || ctx.memory(|memory| memory.has_focus(target)));
		let os = ctx.os();
		let released = ctx.input(|input| {
			input.events.iter().any(|event| {
				matches!(event, egui::Event::Key { key, pressed: false, .. }
					if matches!(key, egui::Key::V | egui::Key::Paste | egui::Key::Insert))
			})
		});
		let mut injected_text = false;
		if let Some((origin, text)) = self.pasted_text.take() {
			if enabled
				&& origin.channel == channel
				&& origin.widget == target
				&& self.paste_target_current(ctx, state, &origin)
			{
				ctx.input_mut(|input| input.events.insert(0, egui::Event::Paste(text)));
				injected_text = true;
			} else {
				self.cancel_paste(state);
			}
		}
		let triggered = menu
			|| ctx.input(|input| {
				input.events.iter().any(|event| {
					matches!(event, egui::Event::Paste(_) | egui::Event::PasteImage(_))
						|| matches!(event, egui::Event::Key { key, pressed, repeat: false, modifiers, .. }
					if paste_shortcut(os, *key, *modifiers) && (*pressed || !self.paste_key_handled))
				})
			});
		if !enabled || !triggered {
			if released {
				self.paste_key_handled = false;
			}
			return;
		}
		if enabled {
			let editing = self.edit_widget_id == Some(target) && self.has_edit_in(Some(channel));
			let forum_title = target == super::forum::title_id();
			let forum_body = target == super::forum::body_id();
			let original = self.paste_field(state, channel, target);
			let origin = PasteTarget {
				generation: state.generation,
				channel,
				widget: target,
				text: original.to_owned(),
				cursor: egui::TextEdit::load_state(ctx, target)
					.and_then(|editor| editor.cursor.char_range()),
				text_attachment: !editing && !forum_title,
			};
			let max_content = if forum_title {
				client_core::forum::MAX_TITLE
			} else if forum_body {
				client_core::MAX_CONTENT
			} else {
				state.content_limit()
			};
			let max_bytes = if editing || forum_title {
				max_content * 4
			} else if forum_body {
				MAX_DRAFT_BYTES
			} else {
				MAX_DRAFT_BYTES.saturating_sub(state.draft_bytes())
					+ state.drafts.get(&channel).map_or(0, String::capacity)
			};
			let mut projected = origin.text.clone();
			let mut cursor = origin.cursor;
			let mut request = AttachmentPaste {
				target: origin,
				text: None,
				image: None,
			};
			let mut requested = false;
			let mut too_large = false;
			let mut image_too_large = false;
			let mut attachment_unavailable = false;
			let width = ctx
				.read_response(target)
				.map_or(f32::INFINITY, |response| response.rect.width());
			let font = egui::TextStyle::Body.resolve(&ctx.style_of(ctx.theme()));
			let cached_galley = self.composer_layout.cached_galley(&projected);
			let mut events = ctx.input_mut(|input| std::mem::take(&mut input.events));
			{
				let native_text = events
					.iter()
					.any(|event| matches!(event, egui::Event::Paste(_)));
				let native_image = events
					.iter()
					.any(|event| matches!(event, egui::Event::PasteImage(_)));
				// eframe consumes shortcut key-down even for a file-only clipboard. Its
				// key-up is the fallback, and must not repeat a supplied text/image paste.
				let shortcut = events.iter().any(|event| {
					matches!(event, egui::Event::Key { key, pressed, repeat: false, modifiers, .. }
						if paste_shortcut(os, *key, *modifiers) && (*pressed || !self.paste_key_handled))
				});
				if (native_text && !injected_text) || native_image || shortcut {
					self.paste_key_handled = true;
				}
				events.retain_mut(|event| match event {
					egui::Event::Paste(text) => {
						if text.len() > MAX_DRAFT_BYTES {
							too_large = true;
							return false;
						}
						if text.contains('\r') {
							*text = text.replace("\r\n", "\n").replace('\r', "\n");
						}
						let replacement = paste_replacement(&projected, cursor, text);
						let content = if editing || forum_title {
							replacement.as_str()
						} else {
							model::message_options::content(&replacement).0
						};
						if content.chars().count() > max_content {
							if !editing
								&& !forum_title && (state.can_attach(channel)
								|| (forum_body && state.can_attach_post(channel)))
								&& !requested
							{
								request.target.text = projected.clone();
								request.target.cursor = cursor;
								request.text = Some(std::mem::take(text));
								requested = true;
							} else {
								too_large = true;
							}
							return false;
						}
						if replacement.len() > max_bytes {
							too_large = true;
							return false;
						}
						let start = cursor.map_or(projected.chars().count(), |range| {
							range.sorted_cursors()[0].index.0
						});
						cursor = Some(egui::text::CCursorRange::one(egui::text::CCursor::new(
							start + text.chars().count(),
						)));
						projected = replacement;
						true
					}
					egui::Event::PasteImage(image) => {
						// The text representation is authoritative when a backend supplies both.
						attachment_unavailable |= !native_text && editing;
						if !native_text && !editing && !requested {
							if image.pixels.len() > 4 * 1024 * 1024 {
								image_too_large = true;
							} else {
								request.image = Some(image.clone());
								requested = true;
							}
						}
						false
					}
					egui::Event::Key { key, modifiers, .. }
						if paste_shortcut(os, *key, *modifiers) =>
					{
						false
					}
					egui::Event::Key {
						key,
						pressed: true,
						modifiers,
						..
					} => {
						let (key, modifiers) = (*key, *modifiers);
						let galley = cached_galley
							.as_ref()
							.filter(|galley| galley.job.text == projected)
							.cloned()
							.unwrap_or_else(|| {
								ctx.fonts_mut(|fonts| {
									fonts.layout(
										projected.clone(),
										font.clone(),
										egui::Color32::WHITE,
										width,
									)
								})
							});
						let mut range = cursor.unwrap_or_else(|| {
							egui::text::CCursorRange::one(egui::text::CCursor::end_of_str(
								&projected,
							))
						});
						if !range.on_event(os, event, &galley, target) {
							project_delete_key(
								os,
								key,
								modifiers,
								&galley,
								&mut projected,
								&mut range,
							);
						}
						cursor = Some(range);
						true
					}
					egui::Event::Cut => {
						if let Some(range) = cursor {
							use egui::TextBuffer as _;
							cursor = Some(egui::text::CCursorRange::one(
								projected.delete_selected(&range),
							));
						}
						true
					}
					egui::Event::Text(text) => {
						let start = cursor.map_or(projected.chars().count(), |range| {
							range.sorted_cursors()[0].index.0
						});
						projected = paste_replacement(&projected, cursor, text);
						cursor = Some(egui::text::CCursorRange::one(egui::text::CCursor::new(
							start + text.chars().count(),
						)));
						true
					}
					_ => true,
				});
				requested |= !native_text && !native_image && (shortcut || menu);
			}
			ctx.input_mut(|input| input.events = events);
			if attachment_unavailable {
				self.composer_notice(
					state,
					"Attaching files is unavailable here",
					"lib-ime-updates-text-attachments-unavailable-right-now",
					design::Level::Error,
				);
			}
			if too_large {
				self.composer_notice(
					state,
					"Pasted text exceeds the draft limit",
					"composer-paste-too-large",
					design::Level::Error,
				);
			}
			if image_too_large {
				self.composer_notice(
					state,
					"Paste an image with at most 4 million pixels",
					"composer-paste-image-too-large",
					design::Level::Error,
				);
			}
			if requested {
				self.attachment_paste_requested = Some(request);
				self.upload_busy = true;
			}
		}
		if released {
			self.paste_key_handled = false;
		}
	}
	pub(super) fn empty_edit_delete_revision(
		state: &State,
		channel: Id,
		message: Id,
	) -> Option<u64> {
		if state.selected != Some(channel)
			|| state.freshness != Freshness::Fresh
			|| !state.can_edit(channel, message)
			|| !state.can_delete(channel, message)
			|| state.message_actions.edit_pending(channel, message)
		{
			return None;
		}
		let row = state.timeline.get(message)?;
		(matches!(row.kind, 0 | 19)
			&& !row.unsupported
			&& !row.ephemeral
			&& !row.content.trim().is_empty()
			&& row.attachments.is_empty()
			&& row.embeds.is_empty()
			&& row.sticker_items.is_empty()
			&& row.components.is_empty()
			&& !row.extra_content.any()
			&& row.poll.is_none()
			&& row.interaction.is_none())
		.then_some(row.revision)
	}
	pub fn has_edit(&self) -> bool {
		self.editing.is_some()
	}
	pub fn has_edit_in(&self, channel: Option<Id>) -> bool {
		self.editing
			.as_ref()
			.is_some_and(|(edit_channel, _, _)| Some(*edit_channel) == channel)
	}
	pub fn messages_deleted(&mut self, ctx: &egui::Context, channel: Id, ids: &[Id]) {
		if ids.len() > 100 {
			return;
		}
		if self
			.deleting
			.is_some_and(|(c, id)| c == channel && ids.contains(&id))
		{
			self.deleting = None;
		}
		let Some((edit_channel, message, _)) = &self.editing else {
			return;
		};
		if *edit_channel != channel || !ids.contains(message) {
			return;
		}
		let untouched = self
			.edit_modified
			.is_some_and(|(c, id, modified)| c == channel && id == *message && !modified);
		if let Some(id) = self.edit_widget_id {
			if untouched {
				egui::text_edit::TextEditState::default().store(ctx, id);
			} else if let Some(mut editor) = egui::text_edit::TextEditState::load(ctx, id) {
				editor.clear_undoer();
				editor.store(ctx, id);
			}
		}
		self.edit_sent = None;
		self.edit_undo_cleared = true;
		if untouched {
			self.editing = None;
			self.edit_modified = None;
			self.edit_widget_id = None;
			self.edit_closed_channel = Some(channel);
		}
	}
	/// Preserves raw active text on failed edits and reconciles unavailable messages.
	pub(super) fn reconcile_edit(&mut self, state: &mut State) {
		let Some((channel, id, content)) = &self.editing else {
			self.edit_modified = None;
			self.edit_undo_cleared = false;
			return;
		};
		// Keep the raw editor text on rejection/interruption; the recovery queue holds
		// the transformed payload, which must not replace the user's draft.
		if let Some(index) = state
			.message_actions
			.failed_edits
			.iter()
			.position(|(c, message, _)| c == channel && message == id)
		{
			state.message_actions.failed_edits.remove(index);
			self.edit_sent = None;
		}
		if self
			.edit_modified
			.is_none_or(|(c, message, _)| c != *channel || message != *id)
		{
			self.edit_undo_cleared = false;
			let modified = state
				.timeline
				.get(*id)
				.filter(|message| message.channel == *channel)
				.is_none_or(|message| message.content != *content);
			self.edit_modified = Some((*channel, *id, modified));
		}
		if state.selected == Some(*channel)
			&& state.timeline.get(*id).is_none()
			&& self.edit_modified.is_some_and(|(_, _, modified)| !modified)
		{
			self.editing = None;
			self.edit_modified = None;
			self.edit_sent = None;
		}
	}
	pub(super) fn clear_draft(&mut self, state: &mut State, channel: Id) {
		if self.draft_restore_pending {
			// Preserve an explicit clear until the outstanding disk snapshot is merged.
			state.drafts.insert(channel, String::new());
		} else {
			state.drafts.remove(&channel);
		}
		self.draft_changes.push(channel);
	}
	pub(super) fn restore_pending(&mut self, state: &mut State, channel: Id, nonce: &str) {
		if let Some(index) = state.pending.iter().position(|p| {
			p.nonce == nonce && p.channel == channel && p.delivery != model::Delivery::Sending
		}) {
			if !state.drafts.contains_key(&channel) && state.drafts.len() >= 64 {
				self.composer_notice(
					state,
					"Draft budget full. Clear an existing draft before restoring pending text",
					"composer-restore-draft-budget",
					design::Level::Warning,
				);
			} else if state.pending[index].reply_conflicts(state.reply) {
				// Restoring now would send this text to the newer reply's author.
				self.composer_notice(
					state,
					"Cancel the current reply before restoring this message",
					"composer-restore-reply-conflict",
					design::Level::Warning,
				);
			} else if state.drafts.get(&channel).is_none_or(String::is_empty) {
				let pending = state.pending.remove(index);
				if !pending.attachments.is_empty() {
					self.composer_notice(
						state,
						"Text restored; reselect the attachment before sending again",
						"composer-restore-reselect-attachment",
						design::Level::Info,
					);
				}
				state.drafts.insert(channel, pending.content);
				self.draft_changes.push(channel);
				// The reply goes back with its caption; a matching active reply is kept as is.
				if state.reply.is_none() && state.selected == Some(channel) {
					state.reply = pending
						.reply
						.filter(|reply| !state.timeline.is_deleted(reply.target()));
				}
			} else {
				self.composer_notice(
					state,
					"Keep or clear the existing draft before restoring pending text",
					"composer-restore-existing-draft",
					design::Level::Warning,
				);
			}
		}
	}
	/// Remembers the author seen while the target was loaded, so jumping to the latest
	/// page or a send that comes back keeps naming who is being replied to.
	pub(super) fn reply_author(&mut self, state: &State, target: Id) -> String {
		if let Some(message) = state.timeline.get(target) {
			if self
				.reply_author
				.as_ref()
				.is_none_or(|(id, name)| *id != target || *name != message.author.name)
			{
				self.reply_author = Some((target, message.author.name.clone()));
			}
		} else if self
			.reply_author
			.as_ref()
			.is_some_and(|(id, _)| *id != target)
		{
			self.reply_author = None;
		}
		self.reply_author
			.as_ref()
			.filter(|(id, _)| *id == target)
			.map_or_else(
				|| crate::i18n::translate("composer-earlier-author"),
				|(_, name)| name.clone(),
			)
	}
	pub(super) fn submit_composer(
		&mut self,
		state: &mut State,
		ctx: &egui::Context,
		commands: &mut Vec<Command>,
	) {
		let Some(channel) = state.selected else {
			return;
		};
		if self.upload_busy || self.image_share_requested.is_some() || !state.can_send(channel) {
			return;
		}
		let draft = state.drafts.get(&channel).map_or("", String::as_str);
		let has_files = !self.selected_files().is_empty();
		let attempted = !model::message_options::content(draft).0.trim().is_empty() || has_files;
		if !has_files && let Some(assets) = model::ImageShare::markdown_only(draft) {
			if !state.can_attach(channel) {
				self.composer_notice(
					state,
					"Attaching images is unavailable here; add text to send a named link.",
					"composer-attach-denied",
					design::Level::Warning,
				);
				return;
			}
			self.image_share_requested =
				Some((state.generation, channel, assets, draft.to_owned()));
			return;
		}
		let original_draft = if self.convert_emoticons {
			state.drafts.get_mut(&channel).map(|draft| {
				let converted = emoticons::convert(draft);
				std::mem::replace(draft, converted)
			})
		} else {
			None
		};
		if let Some(command) = state.prepare_send_with_attachments(
			&self
				.selected_files()
				.iter()
				.map(|(name, _)| name.as_str())
				.collect::<Vec<_>>(),
		) {
			// Consume this selection once, before desktop dispatch.
			self.stage_pending_upload(ctx, &command);
			self.timeline.follow_latest(state);
			commands.push(command);
		} else {
			if let Some(original) = original_draft {
				state.drafts.insert(channel, original);
			}
			if attempted {
				self.composer_send_failure(state);
			}
		}
	}
	/// Submits message drafts or edits after applying the device conversion preference.
	/// Accept or ignore a pending message request, as in Discord's request conversation view.
	pub(super) fn message_request_bar(&mut self, ui: &mut egui::Ui, state: &State, channel: Id) {
		let colors = design::palette(ui);
		let language = self.language;
		let enabled = !state.user_action_pending();
		ui.add_space(6.0);
		egui::Frame::new()
			.fill(colors.raised)
			.stroke(egui::Stroke::new(1.0, colors.border))
			.corner_radius(8)
			.inner_margin(egui::Margin::symmetric(14, 10))
			.show(ui, |ui| {
				ui.set_width(ui.available_width());
				ui.horizontal(|ui| {
					ui.spacing_mut().item_spacing.x = 8.0;
					let actions = 2.0 * 96.0 + 8.0 + 16.0;
					ui.allocate_ui_with_layout(
						egui::vec2((ui.available_width() - actions).max(120.0), 0.0),
						egui::Layout::top_down(egui::Align::Min),
						|ui| {
							ui.spacing_mut().item_spacing.y = 2.0;
							ui.label(
								design::semibold(ui, language.text("message-request-title"), 15.0)
									.color(colors.text_strong),
							);
							ui.add(
								egui::Label::new(
									RichText::new(language.text("message-request-banner"))
										.size(13.0)
										.color(colors.muted),
								)
								.wrap(),
							);
						},
					);
					ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
						if ui
							.add_enabled_ui(enabled, |ui| {
								design::button(
									ui,
									&language.text("message-request-ignore"),
									design::ButtonKind::Outline,
								)
							})
							.inner
							.clicked()
						{
							self.user_action = Some(user_menu::Action::MessageRequest {
								channel,
								accept: false,
							});
						}
						if ui
							.add_enabled_ui(enabled, |ui| {
								design::button(
									ui,
									&language.text("message-request-accept"),
									design::ButtonKind::Primary,
								)
							})
							.inner
							.clicked()
						{
							self.user_action = Some(user_menu::Action::MessageRequest {
								channel,
								accept: true,
							});
						}
					});
				});
			});
		ui.add_space(8.0);
	}
	pub(super) fn composer(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		channel: Id,
		ctx: &egui::Context,
		commands: &mut Vec<Command>,
	) {
		let had_edit = self.editing.is_some();
		self.reconcile_edit(state);
		let closed_here = self.edit_closed_channel.take() == Some(channel);
		if closed_here || (had_edit && self.editing.is_none()) {
			egui::text_edit::TextEditState::default()
				.store(ctx, ui.make_persistent_id("message-edit"));
			ui.weak(crate::i18n::translate(
				"lib-composer-message-deleted-the-unchanged-edit-was-closed",
			));
			ctx.request_repaint();
			return;
		}
		let colors = crate::design::palette(ui);
		let keyboard_enabled = !self.switcher_frame
			&& !self.switcher.is_open()
			&& ctx.memory(|memory| memory.top_modal_layer().is_none());
		let popup_was_open = egui::Popup::is_any_open(ctx);
		fn ime_updates_text(event: &egui::Event) -> bool {
			match event {
				egui::Event::Ime(
					egui::ImeEvent::Preedit { text, .. } | egui::ImeEvent::Commit(text),
				) => !text.is_empty(),
				egui::Event::Ime(egui::ImeEvent::DeleteSurrounding { .. }) => true,
				_ => false,
			}
		}
		if keyboard_enabled
			&& self.editing.is_none()
			&& !self.ime_active
			&& !egui::Popup::is_any_open(ctx)
			&& ctx.memory(|memory| memory.has_focus(ui.make_persistent_id("message-input")))
			&& state.drafts.get(&channel).is_none_or(String::is_empty)
			&& ctx.input_mut(|input| {
				!input.events.iter().any(ime_updates_text)
					&& crate::keybinds::pressed_exact(
						input,
						self.keybinds.chord(model::KeybindAction::EditLastMessage),
					)
			}) && let Some(message) = state
			.timeline
			.iter()
			.rev()
			.find(|message| !message.unsupported && state.can_edit(channel, message.id))
		{
			self.editing = Some((channel, message.id, message.content.clone()));
			self.edit_modified = None;
			self.composer_edit = None;
			if self.timeline.inline_edit_enabled {
				self.inline_edit_active = true;
				self.timeline.edit_started = true;
				self.timeline.inline_edit_focus = true;
			}
		}
		let editing_key = (!self.inline_edit_active)
			.then(|| {
				self.editing
					.as_ref()
					.filter(|(c, _, _)| *c == channel)
					.map(|(c, id, _)| (*c, *id))
			})
			.flatten();
		let editing_here = editing_key.is_some();
		if let Some((_, id)) = editing_key {
			if state.timeline.get(id).is_some() {
				self.edit_undo_cleared = false;
			} else if !self.edit_undo_cleared {
				let editor_id = ui.make_persistent_id("message-edit");
				if let Some(mut editor) = egui::text_edit::TextEditState::load(ctx, editor_id) {
					editor.clear_undoer();
					editor.store(ctx, editor_id);
				}
				self.edit_undo_cleared = true;
			}
		}
		if !editing_here && !state.can_compose(channel) {
			if self.pending_mention.take().is_some() {
				self.composer_notice(
					state,
					"You don't have permission to mention anyone in this channel.",
					"composer-mention-denied",
					design::Level::Warning,
				);
			}
			// Returning to an edit must restore its focus after visiting a read-only channel.
			self.composer_edit = None;
			self.mention_menu = mentions::Menu::default();
			self.slash_commands.suspend(state, channel);
			self.emoji_picker = emoji_picker::Picker::default();
			self.ime_active = false;
			self.focus_switched_composer = false;
			let gated = state
				.channel(channel)
				.and_then(|c| c.guild)
				.filter(|guild| state.needs_onboarding(*guild));
			if let Some(guild) = gated {
				design::glass_frame(ui, colors.raised, egui::Margin::same(12))
					.corner_radius(design::RADIUS_CONTROL)
					.show(ui, |ui| {
						ui.allocate_ui_with_layout(
							egui::vec2(ui.available_width().max(0.0), design::BUTTON_HEIGHT),
							egui::Layout::right_to_left(egui::Align::Center),
							|ui| {
								if dialog::action(
									ui,
									"lib-composer-onboarding-complete",
									dialog::Action::Primary,
								)
								.clicked()
								{
									state.open_onboarding(guild);
								}
								let hint =
									crate::i18n::translate(if state.verification_pending(guild) {
										"lib-composer-onboarding-rules-pending"
									} else {
										"lib-composer-onboarding-incomplete"
									});
								ui.allocate_ui_with_layout(
									egui::vec2(
										ui.available_width().max(0.0),
										design::BUTTON_HEIGHT,
									),
									egui::Layout::left_to_right(egui::Align::Center),
									|ui| {
										ui.add(
											egui::Label::new(
												egui::RichText::new(&hint).color(colors.muted),
											)
											.truncate(),
										)
										.on_hover_text(&hint);
									},
								);
							},
						);
					});
				return;
			}
			design::glass_frame(ui, colors.raised, egui::Margin::same(12))
				.corner_radius(8)
				.show(ui, |ui| {
					let mut hint = crate::i18n::translate("composer-send-permission");
					ui.add_enabled(
						false,
						TextEdit::singleline(&mut hint)
							.align(egui::Align2::LEFT_CENTER)
							.desired_width(f32::INFINITY)
							.frame(egui::Frame::NONE),
					);
				});
			return;
		}
		let focus_edit =
			keyboard_enabled && editing_key.is_some() && self.composer_edit != editing_key;
		let focus_composer = keyboard_enabled
			&& (std::mem::take(&mut self.focus_switched_composer)
				|| (self.composer_edit != editing_key
					&& (editing_here || self.composer_edit.is_some_and(|(c, _)| c == channel))));
		if self.composer_edit != editing_key {
			self.composer_edit = editing_key;
			self.ime_active = false;
			self.mention_menu = mentions::Menu::default();
			self.emoji_picker = emoji_picker::Picker::default();
		}
		let mut cancel_edit = false;
		if ctx.input(|input| !input.raw.hovered_files.is_empty()) {
			let available = state.can_attach(channel) && !self.attach_busy && !editing_here;
			egui::Frame::new()
				.fill(colors.accent.gamma_multiply(0.12))
				.stroke(egui::Stroke::new(1.5, colors.accent))
				.corner_radius(12)
				.inner_margin(20)
				.show(ui, |ui| {
					ui.set_min_width((ui.available_width() - 2.0).max(0.0));
					ui.label(design::semibold(
						ui,
						crate::i18n::translate_if_key(if available {
							"lib-ime-updates-text-drop-files-to-attach"
						} else {
							"lib-ime-updates-text-attachments-unavailable-right-now"
						}),
						18.0,
					));
					ui.add_space(6.0);
					ui.label(
						egui::RichText::new(crate::i18n::translate_if_key(if available {
							"lib-ime-updates-text-up-to-10-files-500-mb-max-account-limit-applies"
						} else {
							"lib-ime-updates-text-return-to-an-available-conversation-after-the-current-operation-finishes"
						}))
						.color(colors.muted),
					);
				});
			ui.add_space(8.0);
		}
		// Reply/edit context sits flush on top of the input as one rounded block, like Discord.
		let mut cap_top: Option<f32> = None;
		if editing_here {
			let unavailable = editing_key.is_some_and(|(_, id)| state.timeline.get(id).is_none());
			let cap = composer_cap(ui, &colors, |ui| {
				// Reserve controls before laying out the possibly long context text.
				cancel_edit = icons::button(
					ui,
					icons::Icon::Close,
					26.0,
					&crate::i18n::translate("lib-ime-updates-text-cancel-edit"),
				)
				.clicked();
				if unavailable
					&& design::text_action(
						ui,
						&crate::i18n::translate("lib-ime-updates-text-copy-edit-text"),
					)
					.clicked() && let Some((_, _, text)) = &self.editing
				{
					ui.ctx().copy_text(text.clone());
				}
				let mut context = crate::i18n::translate_if_key(if unavailable {
					"lib-ime-updates-text-message-unavailable-unsent-edit"
				} else {
					"lib-ime-updates-text-editing-message"
				});
				if self.edit_sent.is_some() {
					context.push_str(" · ");
					context.push_str(&crate::i18n::translate(
						"lib-ime-updates-text-save-requested-check-the-connection-before-retrying",
					));
				}
				ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
					ui.add(
						egui::Label::new(RichText::new(&context).size(13.0).color(colors.muted))
							.truncate(),
					)
					.on_hover_text(context);
				});
			});
			cap_top = Some(cap.top());
		} else if let Some(reply) = state.reply {
			let author = self.reply_author(state, reply.target());
			let cap = composer_cap(ui, &colors, |ui| {
				ui.spacing_mut().item_spacing.x = 6.0;
				if icons::button(
					ui,
					icons::Icon::Close,
					26.0,
					&crate::i18n::translate("lib-ime-updates-text-cancel-reply"),
				)
				.clicked()
				{
					state.reply = None;
				}
				if let Some(reply) = state.reply.as_mut() {
					mention_switch(ui, &colors, &mut reply.mention);
				}
				if ui
					.add_enabled_ui(state.can_open_reply_target(reply.target()), |ui| {
						design::text_action(
							ui,
							&crate::i18n::translate("lib-ime-updates-text-view-original"),
						)
					})
					.inner
					.on_disabled_hover_text(crate::i18n::translate_if_key(
						if state.timeline.is_deleted(reply.target()) {
							"lib-ime-updates-text-the-original-message-was-deleted"
						} else {
							"lib-ime-updates-text-wait-for-readable-current-message-history"
						},
					))
					.clicked()
				{
					self.timeline.request_reply_target(reply.target());
				}
				let prefix = crate::i18n::translate("lib-ime-updates-text-replying-to");
				let context = format!("{prefix} {author}");
				let mut label = egui::text::LayoutJob::default();
				label.append(
					&format!("{prefix} "),
					0.0,
					egui::TextFormat::simple(egui::FontId::proportional(13.0), colors.muted),
				);
				label.append(
					&author,
					0.0,
					egui::TextFormat::simple(
						egui::FontId::new(13.0, design::semibold_family(ui.ctx())),
						colors.text_strong,
					),
				);
				ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
					ui.add(egui::Label::new(label).truncate())
						.on_hover_text(context);
				});
			});
			cap_top = Some(cap.top());
		}
		let full = state.draft_bytes() >= MAX_DRAFT_BYTES
			|| (!state.drafts.contains_key(&channel) && state.drafts.len() >= 64);
		if full && !editing_here {
			ui.label(crate::i18n::translate(
				"lib-ime-updates-text-draft-budget-full-clear-an-existing-draft-to-continue",
			));
			if state.drafts.contains_key(&channel)
				&& design::button(
					ui,
					&crate::i18n::translate("lib-ime-updates-text-clear-this-draft"),
					design::ButtonKind::Outline,
				)
				.clicked()
			{
				self.clear_draft(state, channel);
			}
			return;
		}
		// Wayland/Fcitx can repeatedly emit empty preedits while idle. Only real
		// composition blocks shortcuts; dismissing an active composition still does.
		let ime_this_frame = keyboard_enabled
			&& (self.ime_active || ctx.input(|i| i.events.iter().any(ime_updates_text)));
		if keyboard_enabled {
			ctx.input(|i| {
				for event in &i.events {
					if let egui::Event::Ime(event) = event {
						match event {
							egui::ImeEvent::Preedit { text, .. } => {
								self.ime_active = !text.is_empty()
							}
							egui::ImeEvent::Commit(_) => self.ime_active = false,
							_ => {}
						}
					}
				}
			});
		}
		let composer_id = ui.make_persistent_id(if editing_here {
			"message-edit"
		} else {
			"message-input"
		});
		if editing_here {
			self.edit_widget_id = Some(composer_id);
		}
		if keyboard_enabled {
			text_menu::restore_focus(ctx, composer_id);
		}
		// Typing while nothing has keyboard focus starts writing in the composer, like Discord.
		// Focus moves before the editor runs this frame, so it also receives the typed text.
		let typed = keyboard_enabled
			&& !egui::Popup::is_any_open(ctx)
			&& ctx.memory(|m| m.focused().is_none())
			&& ctx.input(|i| {
				i.events.iter().any(|event| match event {
					egui::Event::Paste(_) | egui::Event::PasteImage(_) => true,
					egui::Event::Key {
						key: egui::Key::V,
						pressed: false,
						modifiers,
						..
					} => !modifiers.shift && (modifiers.ctrl || modifiers.command),
					egui::Event::Text(text) => {
						!i.modifiers.command
							&& !i.modifiers.ctrl && text
							.chars()
							.any(|c| !c.is_control() && !c.is_whitespace())
					}
					_ => false,
				})
			});
		if focus_composer || typed {
			ctx.memory_mut(|m| m.request_focus(composer_id));
		}
		if focus_edit || (focus_composer && !editing_here) {
			let mut edit_state = egui::text_edit::TextEditState::default();
			let text = if editing_here {
				self.editing
					.as_ref()
					.map_or("", |(_, _, content)| content.as_str())
			} else {
				state.drafts.get(&channel).map_or("", String::as_str)
			};
			edit_state
				.cursor
				.set_char_range(Some(egui::text::CCursorRange::one(
					egui::text::CCursor::end_of_str(text),
				)));
			edit_state.store(ctx, composer_id);
		}
		let paste_allowed = keyboard_enabled
			&& self.slash_commands.active.is_none()
			&& !self.ime_active
			&& !ime_this_frame;
		self.clipboard_paste(ctx, state, channel, composer_id, paste_allowed);
		if !editing_here
			&& state
				.drafts
				.get(&channel)
				.is_some_and(|draft| draft.starts_with('/'))
			&& let Some(command) = state.request_application_commands(channel, false)
		{
			commands.push(command);
		}
		let composer_content = if editing_here {
			self.editing
				.as_ref()
				.map_or("", |(_, _, text)| text.as_str())
		} else {
			state.drafts.get(&channel).map_or("", String::as_str)
		};
		let effective = if editing_here {
			composer_content
		} else {
			model::message_options::content(composer_content).0
		};
		let count_before = effective.chars().count();
		let max_content = state.content_limit();
		emoji_picker::set_content_limit(max_content);
		let new_content_valid =
			model::message_options::valid(composer_content, max_content, self.attachment.is_some());
		// Discord refuses any file over the account's limit, so such a message is never sent.
		let upload_limit = state.upload_limit();
		let oversized = !editing_here
			&& self
				.selected_files()
				.iter()
				.any(|(_, bytes)| *bytes > upload_limit);
		// Suggestion rows can take focus on press; keep the editor alive until release
		// so the shared member/channel/emoji popup can finish the click.
		let suggestion_pointer = self.mention_menu.pointer_interacting(ctx, channel)
			|| (self.slash_commands.active.is_none()
				&& self.slash_commands.pointer_interacting(ctx, channel));
		if keyboard_enabled && !self.ime_active && !ime_this_frame && suggestion_pointer {
			ctx.memory_mut(|memory| memory.request_focus(composer_id));
		}
		let mention_enabled = keyboard_enabled
			&& !self.ime_active
			&& !ime_this_frame
			&& ctx.memory(|m| m.has_focus(composer_id));
		self.slash_commands.refresh(
			state,
			channel,
			composer_content,
			!editing_here
				&& keyboard_enabled
				&& !self.ime_active
				&& !ime_this_frame
				&& (mention_enabled || self.slash_commands.active.is_some()),
		);
		let slash_pick = if !editing_here
			&& keyboard_enabled
			&& !self.ime_active
			&& !ime_this_frame
			&& (mention_enabled || self.slash_commands.form_has_focus(ctx))
		{
			self.slash_commands.keys(ctx)
		} else {
			None
		};
		let cursor = egui::text_edit::TextEditState::load(ctx, composer_id)
			.and_then(|s| s.cursor.char_range())
			.filter(|r| r.is_empty())
			.map(|r| r.primary.index.0);
		let active_cursor = cursor.filter(|_| mention_enabled);
		let mention_query =
			mentions::user_query(composer_content, active_cursor).map(str::to_owned);
		let mut mention_users = if composer_content.contains("<@") || mention_query.is_some() {
			mentions::matching_users(state, channel, mention_query.as_deref())
		} else {
			Vec::new()
		};
		let mass_mentions =
			state.permission(channel, model::permissions::MENTION_EVERYONE) == Some(true);
		self.mention_menu.hide_nitro_emojis = self.hide_nitro_emojis;
		if std::mem::take(&mut self.mention_menu.retry_games) {
			state.game_mentions.status = client_core::game_mentions::Status::Idle;
		}
		self.mention_menu.refresh(
			state,
			channel,
			composer_content,
			active_cursor,
			&mention_users,
		);
		if state.game_mentions.status == client_core::game_mentions::Status::Idle
			&& (self.mention_menu.needs_games() || composer_content.contains("<@$"))
		{
			state.game_mentions.request();
			ctx.request_repaint();
		}
		let mention_pick = if mention_enabled {
			self.mention_menu.keys(ctx)
		} else {
			None
		};
		if std::mem::take(&mut self.composer_claims_tab) && ctx.memory(|m| m.has_focus(composer_id))
		{
			// A menu that closed this frame must not leave Tab for the editor to indent with.
			ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab));
		}
		let mut editing = if editing_here {
			self.editing.take()
		} else {
			None
		};
		let demo = state.demo;
		let enter = keyboard_enabled
			&& !self.ime_active
			&& !ime_this_frame
			&& ctx.memory(|m| m.has_focus(composer_id))
			&& ctx.input_mut(|i| {
				crate::keybinds::pressed_exact(
					i,
					self.keybinds.chord(model::KeybindAction::SendMessage),
				)
			});
		let placeholder = state.channel(channel).map_or_else(
			|| crate::i18n::translate("composer-placeholder"),
			|c| {
				if c.guild.is_some() && matches!(c.kind, 10..=12) {
					crate::i18n::translate_args(
						"composer-placeholder-channel",
						&[("channel", &c.name)],
					)
					.replacen('#', "", 1)
				} else if c.guild.is_some() {
					crate::i18n::translate_args(
						"composer-placeholder-channel",
						&[("channel", &c.name)],
					)
				} else {
					crate::i18n::translate_args(
						"composer-placeholder-direct",
						&[("name", state.conversation_name(c))],
					)
				}
			},
		);
		let can_attach = !editing_here
			&& self.slash_commands.active.is_none()
			&& state.can_attach(channel)
			&& !self.attach_busy
			&& self.attachment_files.len() + self.attachment_loading < 10;
		let can_create_poll =
			!editing_here && self.slash_commands.active.is_none() && state.can_create_poll(channel);
		let application_command = !editing_here && self.slash_commands.active.is_some();
		let now = std::time::Instant::now();
		let slowmode_seconds = state.channel_slowmode_seconds(channel);
		let slowmode_bypass = state.bypasses_slowmode(channel);
		let slowmode_remaining = state.slowmode_remaining(channel, now);
		let can_send = if let Some((edit_channel, message)) = editing_key {
			state.freshness == Freshness::Fresh
				&& state.can_edit(edit_channel, message)
				&& (count_before > 0
					|| Self::empty_edit_delete_revision(state, edit_channel, message).is_some())
		} else if application_command {
			self.slash_commands.can_submit(state, channel)
		} else {
			state.can_send(channel)
				&& slowmode_remaining.is_none()
				&& (self.attachment.is_none() || state.can_attach(channel))
				&& !self.upload_busy
				&& !(state.demo && self.attachment.is_some())
				&& new_content_valid
				&& !oversized
		};
		if cap_top.is_some() {
			// The cap and the input form one block: undo the automatic vertical item gap.
			ui.add_space(-ui.spacing().item_spacing.y);
		}
		let composer_focused = ui.memory(|m| m.has_focus(composer_id));
		let mut composer_frame =
			design::glass_frame(ui, colors.raised, egui::Margin::symmetric(10, 6)).corner_radius(
				if cap_top.is_some() {
					egui::CornerRadius {
						nw: 0,
						ne: 0,
						sw: design::RADIUS_CONTROL,
						se: design::RADIUS_CONTROL,
					}
				} else {
					egui::CornerRadius::same(design::RADIUS_CONTROL)
				},
			);
		if design::chat_alpha(ui) == 255 {
			composer_frame = composer_frame.stroke(if composer_focused {
				egui::Stroke::new(1.5, colors.accent)
			} else {
				egui::Stroke::new(1.0, colors.border)
			});
		}
		composer_frame.show(ui, |ui| {
			// Outer frame bounds for the autocomplete popout: undo the inner margin and
			// include the reply/edit cap so the popout never covers it.
			let composer_anchor = egui::Rect::from_min_max(
				egui::pos2(
					ui.max_rect().left() - 10.0,
					cap_top.unwrap_or(ui.max_rect().top() - 6.0),
				),
				egui::pos2(ui.max_rect().right() + 10.0, ui.max_rect().top()),
			);
			if !editing_here && (self.attachment.is_some() || self.attachment_loading > 0) {
				self.attachment_tray(
					ui,
					state.can_send(channel),
					upload_limit,
					state
						.can_attach(channel)
						.then_some((state.generation, channel)),
				);
			}
			// Tall drafts stack the actions in bottom-aligned columns so the text keeps the
			// width. Last pass's visible draft height decides.
			let stack_id = composer_id.with("stacked-actions");
			let (stacked, draft_height) = ctx
				.data(|d| d.get_temp::<(bool, f32)>(stack_id))
				.unwrap_or_default();
			let column = |ui: &mut egui::Ui, add: &mut dyn FnMut(&mut egui::Ui)| {
				if stacked {
					ui.allocate_ui_with_layout(
						egui::vec2(32.0, draft_height),
						egui::Layout::bottom_up(egui::Align::Center),
						|ui| {
							ui.spacing_mut().item_spacing.y = 4.0;
							add(ui);
						},
					);
				} else {
					add(ui);
				}
			};
			ui.horizontal(|ui| {
				ui.spacing_mut().item_spacing.x = 8.0;
				column(ui, &mut |ui| {
					// An active application command shows its app in place of the attach button.
					let attach = if !editing_here
						&& self
							.slash_commands
							.composer_badge(ui, state, &mut self.avatars)
					{
						None
					} else {
						Some(
							ui.add_enabled_ui(
								can_attach || can_create_poll || self.voice_messages.available,
								|ui| {
									icons::button(
										ui,
										icons::Icon::Attach,
										32.0,
										&crate::i18n::translate(
											"lib-ime-updates-text-attach-files",
										),
									)
								},
							)
							.inner
							.on_hover_text(crate::i18n::translate(
								"lib-ime-updates-text-choose-drop-or-paste-files-ctrl-cmd-option-v-up",
							)),
						)
					};
					if !editing_here {
						self.extensions.composer_menu(ui, state);
					}
					if let Some(attach) = attach {
						egui::Popup::menu(&attach)
							.id(attach.id.with(("composer-add", state.generation, channel)))
							.show(|ui| {
								ui.set_min_width(208.0);
								ui.spacing_mut().button_padding = egui::vec2(10.0, 6.0);
								// Discord-style frameless rows: the glyph follows the row's text colour, so it dims when disabled.
								let item = |icon: icons::Icon, key: &str, width: f32| {
									egui::Button::new((
										egui::Atom::paint(
											egui::Vec2::splat(18.0),
											move |ui, args| {
												icons::paint(
													ui.painter(),
													icon,
													args.rect,
													args.fallback_text_color,
												);
											},
										),
										crate::i18n::translate(key),
									))
									.frame_when_inactive(false)
									.min_size(egui::vec2(width, 32.0))
								};
								let w = ui.available_width();
								if ui
									.add_enabled(
										can_attach,
										item(
											icons::Icon::File,
											"lib-ime-updates-text-attach-files",
											w,
										),
									)
									.clicked()
								{
									self.attach_requested = true;
									ui.close();
								}
								if self.voice_messages.config.is_some()
									&& ui
										.add_enabled(
											self.voice_messages.available
												&& !editing_here && self.attachment.is_none()
												&& !self.upload_busy,
											item(icons::Icon::Microphone, "voice-message-menu", w),
										)
										.clicked()
								{
									self.voice_messages.open(state, channel);
									ui.close();
								}
								if ui
									.add_enabled(
										can_create_poll,
										item(
											icons::Icon::ChartBar,
											"lib-ime-updates-text-create-a-poll",
											w,
										),
									)
									.clicked()
								{
									self.poll_creator.open(state, channel);
									ui.close();
								}
							});
					}
				});
				ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
					ui.spacing_mut().item_spacing.x = 4.0;
					let mut actions = None;
					column(ui, &mut |ui| {
						let send_label = crate::i18n::translate_if_key(if editing_here {
							"lib-ime-updates-text-save-edit"
						} else if application_command {
							"lib-ime-updates-text-send-command"
						} else {
							"lib-ime-updates-text-send-message"
						});
						let send_button = ui
							.add_enabled_ui(can_send, |ui| {
								let (rect, response) = ui.allocate_exact_size(
									egui::Vec2::splat(32.0),
									egui::Sense::click(),
								);
								let enabled = ui.is_enabled();
								let hot = enabled && (response.hovered() || response.has_focus());
								if enabled {
									let fill = if response.is_pointer_button_down_on() {
										colors.accent.gamma_multiply(0.84)
									} else if hot {
										colors.accent.linear_multiply(1.1)
									} else {
										colors.accent
									};
									let send_radius =
										design::inner_radius(design::RADIUS_CONTROL, 6);
									ui.painter().rect_filled(rect, send_radius, fill);
									icons::paint(
										ui.painter(),
										icons::Icon::Send,
										rect.shrink(7.0),
										colors.accent_text,
									);
									if response.has_focus() {
										ui.painter().rect_stroke(
											rect.shrink(1.0),
											send_radius.saturating_sub(1),
											egui::Stroke::new(2.0, colors.accent_text),
											egui::StrokeKind::Inside,
										);
									}
								} else {
									icons::paint(
										ui.painter(),
										icons::Icon::Send,
										rect.shrink(6.0),
										colors.muted.gamma_multiply(0.55),
									);
								}
								response.widget_info(|| {
									egui::WidgetInfo::labeled(
										egui::Role::Button,
										enabled,
										&send_label,
									)
								});
								icons::immediate_tooltip(response, &send_label)
							})
							.inner;
						let send = enter || send_button.clicked();
						if count_before + 200 >= max_content {
							let counter = if count_before > max_content {
								format!("-{}", count_before - max_content)
							} else {
								format!("{}", max_content - count_before)
							};
							ui.label(
								RichText::new(counter)
									.font(design::numeric_font(design::FONT_CAPTION))
									.color(if count_before >= max_content {
										colors.danger
									} else {
										colors.muted
									}),
							);
						}
						let pick = ui
							.add_enabled_ui(
								!application_command && !self.ime_active && !ime_this_frame,
								|ui| {
									self.emoji_picker.hide_nitro_emojis = self.hide_nitro_emojis;
									self.emoji_picker.preload = self.preload_on_hover;
									self.emoji_picker.show(
										ui,
										state,
										channel,
										&mut self.avatars,
										commands,
									)
								},
							)
							.inner;
						// A chosen GIF is its own message; the typed draft stays untouched.
						if self.emoji_picker.is_open() {
							self.reaction_picker.dismiss(state, commands);
						}
						let pick = match pick {
							Some(emoji_picker::Pick::Insert(text)) => {
								self.reaction_picker.record(&text);
								Some(text)
							}
							Some(
								emoji_picker::Pick::React(_, _)
								| emoji_picker::Pick::ReactBurst(_, _)
								| emoji_picker::Pick::Choose(_),
							) => None,
							Some(emoji_picker::Pick::Sticker(sticker)) => {
								if editing_here {
									self.composer_notice(
										state,
										"Finish or cancel the edit before sending a sticker.",
										"composer-sticker-edit",
										design::Level::Warning,
									);
								} else if self.upload_busy {
									self.composer_notice(
										state,
										"Wait for the upload before sending a sticker.",
										"composer-sticker-upload",
										design::Level::Warning,
									);
								} else if let Some(command) = state.prepare_sticker_send(&sticker) {
									self.timeline.follow_latest(state);
									commands.push(command);
								} else {
									self.composer_send_failure(state);
								}
								None
							}
							Some(emoji_picker::Pick::Send(url)) => {
								if editing_here {
									self.composer_notice(
										state,
										"Finish or cancel the edit before sending a GIF.",
										"composer-gif-edit",
										design::Level::Warning,
									);
								} else if self.upload_busy || !state.can_send(channel) {
									self.composer_notice(
										state,
										"Sending is unavailable with the current connection or permissions",
										"composer-gif-unavailable",
										design::Level::Warning,
									);
								} else {
									if let Some(command) = state.prepare_text_send(&url) {
										self.timeline.follow_latest(state);
										commands.push(command);
									} else {
										self.composer_send_failure(state);
									}
								}
								None
							}
							None => None,
						};
						actions = Some((send, pick));
					});
					let (send, pick) = actions.expect("composer actions ran");
					let edit = ui
						.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
							ui.vertical(|ui| {
								ui.set_width(ui.available_width());
								if application_command {
									return ui
										.scope(|ui| {
											ui.add_enabled_ui(keyboard_enabled, |ui| {
												self.slash_commands.composer(
													ui,
													state,
													channel,
													self.keybinds
														.chord(model::KeybindAction::SendMessage),
													&mut self.avatars,
												);
											});
											if self.slash_commands.active.is_none() {
												ctx.memory_mut(|memory| {
													memory.request_focus(composer_id)
												});
											}
											self.slash_commands.show(
												ui,
												composer_anchor,
												state,
												channel,
												&mut self.avatars,
											);
											self.mention_lookup.text =
												self.slash_commands.member_query().to_owned();
											self.mention_lookup
												.sync(ctx, state, channel, 0, commands);
										})
										.response;
								}
								let composer_escape = keyboard_enabled
									&& !self.ime_active && !ime_this_frame
									&& !popup_was_open
									&& !egui::Popup::is_any_open(ctx)
									&& ctx.memory(|m| {
										m.has_focus(composer_id)
											|| m.had_focus_last_frame(composer_id)
									});
								cancel_edit |= editing_here
									&& composer_escape && ctx.input_mut(|i| {
									i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
								});
								if !editing_here
									&& state.reply.is_some() && composer_escape
									&& ctx.input_mut(|i| {
										i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
									}) {
									state.reply = None;
								}
								let remaining = if editing_here {
									max_content * 4
								} else {
									MAX_DRAFT_BYTES.saturating_sub(state.draft_bytes())
								};
								// Temporarily own the buffer so suggestions can borrow the current
								// permission state without cloning the draft or server catalogs.
								let restore_empty_draft = self.draft_restore_pending
									&& state.drafts.contains_key(&channel);
								let mut new_draft = if editing_here {
									String::new()
								} else {
									state.drafts.remove(&channel).unwrap_or_default()
								};
								let draft = if let Some((_, _, content)) = &mut editing {
									content
								} else {
									&mut new_draft
								};
								let mut mention_changed = false;
								match self.apply_pending_mention(
									ctx,
									composer_id,
									draft,
									remaining,
									editing_here,
								) {
									None => {}
									Some(MentionWrite::Inserted) => mention_changed = true,
									Some(MentionWrite::DidNotFit) => {
										self.composer_notice(
											state,
											"Mention will not fit. Shorten this message or free draft space.",
											"composer-mention-too-large",
											design::Level::Warning,
										);
									}
								}
								if let Some(pick) = pick {
									let mut edit_state =
										egui::text_edit::TextEditState::load(ctx, composer_id)
											.unwrap_or_default();
									let range = edit_state.cursor.char_range();
									if let Some(cursor) = emoji_picker::insert(
										draft,
										&pick,
										range,
										remaining,
										editing_here,
									) {
										edit_state.cursor.set_char_range(Some(
											egui::text::CCursorRange::one(
												egui::text::CCursor::new(cursor),
											),
										));
										edit_state.store(ctx, composer_id);
										mention_changed = true;
									} else {
										self.composer_notice(
											state,
											"Emoji will not fit. Shorten this message or free draft space.",
											"composer-emoji-too-large",
											design::Level::Warning,
										);
									}
								}
								if let Some(pick) = slash_pick
									&& let Some(cursor) =
										self.slash_commands.accept(pick, draft, remaining)
								{
									let mut edit_state =
										egui::text_edit::TextEditState::load(ctx, composer_id)
											.unwrap_or_default();
									edit_state.cursor.set_char_range(Some(
										egui::text::CCursorRange::one(egui::text::CCursor::new(
											cursor,
										)),
									));
									edit_state.store(ctx, composer_id);
									mention_changed = true;
								}
								if let Some(pick) = mention_pick
									&& let Some(cursor) = mentions::insert_checked(
										state,
										channel,
										draft,
										pick,
										editing_here,
									) {
									let mut edit_state =
										egui::text_edit::TextEditState::load(ctx, composer_id)
											.unwrap_or_default();
									edit_state.cursor.set_char_range(Some(
										egui::text::CCursorRange::one(egui::text::CCursor::new(
											cursor,
										)),
									));
									edit_state.store(ctx, composer_id);
									mention_changed = true;
								}
								if mention_enabled
									&& let Some(cursor) = cursor
									&& let Some(cursor) = emoji_picker::complete_shortcode(
										state,
										channel,
										self.hide_nitro_emojis,
										draft,
										cursor,
										remaining,
										editing_here,
									) {
									let mut edit_state =
										egui::text_edit::TextEditState::load(ctx, composer_id)
											.unwrap_or_default();
									edit_state.cursor.set_char_range(Some(
										egui::text::CCursorRange::one(egui::text::CCursor::new(
											cursor,
										)),
									));
									edit_state.store(ctx, composer_id);
									mention_changed = true;
								}
								if keyboard_enabled
									&& !self.ime_active && !ime_this_frame
									&& ctx.memory(|m| m.has_focus(composer_id))
									&& let Some(style) =
										formatting::Style::consume(ctx, &self.keybinds)
								{
									let mut edit_state =
										egui::text_edit::TextEditState::load(ctx, composer_id)
											.unwrap_or_default();
									let range = edit_state.cursor.char_range();
									if let Some(range) = formatting::apply(
										draft,
										style,
										range,
										remaining,
										editing_here,
									) {
										edit_state.cursor.set_char_range(Some(range));
										edit_state.store(ctx, composer_id);
										mention_changed = true;
									} else {
										self.composer_notice(
											state,
											"Formatting will not fit. Shorten this message or free draft space.",
											"composer-formatting-too-large",
											design::Level::Warning,
										);
									}
								}
								let rich_layout = &mut self.composer_layout;
								if !self.ime_active
									&& !ime_this_frame && ctx.input(|i| {
									i.key_pressed(egui::Key::Backspace)
										|| i.key_pressed(egui::Key::Delete)
								}) {
									rich_layout.galley_games(
										ui,
										draft,
										ui.available_width(),
										&mentions::composer_users(
											state,
											channel,
											draft,
											&mention_users,
										),
										mentions::known_roles(state, channel),
										&state.channels,
										&state.game_mentions,
										mass_mentions,
										&mut self.avatars,
										demo,
									);
									rich_layout.select_deleted_inline(ctx, composer_id);
								}
								let format_bar_rect_id = composer_id.with("selection-format-rect");
								let format_bar_pointer = ctx
									.data(|d| d.get_temp::<egui::Rect>(format_bar_rect_id))
									.is_some_and(|rect| {
										ctx.input(|i| {
											i.pointer
												.interact_pos()
												.or_else(|| i.pointer.hover_pos())
												.is_some_and(|pos| rect.contains(pos))
										})
									});
								let prev_format_selection =
									egui::text_edit::TextEditState::load(ctx, composer_id)
										.and_then(|s| s.cursor.char_range())
										.filter(|r| !r.is_empty());
								if keyboard_enabled
									&& !self.ime_active && !ime_this_frame
									&& format_bar_pointer && prev_format_selection.is_some()
								{
									ctx.memory_mut(|m| m.request_focus(composer_id));
								}
								let selection = text_menu::selection_for_menu(ctx, composer_id);
								let pasted = keyboard_enabled
									&& text_menu::begin_paste_undo(ctx, composer_id, draft);
								let mut output = egui::ScrollArea::vertical()
									.id_salt((composer_id, channel, editing_key))
									.max_height(ui.ctx().viewport_rect().height() * 0.5)
									.min_scrolled_height(ui.ctx().viewport_rect().height() * 0.5)
									.auto_shrink([false, true])
									.show(ui, |ui| {
										crate::scroll::claim_wheel_content(ui);
										let mut layouter =
											|ui: &egui::Ui,
											 buffer: &dyn egui::TextBuffer,
											 width: f32| {
												rich_layout.galley_games(
													ui,
													buffer.as_str(),
													width,
													&mentions::composer_users(
														state,
														channel,
														buffer.as_str(),
														&mention_users,
													),
													mentions::known_roles(state, channel),
													&state.channels,
													&state.game_mentions,
													mass_mentions,
													&mut self.avatars,
													demo,
												)
											};
										// Multiline edits wrap their hint; a pre-laid galley keeps a
										// long channel name on one elided line.
										let hint = if draft.is_empty() {
											let mut job = egui::text::LayoutJob::simple_singleline(
												placeholder.clone(),
												egui::TextStyle::Body.resolve(ui.style()),
												ui.visuals().weak_text_color(),
											);
											job.wrap = egui::text::TextWrapping::truncate_at_width(
												ui.available_width(),
											);
											egui::WidgetText::from(ui.painter().layout_job(job))
										} else {
											egui::WidgetText::default()
										};
										let output = TextEdit::multiline(draft)
											.interactive(keyboard_enabled)
											.layouter(&mut layouter)
											.id(composer_id)
											.event_filter(egui::EventFilter {
												horizontal_arrows: true,
												vertical_arrows: true,
												escape: editing_here,
												..Default::default()
											})
											.char_limit(
												max_content
													+ if editing_here {
														0
													} else {
														model::message_options::PREFIX_ALLOWANCE
													},
											)
											.desired_rows(1)
											.desired_width(f32::INFINITY)
											// Horizontal layouts reserve the interaction height, including around icons.
											.min_size(egui::vec2(0.0, ui.spacing().interact_size.y))
											.align(egui::Align2::LEFT_CENTER)
											.frame(egui::Frame::NONE)
											.hint_text(hint)
											.show(ui);
										rich_layout.paint(ui, &output, &mut self.avatars);
										output
									})
									.inner;
								if !self.ime_active && !ime_this_frame {
									rich_layout.snap_cursor(&mut output, ctx);
								}
								if pasted {
									text_menu::undo_checkpoint(ctx, composer_id, draft);
								}
								if mention_changed || (mention_enabled && suggestion_pointer) {
									output.response.request_focus();
								}
								let mention_cursor = output
									.cursor_range
									.filter(|r| r.is_empty())
									.map(|r| r.primary.index.0)
									.or(cursor.filter(|_| suggestion_pointer))
									.filter(|_| mention_enabled);
								if output.response.changed()
									|| mention_changed || mention_cursor != active_cursor
								{
									if let Some(query) = mentions::user_query(draft, mention_cursor)
										&& mention_query.as_deref() != Some(query)
									{
										mention_users =
											mentions::matching_users(state, channel, Some(query));
									}
									self.mention_menu.refresh(
										state,
										channel,
										draft,
										mention_cursor,
										&mention_users,
									);
								}
								if let Some(pick) = self.mention_menu.show(
									ui,
									composer_anchor,
									&mut self.avatars,
									demo,
								) && let Some(cursor) = mentions::insert_checked(
									state,
									channel,
									draft,
									pick,
									editing_here,
								) {
									output.state.cursor.set_char_range(Some(
										egui::text::CCursorRange::one(egui::text::CCursor::new(
											cursor,
										)),
									));
									output.state.clone().store(ctx, composer_id);
									output.response.request_focus();
									mention_changed = true;
								}
								#[cfg(not(feature = "demo"))]
								let slash_preview = false;
								#[cfg(feature = "demo")]
								let slash_preview = state.demo && self.preview_slash_commands;
								self.slash_commands.refresh(
									state,
									channel,
									draft,
									!editing_here
										&& keyboard_enabled && !self.ime_active
										&& !ime_this_frame && (output.response.has_focus()
										|| suggestion_pointer || self
										.slash_commands
										.active
										.is_some() || slash_preview),
								);
								if let Some(pick) = self.slash_commands.show(
									ui,
									composer_anchor,
									state,
									channel,
									&mut self.avatars,
								) && let Some(cursor) =
									self.slash_commands.accept(pick, draft, remaining)
								{
									output.state.cursor.set_char_range(Some(
										egui::text::CCursorRange::one(egui::text::CCursor::new(
											cursor,
										)),
									));
									output.state.clone().store(ctx, composer_id);
									output.response.request_focus();
									mention_changed = true;
								}
								// egui moves focus on unclaimed Tab before any menu can consume it.
								self.composer_claims_tab = mention_enabled
									&& (self.mention_menu.claims_tab()
										|| (!editing_here && self.slash_commands.claims_tab(ctx)));
								if self.composer_claims_tab {
									ctx.memory_mut(|m| {
										m.set_focus_lock_filter(
											composer_id,
											egui::EventFilter {
												tab: true,
												horizontal_arrows: true,
												vertical_arrows: true,
												escape: editing_here,
											},
										)
									});
								}
								let before_menu = draft.clone();
								if text_menu::show_with_formatting(
									&mut output.response,
									composer_id,
									draft,
									paste_allowed,
									selection,
									Some((remaining, editing_here)),
								) {
									self.menu_paste =
										Some((state.generation, channel, composer_id));
								}
								if *draft != before_menu {
									mention_changed = true;
								}
								let format_selection =
									output.cursor_range.filter(|r| !r.is_empty()).or_else(|| {
										format_bar_pointer
											.then_some(prev_format_selection)
											.flatten()
									});
								if keyboard_enabled
									&& !self.ime_active && !ime_this_frame
									&& !egui::Popup::is_any_open(ctx)
									&& let Some(cursor_range) = format_selection
								{
									let anchor =
										output.text_clip_rect.intersect(ctx.content_rect());
									if let Some(updated) = show_selection_format_toolbar(
										ctx,
										composer_id,
										anchor,
										draft,
										cursor_range,
										remaining,
										editing_here,
									) {
										let mut edit_state =
											egui::text_edit::TextEditState::load(ctx, composer_id)
												.unwrap_or_else(|| output.state.clone());
										edit_state.cursor.set_char_range(Some(updated));
										edit_state.clone().store(ctx, composer_id);
										text_menu::undo_checkpoint(ctx, composer_id, draft);
										output.state = edit_state;
										output.response.request_focus();
										mention_changed = true;
									}
								} else {
									ctx.data_mut(|d| d.remove::<egui::Rect>(format_bar_rect_id));
								}
								let edit = output.response;
								let cleared = draft.is_empty();
								if edit.changed() || mention_changed {
									if editing_here
										&& let Some((_, _, modified)) = &mut self.edit_modified
									{
										*modified = true;
									}
									if editing_here {
										self.edit_sent = None;
									} else if cleared {
										self.clear_draft(state, channel);
										state.reset_outgoing_typing();
									} else {
										self.draft_changes.push(channel);
										if let Some(command) =
											state.maybe_send_typing(channel, draft, now)
										{
											commands.push(command);
										}
									}
								}
								self.mention_lookup.text =
									self.mention_menu.member_query().to_owned();
								self.mention_lookup.sync(ctx, state, channel, 0, commands);
								if !editing_here && (!new_draft.is_empty() || restore_empty_draft) {
									// String growth can reserve more than the accepted paste bytes.
									if new_draft.capacity()
										> MAX_DRAFT_BYTES.saturating_sub(state.draft_bytes())
									{
										new_draft.shrink_to_fit();
									}
									state.drafts.insert(channel, new_draft);
								}
								edit.response
							})
							.inner
						})
						.inner;
					// Stack once three buttons fit beside the draft; unstack only at one line,
					// so the width gained by stacking cannot flip the layout back and forth.
					// The text edit reports its full content height; the scroll area shows at most half the viewport.
					let height = edit.rect.height().min(ctx.viewport_rect().height() * 0.5);
					let stacked = if height >= 3.0 * 28.0 + 8.0 {
						true
					} else if height <= ui.spacing().interact_size.y + 1.0 {
						false
					} else {
						stacked
					};
					ctx.data_mut(|d| d.insert_temp(stack_id, (stacked, height)));
					if std::mem::take(&mut self.slash_commands.retry)
						&& let Some(command) = state.request_application_commands(channel, true)
					{
						commands.push(command);
					}
					let slash_run =
						std::mem::take(&mut self.slash_commands.run)
							&& keyboard_enabled && !self.ime_active
							&& !ime_this_frame && self.slash_commands.can_submit(state, channel);
					if (send || slash_run) && !cancel_edit {
						if let Some((edit_channel, message, content)) = &editing {
							self.submit_message_edit(
								state,
								*edit_channel,
								*message,
								content,
								commands,
							);
						} else if self.send_application_command(state, channel, commands)
							|| self.handle_builtin_slash(state, channel, ctx, commands)
						{
						} else if oversized {
							self.toasts
								.push(design::Level::Error, oversized_text(upload_limit));
						} else if !self.upload_busy
							&& slowmode_remaining.is_none()
							&& !(state.demo && self.attachment.is_some())
						{
							self.submit_composer(state, ctx, commands);
						}
						if !application_command {
							edit.request_focus();
						}
						if application_command && self.slash_commands.active.is_none() {
							ctx.memory_mut(|memory| memory.request_focus(composer_id));
						}
					}
				});
			});
			if let Some((edit_channel, message)) = editing_key {
				if state.freshness != Freshness::Fresh || !state.can_edit(edit_channel, message) {
					ui.weak(crate::i18n::translate(
						"lib-ime-updates-text-editing-this-message-is-unavailable-your-text-is-kept-until",
					));
				}
			} else if !state.can_send(channel) && !application_command {
				ui.weak(crate::i18n::translate(
					"lib-ime-updates-text-sending-messages-is-unavailable-in-this-conversation-your-draft-is",
				));
			} else if self.attachment.is_some() && !state.can_attach(channel) {
				ui.weak(crate::i18n::translate(
					"lib-ime-updates-text-attaching-files-is-unavailable-here-remove-the-attachment-to-send",
				));
			} else if slowmode_seconds > 0 && !application_command {
				ui.add_space(4.0);
				ui.horizontal(|ui| {
					ui.spacing_mut().item_spacing.x = 6.0;
					if let Some(remaining_cd) = slowmode_remaining {
						let secs = (remaining_cd.as_millis().div_ceil(1000) as u32).max(1);
						let formatted = format_slowmode_duration(secs);
						icons::inline(ui, icons::Icon::Calendar, 13.0, colors.warning);
						ui.label(
							RichText::new(crate::i18n::translate_args(
								"composer-slowmode-cooldown",
								&[("remaining", &formatted)],
							))
							.size(12.0)
							.color(colors.warning),
						);
						ctx.request_repaint_after(std::time::Duration::from_millis(250));
					} else {
						let duration = format_slowmode_duration(slowmode_seconds);
						let key = if slowmode_bypass {
							"composer-slowmode-bypassed"
						} else {
							"composer-slowmode-enabled"
						};
						ui.label(
							RichText::new(crate::i18n::translate_args(
								key,
								&[("duration", &duration)],
							))
							.size(12.0)
							.color(colors.muted),
						);
					}
				});
			}
		});
		if editing_here {
			self.editing = if cancel_edit { None } else { editing };
			if cancel_edit {
				self.edit_sent = None;
			}
		}
		self.reconcile_confirmed_edit(state);
	}
	/// Selected-file cards above the composer input, in the style of Discord's upload tray.
	pub(super) fn attachment_tray(
		&mut self,
		ui: &mut egui::Ui,
		can_host: bool,
		upload_limit: u64,
		scope: Option<(u64, Id)>,
	) {
		let colors = design::palette(ui);
		let textures = self.attachment_textures(ui.ctx());
		ui.add_space(4.0);
		let files = self.selected_files();
		// Public hosting is only offered for files Discord would refuse.
		if files.iter().any(|(_, bytes)| *bytes > upload_limit) {
			design::notice(ui, design::Level::Error, &oversized_text(upload_limit));
			ui.add_space(6.0);
		}
		egui::ScrollArea::horizontal()
			.id_salt("pending-attachments")
			.show(ui, |ui| {
				crate::scroll::claim_wheel_content(ui);
				ui.horizontal(|ui| {
					ui.spacing_mut().item_spacing.x = 12.0;
					for (index, (filename, bytes)) in files.iter().enumerate() {
						let selection = self.attachment_spoilers.get(index).copied();
						let description =
							self.attachment_descriptions.get(index).cloned().flatten();
						ui.push_id(
							(
								selection.map(|(key, _)| key),
								selection.is_none().then_some(index),
							),
							|ui| {
								ui.vertical(|ui| {
									match ui
										.scope(|ui| {
											attachments::pending_card_with_meta(
												ui,
												filename,
												*bytes,
												textures.get(index).and_then(Option::as_ref),
												!self.attach_busy,
												selection.map(|(_, spoiler)| spoiler),
												scope.is_some() && selection.is_some(),
												description.as_deref(),
												scope.is_some() && selection.is_some(),
											)
										})
										.inner
									{
										attachments::PendingAction::Remove => {
											self.remove_attachment_index = Some(index)
										}
										attachments::PendingAction::ToggleSpoiler => {
											if let Some((generation, channel)) = scope {
												self.toggle_attachment_spoiler(
													index, generation, channel,
												);
												ui.ctx().request_repaint();
											}
										}
										attachments::PendingAction::Edit => {
											if let (
												Some((generation, channel)),
												Some((key, spoiler)),
											) = (scope, selection)
											{
												self.editing_attachment =
													Some(AttachmentEditDraft {
														generation,
														channel,
														key,
														filename: filename.clone(),
														description: description
															.clone()
															.unwrap_or_default(),
														spoiler,
														error: None,
													});
												ui.ctx().request_repaint();
											}
										}
										attachments::PendingAction::OpenPreview(trigger) => {
											if let (
												Some((generation, channel)),
												Some((key, false)),
												Some(Some(preview)),
											) = (scope, selection, textures.get(index))
											{
												self.open_staged_image(
													ui.ctx(),
													(generation, channel, key),
													trigger,
													preview,
												);
											}
										}
										attachments::PendingAction::None => {}
									}
									if *bytes > upload_limit
										&& ui
											.add_enabled_ui(
												!self.upload_busy
													&& can_host && !self
													.attachment_spoilers
													.get(index)
													.map_or_else(
														|| filename.starts_with("SPOILER_"),
														|(_, spoiler)| *spoiler,
													),
												|ui| {
													design::button(
														ui,
														"public-upload-host-file",
														design::ButtonKind::Neutral,
													)
												},
											)
											.inner
											.clicked()
									{
										self.host_attachment_requested = Some(index);
									}
								});
							},
						);
					}
					for index in 0..self.attachment_loading.min(10) {
						ui.push_id(("loading", index), attachments::loading_card);
					}
				});
			});
		ui.add_space(8.0);
		let line = ui.max_rect().x_range();
		let y = ui.cursor().top();
		ui.painter()
			.hline(line, y, egui::Stroke::new(1.0, colors.border));
		ui.add_space(6.0);
	}

	/// Pre-upload modal for editing a staged attachment's filename, alt-text (<= 1024 chars),
	/// and spoiler toggle.
	pub(super) fn show_attachment_edit_dialog(&mut self, ctx: &egui::Context, state: &State) {
		let Some(mut draft) = self.editing_attachment.take() else {
			return;
		};
		let allowed = if state.is_forum(draft.channel) {
			self.forum.can_preview_draft(draft.channel) && state.can_attach_post(draft.channel)
		} else {
			state.can_attach(draft.channel)
		};
		if draft.generation != state.generation || state.selected != Some(draft.channel) || !allowed
		{
			return;
		}
		let Some(index) = self
			.attachment_spoilers
			.iter()
			.position(|(key, _)| *key == draft.key)
			.filter(|&i| i < self.attachment_files.len())
		else {
			return;
		};
		let mut save = false;
		let mut cancel = false;
		let response = dialog::Dialog::new(
			(
				"attachment-edit",
				draft.generation,
				draft.channel,
				draft.key,
			),
			crate::i18n::translate("attachments-edit-title"),
		)
		.width(440.0)
		.show(ctx, |dialog| {
			dialog.content(|ui| {
				let colors = design::palette(ui);
				ui.label(
					design::semibold(
						ui,
						crate::i18n::translate("attachments-edit-filename"),
						13.0,
					)
					.color(colors.text),
				);
				ui.add_space(4.0);
				if ui
					.add(
						TextEdit::singleline(&mut draft.filename)
							.char_limit(256)
							.desired_width(f32::INFINITY),
					)
					.changed()
				{
					draft.error = None;
				}
				if let Some(error) = &draft.error {
					ui.add_space(4.0);
					ui.label(RichText::new(error).size(12.0).color(colors.danger));
				}
				ui.add_space(10.0);
				ui.horizontal(|ui| {
					ui.label(
						design::semibold(
							ui,
							crate::i18n::translate("attachments-edit-description"),
							13.0,
						)
						.color(colors.text),
					);
					ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
						let len = draft.description.chars().count();
						ui.label(
							RichText::new(format!("{len}/1024"))
								.font(design::numeric_font(design::FONT_CAPTION))
								.color(if len >= 1024 {
									colors.warning
								} else {
									colors.muted
								}),
						);
					});
				});
				ui.add_space(4.0);
				ui.add(
					TextEdit::multiline(&mut draft.description)
						.hint_text(crate::i18n::translate(
							"attachments-edit-description-placeholder",
						))
						.char_limit(1024)
						.desired_rows(4)
						.desired_width(f32::INFINITY),
				);
				ui.add_space(8.0);
				design::switch(ui, "attachments-edit-spoiler", None, &mut draft.spoiler);
			});
			dialog.footer(|ui| {
				if dialog::action(ui, "attachments-edit-save", dialog::Action::Primary).clicked() {
					save = true;
				}
				if dialog::action(ui, "attachments-edit-cancel", dialog::Action::Neutral).clicked()
				{
					cancel = true;
				}
			});
		});
		if response.close || cancel {
			return;
		}
		if save {
			match validate_attachment_filename(&draft.filename) {
				Ok(filename) => {
					let description = (!draft.description.trim().is_empty())
						.then(|| draft.description.chars().take(1024).collect::<String>());
					if let Some((name, _)) = self.attachment_files.get_mut(index) {
						*name = filename.clone();
					}
					if index == 0
						&& let Some((name, _)) = self.attachment.as_mut()
					{
						*name = filename.clone();
					}
					if self.attachment_descriptions.len() <= index {
						self.attachment_descriptions.resize(index + 1, None);
					}
					self.attachment_descriptions[index] = description.clone();
					if let Some((_, spoiler)) = self.attachment_spoilers.get_mut(index) {
						*spoiler = draft.spoiler;
					}
					self.attachment_edit_request = Some((
						draft.generation,
						draft.channel,
						draft.key,
						filename,
						description,
						draft.spoiler,
					));
					ctx.request_repaint();
				}
				Err(key) => {
					draft.error = Some(crate::i18n::translate(key));
					self.editing_attachment = Some(draft);
				}
			}
		} else {
			self.editing_attachment = Some(draft);
		}
	}

	/// Shared submission path for both composer edits and inline timeline row edits.
	pub(super) fn submit_message_edit(
		&mut self,
		state: &mut State,
		edit_channel: Id,
		message: Id,
		content: &str,
		commands: &mut Vec<Command>,
	) {
		if content.trim().is_empty()
			&& let Some(revision) = Self::empty_edit_delete_revision(state, edit_channel, message)
		{
			self.deleting = None;
			self.empty_edit_delete = Some((
				crate::message_menu::Owner {
					generation: state.generation,
					channel: edit_channel,
					message,
				},
				revision,
			));
		} else if state.freshness == Freshness::Fresh
			&& let Some(command) = state.prepare_edit(
				edit_channel,
				message,
				if self.convert_emoticons {
					emoticons::convert(content)
				} else {
					content.to_owned()
				},
			) {
			if let Command::Edit {
				content: submitted, ..
			} = &command
			{
				self.edit_sent = Some(SubmittedEdit {
					channel: edit_channel,
					message,
					draft: content.to_owned(),
					content: submitted.clone(),
				});
			}
			commands.push(command);
		} else {
			state.status =
				"Edit kept. Wait for your current message and connection, and enter nonempty text.";
			self.toasts.push(
				design::Level::Warning,
				crate::i18n::translate("composer-edit-kept"),
			);
		}
	}

	/// Clears the active edit once the server echoes the exact submitted content.
	pub(super) fn reconcile_confirmed_edit(&mut self, state: &State) {
		if self.edit_sent.as_ref().is_some_and(|submitted| {
			self.editing
				.as_ref()
				.is_some_and(|(channel, message, draft)| {
					*channel == submitted.channel
						&& *message == submitted.message
						&& *draft == submitted.draft
				}) && !state
				.message_actions
				.edit_pending(submitted.channel, submitted.message)
				&& state
					.timeline
					.get(submitted.message)
					.is_some_and(|message| {
						message.channel == submitted.channel && message.content == submitted.content
					})
		}) {
			self.editing = None;
			self.edit_sent = None;
		}
	}
}

fn format_slowmode_duration(seconds: u32) -> String {
	if seconds >= 3600 {
		let h = seconds / 3600;
		let m = (seconds % 3600) / 60;
		let s = seconds % 60;
		if m == 0 && s == 0 {
			format!("{h}h")
		} else if s == 0 {
			format!("{h}h {m}m")
		} else {
			format!("{h}h {m}m {s}s")
		}
	} else if seconds >= 60 {
		let m = seconds / 60;
		let s = seconds % 60;
		if s == 0 {
			format!("{m}m")
		} else {
			format!("{m}m {s}s")
		}
	} else {
		format!("{seconds}s")
	}
}

fn show_selection_format_toolbar(
	ctx: &egui::Context,
	composer_id: egui::Id,
	text_rect: egui::Rect,
	draft: &mut String,
	cursor: egui::text::CCursorRange,
	remaining: usize,
	editing: bool,
) -> Option<egui::text::CCursorRange> {
	let mut updated = None;
	let bounds = ctx.content_rect().shrink(8.0);
	let pos = egui::pos2(
		text_rect.left().clamp(bounds.left(), bounds.right()),
		(text_rect.top() - 36.0).clamp(bounds.top(), bounds.bottom()),
	);
	let area = egui::Area::new(composer_id.with("selection-format-bar"))
		.order(egui::Order::Foreground)
		.fixed_pos(pos)
		.constrain_to(bounds)
		.show(ctx, |ui| {
			let colors = design::palette(ui);
			egui::Frame::new()
				.fill(colors.raised)
				.stroke(egui::Stroke::new(1.0, colors.border))
				.corner_radius(design::RADIUS_CONTROL)
				.inner_margin(egui::Margin::symmetric(6, 4))
				.shadow(egui::Shadow::NONE)
				.show(ui, |ui| {
					ui.horizontal(|ui| {
						ui.spacing_mut().item_spacing.x = 2.0;
						let buttons: [(&str, formatting::Style, &str); 8] = [
							("B", formatting::Style::Bold, "format-bold"),
							("I", formatting::Style::Italic, "format-italic"),
							("U", formatting::Style::Underline, "format-underline"),
							(
								"S",
								formatting::Style::Strikethrough,
								"format-strikethrough",
							),
							("<>", formatting::Style::Code, "format-code"),
							(">", formatting::Style::Quote, "format-quote"),
							("||", formatting::Style::Spoiler, "format-spoiler"),
							("Link", formatting::Style::Link, "format-link"),
						];
						for (glyph, style, tip_key) in buttons {
							let tip = crate::i18n::translate(tip_key);
							let mut rich = RichText::new(glyph).size(12.0).color(colors.text);
							match style {
								formatting::Style::Bold => rich = rich.strong(),
								formatting::Style::Italic => rich = rich.italics(),
								formatting::Style::Underline => rich = rich.underline(),
								formatting::Style::Strikethrough => rich = rich.strikethrough(),
								formatting::Style::Code => rich = rich.monospace(),
								_ => {}
							}
							let button = ui
								.add(
									egui::Button::new(rich)
										.min_size(egui::vec2(24.0, 22.0))
										.corner_radius(4),
								)
								.on_hover_cursor(egui::CursorIcon::PointingHand)
								.on_hover_text(&tip);
							button.widget_info(|| {
								egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &tip)
							});
							if button.clicked() {
								text_menu::undo_checkpoint(ctx, composer_id, draft);
								if let Some(next) = formatting::apply(
									draft,
									style,
									Some(cursor),
									remaining,
									editing,
								) {
									updated = Some(next);
								}
							}
						}
					});
				});
		});
	ctx.data_mut(|d| {
		d.insert_temp(
			composer_id.with("selection-format-rect"),
			area.response.rect.expand(4.0),
		)
	});
	updated
}

impl MessagingUi {
	pub(super) fn apply_pending_mention(
		&mut self,
		ctx: &egui::Context,
		composer_id: egui::Id,
		draft: &mut String,
		remaining: usize,
		editing: bool,
	) -> Option<MentionWrite> {
		let user_id = self.pending_mention.take()?;
		if user_id == Id(0) {
			return None;
		}
		let loaded = egui::text_edit::TextEditState::load(ctx, composer_id);
		let had_editor = loaded.is_some();
		let mut edit_state = loaded.unwrap_or_default();
		let range = edit_state
			.cursor
			.char_range()
			.filter(|_| had_editor)
			.or_else(|| {
				Some(egui::text::CCursorRange::one(egui::text::CCursor::new(
					draft.chars().count(),
				)))
			});
		let start = range.map_or(draft.chars().count(), |range| {
			range
				.as_sorted_char_range()
				.start
				.0
				.min(draft.chars().count())
		});
		let glue = start > 0
			&& draft
				.chars()
				.nth(start - 1)
				.is_some_and(|c| !c.is_whitespace());
		let token = mentions::user_mention_token(user_id);
		let token = if glue { format!(" {token}") } else { token };
		let Some(cursor) = emoji_picker::insert(draft, &token, range, remaining, editing) else {
			return Some(MentionWrite::DidNotFit);
		};
		edit_state
			.cursor
			.set_char_range(Some(egui::text::CCursorRange::one(
				egui::text::CCursor::new(cursor),
			)));
		edit_state.store(ctx, composer_id);
		Some(MentionWrite::Inserted)
	}
}

#[cfg(test)]
pub(crate) mod tests {
	use super::*;

	#[test]
	fn staged_image_is_scoped_to_the_visible_unspoiled_selection() {
		let ctx = egui::Context::default();
		let mut state = test_support::demo_state();
		let mut view = MessagingUi::default();
		let pixels = || egui::ColorImage::filled([16, 12], egui::Color32::WHITE);
		view.preview_attachment("one.png", 100, Some(pixels()));
		view.preview_attachment("two.png", 100, Some(pixels()));
		view.preview_staged_image(&ctx, &state, 1);
		let target = view.staged_image_target(&state).unwrap();
		view.attachment_files.remove(0);
		view.attachment_spoilers.remove(0);
		view.attachment_previews.remove(0);
		assert_eq!(view.staged_image_target(&state), Some(target));
		view.attachment_spoilers[0].1 = true;
		view.set_staged_image_result(&ctx, &state, target, Some(pixels()));
		assert!(!view.show_staged_image(&ctx, &state));
		assert!(view.staged_image.is_none());
		view.preview_staged_image(&ctx, &state, 0);
		assert!(view.staged_image.is_none());
		view.attachment_spoilers[0].1 = false;
		view.preview_staged_image(&ctx, &state, 0);
		state.generation = state.generation.wrapping_add(1);
		assert!(view.staged_image_target(&state).is_none());
		assert!(!view.show_staged_image(&ctx, &state));
	}

	#[test]
	fn escape_closes_staged_view_at_compact_width_without_consuming_the_file() {
		let ctx = egui::Context::default();
		let state = test_support::demo_state();
		let mut view = MessagingUi::default();
		view.preview_attachment(
			"desk.png",
			100,
			Some(egui::ColorImage::filled([32, 20], egui::Color32::WHITE)),
		);
		view.preview_staged_image(&ctx, &state, 0);
		let mut frame = |events| {
			ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(560.0, 580.0),
					)),
					events,
					..Default::default()
				},
				|_| {
					view.show_staged_image(&ctx, &state);
				},
			)
			.drop_without_applying_deltas();
		};
		frame(vec![]);
		frame(vec![]);
		frame(vec![egui::Event::Key {
			key: egui::Key::Escape,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: egui::Modifiers::NONE,
		}]);
		assert!(view.staged_image.is_none());
		assert_eq!(view.attachment_files, [("desk.png".to_string(), 100)]);
		assert!(view.remove_attachment_index.is_none());
	}

	fn collect_text(shape: &egui::Shape, out: &mut Vec<String>) {
		match shape {
			egui::Shape::Text(text) => out.push(text.galley.job.text.clone()),
			egui::Shape::Vec(shapes) => {
				for shape in shapes {
					collect_text(shape, out);
				}
			}
			_ => {}
		}
	}

	pub(crate) fn frame(ctx: &egui::Context, show: impl FnMut(&mut egui::Ui)) -> Vec<String> {
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(900.0, 700.0),
				)),
				..Default::default()
			},
			show,
		);
		let mut labels = Vec::new();
		for shape in &output.shapes {
			collect_text(&shape.shape, &mut labels);
		}
		output.drop_without_applying_deltas();
		labels
	}

	pub(crate) fn composer_pressure_state() -> State {
		let mut state = test_support::demo_state();
		let channel = state.selected.unwrap();
		let guild = state.channel(channel).unwrap().guild.unwrap();
		let user = state.user.as_ref().unwrap().clone();
		state.members = Some(model::MemberList {
			server_member_count: None,
			guild: Some(guild),
			channel,
			request: 0,
			start: 0,
			total: 200,
			lazy: true,
			freshness: Freshness::Fresh,
			missing_identity: vec![],
			groups: vec![],
			ranges: vec![],
			slots: (0..200)
				.map(|index| {
					let mut user = user.clone();
					user.id = Id(100_000 + index);
					user.name = format!("Synthetic member {index}");
					user.avatar = None;
					Some(model::MemberSlot::Person(model::Member {
						user,
						nick: Some(format!("Synthetic nickname {index}")),
						roles: vec![],
						status: None,
						custom_status: None,
						custom_status_emoji: None,
						activities: vec![],
						clients: Default::default(),
					}))
				})
				.collect(),
		});
		for index in 0..600 {
			let mut message = test_support::message(1_000_000 + index, channel);
			message.author = user.clone();
			message.author.id = Id(300_000 + index);
			message.author.name = format!("Synthetic author {index}");
			message.author.avatar = None;
			state.timeline.insert(message, false, false).unwrap();
		}
		let roles = state
			.permissions
			.guilds
			.get_mut(&guild)
			.unwrap()
			.roles
			.as_mut()
			.unwrap();
		let role = roles[0].clone();
		roles.extend(
			(0..model::permissions::MAX_ROLES - roles.len()).map(|index| {
				let mut role = role.clone();
				role.id = Id(200_000 + index as u64);
				role.name = format!("Synthetic role {index}");
				role
			}),
		);
		assert_eq!(mentions::known_users(&state, channel).len(), 256);
		assert_eq!(state.timeline.len(), 500);
		assert!(state.can_compose(channel));
		state
	}

	pub(crate) fn composer_input_frame(
		ctx: &egui::Context,
		view: &mut MessagingUi,
		state: &mut State,
		events: Vec<egui::Event>,
	) -> Vec<String> {
		let channel = state.selected.unwrap();
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(900.0, 700.0),
				)),
				events,
				focused: true,
				..Default::default()
			},
			|ui| view.composer(ui, state, channel, ctx, &mut Vec::new()),
		);
		let mut labels = Vec::new();
		for shape in &output.shapes {
			collect_text(&shape.shape, &mut labels);
		}
		output.drop_without_applying_deltas();
		ctx.input_mut(|input| input.keys_down.clear());
		labels
	}

	#[test]
	fn composer_can_mention_an_older_author_by_nickname_username_and_id() {
		let mut state = composer_pressure_state();
		let channel = state.selected.unwrap();
		let old_id = Id(1_000_100);
		let mut old = state.timeline.get(old_id).unwrap().clone();
		let target = old.author.id;
		old.author_nick = Some("Third Shift".into());
		old.author.username = Some("casey_account".into());
		state.timeline.insert(old, false, false).unwrap();
		assert!(
			!mentions::known_users(&state, channel)
				.iter()
				.any(|user| user.id == target)
		);

		for query in [
			"third sh".to_owned(),
			"casey_ac".to_owned(),
			target.to_string(),
		] {
			let ctx = egui::Context::default();
			let mut view = MessagingUi {
				focus_switched_composer: true,
				..Default::default()
			};
			state.drafts.insert(channel, String::new());
			composer_input_frame(&ctx, &mut view, &mut state, vec![]);
			composer_input_frame(
				&ctx,
				&mut view,
				&mut state,
				vec![egui::Event::Text(format!("@{query}"))],
			);
			// The autocomplete popup measures its contents before painting them.
			let labels = composer_input_frame(&ctx, &mut view, &mut state, vec![]);
			assert!(
				labels.iter().any(|label| label == "Third Shift"),
				"{query}: {labels:?}"
			);
			assert!(labels.iter().any(|label| label == "casey_account"));
			composer_input_frame(
				&ctx,
				&mut view,
				&mut state,
				vec![egui::Event::Key {
					key: egui::Key::Enter,
					physical_key: None,
					pressed: true,
					repeat: false,
					modifiers: egui::Modifiers::NONE,
				}],
			);
			assert_eq!(state.drafts[&channel], mentions::user_mention_token(target));
		}
	}

	#[test]
	fn pasted_wire_mentions_resolve_cached_names_and_refresh_after_async_updates() {
		for cached_before_paste in [false, true] {
			let mut state = composer_pressure_state();
			state.demo = false;
			state.auth = client_core::auth::AuthState::Authenticated;
			state.gateway_connected = true;
			let channel = state.selected.unwrap();
			let guild = state.channel(channel).unwrap().guild.unwrap();
			let target = Id(900_007);
			let hydrate = |state: &mut State| {
				state.hydrate_member_displays(
					guild,
					state.member_display_revision(),
					vec![model::MemberDisplay {
						guild,
						user: target,
						name: "Global display".into(),
						username: Some("account_name".into()),
						nick: Some("Cached nickname".into()),
					}],
				);
			};
			if cached_before_paste {
				hydrate(&mut state);
			}
			state.drafts.insert(channel, "Plain ".into());
			let ctx = egui::Context::default();
			let mut view = MessagingUi {
				focus_switched_composer: true,
				..Default::default()
			};
			composer_input_frame(&ctx, &mut view, &mut state, vec![]);
			let mut labels = composer_input_frame(
				&ctx,
				&mut view,
				&mut state,
				vec![egui::Event::Paste("<@900007> ".into())],
			);
			if !cached_before_paste {
				assert!(labels.iter().any(|label| label == "@900007"));
				hydrate(&mut state);
				labels = composer_input_frame(&ctx, &mut view, &mut state, vec![]);
			}
			assert!(labels.iter().any(|label| label == "@Cached nickname"));
			state.apply(client_core::Envelope {
				generation: state.generation,
				event: client_core::Event::MemberIdentity(Box::new(model::MemberIdentity {
					guild,
					user: target,
					profile: None,
					global_name: model::GlobalNameUpdate::Unchanged,
					avatar: model::Patch::Absent,
					nick: model::Patch::Value("Updated nickname".into()),
					roles: model::Patch::Absent,
					departed: false,
				})),
			});
			let labels = composer_input_frame(&ctx, &mut view, &mut state, vec![]);
			assert!(labels.iter().any(|label| label == "@Updated nickname"));
			assert_eq!(state.drafts[&channel], "Plain <@900007> ");
		}
	}

	#[test]
	#[ignore = "Synthetic production composer frame timing; run explicitly with --nocapture"]
	fn focused_composer_frame_benchmark() {
		const FRAMES: usize = 200;
		for (label, draft, typing) in [
			("plain-focused", "A short synthetic draft", false),
			("plain-typing", "A short synthetic draft", true),
			(
				"wire-mentions",
				"<@100000> <@&200000> synthetic draft",
				true,
			),
			("mention-query", "@Synthetic", false),
		] {
			let mut state = composer_pressure_state();
			let channel = state.selected.unwrap();
			state.drafts.insert(channel, draft.into());
			let ctx = egui::Context::default();
			let mut view = MessagingUi {
				focus_switched_composer: true,
				..Default::default()
			};
			let mut commands = Vec::new();
			let mut frame_number = 0;
			let mut frame = || {
				frame_number += 1;
				let events = if !typing {
					vec![]
				} else if frame_number % 2 == 1 {
					vec![egui::Event::Text("x".into())]
				} else {
					vec![egui::Event::Key {
						key: egui::Key::Backspace,
						physical_key: None,
						pressed: true,
						repeat: false,
						modifiers: egui::Modifiers::NONE,
					}]
				};
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(900.0, 700.0),
						)),
						time: Some(frame_number as f64 / 60.0),
						events,
						focused: true,
						..Default::default()
					},
					|ui| view.composer(ui, &mut state, channel, &ctx, &mut commands),
				);
				std::hint::black_box(output.shapes.len());
				output.drop_without_applying_deltas();
				ctx.input_mut(|input| input.keys_down.clear());
				commands.clear();
			};
			for _ in 0..20 {
				frame();
			}
			let mut samples = Vec::with_capacity(5);
			for _ in 0..5 {
				let start = std::time::Instant::now();
				for _ in 0..FRAMES {
					frame();
				}
				samples.push(start.elapsed().as_secs_f64() * 1_000.0);
			}
			assert_eq!(state.drafts[&channel], draft);
			println!(
				"focused_composer {label}: member_slots=200, seeded_authors=600, retained_messages=500, roles=512, frames={FRAMES}, debug_assertions={}, samples_ms={samples:?}",
				cfg!(debug_assertions)
			);
		}
	}

	#[test]
	fn cancelled_paste_is_visible_once_in_the_selected_language() {
		struct ResetLanguage;
		impl Drop for ResetLanguage {
			fn drop(&mut self) {
				crate::i18n::set_current(crate::i18n::Language::English);
			}
		}
		let _reset = ResetLanguage;
		crate::i18n::set_current(crate::i18n::Language::Spanish);
		let ctx = egui::Context::default();
		let mut state = test_support::demo_state();
		let channel = state.selected.expect("demo conversation");
		state.drafts.insert(channel, "Keep this draft".into());
		let mut view = MessagingUi::default();
		let target = egui::Id::unique("synthetic-composer");
		for _ in 0..2 {
			view.pasted_text = Some((
				PasteTarget {
					generation: state.generation,
					channel,
					widget: target,
					text: state.drafts[&channel].clone(),
					cursor: None,
					text_attachment: true,
				},
				"clipboard text".into(),
			));
			frame(&ctx, |ui| {
				view.clipboard_paste(ui.ctx(), &mut state, channel, target, false);
				view.toasts.show(ui.ctx(), 0.0);
			});
		}
		let labels = frame(&ctx, |ui| view.toasts.show(ui.ctx(), 0.0));
		assert_eq!(
			labels
				.iter()
				.filter(|text| *text == "Pegado cancelado; enfoca el mensaje e inténtalo de nuevo")
				.count(),
			1,
			"Repeated failures produce one translated notice"
		);
		assert_eq!(
			state.status,
			"Paste cancelled; focus the message and paste again"
		);
		assert_eq!(state.drafts[&channel], "Keep this draft");
		assert!(view.attachment_paste_requested.is_none());
	}

	#[test]
	fn rejected_send_keeps_the_draft_and_explains_why() {
		crate::i18n::set_current(crate::i18n::Language::English);
		let ctx = egui::Context::default();
		let mut state = test_support::demo_state();
		let channel = state.selected.expect("demo conversation");
		for _ in 0..64 {
			state.drafts.insert(channel, "Queued".into());
			assert!(state.prepare_send().is_some());
		}
		state.drafts.insert(channel, "Keep this draft".into());
		let mut view = MessagingUi::default();
		let mut commands = Vec::new();
		for _ in 0..2 {
			frame(&ctx, |ui| {
				view.submit_composer(&mut state, ui.ctx(), &mut commands);
				view.toasts.show(ui.ctx(), 0.0);
			});
		}
		let labels = frame(&ctx, |ui| view.toasts.show(ui.ctx(), 0.0));
		assert_eq!(
			labels
				.iter()
				.filter(|text| *text
					== "Draft is too long. Shorten this message or clear an unsent draft in another channel.")
				.count(),
			1
		);
		assert!(commands.is_empty());
		assert_eq!(state.drafts[&channel], "Keep this draft");
		assert_eq!(state.pending.len(), 64);
	}

	#[test]
	fn validate_attachment_filename_enforces_utf8_byte_limit() {
		assert!(validate_attachment_filename(&"a".repeat(256)).is_ok());
		assert!(validate_attachment_filename(&"a".repeat(257)).is_err());
		// 100 CJK chars = 300 UTF-8 bytes (> 256 bytes, must fail to match outgoing.rs).
		assert!(validate_attachment_filename(&"漢".repeat(100)).is_err());
		assert!(validate_attachment_filename(&"漢".repeat(85)).is_ok());
	}

	#[test]
	fn onboarding_gated_composer_bar_stays_bounded_after_taller_frame() {
		crate::i18n::set_current(crate::i18n::Language::English);
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut state = test_support::demo_state();
		let channel = state
			.channels
			.iter()
			.find(|c| c.guild.is_some() && c.kind == 0)
			.expect("demo guild text channel")
			.id;
		let guild = state.channel(channel).and_then(|c| c.guild).unwrap();
		state.selected = Some(channel);
		state.apply(client_core::Envelope {
			generation: state.generation,
			event: client_core::Event::Onboarding(client_core::onboarding::Event::Gates {
				snapshot: false,
				gates: vec![model::onboarding::GuildGate {
					guild,
					features: Some(model::onboarding::Features {
						verification: false,
						onboarding: true,
					}),
					member: Some(model::onboarding::MemberGate {
						pending: false,
						flags: 0,
					}),
				}],
			}),
		});
		assert!(state.needs_onboarding(guild));
		let mut view = MessagingUi::default();
		let mut commands = Vec::new();
		let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
		let mut last_height = 0.0;
		for frame_idx in 0..6 {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(screen),
					..Default::default()
				},
				|ui| {
					egui::Panel::bottom("composer-onboarding-test").show(ui, |ui| {
						if frame_idx == 0 {
							// Simulate a previously taller composer panel before switching into an
							// onboarding-gated channel.
							ui.allocate_space(egui::vec2(ui.available_width(), 220.0));
						} else {
							let panel_ctx = ui.ctx().clone();
							view.composer(ui, &mut state, channel, &panel_ctx, &mut commands);
						}
						last_height = ui.min_rect().height();
					});
				},
			);
			output.drop_without_applying_deltas();
		}
		let expected_max = design::BUTTON_HEIGHT + 40.0;
		assert!(
			last_height <= expected_max,
			"onboarding-gated composer trapped taller height: {last_height} > {expected_max}"
		);
	}
}
