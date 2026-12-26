//! Coordinate visible views and drain their existing actions in order.
use super::{
	Command, Freshness, Id, MessagingUi, RichText, State, activity_alerts, attachments, design,
	dialog, forum, invites, markdown, member_guide, message_menu, name_styles, notifications,
	profiles, search, shortcuts, switcher, thread_create, user_direct, user_menu, video,
};

impl MessagingUi {
	pub(super) fn show_message_delete_confirmation(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		// Keeping an edit open must not keep its earlier delete intent alive after a
		// channel, account, message revision or authorization change.
		if self.empty_edit_delete.is_some_and(|(owner, revision)| {
			owner.generation != state.generation
				|| !self.editing.as_ref().is_some_and(|(c, m, text)| {
					(*c, *m) == (owner.channel, owner.message) && text.trim().is_empty()
				}) || Self::empty_edit_delete_revision(state, owner.channel, owner.message)
				!= Some(revision)
		}) {
			self.empty_edit_delete = None;
			self.focus_switched_composer = true;
		}
		if self.deleting.is_some_and(|(channel, message)| {
			state.selected != Some(channel) || state.timeline.get(message).is_none()
		}) {
			self.deleting = None;
		}
		let empty_edit = self.empty_edit_delete;
		let Some((channel, message)) = empty_edit
			.map(|(owner, _)| (owner.channel, owner.message))
			.or(self.deleting)
		else {
			return;
		};
		let allowed = state.can_delete(channel, message);
		let fallback = self.language.text("delete-message-this-conversation");
		let conversation = state
			.channel(channel)
			.map_or(fallback.as_str(), |c| c.name.as_str());
		let mut confirm = dialog::Confirm::new(
			(
				"delete-message",
				state.generation,
				channel,
				message,
				empty_edit.map(|(_, revision)| revision),
			),
			self.language.text("delete-message-confirm-title"),
			crate::i18n::translate_args(
				"delete-message-confirm-body",
				&[("conversation", conversation)],
			),
		)
		.danger()
		.confirm_label(self.language.text("delete-message-confirm-action"))
		.cancel_label(self.language.text("delete-message-keep-action"))
		.enabled(allowed);
		if !allowed {
			confirm = confirm.note(
				dialog::Level::Warning,
				self.language.text("delete-message-unavailable"),
			);
		}
		if let Some(choice) = confirm.show(ctx) {
			let issued = if choice == dialog::Choice::Confirmed
				&& let Some(command) = state.prepare_delete(channel, message)
			{
				commands.push(command);
				true
			} else {
				false
			};
			if empty_edit.is_some() {
				self.empty_edit_delete = None;
				if issued {
					self.editing = None;
					self.edit_sent = None;
				}
				self.focus_switched_composer = true;
			}
			self.deleting = None;
		}
	}

	pub fn show(&mut self, ui: &mut egui::Ui, state: &mut State) -> Vec<Command> {
		if std::mem::take(&mut self.clear_selection_cache) {
			crate::select::clear(ui.ctx());
		}
		if !self.voice_microphone_unavailable {
			self.voice_microphone_notice_dismissed = false;
		}
		self.retire_watch_mute(state);
		self.retire_menu_paste(state);
		self.sync_spam_review(state);
		message_menu::set_owner(
			ui.ctx(),
			message_menu::Owner {
				generation: state.generation,
				channel: state.selected.unwrap_or(Id(0)),
				message: Id(0),
			},
		);
		self.timeline.menu.sync(ui.ctx(), state);
		self.timeline.visible_replies.clear();
		self.avatars.cosmetics = self.cosmetics;
		name_styles::set_enabled(self.cosmetics.name_styles);
		let cosmetics_refresh = state.set_profile_cosmetics(self.cosmetics);
		self.timeline
			.download
			.sync_gif_favorites(&state.gifs.favorites);
		crate::scroll::apply_preferences_in(
			ui.ctx(),
			self.reading_preferences,
			egui::Id::unique((
				"reading-wheel",
				state.generation,
				state.selected,
				state.browse_channels,
				self.settings.open,
				self.search.open,
			)),
		);
		let diagnostics_chord = self
			.keybinds
			.chord(model::KeybindAction::CopyIssueDiagnostics);
		let diagnostics_function_key = diagnostics_chord
			.key
			.strip_prefix('F')
			.and_then(|number| number.parse::<u8>().ok())
			.is_some_and(|number| (1..=35).contains(&number));
		let diagnostics_allowed_in_context = diagnostics_function_key
			|| diagnostics_chord.modifiers
				& (model::keybinds::PRIMARY | model::keybinds::CTRL | model::keybinds::ALT)
				!= 0 || (!ui.ctx().egui_wants_keyboard_input()
			&& !ui.input(|input| {
				input
					.events
					.iter()
					.any(|event| matches!(event, egui::Event::Text(_) | egui::Event::Paste(_)))
			}));
		if self.keybind_capture.is_none()
			&& !self.ime_active
			&& diagnostics_allowed_in_context
			&& ui.input(|input| {
				input.focused
					&& !input
						.events
						.iter()
						.any(|event| matches!(event, egui::Event::Ime(_)))
			}) && ui.input_mut(|input| {
			crate::keybinds::pressed_exact(
				input,
				self.keybinds
					.chord(model::KeybindAction::CopyIssueDiagnostics),
			)
		}) {
			self.copy_diagnostic_info(ui.ctx());
		}
		crate::i18n::set_current(self.language);
		let language = self.language;
		if let Some(status) = state.take_user_action_status() {
			self.toasts.push(design::Level::Error, status);
		}
		let mention_waiting = self.pending_mention.is_some();
		let composer_open = self.editing.is_some()
			|| state.selected.is_some_and(|id| {
				state
					.channel(id)
					.is_some_and(|channel| channel.supports_text())
			});
		if mention_waiting && !composer_open {
			self.pending_mention = None;
			state.status = "This view has no message box, so the mention was not added.";
		}
		if self.editing.is_none()
			&& let Some(index) = state
				.message_actions
				.failed_edits
				.iter()
				.position(|(channel, _, _)| Some(*channel) == state.selected)
		{
			let (channel, message, content) = state.message_actions.failed_edits.remove(index);
			self.editing = Some((channel, message, content));
			self.edit_modified = Some((channel, message, true));
			self.edit_sent = None;
		}

		if self
			.pending_upload
			.as_ref()
			.is_some_and(|upload| !state.pending.iter().any(|p| p.nonce == upload.nonce))
		{
			self.pending_upload = None;
		}
		self.avatars.defer_expired_media = state.history_pending;
		self.timeline.audio.seen = false;
		self.timeline.video.seen = false;
		if let Some(player) = &mut self.timeline.video.provider {
			player.bounds = None;
			player.clip = None;
		}
		let side = self.drain_side_press();
		let mut commands = Vec::new();
		commands.extend(state.request_voice_channel_statuses());
		if let Some(delay) = state.voice_status_retry_delay() {
			ui.ctx().request_repaint_after(delay);
		}
		commands.extend(cosmetics_refresh);
		// A server joined from an invite opens as soon as the Gateway delivers it.
		commands.extend(state.navigate_after_join());
		if let Some(action) = self.poll_creator.show(ui.ctx(), state, &mut self.avatars)
			&& let Some(command) = state.prepare_poll(None, action)
		{
			commands.push(command);
		}
		// Bound side buttons run their binding instead of history navigation.
		let back = side.back && !self.button_claimed(egui::PointerButton::Extra1);
		let forward = side.forward && !self.button_claimed(egui::PointerButton::Extra2);
		if back || forward {
			self.navigate_history(state, &mut commands, back);
		}
		if !self.settings.open
			&& !self.shortcuts_modal_open
			&& !self.soundboard_modal_open
			&& !self.server_settings.is_open()
			&& !self.ime_active
			&& self.keybind_capture.is_none()
			&& !self.timeline.video.is_fullscreen()
			&& !self.is_voice_fullscreen()
			&& ui.ctx().memory(|memory| memory.top_modal_layer().is_none())
			&& !egui::Popup::is_any_open(ui.ctx())
			&& ui.input(|input| {
				input.focused
					&& !input
						.events
						.iter()
						.any(|event| matches!(event, egui::Event::Ime(_)))
			}) {
			let text_focused = ui.ctx().egui_wants_keyboard_input();
			let action = [
				model::KeybindAction::NavigateBack,
				model::KeybindAction::NavigateForward,
				model::KeybindAction::NextChannel,
				model::KeybindAction::PreviousChannel,
				model::KeybindAction::NextServer,
				model::KeybindAction::PreviousServer,
				model::KeybindAction::NextUnreadConversation,
				model::KeybindAction::PreviousUnreadConversation,
				model::KeybindAction::NextUnreadMention,
				model::KeybindAction::PreviousUnreadMention,
				model::KeybindAction::JumpToUnread,
				model::KeybindAction::MarkServerRead,
				model::KeybindAction::ReturnToVoice,
				model::KeybindAction::TogglePins,
				model::KeybindAction::ToggleMembers,
				model::KeybindAction::ToggleInbox,
				model::KeybindAction::OpenSettings,
				model::KeybindAction::ToggleCamera,
				model::KeybindAction::ToggleScreenShare,
				model::KeybindAction::DisconnectVoice,
				model::KeybindAction::ToggleSoundboard,
			]
			.into_iter()
			.find(|action| {
				if self.inbox_open && *action != model::KeybindAction::ToggleInbox {
					return false;
				}
				let chord = self.keybinds.chord(*action);
				if chord.is_empty() {
					return false;
				}
				// Plain or shift-only shortcuts (like Shift+Escape) skip active text input.
				let needs_free_focus = chord.modifiers
					& (model::keybinds::PRIMARY | model::keybinds::ALT | model::keybinds::CTRL)
					== 0;
				(!text_focused || !needs_free_focus)
					&& ui.input_mut(|input| crate::keybinds::pressed_exact(input, chord))
			});
			match action {
				Some(
					action @ (model::KeybindAction::NavigateBack
					| model::KeybindAction::NavigateForward),
				) => {
					self.navigate_history(
						state,
						&mut commands,
						action == model::KeybindAction::NavigateBack,
					);
					ui.ctx().request_repaint();
				}
				Some(model::KeybindAction::JumpToUnread) => {
					if let Some(command) = state.open_unread() {
						commands.push(command);
					}
					ui.ctx().request_repaint();
				}
				Some(
					action @ (model::KeybindAction::NextUnreadConversation
					| model::KeybindAction::PreviousUnreadConversation),
				) => {
					if let Some(channel) = state.next_unread_channel(
						action == model::KeybindAction::PreviousUnreadConversation,
					) {
						self.guild = state.channel(channel).and_then(|channel| channel.guild);
						if let Some(command) = state.select(channel) {
							commands.push(command);
						}
					}
				}
				Some(
					action @ (model::KeybindAction::NextUnreadMention
					| model::KeybindAction::PreviousUnreadMention),
				) => {
					if let Some(channel) = state.next_unread_mention_channel(
						action == model::KeybindAction::PreviousUnreadMention,
					) {
						self.guild = state.channel(channel).and_then(|channel| channel.guild);
						if let Some(command) = state.select(channel) {
							commands.push(command);
						}
						ui.ctx().request_repaint();
					}
				}
				Some(
					action @ (model::KeybindAction::NextChannel
					| model::KeybindAction::PreviousChannel),
				) => {
					let scope_guild = self.guild.or_else(|| {
						state
							.selected
							.and_then(|id| state.channel(id))
							.and_then(|c| c.guild)
					});
					if let Some(channel) = state.next_channel_in_scope(
						scope_guild,
						action == model::KeybindAction::PreviousChannel,
					) {
						self.guild = state.channel(channel).and_then(|c| c.guild);
						if let Some(command) = state.select(channel) {
							commands.push(command);
						}
						ui.ctx().request_repaint();
					}
				}
				Some(
					action @ (model::KeybindAction::NextServer
					| model::KeybindAction::PreviousServer),
				) => {
					if let Some(next_guild) = state.next_guild_in_rail(
						self.guild,
						action == model::KeybindAction::PreviousServer,
					) {
						self.guild = next_guild;
						self.search.open = false;
						match next_guild {
							Some(guild) => {
								if let Some(command) = state.select_guild(guild) {
									commands.push(command);
								}
							}
							None => {
								if let Some(command) = state.open_messages() {
									commands.push(command);
								}
							}
						}
						ui.ctx().request_repaint();
					}
				}
				Some(model::KeybindAction::MarkServerRead) => {
					if let Some(guild) = self.guild
						&& let Some(command) = state.prepare_mark_guild_read(guild)
					{
						commands.push(command);
						ui.ctx().request_repaint();
					}
				}
				Some(model::KeybindAction::ReturnToVoice) => {
					if let Some(channel) = state.voice.active.as_ref().map(|call| call.channel) {
						self.guild = state.channel(channel).and_then(|c| c.guild);
						self.search.open = false;
						if let Some(command) = state.select(channel) {
							commands.push(command);
						}
						ui.ctx().request_repaint();
					}
				}
				Some(model::KeybindAction::TogglePins) => {
					if let Some(channel) = state.selected
						&& (state.can_search() || (self.search.open && self.search.pins()))
						&& self.search.toggle(true)
					{
						self.mark_pins_viewed(channel, state);
						if let Some(command) = state.request_pins() {
							commands.push(command);
						}
					}
					ui.ctx().request_repaint();
				}
				Some(model::KeybindAction::ToggleMembers) => {
					if state.selected.is_some() {
						let shown = self.members_preference(state);
						*shown = !*shown;
						self.members_narrow_open = *shown;
						ui.ctx().request_repaint();
					}
				}
				Some(model::KeybindAction::ToggleInbox) => {
					if self.inbox_open {
						self.inbox_open = false;
					} else {
						self.open_inbox(state, &mut commands);
					}
					ui.ctx().request_repaint();
				}
				Some(model::KeybindAction::OpenSettings) => {
					self.settings.open = true;
					ui.ctx().request_repaint();
				}
				Some(model::KeybindAction::ToggleCamera) => {
					if let Some(call) = &state.voice.active {
						let next = !call.camera;
						let allowed = !next
							|| (!state.demo
								&& !self.disable_local_camera
								&& self.voice_camera_available
								&& state.can_camera(call.channel));
						if allowed && let Some(command) = state.set_call_camera(next) {
							self.voice_camera_status = "";
							commands.push(command);
						}
					}
					ui.ctx().request_repaint();
				}
				Some(model::KeybindAction::ToggleScreenShare) => {
					if self.can_share_screen(state) {
						self.screen.launch(state);
					}
					ui.ctx().request_repaint();
				}
				Some(model::KeybindAction::DisconnectVoice) => {
					if !state.demo
						&& let Some(command) = state.leave_call()
					{
						commands.push(command);
					}
					ui.ctx().request_repaint();
				}
				Some(model::KeybindAction::ToggleSoundboard) => {
					if state.soundboard_call_channel().is_some() {
						self.soundboard_modal_open = !self.soundboard_modal_open;
					}
					ui.ctx().request_repaint();
				}
				Some(_) | None => {}
			}
		}
		self.incoming_calls_shown_inline = false;
		self.account_menu.custom_dialog_deferred = false;
		self.sync_voice_connection(state);
		// Fullscreen media owns the whole client surface, including during native resizing.
		if self.show_fullscreen_voice(ui.ctx(), state) {
			let ctx = ui.ctx().clone();
			if let Some((guild, channel, user, change)) = self.voice_moderation.take()
				&& let Some(command) = state.request_server_admin(
					guild,
					model::server_admin::Action::Voice {
						user,
						channel,
						change,
					},
				) {
				commands.push(command);
			}
			self.screen.show(&ctx, state);
			if self.user_action.is_some() || self.profile.open_user().is_some() {
				self.exit_voice_fullscreen();
				ctx.request_repaint();
			}
			self.show_incoming_call_overlay(&ctx, state, &mut commands);
			self.toasts.show(&ctx, 16.0);
			ui.painter()
				.rect_filled(ui.max_rect(), 0, egui::Color32::BLACK);
			return commands;
		}
		let expanded_video = if self.timeline.video.origin == video::Origin::Search {
			let message = self.search.playback_message(state, &self.timeline.video);
			self.timeline
				.show_search_video(ui.ctx(), message, state.demo)
		} else {
			self.timeline.show_fullscreen_video(ui.ctx(), state)
		};
		if expanded_video {
			ui.painter()
				.rect_filled(ui.max_rect(), 0, egui::Color32::BLACK);
			return commands;
		}
		self.account_menu.custom_dialog_deferred = true;
		self.show_voice_connection_debug(ui.ctx(), state);
		self.profile.disarm();
		ui.ctx().data_mut(|data| {
			data.remove::<egui::Rect>(profiles::profile_opener_id());
		});
		let ctx = ui.ctx().clone();
		user_menu::set_voice_available(&ctx, self.voice_available);
		user_menu::set_friend_online_overrides(&ctx, &self.friend_online_overrides);
		self.extensions.reset_theme_shortcut(&ctx);
		if self.extensions.has_result() {
			self.settings.open = false;
		}
		if let Some(effect) = self.extensions.show_result(
			&ctx,
			state,
			&mut self.draft_changes,
			self.editing.is_some(),
			&mut self.avatars,
			(self.game_activity_status, self.share_game_activity),
		) && let Err(error) = self.apply_extension_effect(&ctx, state, effect, &mut commands)
		{
			self.extensions.report_error(error);
		}
		if self
			.extensions
			.take_workspace_discard_notice(state.generation)
		{
			self.toasts.push(
				design::Level::Info,
				crate::i18n::translate("extension-result-discarded"),
			);
		}
		self.keybinds_shortcut(&ctx);
		if crate::keybinds::show_shortcuts_modal(
			&ctx,
			&self.keybinds,
			&mut self.shortcuts_modal_open,
		) {
			self.open_keybinds_settings();
		}
		self.sync_appearance_globals(&ctx);
		let settings_open = self.settings.open
			|| self.shortcuts_modal_open
			|| self.soundboard_modal_open
			|| self.server_settings.is_open()
			|| self.channel_menu.is_open()
			|| self.community_ui.is_open()
			|| self.inbox_open;
		self.extensions.begin_theme_editor_frame();
		if self.inbox_open || self.shortcuts_modal_open || self.soundboard_modal_open {
			ui.disable();
		}
		if self.settings.open {
			self.show_settings(&ctx, state, &mut commands);
			if self.extensions.previewing_theme() {
				self.settings.open = false;
			}
			ui.disable();
		}
		if self.server_settings.is_open() {
			self.extensions.stop_theme_preview(&ctx);
			self.server_settings.show(
				&ctx,
				state,
				&mut self.avatars,
				&mut self.profile,
				&mut commands,
			);
			if self.profile.open_user().is_some() {
				ctx.set_sublayer(
					egui::LayerId::new(
						egui::Order::Foreground,
						egui::Id::unique("server-settings"),
					),
					egui::LayerId::new(
						egui::Order::Foreground,
						egui::Id::unique("user-profile-popout"),
					),
				);
			}
			if let Some(guild) = self.server_settings.events_requested.take()
				&& self.navigate_away_from_server_settings(state)
			{
				self.server_menu.events_requested = Some(guild);
			}
			if let Some(action) = self.server_settings.admin.user_action.take() {
				self.user_action = Some(action);
			}
			if let Some(channel) = self.server_settings.admin.message.take()
				&& self.navigate_away_from_server_settings(state)
				&& let Some(command) = state.select(channel)
			{
				commands.push(command);
			}
			ui.disable();
		}
		if settings_open || self.switcher.is_open() || self.compact_navigation_open {
			self.staged_image = None;
		}
		let image_open = self.show_staged_image(&ctx, state);
		if image_open {
			ui.disable();
		}
		// Foreground confirmation handles Escape before background search/archive shortcuts.
		self.confirm_friend_removal(&ctx, state, &mut commands);
		if let Some(link) = self
			.timeline
			.opening
			.as_deref()
			.and_then(markdown::discord_chat_link)
		{
			self.timeline.opening = None;
			match state.open_chat_link(link.guild, link.channel, link.message) {
				Ok(Some(command)) => commands.push(command),
				Ok(None) => {}
				Err(message) => state.status = message,
			}
		}
		if let Some((guild, event)) = self
			.timeline
			.opening
			.as_deref()
			.and_then(model::community::event_link)
		{
			self.timeline.opening = None;
			self.community_ui
				.open_link(state, guild, event, &mut commands);
		}
		markdown::confirm_external_link(
			&ctx,
			&mut self.timeline.browser_opening,
			self.reading_preferences.confirm_external_links,
		);
		markdown::confirm_external_link(
			&ctx,
			&mut self.timeline.opening,
			self.reading_preferences.confirm_external_links,
		);
		let colors = crate::design::palette(ui);
		let background = crate::design::window_palette(ui);
		if !settings_open
			&& !image_open
			&& !self.switcher.is_open()
			&& !self.ime_active
			&& ctx.memory(|m| {
				m.top_modal_layer()
					.is_none_or(|layer| layer == crate::switcher::modal_layer())
			}) && !egui::Popup::is_any_open(&ctx)
			&& !self.timeline.video.is_fullscreen()
			&& !self.is_voice_fullscreen()
			&& ctx.input(|input| {
				input.focused
					&& !input
						.events
						.iter()
						.any(|event| matches!(event, egui::Event::Ime(_)))
			}) && ctx.input_mut(|input| {
			crate::keybinds::pressed(
				input,
				self.keybinds
					.chord(model::KeybindAction::SwitchConversation),
			)
		}) {
			self.switcher.open(&ctx);
		}
		self.switcher_frame = self.switcher.is_open();
		let direct_origin = (state.selected, state.request);
		if let Some(command) = state.select_opened_dm() {
			commands.push(command);
		}
		self.finish_user_direct(state, direct_origin, &mut commands);
		self.finish_slash_direct(state);
		if let Some(target) = self.switcher.show(&ctx, state, &mut self.avatars) {
			match target {
				switcher::Target::Channel(channel) => {
					if (state.selected != Some(channel) || state.browse_channels.is_some())
						&& let Some(command) = state.select(channel)
					{
						commands.push(command);
					}
					self.focus_switched_composer = state.selected == Some(channel)
						&& state
							.channel(channel)
							.is_some_and(|known| known.supports_text());
				}
				switcher::Target::Friend(user) => {
					if let Some(command) = state.open_friend_dm(user) {
						commands.push(command);
					}
				}
				switcher::Target::Guild(guild) => {
					if state.guild(guild).is_some() {
						self.guild = Some(guild);
						self.search.open = false;
						if let Some(command) = state.select_guild(guild) {
							commands.push(command);
						}
					}
				}
			}
		}
		if self.navigation_channel != state.selected {
			self.compact_navigation_open = false;
			self.focus_switched_composer = state.selected.is_some();
			self.navigation_channel = state.selected;
			if let Some(channel) = state.selected {
				self.switcher.record_visit(state.generation, channel);
			}
			self.guild = state
				.selected
				.and_then(|id| state.channel(id))
				.and_then(|channel| channel.guild);
		}
		if let Some(guild) = state.browse_channels {
			self.guild = Some(guild);
		}
		let title = self
			.guild
			.and_then(|id| state.guild(id))
			.map_or_else(|| language.text("direct-messages"), |g| g.name.clone());
		if self.shows_title_bar() {
			self.title_bar(ui, state, &mut commands, &title);
		}
		self.streamer_mode_banner(ui);
		self.theme_preview_navigation(ui);
		// Server rail and channel list share one resizable column so the account card can
		// span both, like Discord's bottom-left user pill.
		let rail = notifications::RAIL_WIDTH;
		// At narrow widths choose a pane instead of clipping both. The navigation page
		// contains the real rail, channel list and account/call controls, not copies.
		let compact = ui.available_width() < 620.0;
		if compact {
			egui::Panel::top("compact-workspace-bar")
				.exact_size(34.0)
				.resizable(false)
				.frame(
					egui::Frame::new()
						.fill(design::section_surface(
							ui,
							background.base,
							design::ImageSection::TopBar,
						))
						.inner_margin(egui::Margin::symmetric(8, 0)),
				)
				.show(ui, |ui| {
					ui.horizontal_centered(|ui| {
						ui.spacing_mut().item_spacing.x = 8.0;
						let key = if self.compact_navigation_open {
							"menu-back"
						} else {
							"workspace-navigation"
						};
						let label = language.text(key);
						let nav_icon = if self.compact_navigation_open {
							crate::icons::Icon::ArrowLeft
						} else {
							crate::icons::Icon::Servers
						};
						let galley = ui.painter().layout_no_wrap(
							label.clone(),
							egui::FontId::new(13.0, design::medium_family(ui.ctx())),
							colors.text_strong,
						);
						let (rect, response) = ui.allocate_exact_size(
							egui::vec2(galley.size().x + 32.0, 24.0),
							egui::Sense::click(),
						);
						let hot = response.hovered() || response.has_focus();
						ui.painter().rect(
							rect,
							design::RADIUS_CONTROL,
							if hot { colors.hover } else { colors.raised },
							egui::Stroke::new(1.0, colors.border),
							egui::StrokeKind::Inside,
						);
						crate::icons::paint(
							ui.painter(),
							nav_icon,
							egui::Rect::from_center_size(
								egui::pos2(rect.left() + 13.0, rect.center().y),
								egui::Vec2::splat(13.0),
							),
							if hot { colors.text_strong } else { colors.text },
						);
						ui.painter().galley(
							egui::pos2(rect.left() + 24.0, rect.center().y - galley.size().y * 0.5),
							galley,
							if hot { colors.text_strong } else { colors.text },
						);
						design::focus_outline(ui, &response, design::RADIUS_CONTROL);
						response.widget_info(|| {
							egui::WidgetInfo::labeled(egui::Role::Button, true, &label)
						});
						if response.clicked() {
							self.compact_navigation_open = !self.compact_navigation_open;
						}
						design::truncated_label(
							ui,
							design::semibold(ui, &title, 13.0).color(colors.text_strong),
						);
					})
				});
		} else {
			self.compact_navigation_open = false;
		}
		let navigation_page = compact && self.compact_navigation_open;
		let origin = (state.selected, state.browse_channels, state.request);
		let panel = if navigation_page {
			Some(
				egui::Panel::left("compact-navigation-page")
					.resizable(false)
					.exact_size(ui.available_width()),
			)
		} else if !compact {
			let sidebar_max = self.prepare_reading_sidebar(ui, "navigation", rail);
			Some(
				egui::Panel::left("navigation")
					.resizable(true)
					.default_size(
						rail + f32::from(self.reading_preferences.sidebar_width).min(sidebar_max),
					)
					.size_range(rail + 190.0..=rail + sidebar_max),
			)
		} else {
			None
		};
		// See-through chrome paints each section once; a shared column coat would stack under
		// the rail and account strip and make them denser than the title bar.
		let layered = design::layered_sections(ui);
		if let Some(panel) = panel {
			let navigation = panel
				.show_separator_line(!navigation_page && !design::has_window_background(ui))
				.frame(
					egui::Frame::new()
						.fill(if layered {
							egui::Color32::TRANSPARENT
						} else {
							background.base
						})
						.inner_margin(0),
				)
				.show(ui, |ui| {
					let footer = egui::Panel::bottom("account-footer")
						.show_separator_line(false)
						.frame(
							egui::Frame::new()
								// Over a window image the card's strip continues the channel list;
								// over desktop transparency it is the rail's material, like the title bar.
								.fill(if design::has_window_background(ui) {
									design::section_surface(
										ui,
										background.sidebar,
										design::ImageSection::ChannelList,
									)
								} else if layered {
									design::section_surface(
										ui,
										background.base,
										design::ImageSection::ServerList,
									)
								} else {
									egui::Color32::TRANSPARENT
								})
								.inner_margin(egui::Margin {
									left: 8,
									right: 8,
									top: 8,
									bottom: 8,
								}),
						)
						.show(ui, |ui| self.account_card(ui, state, &mut commands));
					// Nested panels use their parent's full cross-axis. Limit subsequent
					// navigation painting so the rail/list cannot cover the account controls.
					let navigation_clip = egui::Rect::from_min_max(
						ui.clip_rect().min,
						egui::pos2(ui.clip_rect().right(), footer.response.rect.top()),
					);
					ui.shrink_clip_rect(navigation_clip);
					self.notification_rail(ui, state, &mut commands);
					// The lists sit on their own rounded surface beside the rail, above the card.
					let lists = ui.available_rect_before_wrap();
					// A window image continues the lists into the card strip, so only it stays square.
					let rounded = !design::has_window_background(ui);
					ui.painter().rect_filled(
						lists,
						if rounded {
							egui::CornerRadius {
								nw: 8,
								sw: 8,
								..Default::default()
							}
						} else {
							egui::CornerRadius::ZERO
						},
						design::section_surface(
							ui,
							background.sidebar,
							design::ImageSection::ChannelList,
						),
					);
					if rounded && layered {
						// No column coat sits under the corners, so the rail's material fills the
						// notches and the curve still reads from the title bar into the account strip.
						let notch = design::section_surface(
							ui,
							background.base,
							design::ImageSection::ServerList,
						);
						for (corner, inward) in [
							(lists.left_top(), egui::vec2(1.0, 1.0)),
							(lists.left_bottom(), egui::vec2(1.0, -1.0)),
						] {
							design::paint_corner_notch(ui.painter(), corner, inward, 8.0, notch);
						}
					}
					self.sidebar(ui, state, &title, &mut commands);
				});
			if !compact {
				self.record_reading_sidebar(navigation.response.rect.width() - rail);
			}
		}
		if navigation_page && origin != (state.selected, state.browse_channels, state.request) {
			self.compact_navigation_open = false;
			ctx.request_repaint();
		}
		if self.channel_preferences_changed {
			self.channel_cache.invalidate();
		}
		// After the sidebar check: remembering a visit does not change the channel list.
		self.sync_last_channels(state);
		self.channel_menu
			.show(&ctx, state, self.guild, &mut self.avatars, &mut commands);
		if let Some(collapsed) = self.channel_menu.categories_collapsed_requested.take()
			&& let Some(guild) = self.guild
		{
			let categories: Vec<_> = state
				.channels
				.iter()
				.filter(|channel| {
					channel.guild == Some(guild)
						&& channel.kind == 4
						&& state.can_personally_manage_channel(channel.id)
				})
				.map(|channel| channel.id)
				.collect();
			if let Some(action) = state.personal_collapse_change(guild, &categories, collapsed) {
				commands.extend(state.request_personal_channel_action(guild, action));
			}
		}
		if let Some((guild, channel)) = self.channel_menu.invite_requested.take() {
			self.server_menu.open_invite(state, guild, channel);
		}
		if let Some(channel) = self.channel_menu.voice_status_requested.take() {
			self.open_voice_status_editor(state, channel);
		}
		if self.revealed_spoiler_generation != state.generation {
			self.revealed_spoiler_channels.clear();
			self.revealed_spoiler_generation = state.generation;
		}
		if let Some((channel, on)) = self.channel_menu.spoiler_toggle_requested.take() {
			match self.channel_preferences.set_spoiler_channel(channel, on) {
				model::PreferenceEdit::Changed => {
					self.channel_preferences_changed = true;
					if on {
						self.revealed_spoiler_channels.remove(&channel);
					}
				}
				model::PreferenceEdit::CapacityReached => {
					self.channel_menu.report_capacity(state.generation);
				}
				model::PreferenceEdit::Unchanged => {}
			}
		}
		self.show_voice_status_dialog(&ctx, state, &mut commands);
		self.show_topic_modal(&ctx, state);
		self.show_attachment_edit_dialog(&ctx, state);
		if let Some((guild, kind)) = markdown::take_guild_nav(&ctx) {
			match kind {
				model::GuildNavKind::Customize => {
					self.browse_channels.open_tab(
						state,
						guild,
						crate::browse_channels::Tab::Customize,
					);
				}
				model::GuildNavKind::Browse => {
					self.browse_channels.open(state, guild);
				}
				model::GuildNavKind::Guide | model::GuildNavKind::Home => {
					if let Some(command) = state.open_server_guide(guild) {
						commands.push(command);
					}
				}
				model::GuildNavKind::LinkedRoles => {
					self.toasts.push(
						design::Level::Info,
						language.text("guild-nav-linked-roles-unavailable"),
					);
				}
			}
		}
		self.server_menu
			.show(&ctx, state, self.guild, &mut commands, &mut self.avatars);
		if let Some(guild) = self.server_menu.guide_requested.take()
			&& let Some(command) = state.open_server_guide(guild)
		{
			commands.push(command);
		}

		if let Some(guild) = self.server_menu.events_requested.take() {
			self.community_ui.open_events(state, guild, &mut commands);
		}
		if let Some((generation, guild)) = self.server_menu.create_event_requested.take()
			&& generation == state.generation
			&& self.guild == Some(guild)
		{
			self.community_ui
				.open_create_event(state, guild, &mut commands);
		}
		self.community_ui
			.show(&ctx, state, &mut commands, &mut self.avatars);
		if let Some(guild) = self.server_menu.browse_requested.take() {
			self.browse_channels.open(state, guild);
		}
		if let Some((guild, action)) = self.server_menu.channel_preferences_requested.take() {
			commands.extend(state.request_personal_channel_action(guild, action));
		}
		if let Some(guild) = self.server_menu.profile_requested.take() {
			self.settings
				.open_server_profile(state, guild, &mut commands);
		}
		if let Some(guild) = self.server_menu.privacy_requested.take() {
			self.settings.open_server_privacy(guild);
		}
		if let Some(guild) = self.server_menu.create_channel_requested.take() {
			self.guild = Some(guild);
			self.channel_menu.open_create_channel(state, guild);
		}
		if let Some(guild) = self.server_menu.create_category_requested.take() {
			self.guild = Some(guild);
			self.channel_menu.open_create_category(state, guild);
		}
		if let Some(guild) = self.server_menu.boost_requested.take() {
			self.guild = Some(guild);
			self.boost_overview = Some((state.generation, guild));
		}
		self.browse_channels.sync(state, self.guild);
		if self.navigation_browser != state.browse_channels {
			self.navigation_browser = state.browse_channels;
			if state.browse_channels.is_some() {
				self.browse_channels.focus_search();
			}
			if state.browse_channels.is_none() {
				self.guild = state
					.selected
					.and_then(|id| state.channel(id))
					.and_then(|channel| channel.guild);
			}
			crate::scroll::reset_wheel(&ctx);
			self.timeline.menu = Default::default();
			self.pins_anchor = None;
			self.focus_switched_composer =
				state.browse_channels.is_none() && state.selected.is_some();
		}
		if let Some(request) = self.server_menu.settings_requested.take() {
			commands.extend(self.open_server_settings_request(state, request));
		}
		if let Some(guild) = self.server_menu.mark_read_requested.take()
			&& let Some(command) = state.prepare_mark_guild_read(guild)
		{
			commands.push(command);
		}
		if std::mem::take(&mut self.server_menu.mark_all_read_requested)
			&& let Some(command) = state.prepare_mark_all_read()
		{
			commands.push(command);
		}
		if let Some(command) = state.continue_mark_all_read() {
			commands.push(command);
		}
		let selected_voice = state
			.selected
			.and_then(|id| state.channel(id))
			.is_some_and(|c| matches!(c.kind, 2 | 13));
		let selected_forum = state.selected.is_some_and(|id| state.is_forum(id));
		let browsing_channels = state.browse_channels.is_some();
		if let Some(id) = state.posting.created.take()
			&& let Some(command) = state.select(id)
		{
			commands.push(command);
		}
		let wide_members = ui.available_width() >= 720.0;
		let search_shortcut_ready = !settings_open
			&& !self.switcher_frame
			&& !self.ime_active
			&& ctx.memory(|memory| memory.top_modal_layer().is_none())
			&& !egui::Popup::is_any_open(&ctx)
			&& ctx.input(|input| {
				input.focused
					&& !input.events.iter().any(|event| match event {
						egui::Event::Ime(
							egui::ImeEvent::Preedit { text, .. } | egui::ImeEvent::Commit(text),
						) => !text.is_empty(),
						egui::Event::Ime(egui::ImeEvent::DeleteSurrounding { .. }) => true,
						_ => false,
					})
			});
		let viewing_guide = !navigation_page
			&& !browsing_channels
			&& state.member_guide.open
			&& state.member_guide.guild == self.guild;
		if search_shortcut_ready
			&& !browsing_channels
			&& !viewing_guide
			&& state.can_search()
			&& ctx.input_mut(|input| {
				crate::keybinds::pressed_exact(
					input,
					self.keybinds
						.chord(model::KeybindAction::SearchConversation),
				)
			}) && let Some(channel) = state.selected
		{
			self.search.focus_conversation(channel, state);
		}
		self.reconcile_submitted_command(state);
		if search_shortcut_ready
			&& browsing_channels
			&& ctx.input_mut(|input| {
				crate::keybinds::pressed_exact(
					input,
					self.keybinds
						.chord(model::KeybindAction::SearchConversation),
				)
			}) {
			self.browse_channels.focus_search();
		}
		let search_escape = !settings_open
			&& !image_open
			&& !self.switcher_frame
			&& self.profile.open_user().is_none()
			&& self.profile_image.is_none()
			&& !self.emoji_picker.is_open()
			&& !self.reaction_picker.is_open()
			&& !self.timeline.video.is_fullscreen()
			&& !self.is_voice_fullscreen();
		self.search
			.sync_with_escape(&ctx, state, &mut commands, search_escape);
		let member_destination = self.guild_member_view_channel(state);
		let complete_roster =
			member_destination.and_then(|channel| state.complete_server_roster(channel));
		if member_destination.is_none() {
			self.guild_members_view = None;
		}
		let search_open = member_destination.is_none()
			&& !navigation_page
			&& !browsing_channels
			&& !viewing_guide
			&& self.search.results_visible(state)
			&& state.selected.is_some()
			&& !selected_voice;
		let docked_mod_view = self.mod_view.active()
			&& !navigation_page
			&& !search_open
			&& !browsing_channels
			&& !viewing_guide
			&& !selected_voice
			&& ui.available_width() >= 690.0;
		if docked_mod_view
			&& let Some(intent) = self.mod_view.show_in(Some(ui), &ctx, state, &mut commands)
		{
			self.apply_mod_view_intent(intent, state, &mut commands);
		}
		let show_members = !docked_mod_view
			&& !navigation_page
			&& !browsing_channels
			&& !viewing_guide
			&& !selected_voice
			&& !selected_forum
			&& !search_open
			&& state.selected.is_some()
			&& (member_destination.is_some()
				|| if wide_members {
					*self.members_preference(state)
				} else {
					self.members_narrow_open
				});
		let search_full = search_open && ui.available_width() < 540.0;
		self.search.workspace_full = search_full;
		if search_open {
			self.channel_header(
				ui,
				state,
				selected_voice,
				show_members,
				wide_members,
				true,
				&mut commands,
			);
			let workspace = ui.available_width().max(1.0);
			let width = if workspace < 540.0 {
				workspace
			} else {
				search::PANE_WIDTH.min(workspace * 0.5).max(260.0)
			};
			egui::Panel::right("search-pane")
				.resizable(false)
				.show_separator_line(!design::has_window_background(ui))
				.exact_size(width)
				.frame(
					egui::Frame::new()
						.fill(design::section_surface(
							ui,
							background.sidebar,
							design::ImageSection::MemberList,
						))
						.inner_margin(egui::Margin::same(12)),
				)
				.show(ui, |ui| {
					self.search.pane(
						ui,
						state,
						&mut commands,
						&mut self.avatars,
						search::MediaUi {
							download: &mut self.timeline.download,
							audio: &mut self.timeline.audio,
							video: &mut self.timeline.video,
						},
						&mut self.profile,
					);
				});
		}
		if show_members {
			if state
				.members
				.as_ref()
				.is_none_or(|list| Some(list.channel) != state.selected)
				&& let Some(command) = state.request_members()
			{
				commands.push(command);
			}
			if wide_members {
				egui::Panel::right("people-pane")
					.resizable(false)
					.show_separator_line(!design::has_window_background(ui))
					.exact_size(240.0)
					.frame(
						egui::Frame::new()
							.fill(design::section_surface(
								ui,
								background.sidebar,
								design::ImageSection::MemberList,
							))
							.inner_margin(egui::Margin {
								left: 8,
								right: 8,
								top: 8,
								bottom: 8,
							}),
					)
					.show(ui, |ui| {
						if let Some(channel) = member_destination {
							ui.horizontal_wrapped(|ui| {
								ui.label(
									design::semibold(
										ui,
										language.text(if complete_roster.is_some() {
											"sidebar-server-roster"
										} else {
											"sidebar-channel-members"
										}),
										14.0,
									)
									.color(colors.text_strong),
								);
								if design::text_action(ui, "sidebar-members-close").clicked() {
									self.guild_members_view = None;
								}
							});
							ui.add(
								egui::Label::new(
									RichText::new(Self::member_view_summary(
										state,
										channel,
										complete_roster,
									))
									.size(12.0)
									.color(colors.muted),
								)
								.wrap(),
							);
							Self::load_full_roster_action(ui, state, channel, &mut commands);
							ui.separator();
						}
						self.member_rows(ui, state, &mut commands);
					});
			} else {
				let response = dialog::Dialog::new(
					("members-narrow", self.guild_members_view),
					language.text(match member_destination {
						Some(_) if complete_roster.is_some() => "sidebar-server-roster",
						Some(_) => "sidebar-channel-members",
						None => "members",
					}),
				)
				.subtitle(member_destination.map_or_else(
					|| language.text("members-description"),
					|channel| Self::member_view_summary(state, channel, complete_roster),
				))
				.width(360.0)
				.show(&ctx, |d| {
					let max = (d.available_height() - 180.0).clamp(120.0, 620.0);
					d.content(|ui| {
						ui.set_max_height(max);
						if let Some(channel) = member_destination {
							Self::load_full_roster_action(ui, state, channel, &mut commands);
						}
						self.member_rows(ui, state, &mut commands);
					});
				});
				if response.close {
					if member_destination.is_some() {
						self.guild_members_view = None;
					} else {
						self.members_narrow_open = false;
					}
				}
			}
		} else if state.members.is_some() {
			commands.push(state.close_members());
		}
		self.reaction_picker.sync(state, state.selected);
		egui::CentralPanel::default()
			.frame(
				egui::Frame::new()
					.fill(if design::has_section_background(ui) {
						egui::Color32::TRANSPARENT
					} else {
						background.chat
					})
					.inner_margin(0),
			)
			.show(ui, |ui| {
				if navigation_page || search_full {
					return;
				}
				if browsing_channels {
					let browse_shortcuts = shortcuts::ShortcutView::new(
						&self.channel_preferences,
						self.shortcuts_available(state),
					);
					self.browse_channels.show(
						ui,
						state,
						self.guild,
						(browse_shortcuts, self.show_hidden_channels),
						&mut self.channel_menu,
						&mut self.onboarding,
						&mut self.avatars,
						&mut commands,
					);
					return;
				}
				if state.member_guide.open && state.member_guide.guild == self.guild {
					member_guide::show_inline(ui, state, &mut self.avatars, &mut commands);
					return;
				}
				let (_, workspace_alpha) = design::destination_transition(
					ui,
					egui::Id::unique("workspace-destination"),
					egui::Id::unique((
						self.guild,
						state.selected,
						self.direct_requests_open(state),
					)),
				);
				ui.multiply_opacity(workspace_alpha);
				let message_surface =
					design::section_surface(ui, background.chat, design::ImageSection::MessageList);
				if design::has_section_background(ui)
					&& (state.selected.is_none() || selected_voice || selected_forum)
				{
					ui.painter().rect_filled(ui.max_rect(), 0, message_surface);
				}
				let warnings = state.startup_warnings;
				if !warnings.presence {
					self.friends.presence_warning_dismissed = None;
				}
				let unavailable: Vec<_> = [
					(warnings.read_state, "startup-warning-read-state"),
					(warnings.notifications, "startup-warning-notifications"),
					(warnings.sessions, "startup-warning-sessions"),
					(warnings.emojis, "startup-warning-emojis"),
					(warnings.stickers, "startup-warning-stickers"),
					(warnings.entries, "startup-warning-entries"),
				]
				.into_iter()
				.filter(|&(unavailable, _)| unavailable)
				.map(|(_, key)| language.text(key))
				.collect();
				if !unavailable.is_empty() {
					let summary = crate::i18n::translate_args(
						"startup-warning-partial-data",
						&[("items", &unavailable.join(", "))],
					)
					.replace(['\u{2068}', '\u{2069}'], "");
					egui::Frame::new()
						.inner_margin(egui::Margin::symmetric(16, 6))
						.show(ui, |ui| {
							design::notice(ui, design::Level::Warning, &summary);
						});
				}
				if state.selected.is_none() && self.guild.is_none() {
					self.call_bar(ui, state, &mut commands, None);
					self.timeline.download.show_status(ui);
					self.friends_page(ui, state, &mut commands);
					return;
				}
				if let Some(channel) = state.selected.filter(|channel| state.spam_direct(*channel))
				{
					self.show_spam_direct(ui, state, channel, &mut commands);
					return;
				}
				// In a DM call the header moves onto the call stage, shown while hovered.
				let header_in_call = !search_open && self.dm_call_stage(state).is_some();
				if !search_open && !header_in_call {
					self.channel_header(
						ui,
						state,
						selected_voice,
						show_members,
						wide_members,
						false,
						&mut commands,
					);
				}
				if let Some(guild) = state
					.selected
					.and_then(|id| state.channel(id))
					.and_then(|channel| channel.guild)
					&& crate::server_access::AccessUi::banner(ui, state, guild)
				{
					commands.extend(self.open_server_safety(state, guild));
				}
				let message_fill = (design::has_section_background(ui)
					&& state.selected.is_some()
					&& !selected_voice
					&& !selected_forum)
					.then(|| {
						(
							ui.painter().add(egui::Shape::Noop),
							ui.available_rect_before_wrap().top(),
						)
					});
				self.call_bar(
					ui,
					state,
					&mut commands,
					header_in_call.then_some((selected_voice, show_members, wide_members)),
				);
				self.timeline.download.show_status(ui);
				let Some(channel) = state.selected else {
					ui.add_space((ui.available_height() * 0.25).max(24.0));
					design::empty_state(
						ui,
						crate::icons::Icon::Hash,
						&language.text("no-conversation-selected"),
						&language.text("select-conversation"),
					);
					return;
				};
				if self.channel_preferences.is_spoiler_channel(channel)
					&& !self.revealed_spoiler_channels.contains(&channel)
				{
					let channel_name = state
						.channel(channel)
						.map_or_else(String::new, |c| c.name.clone());
					ui.add_space((ui.available_height() * 0.24).max(24.0));
					ui.vertical_centered(|ui| {
						egui::Frame::new()
							.fill(colors.raised)
							.stroke(egui::Stroke::new(1.0, colors.border))
							.corner_radius(12)
							.inner_margin(24)
							.show(ui, |ui| {
								ui.set_max_width(440.0);
								ui.vertical_centered(|ui| {
									crate::icons::inline(
										ui,
										crate::icons::Icon::EyeSlash,
										32.0,
										colors.muted,
									);
									ui.add_space(8.0);
									ui.label(
										design::semibold(
											ui,
											crate::i18n::translate_args(
												"spoiler-channel-gate-title",
												&[("channel", &channel_name)],
											),
											18.0,
										)
										.color(colors.text_strong),
									);
									ui.add_space(6.0);
									ui.add(
										egui::Label::new(
											RichText::new(crate::i18n::translate(
												"spoiler-channel-gate-description",
											))
											.color(colors.muted),
										)
										.wrap(),
									);
									ui.add_space(14.0);
									ui.horizontal(|ui| {
										if design::button(
											ui,
											&crate::i18n::translate("spoiler-channel-gate-reveal"),
											design::ButtonKind::Primary,
										)
										.clicked()
										{
											if self.revealed_spoiler_channels.len()
												>= model::ChannelPreferences::MAX_ENTRIES
												&& let Some(first) = self
													.revealed_spoiler_channels
													.iter()
													.next()
													.copied()
											{
												self.revealed_spoiler_channels.remove(&first);
											}
											self.revealed_spoiler_channels.insert(channel);
										}
										if design::button(
											ui,
											&crate::i18n::translate(
												"channel-menu-context-unmark-spoiler",
											),
											design::ButtonKind::Outline,
										)
										.clicked() && self
											.channel_preferences
											.set_spoiler_channel(channel, false)
											== model::PreferenceEdit::Changed
										{
											self.channel_preferences_changed = true;
										}
									});
								});
							});
					});
					return;
				}
				if selected_voice {
					if !self.voice_chat_open {
						self.voice_channel(ui, state, channel, &mut commands);
						return;
					}
					// Keep the existing conversation renderer beside the stage. On narrow
					// windows chat takes the body; Hide chat returns to the full stage.
					if ui.available_width() >= 720.0 {
						let chat_width = (ui.available_width() * 0.4).clamp(320.0, 440.0);
						egui::Panel::left("voice-stage")
							.exact_size(ui.available_width() - chat_width)
							.resizable(false)
							.frame(egui::Frame::NONE)
							.show(ui, |ui| {
								self.voice_channel(ui, state, channel, &mut commands);
							});
					}
				}
				if selected_forum {
					// Both post fields paste like the message composer: files and images from
					// any app join the post's attachments, text lands in the focused field.
					if let Some(field) = self.forum.paste.take() {
						self.menu_paste = Some(field);
					}
					if !image_open
						&& let Some(field) =
							[forum::title_id(), forum::body_id()]
								.into_iter()
								.find(|id| {
									self.menu_paste.is_some_and(|(_, _, field)| field == *id)
										|| ui.ctx().memory(|m| m.has_focus(*id))
								}) {
						let ctx = ui.ctx().clone();
						self.clipboard_paste(
							&ctx,
							state,
							channel,
							field,
							!egui::Popup::is_any_open(&ctx),
						);
					}
					// A post's first message uses the same upload tray as the composer.
					let textures = self.attachment_textures(ui.ctx());
					let files = self.selected_files();
					let view = shortcuts::ShortcutView::new(
						&self.channel_preferences,
						self.shortcuts_available(state),
					);
					let mut toggle_spoiler = None;
					let mut preview = None;
					let mut staged = forum::Staged {
						files: &files,
						textures: &textures,
						spoilers: &self.attachment_spoilers,
						toggle_spoiler: &mut toggle_spoiler,
						preview: &mut preview,
						choose: &mut self.attach_requested,
						remove: &mut self.remove_attachment_index,
						clear: &mut self.remove_attachment_requested,
						busy: self.upload_busy,
					};
					self.forum.show(
						ui,
						state,
						channel,
						&mut commands,
						(&mut self.scroll, &mut staged, &mut self.avatars),
						(&mut self.channel_menu, view),
					);
					if let Some(index) = toggle_spoiler {
						self.toggle_attachment_spoiler(index, state.generation, channel);
						ui.ctx().request_repaint();
					}
					if let Some((key, trigger)) = preview
						&& !self.remove_attachment_requested
						&& self.forum.can_preview_draft(channel)
						&& state.selected == Some(channel)
						&& let Some(index) = self
							.attachment_spoilers
							.iter()
							.position(|entry| *entry == (key, false))
						&& self.remove_attachment_index != Some(index)
						&& let Some(Some(texture)) = textures.get(index)
					{
						self.open_staged_image(
							ui.ctx(),
							(state.generation, channel, key),
							trigger,
							texture,
						);
					}
					return;
				}
				egui::Panel::bottom("composer")
					.show_separator_line(false)
					.frame(
						egui::Frame::new()
							// The central panel already paints the chat surface; a second
							// coat would band a darker strip under a see-through timeline.
							.fill(if design::has_section_background(ui) {
								design::section_surface(
									ui,
									background.chat,
									design::ImageSection::Composer,
								)
							} else {
								egui::Color32::TRANSPARENT
							})
							// The bottom inset matches the account card's, so the input and the
							// account pill sit on one line across the window.
							.inner_margin(egui::Margin {
								left: 16,
								right: 16,
								top: 2,
								bottom: 8,
							}),
					)
					.show(ui, |ui| {
						if state.message_request(channel) {
							self.message_request_bar(ui, state, channel);
						}
						self.inline_edit_active =
							self.editing.as_ref().is_some_and(|(ch, msg, _)| {
								*ch == channel && state.timeline.get(*msg).is_some()
							});
						if self.inline_edit_active
							&& let Some(widget) = self.edit_widget_id
							&& (self.menu_paste.is_some_and(|(_, _, w)| w == widget)
								|| ctx.memory(|m| m.has_focus(widget)))
						{
							self.clipboard_paste(
								&ctx,
								state,
								channel,
								widget,
								!egui::Popup::is_any_open(&ctx) && !self.ime_active,
							);
						}
						self.composer(ui, state, channel, &ctx, &mut commands);
					});
				if let Some((shape, top)) = message_fill {
					let remaining = ui.available_rect_before_wrap();
					ui.painter().set(
						shape,
						egui::Shape::rect_filled(
							egui::Rect::from_min_max(
								egui::pos2(remaining.left(), top),
								remaining.right_bottom(),
							),
							0.0,
							message_surface,
						),
					);
				}
				if state.is_forum_post(channel) {
					forum::post_meta_bar(ui, state, channel, &mut self.avatars);
				}
				let notices: Vec<String> = [
					match state.freshness {
						Freshness::Fresh | Freshness::Loading => None,
						Freshness::Stale if state.timeline.display_iter().next().is_some() => {
							Some(language.text("conversation-notice-cached-history"))
						}
						Freshness::Stale => None,
						Freshness::Unavailable => {
							Some(language.text("conversation-notice-unavailable"))
						}
					},
					state
						.read_state
						.status(channel)
						.map(crate::i18n::translate_if_key),
					(state.archived_thread.is_some() && state.archived_thread == state.selected)
						.then(|| language.text("conversation-notice-opened-from-archive")),
				]
				.into_iter()
				.flatten()
				.collect();
				if !notices.is_empty() {
					egui::Frame::new()
						.inner_margin(egui::Margin::symmetric(16, 4))
						.show(ui, |ui| {
							design::notice_banner(ui, &notices.join(" · "));
						});
				}
				egui::Frame::new()
					.inner_margin(egui::Margin {
						left: 0,
						right: 0,
						top: 4,
						bottom: 0,
					})
					.show(ui, |ui| {
						design::paint_chat_background(ui, ui.available_rect_before_wrap());
						self.timeline.hide_media_links = self.reading_preferences.hide_media_links;
						self.timeline.compact_messages = self.reading_preferences.compact_messages;
						self.timeline.appearance = self.appearance;
						self.avatars.set_animation_policies(
							self.appearance.emoji_animation,
							self.appearance.sticker_animation,
						);
						attachments::set_show_uploaded_media(
							ui.ctx(),
							self.appearance.show_uploaded_media,
						);
						crate::embeds::set_show_linked_images(
							ui.ctx(),
							self.appearance.show_linked_images,
						);
						self.timeline.double_click_reaction = self
							.reading_preferences
							.double_click_reaction_enabled
							.then_some(self.reading_preferences.double_click_emoji());
						self.timeline.instant_scrolling =
							!self.reading_preferences.smooth_scrolling;
						self.timeline.extension_actions = self.extensions.message_actions();
						self.timeline.quick_reactions =
							Some(self.reaction_picker.quick_reactions());
						self.timeline.inline_edit_enabled = true;
						self.timeline.inline_edit_sent = self.edit_sent.is_some();
						self.timeline.inline_edit_keybinds = self.keybinds.clone();
						self.timeline.inline_edit_widget = None;
						self.timeline.show_with_scroll(
							ui,
							state,
							&mut self.editing,
							&mut self.deleting,
							(&mut self.avatars, &mut self.profile),
							self.pending_upload.as_ref(),
							&mut self.scroll,
						);
						if let Some(widget) = self.timeline.inline_edit_widget.take() {
							self.edit_widget_id = Some(widget);
						}
						if let Some(widget) = self.timeline.inline_edit_menu_paste.take() {
							self.menu_paste = Some((state.generation, channel, widget));
						}
						if std::mem::take(&mut self.timeline.inline_edit_changed) {
							if let Some((_, _, modified)) = &mut self.edit_modified {
								*modified = true;
							}
							self.edit_sent = None;
						}
						if std::mem::take(&mut self.timeline.inline_edit_cancel) {
							self.editing = None;
							self.edit_sent = None;
							self.inline_edit_active = false;
							self.focus_switched_composer = true;
							ctx.request_repaint();
						}
						if let Some((edit_channel, message)) =
							self.timeline.inline_edit_submit.take()
							&& let Some((ch, msg, content)) = self
								.editing
								.clone()
								.filter(|(ch, msg, _)| *ch == edit_channel && *msg == message)
						{
							self.submit_message_edit(state, ch, msg, &content, &mut commands);
						}
						self.reconcile_confirmed_edit(state);
						if let Some((id, action)) = self.timeline.poll_action.take()
							&& let Some(command) = state.prepare_poll(Some(id), action)
						{
							commands.push(command);
						}
						if let Some((id, action)) = self.timeline.polls.show_voters_dialog(
							ui.ctx(),
							state,
							&mut self.avatars,
						) && let Some(command) = state.prepare_poll(Some(id), action)
						{
							commands.push(command);
						}
						if let Some(id) = self.timeline.sticker_request.take() {
							if let Some(command) = state.request_sticker(id) {
								commands.push(command);
							}
							if let Some(command) = state.request_sticker_packs() {
								commands.push(command);
							}
						}
						if let Some(sticker) = self.timeline.browse_sticker.take() {
							self.emoji_picker.open_stickers(Some(&sticker));
						}
						if let Some(command) =
							state.request_author_members(&self.timeline.visible_authors)
						{
							commands.push(command);
						}
						if let Some((action, text)) = self.timeline.extension_request.take() {
							self.extensions
								.invoke_message(action, text, state, ui.ctx());
						}
						// Both entry points can have been activated by the timeline above. Open the
						// picker in this pass, before drawing overlays or moving on to the composer.
						let toolbar_picker =
							self.timeline
								.reaction_picker
								.take()
								.filter(|(message, _, _)| {
									state.can_open_reaction_picker(*message)
										&& !state.reactions.busy()
								});
						let menu_picker = self.timeline.menu.take_picker(state);
						if let Some((message, anchor, trigger)) = menu_picker.or(toolbar_picker) {
							self.emoji_picker.dismiss(state, &mut commands);
							self.reaction_picker
								.open_reaction(state, message, anchor, trigger);
						}
						self.reaction_picker.hide_nitro_emojis = self.hide_nitro_emojis;
						if self
							.reaction_picker
							.reaction_message()
							.is_some_and(|message| !self.timeline.message_visible(state, message))
						{
							self.reaction_picker.dismiss(state, &mut commands);
						}
						self.reaction_picker.show_reaction(
							ui,
							state,
							&mut self.avatars,
							&mut commands,
						);
						if let Some((message, emoji, open)) = self.timeline.reaction_users.take() {
							commands.extend(state.request_reaction_users(message, emoji, open));
						}
						if state.reactions.users.as_ref().is_some_and(|users| {
							!self.timeline.message_visible(state, users.message)
						}) {
							state.close_reaction_users();
						}
						crate::reactions::show_users(
							ui.ctx(),
							state,
							&mut self.avatars,
							&mut commands,
						);
						if let Some((channel, message)) = self.timeline.quick_delete.take()
							&& let Some(command) = state.prepare_delete(channel, message)
						{
							commands.push(command);
						}
						if let Some(id) = self.timeline.remove_preserved.take() {
							state.discard_preserved_deleted(id);
						}
						if let Some(nonce) = self.timeline.resend_pending.take()
							&& let Some(command) = state.resend_pending(&nonce)
						{
							self.timeline.follow_latest(state);
							commands.push(command);
						}
						if let Some(nonce) = self.timeline.restore_pending.take() {
							if state
								.pending
								.iter()
								.any(|p| p.nonce == nonce && p.sticker.is_some())
							{
								state.discard_pending_sticker(&nonce);
							} else {
								self.restore_pending(state, channel, &nonce);
							}
						}
						if let Some(nonce) = self.timeline.dismiss_pending.take()
							&& let Some(channel) = state.discard_pending(&nonce)
						{
							// The recovery draft may have been the dismissed caption; save it again.
							self.draft_changes.push(channel);
						}
						self.cancel_upload_requested |=
							std::mem::take(&mut self.timeline.cancel_upload);
						if let Some(gif) = self.timeline.gif_favorite.take() {
							self.toggle_gif_favorite(&ctx, state, &gif);
						}
						match self.timeline.invite_action.take() {
							Some(invites::Action::OpenGuild(guild))
								if state.guild(guild).is_some() =>
							{
								self.guild = Some(guild);
								if let Some(command) = state.select_guild(guild) {
									commands.push(command);
								}
							}
							Some(invites::Action::Join(code)) => {
								if state.invite_join.code == code
									&& state.invite_challenge().is_some()
								{
									self.verification.active = false;
								} else if let Some(command) = state.join_invite(code) {
									commands.push(command);
								}
							}
							_ => {}
						}
						for code in std::mem::take(&mut self.timeline.invite_requests) {
							if let Some(command) = state.request_invite(code) {
								commands.push(command);
							}
						}
						if std::mem::take(&mut self.timeline.edit_started) {
							self.edit_modified = None;
							self.edit_undo_cleared = false;
							self.composer_edit = None;
							self.edit_sent = None;
							self.timeline.inline_edit_focus = true;
							ctx.request_repaint();
						}
						if std::mem::take(&mut self.timeline.reply_started) {
							self.focus_switched_composer = true;
							ctx.request_repaint();
						}
						if std::mem::take(&mut self.timeline.reload_requested) {
							self.reload_history(state, &mut commands);
						} else if let Some(target) = self.timeline.reply_target.take() {
							crate::scroll::reset_wheel(&ctx);
							self.timeline.remember_position(state);
							if let Some(command) = state.open_reply_target(target) {
								commands.push(command);
							}
							ctx.request_repaint();
						} else if std::mem::take(&mut self.timeline.unread_jump) {
							crate::scroll::reset_wheel(&ctx);
							if let Some(command) = state.open_unread() {
								commands.push(command);
							}
							ctx.request_repaint();
						} else if std::mem::take(&mut self.timeline.load_newer)
							| (std::mem::take(&mut self.timeline.fill_newer)
								// A scroll up outranks filling; it asks for older messages.
								&& !self.timeline.load_older
								// A history request cancels a loading search; only a scroll may.
								&& !state.search.as_ref().is_some_and(|s| s.loading)
								&& !state.archives.as_ref().is_some_and(|a| a.loading))
						{
							if let Some(command) = state.newer_history() {
								commands.push(command);
							}
							ctx.request_repaint();
						} else if std::mem::take(&mut self.timeline.latest) {
							commands.push(state.history(None));
						} else if std::mem::take(&mut self.timeline.load_older)
							&& let Some(command) = state.older_history()
						{
							commands.push(command);
						}
					});
			});
		if let Some(target) = self.timeline.reply_retry.take() {
			commands.extend(state.retry_reply_preview(target));
		}
		commands.extend(state.sync_visible_reply_previews(&self.timeline.visible_replies));
		if state
			.archives
			.as_ref()
			.is_some_and(|view| self.guild != Some(view.guild))
		{
			commands.push(state.clear_archives());
		}
		if let Some((channel, message)) = self.timeline.bookmark_request.take()
			&& let Some(command) = state.request_inbox_action(client_core::inbox::Action::Save {
				channel,
				message,
				due_at: None,
			}) {
			commands.push(command);
		}
		if let Some((channel, message, pinned)) = self.timeline.pin_request.take()
			&& let Some(command) = state.prepare_pin(channel, message, pinned)
		{
			commands.push(command);
		}
		if let Some((channel, message)) = self.timeline.publish_request.take() {
			self.publishing = Some((state.generation, channel, message));
		}
		if let Some((channel, message)) = self.search.suppress_embeds_request.take()
			&& let Some(command) = state.prepare_suppress_embeds(channel, message)
		{
			commands.push(command);
		}
		if let Some(channel) = state.pins_changed.take()
			&& self.search.open
			&& self.search.pins()
			&& state.selected == Some(channel)
		{
			self.mark_pins_viewed(channel, state);
			if let Some(command) = state.request_pins() {
				commands.push(command);
			}
		}
		self.voice_messages.show(&ctx, state);
		self.external_upload
			.show(&ctx, state, &mut self.draft_changes);
		if !browsing_channels {
			self.search
				.overlays(&ctx, state, &mut self.avatars, &mut commands);
		}
		if state.invite_challenge().is_none() {
			self.join_server
				.show(&ctx, state, &mut self.avatars, &mut commands);
		}
		let pins_anchor = self.pins_anchor.or_else(|| {
			(self.search.open && self.search.pins() && state.selected.is_some()).then(|| {
				let rect = ctx.content_rect();
				egui::Rect::from_min_size(
					egui::pos2(
						(rect.right() - 160.0).max(rect.left() + 8.0),
						rect.top() + 48.0,
					),
					egui::vec2(32.0, 32.0),
				)
			})
		});
		if let Some(anchor) = pins_anchor {
			let dm = state
				.channels
				.iter()
				.any(|c| Some(c.id) == state.selected && c.guild.is_none());
			self.search.pins_popout(
				ui,
				state,
				anchor,
				dm,
				&mut commands,
				&mut self.avatars,
				search::MediaUi {
					download: &mut self.timeline.download,
					audio: &mut self.timeline.audio,
					video: &mut self.timeline.video,
				},
				&mut self.profile,
			);
			if !(self.search.open && self.search.pins()) {
				self.pins_anchor = None;
			}
		}
		if let Some(link) = self.search.opening.take() {
			self.timeline.opening = Some(link);
		}
		if let Some(channel) = self.search.channel_reference.take() {
			self.timeline.channel_reference = Some(channel);
		}
		if let Some(channel) = self.search.channel_reference_load.take() {
			self.timeline.channel_reference_load = Some(channel);
		}
		// A forum pane lists its own archived posts inline instead of the floating window.
		if !(selected_forum
			&& state
				.archives
				.as_ref()
				.is_some_and(|view| Some(view.parent) == state.selected))
		{
			self.archives
				.show(&ctx, state, &mut commands, &mut self.avatars);
		}
		if let Some(parent) = self.timeline.threads_request.take() {
			self.archive_parent = Some(parent);
		}
		if let Some(request) = self.timeline.activity_review.take()
			&& self.timeline.speech_allowed(state, request.message)
			&& let Some(guild) = request.resolve(state)
		{
			let command = match request.choice {
				activity_alerts::Choice::Members(filter) => {
					self.review_activity_members(state, guild, filter.members())
				}
				activity_alerts::Choice::Member(user) => self.preview_mod_view(state, guild, user),
			};
			if let Some(command) = command {
				commands.push(command);
			}
		}
		if let Some((channel, message)) = self.timeline.thread_request.take() {
			state.clear_channel_action_result(channel);
			// Discord seeds the name from the starter's first line; the user can still edit it.
			let name = state
				.timeline
				.get(message)
				.map(|m| thread_create::suggested_name(&crate::i18n::message_text(m)))
				.unwrap_or_default();
			self.thread_create.open(state, channel, Some(message), name);
		}
		// A thread shows the message it hangs off; read it lazily like other per-channel data.
		if let Some(command) = state.request_thread_starter() {
			commands.push(command);
		}
		if let Some(channel) = self.archives.create_requested.take() {
			// The editor replaces the Threads dialog instead of stacking on it.
			commands.push(state.clear_archives());
			state.clear_channel_action_result(channel);
			self.thread_create.open(state, channel, None, String::new());
		}
		self.thread_create.show(&ctx, state, &mut commands);
		self.screen.show(&ctx, state);
		if let Some(id) = self.timeline.channel_reference_load.take()
			&& state.channel(id).is_none()
			&& state.channel_reference_name(id).is_none()
			&& let Some(guild) = state
				.selected
				.and_then(|selected| state.channel(selected))
				.and_then(|source| source.guild)
			&& let Some(command) = state.request_channel_reference(guild, id)
		{
			commands.push(command);
		}
		if let Some(id) = self.timeline.channel_reference.take() {
			state.clear_channel_action_result(id);
			self.timeline.pending_channel_reference = Some(id);
		}
		if let Some(id) = self.timeline.pending_channel_reference {
			if let Some(target) = state
				.channel(id)
				.filter(|c| c.guild.is_some() && (c.supports_text() || matches!(c.kind, 15 | 16)))
			{
				self.timeline.pending_channel_reference = None;
				self.guild = target.guild;
				if let Some(command) = state.select(id) {
					commands.push(command);
				}
			} else if state.channel_action_status(id).is_some() {
				self.timeline.pending_channel_reference = None;
			} else if let Some(guild) = state
				.selected
				.and_then(|selected| state.channel(selected))
				.and_then(|source| source.guild)
			{
				if let Some(command) = state.request_channel_reference(guild, id) {
					commands.push(command);
				}
			} else {
				self.timeline.pending_channel_reference = None;
			}
		}
		if let Some((channel, message)) = self.timeline.leave_read.take()
			&& !browsing_channels
			&& !settings_open
			&& !self.inbox_open
			&& let Some(command) = state.prepare_mark_left_channel_read(channel, message)
		{
			commands.push(command);
		}
		if let Some(channel) = self.timeline.mark_channel_read.take() {
			self.timeline.mark_read = None;
			if !settings_open
				&& !self.inbox_open
				&& let Some(command) = state.prepare_mark_channel_read(channel)
			{
				commands.push(command);
			}
		}
		if let Some(message) = self.timeline.mark_unread.take() {
			self.timeline.mark_read = None;
			if !settings_open
				&& !self.inbox_open
				&& let Some(command) = state.prepare_mark_unread(message)
			{
				self.timeline.browse_away();
				self.timeline.reset_unread_divider();
				commands.push(command);
			}
		} else if let Some(message) = self.timeline.mark_read.take() {
			if !settings_open
				&& !browsing_channels
				&& !self.inbox_open
				&& state.search_target.is_none()
				&& let Some(command) = state.prepare_mark_read(message)
			{
				commands.push(command);
			} else if self.timeline.auto_read_attempt == Some(message) {
				// A suppressed action never reached the worker; allow it after the overlay closes.
				self.timeline.auto_read_attempt = None;
			}
		}

		if let Some(input) = self.slash_commands.completion_request.take()
			&& let Some(command) =
				state.request_autocomplete(input.id, input.path, input.values, input.focused)
		{
			commands.push(command);
		}
		if self.slash_commands.active.is_none()
			&& state.application_commands.completion.query.is_some()
		{
			state.application_commands.completion = Default::default();
			commands.push(Command::CancelAutocomplete);
		}
		if let Some(message) = self.timeline.forward_request.take() {
			self.forwarding.open(state, message);
		}
		self.forwarding
			.show(&ctx, state, &mut self.avatars, &mut commands);

		if let Some((message, custom_id, values)) = self.timeline.component_action.take()
			&& let Some(command) = state.prepare_component(message, &custom_id, values)
		{
			commands.push(command);
		}
		if let Some(channel) = state.selected {
			if state.interactions.modal.is_none()
				&& self.timeline.components.remote_search
				&& !self.timeline.components.search.text.is_empty()
			{
				self.timeline
					.components
					.search
					.sync(&ctx, state, channel, 0, &mut commands);
			}
			if self.interaction_components.remote_search
				&& !self.interaction_components.search.text.is_empty()
			{
				self.interaction_components
					.search
					.sync(&ctx, state, channel, 0, &mut commands);
			}
		}
		let mut modal_channel_ref = None;
		self.interaction_components.dialogs_with_references(
			&ctx,
			state,
			&mut commands,
			&mut self.avatars,
			&mut self.timeline.opening,
			&mut self.profile,
			&mut modal_channel_ref,
		);
		if let Some(id) = modal_channel_ref {
			self.timeline.channel_reference = Some(id);
			ctx.request_repaint();
		}
		self.interaction_file_request = self
			.interaction_components
			.file_request
			.take()
			.or_else(|| self.slash_commands.file_request.take());
		self.interaction_file_remove = self.interaction_components.file_remove_request.take();
		if let Some(id) = self.timeline.dismiss_ephemeral.take() {
			state.dismiss_ephemeral(id);
			self.timeline.components.forget_message(id);
		}
		if let Some(text) = self.timeline.quick_reaction_used.take() {
			self.reaction_picker.record(text);
		}
		if let Some((message, emoji)) = self.timeline.menu.reaction.take() {
			self.timeline.reaction = Some((message, Some(emoji)));
		}
		if let Some(url) = ctx
			.data_mut(|data| data.remove_temp::<String>(egui::Id::unique("message-menu-open-link")))
		{
			self.timeline.opening = Some(url);
		}
		if let Some(action) = self.timeline.menu.save.take()
			&& let Some(command) = state.request_inbox_action(action)
		{
			commands.push(command);
		}
		if let Some((message, emoji)) = self.timeline.reaction.take() {
			if let Some(emoji) = emoji {
				if let Some(command) = state.prepare_reaction(message, emoji) {
					commands.push(command);
				}
			} else {
				state.refresh_reactions(message);
				ctx.request_repaint();
			}
		}
		if let Some((message, emoji)) = self.timeline.reaction_burst.take()
			&& let Some(command) = state.prepare_burst_reaction(message, emoji)
		{
			commands.push(command);
		}
		if let Some((message, emoji)) = self.timeline.reaction_remove_emoji.take()
			&& let Some(command) = state.prepare_remove_emoji_reactions(message, emoji)
		{
			commands.push(command);
		}
		if let Some(message) = self.timeline.reaction_remove_all.take()
			&& let Some(command) = state.prepare_remove_all_reactions(message)
		{
			commands.push(command);
		}
		for command in &commands {
			if let Command::Reactions(client_core::reactions::Command::Set {
				emoji,
				add: true,
				..
			}) = command
			{
				self.timeline.menu.record(emoji);
			}
		}
		self.sync_message_actions(&ctx, state, &mut commands);
		self.group_menu
			.show(&ctx, state, &mut self.avatars, &mut commands);
		self.group_create.show(&ctx, state, &mut commands);
		self.bulk_leave_groups.show(&ctx, state, &mut commands);
		if let Some(intent) = self.channel_menu.device_shortcut_requested.take() {
			self.apply_device_shortcut(state, intent);
		}
		for intent in self
			.channel_menu
			.shortcut_requested
			.take()
			.into_iter()
			.chain(self.group_menu.pin_requested.take())
		{
			commands.extend(self.apply_shortcut(state, intent));
		}
		if let Some(channel) = self.timeline.call_history_join.take() {
			self.request_call(state, channel, false, &mut commands);
		}
		if let Some(channel) = self.voice_channel_open_chat_request.take() {
			self.guild = state.channel(channel).and_then(|c| c.guild);
			self.search.open = false;
			self.voice_chat_open = true;
			self.focus_switched_composer = true;
			if let Some(command) = state.select(channel) {
				commands.push(command);
			}
			ctx.request_repaint();
		}
		if let Some(action) = self.user_action.take().or(self.timeline.user_action.take()) {
			let command = match action {
				user_menu::Action::ModView { guild, user } => {
					if state.can_open_mod_view(guild)
						&& self.navigate_away_from_server_settings(state)
					{
						let command = self.mod_view.open(state, guild, user);
						if command.is_some() {
							self.profile.hide();
						}
						command
					} else {
						None
					}
				}
				user_menu::Action::Message(user) => {
					self.open_user_direct(state, user, user_direct::Intent::Message, &mut commands);
					None
				}
				user_menu::Action::StartCall(user) => {
					self.open_user_direct(state, user, user_direct::Intent::Call, &mut commands);
					None
				}
				user_menu::Action::Note(user) => {
					self.profile.hide();
					self.contact_editor.open(user, false, state)
				}
				user_menu::Action::Nickname(user) => {
					self.profile.hide();
					self.contact_editor.open(user, true, state)
				}
				user_menu::Action::Shortcut(intent) => {
					commands.extend(self.apply_shortcut(state, intent));
					None
				}
				user_menu::Action::Mention(user) => {
					if user.id != Id(0) {
						self.pending_mention = Some(user.id);
						ctx.request_repaint();
					}
					None
				}
				user_menu::Action::RemoveFriend(user) => {
					self.profile.hide();
					self.friend_removal = Some((state.generation, user));
					None
				}
				user_menu::Action::ToggleFriendOnlineNotify(user) => {
					self.toggle_friend_online_override(user);
					None
				}
				action => user_menu::prepare(action, state),
			};
			if let Some(command) = command {
				commands.push(command);
			}
		}
		self.contact_editor.show(&ctx, state, &mut commands);
		self.drain_profile(state, &mut commands);
		// While the card's DM waits on a captcha, step aside for the dialog but keep its draft.
		let direct_verifying = self.user_direct.is_some()
			&& matches!(
				state.verification(),
				Some((client_core::captcha::Verification::Direct { .. }, _))
			);
		if let Some(user) = self.profile.open_user().cloned()
			&& !direct_verifying
		{
			let profile_guild = self.profile_guild(state);
			self.sync_profile(state, &mut commands, &user, profile_guild);
			// The private note uses an independent read and never locks message actions.
			if !user.webhook
				&& state.user.as_ref().is_some_and(|own| own.id != user.id)
				&& state.user_note(user.id).is_none()
				&& (state.demo
					|| (state.gateway_connected
						&& state.auth == client_core::auth::AuthState::Authenticated))
				&& self.profile.note_wanted(state.generation, user.id)
				&& let Some(command) = state.load_user_note(user.id)
			{
				commands.push(command);
			}
			self.profile
				.own_status
				.clone_from(&self.own_presence.custom_status);
			self.profile
				.own_status_emoji
				.clone_from(&self.own_presence.emoji);
			let anchor = self.profile.anchor_or_place(&ctx, user.id);
			self.profile.ingest_opener_rect(&ctx);
			match profiles::show_with_session(
				ui,
				&user,
				state.profile.as_ref(),
				state,
				&mut self.avatars,
				&mut self.profile_link,
				&mut self.profile_formatted,
				self.reading_preferences.confirm_external_links,
				anchor,
				&mut self.profile,
			) {
				Some(profiles::Action::Avatar(media)) => {
					let ext = media
						.url
						.as_deref()
						.and_then(|u| u.split('?').next()?.rsplit_once('.').map(|(_, ext)| ext))
						.unwrap_or("png");
					self.profile_image = Some((
						state.generation,
						model::Attachment {
							id: Id(0),
							filename: format!("avatar.{ext}"),
							description: Some(crate::i18n::translate_args(
								"profile-avatar-alt",
								&[("name", &user.name)],
							)),
							content_type: Some(format!("image/{ext}")),
							size: 0,
							media,
							spoiler: false,
							duration_ms: None,
							waveform: Vec::new(),
						},
					));
					self.profile.close();
				}
				Some(profiles::Action::Banner(media)) => {
					let ext = media
						.url
						.as_deref()
						.and_then(|u| u.split('?').next()?.rsplit_once('.').map(|(_, ext)| ext))
						.unwrap_or("png");
					self.profile_image = Some((
						state.generation,
						model::Attachment {
							id: Id(0),
							filename: format!("banner.{ext}"),
							description: Some(crate::i18n::translate_args(
								"profile-banner-alt",
								&[("name", &user.name)],
							)),
							content_type: Some(format!("image/{ext}")),
							size: 0,
							media,
							spoiler: false,
							duration_ms: None,
							waveform: Vec::new(),
						},
					));
					self.profile.close();
				}
				Some(profiles::Action::AddFriend(id)) => {
					if let Some(command) = state.add_profile_friend(id) {
						commands.push(command);
					}
				}
				Some(profiles::Action::AcceptFriend(id)) => {
					if let Some(command) = state.resolve_friend_request(id, true) {
						commands.push(command);
					}
				}
				Some(profiles::Action::RemoveFriend) => {
					self.friend_removal = Some((state.generation, user.clone()));
				}
				Some(profiles::Action::Menu(action)) => {
					// Dispatched with the other user menus on the next frame.
					self.user_action = Some(action);
				}
				Some(profiles::Action::Edit) => {
					self.profile.close();
					self.preview_settings("profile");
				}
				Some(profiles::Action::Profile(next)) => {
					self.profile.navigate(next);
				}
				Some(profiles::Action::Server(guild)) => {
					self.profile.close();
					if state.guild(guild).is_some()
						&& self.navigate_away_from_server_settings(state)
					{
						self.guild = Some(guild);
						if let Some(command) = state.select_guild(guild) {
							commands.push(command);
						}
					}
				}
				Some(profiles::Action::SaveNote { user, note }) => {
					if let Some(command) = state.set_user_note(user, note) {
						commands.push(command);
					}
				}
				Some(profiles::Action::EditStatus) => self.open_custom_status_editor(),
				Some(profiles::Action::ClearStatus) => self.clear_custom_status(),
				Some(profiles::Action::Close) => {
					self.profile.close_unless_armed(&ctx);
				}
				Some(profiles::Action::SaveBadges(settings)) => {
					if let Some(command) = state.save_badge_settings(settings) {
						commands.push(command);
					}
				}
				Some(profiles::Action::Retry) => {
					if let Some(command) = state.request_profile(user.id, profile_guild) {
						commands.push(command);
					}
				}
				Some(profiles::Action::SendMessage { user, content }) => {
					self.open_user_direct(
						state,
						user,
						user_direct::Intent::Send(content),
						&mut commands,
					);
				}
				None => {}
			}
			if self.drain_profile(state, &mut commands)
				&& let Some(user) = self.profile.open_user().cloned()
			{
				self.sync_profile(state, &mut commands, &user, profile_guild);
			}
		} else {
			if let Some(url) = profiles::take_external_link(&ctx) {
				self.profile_link = Some(url);
			}
			markdown::confirm_external_link(
				&ctx,
				&mut self.profile_link,
				self.reading_preferences.confirm_external_links,
			);
		}
		if let Some(url) = profiles::take_external_link(&ctx) {
			self.profile_link = Some(url);
		}
		if let Some(guild) = profiles::take_server_jump(&ctx)
			&& state.guild(guild).is_some()
			&& self.navigate_away_from_server_settings(state)
		{
			self.guild = Some(guild);
			if let Some(command) = state.select_guild(guild) {
				commands.push(command);
			}
		}

		if let Some((generation, image)) = &self.profile_image
			&& (*generation != state.generation
				|| attachments::viewer(
					ui,
					std::slice::from_ref(image),
					image.id,
					&mut self.avatars,
					&mut self.timeline.download,
					&mut self.timeline.opening,
					state.demo,
				)
				.is_none())
		{
			self.profile_image = None;
		}

		self.reconcile_edit(state);
		self.announcement_follow.show(&ctx, state, &mut commands);
		if let Some((generation, channel, message)) = self.publishing {
			if generation != state.generation
				|| state.selected != Some(channel)
				|| state.timeline.get(message).is_none()
			{
				self.publishing = None;
			} else {
				let allowed =
					state.can_publish_message(channel, message) && !state.channel_action_pending();
				match dialog::Confirm::new(
					"publish-announcement",
					crate::i18n::translate("announcement-publish-title"),
					crate::i18n::translate("announcement-publish-detail"),
				)
				.confirm_label(crate::i18n::translate("announcement-publish"))
				.enabled(allowed)
				.show(&ctx)
				{
					Some(dialog::Choice::Confirmed) => {
						if let Some(command) = state.request_channel_action(
							channel,
							client_core::channel_actions::Action::Publish(message),
						) {
							commands.push(command);
						}
						self.publishing = None;
					}
					Some(dialog::Choice::Cancelled) => self.publishing = None,
					None => {}
				}
			}
		}
		self.show_message_delete_confirmation(&ctx, state, &mut commands);
		self.apply_stream_preview_watch(state, &mut commands);
		self.show_call_switch(&ctx, state, &mut commands);
		self.mentions_inbox(&ctx, state, &mut commands);
		self.apply_ring_request(state, &mut commands);
		if let Some((guild, channel, user, change)) = self.voice_moderation.take()
			&& let Some(command) = state.request_server_admin(
				guild,
				model::server_admin::Action::Voice {
					user,
					channel,
					change,
				},
			) {
			commands.push(command);
		}
		if let Some((generation, guild)) = self.boost_overview {
			if generation == state.generation
				&& self.guild == Some(guild)
				&& let Some(server) = state.guild(guild)
			{
				let modal = dialog::Dialog::new(
					("server-boosts", generation, guild),
					language.text("sidebar-server-boosts"),
				)
				.subtitle(server.name.clone())
				.width(440.0)
				.show(&ctx, |d| {
					d.content(|ui| {
						let colors = design::palette(ui);
						let (_, grad_end, boost_text) = crate::panels::boost_accent(ui);
						let goal = state.server_boost_goal(guild);
						let count = state.server_boost_count(guild);
						let tier = state.server_boost_tier(guild);

						egui::Frame::new()
							.fill(design::mix(colors.raised, grad_end, 0.05))
							.stroke(egui::Stroke::new(
								1.0,
								design::mix(colors.border, grad_end, 0.35),
							))
							.corner_radius(10)
							.inner_margin(14)
							.show(ui, |ui| {
								ui.set_width(ui.available_width());
								ui.horizontal(|ui| {
									ui.spacing_mut().item_spacing.x = 12.0;
									let (emblem, _) = ui.allocate_exact_size(
										egui::Vec2::splat(38.0),
										egui::Sense::hover(),
									);
									ui.painter().circle_filled(
										emblem.center(),
										19.0,
										grad_end.gamma_multiply(0.16),
									);
									crate::icons::paint(
										ui.painter(),
										crate::icons::Icon::Sparkle,
										egui::Rect::from_center_size(
											emblem.center(),
											egui::Vec2::splat(20.0),
										),
										boost_text,
									);
									ui.vertical(|ui| {
										ui.spacing_mut().item_spacing.y = 4.0;
										if let Some(goal) = goal {
											let summary = crate::panels::boost_goal_label(goal);
											ui.label(
												design::semibold(ui, &summary, 16.0)
													.color(colors.text_strong),
											);
										} else if let Some(count) = count {
											ui.label(
												design::semibold(
													ui,
													crate::panels::boost_count_label(state, count),
													16.0,
												)
												.color(colors.text_strong),
											);
										} else {
											design::hint(ui, "sidebar-boost-unknown");
										}
										if let Some(tier) = tier {
											let badge = crate::i18n::translate_args(
												"sidebar-boost-tier",
												&[("tier", &tier.to_string())],
											);
											egui::Frame::new()
												.fill(if tier > 0 {
													grad_end.gamma_multiply(0.16)
												} else {
													colors.base
												})
												.corner_radius(10)
												.inner_margin(egui::Margin::symmetric(8, 2))
												.show(ui, |ui| {
													ui.label(
														design::semibold(ui, &badge, 12.0).color(
															if tier > 0 {
																boost_text
															} else {
																colors.muted
															},
														),
													);
												});
										}
									});
								});
								if let Some(goal) = goal {
									let summary = crate::panels::boost_goal_label(goal);
									ui.add_space(10.0);
									crate::panels::boost_goal_meter(ui, goal, &summary);
								}
							});

						if let Some(tier) = tier {
							ui.add_space(10.0);
							let gap = 8.0;
							let avail = ui.available_width();
							let stacked = avail < 280.0;
							let tile_width = if stacked {
								avail.max(60.0)
							} else {
								((avail - gap * 2.0) / 3.0).max(80.0)
							};
							let render_tiles = |ui: &mut egui::Ui| {
								for (level, required) in [(1u8, 2u8), (2, 7), (3, 14)] {
									let unlocked = tier >= level;
									let fill = if unlocked {
										design::mix(colors.raised, grad_end, 0.08)
									} else {
										colors.sidebar
									};
									let stroke = if unlocked {
										design::mix(colors.border, grad_end, 0.45)
									} else {
										colors.border.gamma_multiply(0.65)
									};
									egui::Frame::new()
										.fill(fill)
										.stroke(egui::Stroke::new(1.0, stroke))
										.corner_radius(8)
										.inner_margin(10)
										.show(ui, |ui| {
											ui.set_width((tile_width - 22.0).max(40.0));
											ui.vertical(|ui| {
												ui.spacing_mut().item_spacing.y = 3.0;
												ui.horizontal(|ui| {
													ui.label(
														design::semibold(
															ui,
															format!("LVL {level}"),
															12.5,
														)
														.color(if unlocked {
															boost_text
														} else {
															colors.muted
														}),
													);
													if unlocked {
														ui.with_layout(
															egui::Layout::right_to_left(
																egui::Align::Center,
															),
															|ui| {
																crate::icons::inline(
																	ui,
																	crate::icons::Icon::Check,
																	13.0,
																	boost_text,
																);
															},
														);
													}
												});
												ui.label(
													RichText::new(format!("{required} boosts"))
														.size(12.0)
														.color(if unlocked {
															colors.text
														} else {
															colors.muted
														}),
												);
											});
										});
								}
							};
							if stacked {
								ui.vertical(|ui| {
									ui.spacing_mut().item_spacing.y = gap;
									render_tiles(ui);
								});
							} else {
								ui.horizontal(|ui| {
									ui.spacing_mut().item_spacing.x = gap;
									render_tiles(ui);
								});
							}
							ui.add_space(8.0);
							if let Some((next, required)) = next_boost_level(tier) {
								ui.label(
									RichText::new(crate::i18n::translate_args(
										"sidebar-boost-level-requirement",
										&[
											("tier", &next.to_string()),
											("count", &required.to_string()),
										],
									))
									.size(12.5)
									.color(colors.text),
								);
							} else if tier == 3 {
								design::hint(ui, "sidebar-boost-top-tier");
							}
						}

						ui.add_space(8.0);
						egui::Frame::new()
							.fill(colors.base)
							.corner_radius(8)
							.inner_margin(10)
							.show(ui, |ui| {
								ui.set_width(ui.available_width());
								ui.vertical(|ui| {
									ui.spacing_mut().item_spacing.y = 4.0;
									if goal.is_none() {
										design::hint(
											ui,
											if !state.gateway_connected {
												"sidebar-boost-goal-offline"
											} else if state.freshness != model::Freshness::Fresh {
												"sidebar-boost-goal-syncing"
											} else {
												"sidebar-boost-goal-unknown"
											},
										);
									}
									design::hint(ui, "sidebar-boost-level-allocation");
								});
							});
					});
					d.footer(|ui| {
						dialog::action(ui, "server-events-done", dialog::Action::Neutral).clicked()
					})
				});
				if modal.close || modal.inner {
					self.boost_overview = None;
				}
			} else {
				self.boost_overview = None;
			}
		}
		if let Some(notice) = self.mod_view.take_notice() {
			self.toasts
				.push(design::Level::Warning, crate::i18n::translate(notice));
		}
		if !docked_mod_view && let Some(intent) = self.mod_view.show(&ctx, state, &mut commands) {
			self.apply_mod_view_intent(intent, state, &mut commands);
			ctx.request_repaint();
		}
		self.show_force_sync(&ctx, state);
		self.verification.show(&ctx, state);
		self.mfa.show(&ctx, state, &mut commands);
		// Discord's notice for a rate-limited send; the messages stay queued and go out on their own.
		if state.send_throttled {
			let result = dialog::Dialog::new(
				"send-throttled",
				crate::i18n::translate("send-throttled-title"),
			)
			.subtitle(crate::i18n::translate("send-throttled-body"))
			.width(400.0)
			.show(&ctx, |d| {
				let mut close = false;
				d.footer(|ui| {
					close = dialog::action(ui, "send-throttled-dismiss", dialog::Action::Primary)
						.clicked();
				});
				close
			});
			if result.inner || result.close {
				state.dismiss_send_throttle();
			}
		}
		self.onboarding
			.show(&ctx, state, &mut self.avatars, &mut commands);
		if !(state.member_guide.open
			&& state.member_guide.guild == self.guild
			&& !browsing_channels)
		{
			member_guide::show(&ctx, state, &mut self.avatars, &mut commands);
		}
		self.show_soundboard_modal(&ctx, state, &mut commands);
		self.show_custom_status_dialog(&ctx, state);
		self.account_menu.custom_dialog_deferred = false;
		self.show_voice_pip(&ctx, state, &mut commands);
		self.show_incoming_call_overlay(&ctx, state, &mut commands);
		if !settings_open
			&& !viewing_guide
			&& !self.shortcuts_modal_open
			&& !self.soundboard_modal_open
			&& !self.bulk_leave_groups.is_open()
			&& !image_open
			&& !self.switcher_frame
			&& !self.switcher.is_open()
			&& !self.search.open
			&& !self.search.has_focus(&ctx)
			&& self.editing.is_none()
			&& self.deleting.is_none()
			&& self.profile.open_user().is_none()
			&& !self.slash_commands.visible()
			&& !self.ime_active
			&& self.keybind_capture.is_none()
			&& !self.timeline.video.is_fullscreen()
			&& !self.is_voice_fullscreen()
			&& ctx.memory(|memory| memory.top_modal_layer().is_none())
			&& !egui::Popup::is_any_open(&ctx)
			&& ctx.input(|input| {
				input.focused
					&& !input
						.events
						.iter()
						.any(|event| matches!(event, egui::Event::Ime(_)))
			}) && let Some(channel) = state.selected
		{
			let chord = self.keybinds.chord(model::KeybindAction::MarkChannelRead);
			if !chord.is_empty() {
				let allow = chord.key == "Escape"
					|| chord.modifiers
						& (model::keybinds::PRIMARY | model::keybinds::ALT | model::keybinds::CTRL)
						!= 0 || !ctx.egui_wants_keyboard_input();
				if allow
					&& ctx.input_mut(|input| crate::keybinds::pressed_exact(input, chord))
					&& let Some(command) = state.prepare_mark_channel_read(channel)
				{
					commands.push(command);
					ctx.request_repaint();
				}
			}
		}
		self.scroll.clear_if_unbound(&ctx);
		self.scroll.paint(&ctx);
		if let Some(gif) = self.timeline.download.gif_favorite_request.take() {
			self.toggle_gif_favorite(&ctx, state, &gif);
		}
		// Clear the title bar, active top banners, compact workspace bar and channel header so a notice never sits on chrome.
		let toast_top = if self.shows_title_bar() { 96.0 } else { 60.0 }
			+ if self.streamer_mode_active() {
				34.0
			} else {
				0.0
			} + if self.extensions.previewing_theme() {
			34.0
		} else {
			0.0
		} + if compact { 34.0 } else { 0.0 };
		self.toasts.show(&ctx, toast_top);
		self.preload.person(self.profile.take_hovered());
		let profile_guild = self.profile_guild(state);
		self.preload.finish(
			&ctx,
			state,
			self.preload_on_hover,
			profile_guild,
			&mut commands,
		);
		self.avatars.schedule_wakeups(&ctx);
		if !commands.is_empty() {
			ctx.request_repaint();
		}
		self.retire_menu_paste(state);
		commands
	}

	#[cfg(any(test, feature = "demo"))]
	pub fn preview_boost_overview(&mut self, state: &State, guild: Id) {
		self.guild = Some(guild);
		self.boost_overview = Some((state.generation, guild));
	}
}

// Published level thresholds, not the Boost Goal or a remaining balance.
fn next_boost_level(tier: u8) -> Option<(u8, u8)> {
	match tier {
		0 => Some((1, 2)),
		1 => Some((2, 7)),
		2 => Some((3, 14)),
		_ => None,
	}
}

#[cfg(test)]
#[test]
fn boost_tier_requirements_do_not_extrapolate_past_level_three() {
	assert_eq!(
		(0..=4).map(next_boost_level).collect::<Vec<_>>(),
		[Some((1, 2)), Some((2, 7)), Some((3, 14)), None, None]
	);
}

#[cfg(test)]
#[test]
fn guild_banner_renders_taller_with_bottom_fade_and_unified_boost_card() {
	let mut state = test_support::demo_state();
	state.gateway_connected = true;
	state.freshness = model::Freshness::Fresh;
	state.apply(client_core::Envelope {
		generation: state.generation,
		event: client_core::Event::GuildChanged(model::GuildPatch {
			id: Id(10),
			banner: model::Patch::Value("a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4".into()),
			boost_count: model::Patch::Value(8),
			boost_tier: model::Patch::Value(2),
			boost_progress_visible: model::Patch::Absent,
			boost_tier_override: model::Patch::Absent,
			boost_game_servers: model::Patch::Absent,
			features_mask: model::Patch::Absent,
			default_message_notifications: model::Patch::Absent,
			name: model::Patch::Absent,
			icon: model::Patch::Absent,
		}),
	});
	let mut view = MessagingUi {
		guild: Some(Id(10)),
		..Default::default()
	};
	let ctx = egui::Context::default();
	let run = |ctx: &egui::Context, view: &mut MessagingUi, state: &mut State| {
		let input = egui::RawInput {
			screen_rect: Some(egui::Rect::from_min_size(
				egui::Pos2::ZERO,
				egui::vec2(1120.0, 760.0),
			)),
			..Default::default()
		};
		let mut out = ctx.run_ui(input, |ui| {
			let _ = view.show(ui, state);
		});
		out.textures_delta.clear();
		out
	};
	let _ = run(&ctx, &mut view, &mut state);
	let output = run(&ctx, &mut view, &mut state);

	let mut has_faded_banner_mesh = false;
	let mut labels: Vec<(String, egui::Rect)> = Vec::new();
	fn inspect(
		shape: &egui::Shape,
		has_faded_banner_mesh: &mut bool,
		labels: &mut Vec<(String, egui::Rect)>,
	) {
		match shape {
			egui::Shape::Vec(shapes) => {
				for child in shapes {
					inspect(child, has_faded_banner_mesh, labels);
				}
			}
			egui::Shape::Mesh(mesh)
				if mesh.texture_id != egui::TextureId::default() && mesh.vertices.len() >= 4 =>
			{
				let bounds = mesh.calc_bounds();
				let first_alpha = mesh.vertices.first().map(|v| v.color.a()).unwrap_or(0);
				let last_alpha = mesh.vertices.last().map(|v| v.color.a()).unwrap_or(255);
				if bounds.width() >= 200.0
					&& bounds.bottom() >= 134.0
					&& first_alpha == 255
					&& last_alpha == 0
				{
					*has_faded_banner_mesh = true;
				}
			}
			egui::Shape::Text(text) => {
				labels.push((text.galley.text().to_owned(), text.visual_bounding_rect()));
			}
			_ => {}
		}
	}
	for clipped in &output.shapes {
		inspect(&clipped.shape, &mut has_faded_banner_mesh, &mut labels);
	}
	assert!(
		has_faded_banner_mesh,
		"expected tall guild banner with textured opacity fade down to alpha=0"
	);
	assert!(
		labels.iter().any(|(text, _)| text == "Server Boosts"),
		"expected Server Boosts title in sidebar card"
	);
	assert!(
		labels.iter().any(|(text, _)| text == "8"),
		"expected compact boost count badge in sidebar card"
	);
	let expected_tier = crate::i18n::translate_args("sidebar-boost-tier", &[("tier", "2")]);
	let old_hint = crate::i18n::translate_args("sidebar-boost-count", &[("count", "8")]);
	assert!(
		labels.iter().any(|(text, _)| text == &expected_tier),
		"expected {expected_tier:?} label in sidebar card"
	);
	assert!(
		!labels.iter().any(|(text, _)| text == &old_hint),
		"old indented {old_hint:?} hint should no longer appear in the sidebar"
	);

	view.preview_boost_overview(&state, Id(10));
	let modal_output = run(&ctx, &mut view, &mut state);
	let mut modal_labels = Vec::new();
	let mut ignored = false;
	for clipped in &modal_output.shapes {
		inspect(&clipped.shape, &mut ignored, &mut modal_labels);
	}
	for tier_tag in ["LVL 1", "LVL 2", "LVL 3"] {
		assert!(
			modal_labels.iter().any(|(text, _)| text == tier_tag),
			"expected {tier_tag} tile in Server Boosts overview modal"
		);
	}
}
