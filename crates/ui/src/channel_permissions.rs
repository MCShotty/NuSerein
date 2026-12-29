//! Channel and category overwrites share one bounded, unsaved settings draft.
use crate::{design, dialog};
use client_core::{Command, State};
use model::{Channel, Id, User, permissions as p};

#[derive(Default)]
pub(super) struct PermissionsUi {
	selected: Option<(u8, Id)>,
	search: String,
	member_id: String,
	search_at: Option<f64>,
	query_open: bool,
	sync_review: bool,
	private_before: Option<(Id, i8, bool)>,
}

impl PermissionsUi {
	pub fn show(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		channel: &Channel,
		rows: &mut Vec<p::Overwrite>,
		commands: &mut Vec<Command>,
	) {
		let Some(guild) = channel.guild else { return };
		let category = channel.kind == 4;
		self.query_open = false;
		self.category_sync(ui, state, channel, rows, commands);
		let colors = design::palette(ui);
		let mut private = rows
			.iter()
			.any(|o| o.kind == 0 && o.id == guild && o.deny & p::VIEW_CHANNEL != 0);
		egui::Frame::new().fill(colors.raised).stroke(egui::Stroke::new(1.0, colors.border)).corner_radius(12).inner_margin(16).show(ui, |ui| {
			ui.add_enabled_ui(state.can_edit_channel_permission(channel.id, p::VIEW_CHANNEL) && (rows.len() < p::MAX_OVERWRITES || rows.iter().any(|o| o.kind == 0 && o.id == guild)), |ui| {
				if design::switch(ui, if category { "channel-permissions-show-private-category" } else { "channel-permissions-show-private-channel" }, Some(if category {
					"channel-permissions-show-only-selected-members-and-roles-can-view-this-category-synced"
				} else {
					"channel-permissions-show-only-selected-members-and-roles-can-view-this-channel-administrators"
				}), &mut private).changed() {
					set_private_view(rows, channel.id, guild, private, &mut self.private_before);
				}
			});
		});
		if !state.can_manage_channel_permissions(channel.id) {
			dialog::hint(
				ui,
				"channel-permissions-show-you-need-manage-channels-and-manage-permissions-to-change-these",
			);
		}
		design::divider(ui);
		egui::CollapsingHeader::new(design::semibold(
			ui,
			crate::i18n::translate("channel-permissions-show-advanced-permissions"),
			18.0,
		))
		.default_open(true)
		.show(ui, |ui| {
			let selected = self.selected.get_or_insert((0, guild));
			if *selected != (0, guild) && !rows.iter().any(|o| (o.kind, o.id) == *selected) {
				*selected = (0, guild);
			}
			if ui.available_width() >= 580.0 {
				ui.horizontal_top(|ui| {
					ui.allocate_ui_with_layout(
						egui::vec2(180.0, 0.0),
						egui::Layout::top_down(egui::Align::Min),
						|ui| {
							ui.set_width(180.0);
							self.targets(ui, state, channel, rows);
						},
					);
					ui.add_space(16.0);
					ui.vertical(|ui| {
						self.permissions(ui, state, channel, rows);
					});
				});
			} else {
				self.targets(ui, state, channel, rows);
				ui.separator();
				self.permissions(ui, state, channel, rows);
			}
		});
		if !self.query_open {
			self.search_at = None;
		}
		if self.query_open
			&& !self.search.is_empty()
			&& let Some(at) = self.search_at
		{
			let now = ui.input(|input| input.time);
			if now - at >= 0.3 {
				if let Some(active) = state
					.selected
					.filter(|id| state.channel(*id).and_then(|c| c.guild) == Some(guild))
					&& let Some(command) = state.search_members(active, &self.search, 0)
				{
					commands.push(command);
				}
				self.search_at = None;
			} else {
				ui.ctx()
					.request_repaint_after(std::time::Duration::from_millis(300));
			}
		}
		ui.collapsing("Explain draft permissions", |ui| {
			let Some(metadata) = state.permissions.guilds.get(&guild) else {
				ui.weak("Permissions are unavailable.");
				return;
			};
			let key = self.selected.unwrap_or((0, guild));
			if key.0 == 0 {
				let roles = if key.1 == guild { vec![] } else { vec![key.1] };
				if let Some(result) = p::preview_roles(metadata, &roles, Some(rows)) {
					crate::role_preview::explanation(ui, &result);
				}
			} else {
				let active = state
					.selected
					.filter(|id| state.channel(*id).and_then(|c| c.guild) == Some(guild));
				let known = active.and_then(|id| state.display_member(id, key.1));
				let mut subject = metadata.clone();
				if state.user.as_ref().is_none_or(|user| user.id != key.1) {
					let Some(member) = known else {
						ui.weak("Load this member's current roles before evaluating their access.");
						return;
					};
					subject.member = Some(p::Member {
						roles: member.roles.clone(),
						timeout_until: None,
					});
					ui.weak(
						"Channel overrides and roles are shown; an unavailable member timeout is not simulated.",
					);
				}
				let now = time::OffsetDateTime::now_utc().unix_timestamp();
				if let Some(result) = p::explain(&subject, key.1, Some(rows), now) {
					crate::role_preview::explanation(ui, &result);
				}
			}
		});
	}

	fn category_sync(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		channel: &Channel,
		rows: &mut Vec<p::Overwrite>,
		commands: &mut Vec<Command>,
	) {
		let Some(parent) = channel.parent_id else {
			return;
		};
		let source = state
			.permissions
			.channels
			.get(&parent)
			.and_then(|row| row.overwrites.as_deref())
			.map(<[p::Overwrite]>::to_vec);
		let synced = source
			.as_deref()
			.is_some_and(|parent_rows| overwrites_match(parent_rows, rows));
		let can_sync = source.is_some()
			&& state.can_sync_category_permissions(channel.id)
			&& !state.channel_action_pending();
		ui.horizontal_wrapped(|ui| {
			ui.label(crate::i18n::translate(if synced {
				"channel-permissions-synced-with-category"
			} else {
				"channel-permissions-custom-permissions"
			}));
			if !synced
				&& ui
					.add_enabled_ui(can_sync, |ui| {
						design::button(
							ui,
							&crate::i18n::translate("channel-permissions-sync-now"),
							design::ButtonKind::Outline,
						)
					})
					.inner
					.clicked() && let Some(command) = state.request_channel_action(
				channel.id,
				client_core::channel_actions::Action::SyncCategoryPermissions,
			) {
				commands.push(command);
				self.sync_review = false;
			}
			if ui
				.add_enabled(
					source.is_some() && state.can_manage_channel_permissions(channel.id),
					egui::Button::new(crate::i18n::translate("channel-permissions-review-sync")),
				)
				.clicked()
			{
				self.sync_review = !self.sync_review;
			}
		});
		if self.sync_review
			&& let Some(source) = &source
		{
			ui.label(format!(
				"Replace {} channel override entries with {} category entries. Changes apply only after Save.",
				rows.len(),
				source.len()
			));
			for before in rows.iter().filter(|row| !source.contains(row)).take(12) {
				ui.weak(format!(
					"Replace/remove: {}",
					target_name(state, channel.guild.unwrap(), (before.kind, before.id))
				));
			}
			for after in source.iter().filter(|row| !rows.contains(row)).take(12) {
				ui.weak(format!(
					"Apply category: {}",
					target_name(state, channel.guild.unwrap(), (after.kind, after.id))
				));
			}
			if ui
				.button(crate::i18n::translate(
					"channel-permissions-use-category-in-draft",
				))
				.clicked()
			{
				*rows = source.clone();
				self.sync_review = false;
			}
		}
	}

	fn targets(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		channel: &Channel,
		rows: &mut Vec<p::Overwrite>,
	) {
		let guild = channel.guild.unwrap();
		dialog::label(ui, "channel-permissions-targets-roles-members");
		let enabled = ui.is_enabled()
			&& state.can_manage_channel_permissions(channel.id)
			&& rows.len() < p::MAX_OVERWRITES;
		let trigger = ui.add_enabled(
			enabled,
			egui::Button::new(crate::i18n::translate(
				"channel-permissions-targets-add-role-or-member",
			)),
		);
		let id = egui::Popup::default_response_id(&trigger);
		let was_open = egui::Popup::is_id_open(ui.ctx(), id);
		let escape = was_open && ui.input(|input| input.key_pressed(egui::Key::Escape));
		if !enabled {
			egui::Popup::close_id(ui.ctx(), id);
		} else {
			let width = (ui.ctx().content_rect().width() - 40.0).clamp(1.0, 240.0);
			egui::Popup::from_toggle_button_response(&trigger)
				.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
				.show(|ui| {
					ui.set_width(width);
					let input = ui.add(
						egui::TextEdit::singleline(&mut self.search)
							.id(id.with("target-query"))
							.align(egui::Align2::LEFT_CENTER)
							.hint_text(crate::i18n::translate(
								"channel-permissions-targets-search-roles-or-loaded-members",
							))
							.char_limit(64)
							.desired_width(f32::INFINITY),
					);
					if trigger.clicked() && !was_open {
						input.request_focus();
					}
					if input.changed() {
						self.search_at = Some(ui.input(|input| input.time));
					}
					let query = self.search.to_lowercase();
					let roles = state
						.permissions
						.guilds
						.get(&guild)
						.and_then(|g| g.roles.as_deref())
						.unwrap_or_default();
					egui::ScrollArea::vertical()
						.max_height(210.0)
						.show(ui, |ui| {
							for role in roles
								.iter()
								.filter(|r| r.name.to_lowercase().contains(&query))
							{
								if ui
									.selectable_label(
										false,
										crate::role_names::galley(
											ui,
											&format!(
												"{}: {}",
												crate::i18n::translate(
													"channel-permissions-targets-role"
												),
												role.name
											),
											egui::FontId::proportional(14.0),
											Some(role.colors()),
											ui.visuals().extreme_bg_color,
											design::palette(ui).text,
											ui.available_width(),
										),
									)
									.clicked()
								{
									self.add(rows, (0, role.id));
									trigger.request_focus();
									ui.close();
								}
							}
							if let Some(request) = &state.member_search[0].request
								&& request.guild == guild
								&& request.query == self.search
								&& !query.is_empty()
							{
								if !state.member_search[0].finished {
									ui.add(crate::design::Busy::new());
								}
								if let Some(error) = state.member_search[0].error {
									ui.weak(error);
								}
								for member in &state.member_search[0].rows {
									let name = member.nick.as_deref().unwrap_or(&member.user.name);
									let username = member
										.user
										.username
										.as_deref()
										.unwrap_or(&member.user.name);
									if ui
										.selectable_label(false, format!("{name} · @{username}"))
										.clicked()
									{
										self.add(rows, (1, member.user.id));
										trigger.request_focus();
										ui.close();
									}
								}
							}
							for user in state
								.members
								.iter()
								.filter(|m| m.guild == Some(guild))
								.flat_map(|m| {
									m.slots.iter().flatten().filter_map(|slot| match slot {
										model::MemberSlot::Person(m) => Some(m),
										_ => None,
									})
								})
								.map(|m| &m.user)
								.chain(state.user.iter())
							{
								if user.name.to_lowercase().contains(&query)
									&& ui
										.selectable_label(
											false,
											format!(
												"{}: {}",
												crate::i18n::translate(
													"channel-permissions-targets-member"
												),
												user.name
											),
										)
										.clicked()
								{
									self.add(rows, (1, user.id));
									trigger.request_focus();
									ui.close();
								}
							}
						});
					ui.separator();
					let label = dialog::label(ui, "channel-permissions-targets-member-id");
					ui.add(
						egui::TextEdit::singleline(&mut self.member_id)
							.align(egui::Align2::LEFT_CENTER)
							.char_limit(20)
							.desired_width(f32::INFINITY),
					)
					.labelled_by(label.id);
					let id = self.member_id.parse::<u64>().ok().filter(|id| {
						*id != 0
							&& Id(*id) != guild && !roles.iter().any(|r| r.id == Id(*id))
							&& !rows.iter().any(|o| o.id == Id(*id) && o.kind != 1)
					});
					if ui
						.add_enabled(
							id.is_some(),
							egui::Button::new(crate::i18n::translate(
								"channel-permissions-targets-add-member",
							)),
						)
						.clicked()
					{
						self.add(rows, (1, Id(id.unwrap())));
						self.member_id.clear();
						trigger.request_focus();
						ui.close();
					}
				});
		}
		self.query_open = egui::Popup::is_id_open(ui.ctx(), id);
		if !self.query_open {
			self.search.clear();
			self.member_id.clear();
			self.search_at = None;
			if enabled && escape {
				trigger.request_focus();
			}
		}
		egui::ScrollArea::vertical()
			.id_salt("overwrite-targets")
			.max_height(260.0)
			.show(ui, |ui| {
				for key in std::iter::once((0, guild)).chain(
					rows.iter()
						.map(|o| (o.kind, o.id))
						.filter(|key| *key != (0, guild)),
				) {
					let label = target_name(state, guild, key);
					let role_colors = if key.0 == 0 {
						state
							.permissions
							.guilds
							.get(&guild)
							.and_then(|g| g.roles.as_ref())
							.and_then(|roles| roles.iter().find(|role| role.id == key.1))
							.map(|role| role.colors())
					} else {
						None
					};
					let palette = design::palette(ui);
					let text = crate::role_names::galley(
						ui,
						&label,
						egui::FontId::new(14.0, design::medium_family(ui.ctx())),
						role_colors,
						ui.visuals().extreme_bg_color,
						palette.text,
						(ui.available_width() - 16.0).max(0.0),
					);
					if ui
						.add(
							egui::Button::new(())
								.left_text(text)
								.selected(self.selected == Some(key))
								.frame_when_inactive(false)
								.min_size(egui::vec2(ui.available_width(), 32.0)),
						)
						.on_hover_text(&label)
						.clicked()
					{
						self.selected = Some(key);
					}
				}
			});
	}

	fn add(&mut self, rows: &mut Vec<p::Overwrite>, key: (u8, Id)) {
		if !rows.iter().any(|o| (o.kind, o.id) == key) && rows.len() < p::MAX_OVERWRITES {
			rows.reserve_exact(1);
			rows.push(p::Overwrite {
				id: key.1,
				kind: key.0,
				allow: 0,
				deny: 0,
			});
		}
		self.selected = Some(key);
	}

	fn permissions(
		&self,
		ui: &mut egui::Ui,
		state: &State,
		channel: &Channel,
		rows: &mut Vec<p::Overwrite>,
	) {
		let guild = channel.guild.unwrap();
		let key = self.selected.unwrap_or((0, guild));
		let can_add = rows.len() < p::MAX_OVERWRITES || rows.iter().any(|o| (o.kind, o.id) == key);
		let colors = design::palette(ui);
		let row_width = ui.available_width();
		// Rows set their own rhythm; the dialog's item spacing doubled every gap.
		ui.spacing_mut().item_spacing.y = 0.0;
		for (group, values) in [
			(
				if channel.kind == 4 {
					"channel-permissions-add-general-category-permissions"
				} else {
					"channel-permissions-add-general-channel-permissions"
				},
				&[
					(
						p::VIEW_CHANNEL,
						"channel-permissions-add-view-channels",
						"channel-permissions-add-allows-members-to-view-these-channels",
						0xffu8,
					),
					(
						p::MANAGE_CHANNELS,
						"channel-permissions-add-manage-channels",
						"channel-permissions-add-allows-members-to-edit-channel-settings-and-delete-channels",
						0xffu8,
					),
					(
						p::MANAGE_ROLES,
						"channel-permissions-add-manage-permissions",
						"channel-permissions-add-allows-members-to-change-channel-permissions",
						0xffu8,
					),
					(
						p::MANAGE_WEBHOOKS,
						"channel-permissions-add-manage-webhooks",
						"channel-permissions-add-allows-members-to-create-edit-and-delete-webhooks",
						0xffu8,
					),
				][..],
			),
			(
				"channel-permissions-add-membership-permissions",
				&[(
					p::CREATE_INSTANT_INVITE,
					"channel-permissions-add-create-invite",
					"channel-permissions-add-allows-members-to-invite-people-to-this-server",
					0xffu8,
				)][..],
			),
			(
				"channel-permissions-add-text-channel-permissions",
				&[
					(
						p::SEND_MESSAGES,
						"channel-permissions-add-send-messages",
						"channel-permissions-add-allows-members-to-send-messages-in-these-channels",
						0xff,
					),
					(
						p::SEND_MESSAGES_IN_THREADS,
						"channel-permissions-add-send-messages-in-threads",
						"channel-permissions-add-allows-members-to-reply-in-threads",
						0xff,
					),
					(
						p::CREATE_PUBLIC_THREADS,
						"channel-permissions-add-create-public-threads",
						"channel-permissions-add-allows-members-to-start-public-threads",
						KIND_TEXT_OR_CAT,
					),
					(
						p::CREATE_PRIVATE_THREADS,
						"channel-permissions-add-create-private-threads",
						"channel-permissions-add-allows-members-to-start-private-threads",
						KIND_TEXT_OR_CAT,
					),
					(
						p::EMBED_LINKS,
						"channel-permissions-add-embed-links",
						"channel-permissions-add-shows-previews-for-links-members-send",
						0xff,
					),
					(
						p::ATTACH_FILES,
						"channel-permissions-add-attach-files",
						"channel-permissions-add-allows-members-to-upload-files-and-media",
						0xff,
					),
					(
						p::ADD_REACTIONS,
						"channel-permissions-add-add-reactions",
						"channel-permissions-add-allows-members-to-add-new-emoji-reactions",
						0xff,
					),
					(
						p::USE_EXTERNAL_EMOJIS,
						"channel-permissions-add-use-external-emoji",
						"channel-permissions-add-allows-emoji-from-other-servers",
						0xff,
					),
					(
						p::USE_EXTERNAL_STICKERS,
						"channel-permissions-add-use-external-stickers",
						"channel-permissions-add-allows-stickers-from-other-servers",
						0xff,
					),
					(
						p::MENTION_EVERYONE,
						"channel-permissions-add-mention-everyone-here-and-all-roles",
						"channel-permissions-add-allows-mentions-that-notify-everyone-or-entire-roles",
						0xff,
					),
					(
						p::MANAGE_MESSAGES,
						"channel-permissions-add-manage-messages",
						"channel-permissions-add-allows-members-to-delete-others-messages",
						0xff,
					),
					(
						p::PIN_MESSAGES,
						"channel-permissions-add-pin-messages",
						"channel-permissions-add-allows-members-to-pin-and-unpin-messages",
						0xff,
					),
					(
						p::BYPASS_SLOWMODE,
						"channel-permissions-add-bypass-slowmode",
						"channel-permissions-add-bypass-slowmode-help",
						0xff,
					),
					(
						p::MANAGE_THREADS,
						"channel-permissions-add-manage-threads",
						"channel-permissions-add-allows-members-to-manage-and-delete-threads",
						KIND_TEXT_OR_CAT,
					),
					(
						p::READ_MESSAGE_HISTORY,
						"channel-permissions-add-read-message-history",
						"channel-permissions-add-allows-members-to-read-previous-messages",
						0xff,
					),
					(
						p::SEND_TTS_MESSAGES,
						"channel-permissions-add-send-text-to-speech-messages",
						"channel-permissions-add-allows-messages-read-aloud-with-text-to-speech",
						0xff,
					),
					(
						p::SEND_VOICE_MESSAGES,
						"channel-permissions-add-send-voice-messages",
						"channel-permissions-add-send-voice-messages-help",
						0xff,
					),
					(
						p::SEND_POLLS,
						"channel-permissions-add-create-polls",
						"channel-permissions-add-create-polls-help",
						0xff,
					),
				][..],
			),
			(
				"server-roles-permissions-apps",
				&[
					(
						p::USE_APPLICATION_COMMANDS,
						"channel-permissions-add-use-application-commands",
						"channel-permissions-add-use-application-commands-help",
						0xff,
					),
					(
						p::USE_EMBEDDED_ACTIVITIES,
						"channel-permissions-add-use-activities",
						"channel-permissions-add-use-activities-help",
						KIND_VOICE_OR_CAT | KIND_TEXT_OR_CAT,
					),
					(
						p::USE_EXTERNAL_APPS,
						"channel-permissions-add-use-external-apps",
						"channel-permissions-add-use-external-apps-help",
						0xff,
					),
				][..],
			),
			(
				"channel-permissions-add-voice-channel-permissions",
				&[
					(
						p::CONNECT,
						"channel-permissions-add-connect",
						"channel-permissions-add-allows-members-to-join-voice-channels",
						KIND_VOICE_OR_STAGE_OR_CAT,
					),
					(
						p::SPEAK,
						"channel-permissions-add-speak",
						"channel-permissions-add-allows-members-to-speak-in-voice-channels",
						KIND_VOICE_OR_CAT,
					),
					(
						p::STREAM,
						"channel-permissions-add-video",
						"channel-permissions-add-allows-members-to-share-video-and-their-screen",
						KIND_VOICE_OR_STAGE_OR_CAT,
					),
					(
						p::USE_SOUNDBOARD,
						"channel-permissions-add-use-soundboard",
						"channel-permissions-add-use-soundboard-help",
						KIND_VOICE_OR_CAT,
					),
					(
						p::USE_EXTERNAL_SOUNDS,
						"channel-permissions-add-use-external-sounds",
						"channel-permissions-add-use-external-sounds-help",
						KIND_VOICE_OR_CAT,
					),
					(
						p::USE_VAD,
						"channel-permissions-add-use-voice-activity",
						"channel-permissions-add-allows-speaking-without-push-to-talk",
						KIND_VOICE_OR_CAT,
					),
					(
						p::PRIORITY_SPEAKER,
						"channel-permissions-add-priority-speaker",
						"channel-permissions-add-priority-speaker-help",
						KIND_VOICE_OR_CAT,
					),
					(
						p::MUTE_MEMBERS,
						"channel-permissions-add-mute-members",
						"channel-permissions-add-allows-members-to-mute-others-in-voice-channels",
						KIND_VOICE_OR_STAGE_OR_CAT,
					),
					(
						p::DEAFEN_MEMBERS,
						"channel-permissions-add-deafen-members",
						"channel-permissions-add-allows-members-to-deafen-others-in-voice-channels",
						KIND_VOICE_OR_CAT,
					),
					(
						p::MOVE_MEMBERS,
						"channel-permissions-add-move-members",
						"channel-permissions-add-allows-members-to-move-others-between-voice-channels",
						KIND_VOICE_OR_STAGE_OR_CAT,
					),
					(
						p::SET_VOICE_CHANNEL_STATUS,
						"channel-permissions-add-set-voice-channel-status",
						"channel-permissions-add-set-voice-channel-status-help",
						KIND_VOICE_OR_CAT,
					),
				][..],
			),
			(
				"server-roles-permissions-stage",
				&[(
					p::REQUEST_TO_SPEAK,
					"channel-permissions-add-request-to-speak",
					"channel-permissions-add-request-to-speak-help",
					KIND_STAGE_OR_CAT,
				)][..],
			),
			(
				"server-roles-permissions-events",
				&[
					(
						p::CREATE_EVENTS,
						"channel-permissions-add-create-events",
						"channel-permissions-add-create-events-help",
						KIND_VOICE_OR_STAGE_OR_CAT,
					),
					(
						p::MANAGE_EVENTS,
						"channel-permissions-add-manage-events",
						"channel-permissions-add-manage-events-help",
						KIND_VOICE_OR_STAGE_OR_CAT,
					),
				][..],
			),
		] {
			let kind_flag = channel_kind_flag(channel.kind);
			let visible: Vec<_> = values
				.iter()
				.copied()
				.filter(|&(_, _, _, mask)| mask & kind_flag != 0)
				.collect();
			if visible.is_empty() {
				continue;
			}
			ui.add_space(20.0);
			design::section(ui, group, None);
			ui.add_space(6.0);
			for (bit, label, help, _) in visible {
				ui.push_id(bit, |ui| {
					let label = crate::i18n::translate_if_key(label);
					let overwrite = rows.iter().find(|o| (o.kind, o.id) == key);
					let mut value = overwrite.map_or(0, |o| {
						if o.deny & bit != 0 {
							-1
						} else if o.allow & bit != 0 {
							1
						} else {
							0
						}
					});
					let before = value;
					let enabled = can_add && state.can_edit_channel_permission(channel.id, bit);
					// Every row splits the same measured width into a text column and a
					// fixed toggle column, so the toggles share one right edge. Sizing the
					// text from the row's own available width let a few pixels of toggle
					// overflow widen the column, shifting each following row further right.
					let text_width = (row_width - TRI_STATE_WIDTH - 16.0).max(65.0);
					ui.horizontal_top(|ui| {
						ui.spacing_mut().item_spacing.x = 0.0;
						let text = ui.allocate_ui_with_layout(
							egui::vec2(text_width, 0.0),
							egui::Layout::top_down(egui::Align::Min),
							|ui| {
								ui.set_width(text_width);
								ui.spacing_mut().item_spacing.y = 2.0;
								ui.add(
									egui::Label::new(
										design::medium(ui, &label, 15.0).color(colors.text_strong),
									)
									.wrap(),
								);
								ui.add(
									egui::Label::new(
										egui::RichText::new(crate::i18n::translate_if_key(help))
											.size(13.0)
											.color(colors.muted),
									)
									.wrap(),
								);
							},
						);
						ui.add_space((row_width - text_width - TRI_STATE_WIDTH).max(0.0));
						let offset = ((text.response.rect.height() - TRI_STATE_CELL.y) / 2.0)
							.clamp(0.0, 8.0);
						ui.vertical(|ui| {
							ui.add_space(offset);
							ui.add_enabled_ui(enabled, |ui| tri_state(ui, &mut value, &label));
						});
					});
					if value != before {
						set_permission(rows, key, bit, value);
					}
					ui.add_space(6.0);
					design::card_divider(ui);
					ui.add_space(6.0);
				});
			}
		}
		if key != (0, guild) {
			ui.add_space(12.0);
			let editable = rows
				.iter()
				.find(|o| (o.kind, o.id) == key)
				.is_some_and(|o| state.can_edit_channel_permission(channel.id, o.allow | o.deny));
			if ui
				.add_enabled(
					editable,
					egui::Button::new(
						egui::RichText::new(crate::i18n::translate(
							"channel-permissions-permissions-remove-role-member",
						))
						.color(colors.danger),
					),
				)
				.clicked()
			{
				rows.retain(|o| (o.kind, o.id) != key);
			}
		}
	}
}

const KIND_TEXT: u8 = 1 << 0;
const KIND_VOICE: u8 = 1 << 1;
const KIND_STAGE: u8 = 1 << 2;
const KIND_CATEGORY: u8 = 1 << 3;
const KIND_TEXT_OR_CAT: u8 = KIND_TEXT | KIND_CATEGORY;
const KIND_VOICE_OR_CAT: u8 = KIND_VOICE | KIND_CATEGORY;
const KIND_STAGE_OR_CAT: u8 = KIND_STAGE | KIND_CATEGORY;
const KIND_VOICE_OR_STAGE_OR_CAT: u8 = KIND_VOICE | KIND_STAGE | KIND_CATEGORY;

fn channel_kind_flag(kind: u8) -> u8 {
	match kind {
		2 => KIND_VOICE,
		4 => KIND_CATEGORY,
		13 => KIND_STAGE,
		_ => KIND_TEXT,
	}
}

/// Order-insensitive comparison of permission overwrite sets for category sync status.
pub(crate) fn overwrites_match(a: &[p::Overwrite], b: &[p::Overwrite]) -> bool {
	a.len() == b.len() && a.iter().all(|row| b.contains(row))
}

/// One cell of the deny / inherit / allow control.
const TRI_STATE_CELL: egui::Vec2 = egui::vec2(36.0, 30.0);
/// The whole control has a fixed width so every permission row lines it up on one edge.
const TRI_STATE_WIDTH: f32 = TRI_STATE_CELL.x * 3.0;

/// Discord-style connected deny / inherit / allow switch. The size never depends on the
/// glyphs' font metrics, so rows cannot drift apart.
#[cfg(test)]
mod picker_tests {
	use super::*;

	#[test]
	fn permission_picker_keeps_text_input_open_and_esc_returns_to_settings() {
		fn label_center(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
			match shape {
				egui::Shape::Text(text) if text.galley.job.text == label => {
					Some(text.galley.rect.translate(text.pos.to_vec2()).center())
				}
				egui::Shape::Vec(shapes) => {
					shapes.iter().find_map(|shape| label_center(shape, label))
				}
				_ => None,
			}
		}
		let ctx = egui::Context::default();
		let mut state = test_support::chat_demo_state();
		let mut permissions = test_support::permission_snapshot(&state);
		for guild in &mut permissions.guilds {
			guild.owner = state.user.as_ref().map(|user| user.id);
		}
		state.permissions.replace(permissions).unwrap();
		let channel = state.channel(Id(20)).unwrap().clone();
		let mut picker = PermissionsUi::default();
		let mut rows = Vec::new();
		let label = crate::i18n::translate("channel-permissions-targets-add-role-or-member");
		let mut frame = |events| {
			let mut close = false;
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(560.0, 580.0),
					)),
					events,
					..Default::default()
				},
				|_| {
					close = dialog::SettingsShell::new("permissions-popup-test").show(
						&ctx,
						|ui, region| {
							if matches!(region, dialog::ShellRegion::Body) {
								picker.targets(ui, &state, &channel, &mut rows);
							}
						},
					);
				},
			);
			let trigger = output
				.shapes
				.iter()
				.find_map(|shape| label_center(&shape.shape, &label));
			output.drop_without_applying_deltas();
			(
				trigger,
				close,
				picker.query_open,
				picker.search.clone(),
				rows.len(),
			)
		};
		frame(vec![]);
		let pos = frame(vec![]).0.expect("visible picker trigger");
		for pressed in [true, false] {
			frame(vec![
				egui::Event::PointerMoved(pos),
				egui::Event::PointerButton {
					pos,
					button: egui::PointerButton::Primary,
					pressed,
					modifiers: egui::Modifiers::NONE,
				},
			]);
		}
		let (_, close, open, query, count) = frame(vec![egui::Event::Text("staff".into())]);
		assert!(open && !close);
		assert_eq!(query, "staff");
		assert_eq!(count, 0);
		let (_, close, open, query, count) = frame(vec![egui::Event::Key {
			key: egui::Key::Escape,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: egui::Modifiers::NONE,
		}]);
		assert!(!open && !close);
		assert!(query.is_empty());
		assert_eq!(count, 0);
	}
}

fn tri_state(ui: &mut egui::Ui, value: &mut i8, label: &str) {
	let colors = design::palette(ui);
	let (group, _) = ui.allocate_exact_size(
		egui::vec2(TRI_STATE_WIDTH, TRI_STATE_CELL.y),
		egui::Sense::hover(),
	);
	let enabled = ui.is_enabled();
	let fade = |color: egui::Color32| {
		if enabled {
			color
		} else {
			color.gamma_multiply(0.45)
		}
	};
	ui.painter().rect(
		group,
		6,
		colors.base,
		egui::Stroke::new(1.0, colors.border),
		egui::StrokeKind::Inside,
	);
	for (index, (choice, name, tint)) in [
		(-1, "channel-permissions-add-deny", colors.danger),
		(0, "channel-permissions-add-inherit", colors.muted),
		(1, "channel-permissions-add-allow", colors.positive),
	]
	.into_iter()
	.enumerate()
	{
		let cell = egui::Rect::from_min_size(
			group.min + egui::vec2(TRI_STATE_CELL.x * index as f32, 0.0),
			TRI_STATE_CELL,
		);
		let response = ui.interact(cell, ui.scope_id().with(choice), egui::Sense::click());
		let selected = *value == choice;
		let accessible = format!("{} {label}", crate::i18n::translate_if_key(name));
		response.widget_info(|| {
			egui::WidgetInfo::selected(egui::Role::RadioButton, enabled, selected, &accessible)
		});
		let outer_radius = egui::CornerRadius {
			nw: if index == 0 { 6 } else { 0 },
			sw: if index == 0 { 6 } else { 0 },
			ne: if index == 2 { 6 } else { 0 },
			se: if index == 2 { 6 } else { 0 },
		};
		let inner_radius = egui::CornerRadius {
			nw: if index == 0 { 5 } else { 0 },
			sw: if index == 0 { 5 } else { 0 },
			ne: if index == 2 { 5 } else { 0 },
			se: if index == 2 { 5 } else { 0 },
		};
		let fill = if selected {
			fade(tint)
		} else if response.hovered() || response.has_focus() {
			colors.hover
		} else {
			egui::Color32::TRANSPARENT
		};
		ui.painter()
			.rect_filled(cell.shrink(1.0), inner_radius, fill);
		if response.has_focus() {
			ui.painter().rect_stroke(
				cell,
				outer_radius,
				egui::Stroke::new(2.0, colors.accent),
				egui::StrokeKind::Inside,
			);
		}
		let color = if selected {
			egui::Color32::WHITE
		} else {
			fade(tint)
		};
		let icon_rect = egui::Rect::from_center_size(cell.center(), egui::Vec2::splat(14.0));
		match choice {
			-1 => crate::icons::paint(ui.painter(), crate::icons::Icon::Close, icon_rect, color),
			0 => {
				ui.painter().line_segment(
					[
						egui::pos2(icon_rect.left() + 3.0, icon_rect.bottom() - 2.0),
						egui::pos2(icon_rect.right() - 3.0, icon_rect.top() + 2.0),
					],
					egui::Stroke::new(1.75, color),
				);
			}
			_ => crate::icons::paint(ui.painter(), crate::icons::Icon::Check, icon_rect, color),
		}
		if response.on_hover_text(accessible).clicked() {
			*value = choice;
		}
	}
}

fn target_name(state: &State, guild: Id, key: (u8, Id)) -> String {
	if key == (0, guild) {
		return "@everyone".into();
	}
	if key.0 == 0 {
		return state
			.permissions
			.guilds
			.get(&guild)
			.and_then(|g| g.roles.as_ref())
			.and_then(|roles| roles.iter().find(|r| r.id == key.1))
			.map_or_else(|| format!("Role {}", key.1), |r| r.name.clone());
	}
	let user: Option<&User> = state
		.members
		.iter()
		.filter(|m| m.guild == Some(guild))
		.flat_map(|m| {
			m.slots.iter().flatten().filter_map(|slot| match slot {
				model::MemberSlot::Person(m) => Some(m),
				_ => None,
			})
		})
		.map(|m| &m.user)
		.chain(state.user.iter())
		.find(|u| u.id == key.1);
	user.map_or_else(|| format!("Member {}", key.1), |u| u.name.clone())
}

fn set_private_view(
	rows: &mut Vec<p::Overwrite>,
	channel: Id,
	guild: Id,
	private: bool,
	previous: &mut Option<(Id, i8, bool)>,
) {
	let key = (0, guild);
	if private {
		let everyone = rows.iter().find(|row| (row.kind, row.id) == key);
		let prior = everyone.is_some_and(|row| row.allow & p::VIEW_CHANNEL != 0);
		*previous = Some((channel, if prior { 1 } else { 0 }, everyone.is_some()));
		set_permission(rows, key, p::VIEW_CHANNEL, -1);
	} else {
		let (_, prior, existed) = previous
			.take()
			.filter(|saved| saved.0 == channel)
			.unwrap_or((channel, 0, false));
		set_permission(rows, key, p::VIEW_CHANNEL, prior);
		if !existed {
			rows.retain(|row| (row.kind, row.id) != key || row.allow != 0 || row.deny != 0);
		}
	}
}

#[test]
fn private_round_trip_restores_inherited_view() {
	let mut rows = Vec::new();
	let mut previous = None;
	set_private_view(&mut rows, Id(2), Id(1), true, &mut previous);
	assert_eq!(rows[0].deny, p::VIEW_CHANNEL);
	set_private_view(&mut rows, Id(2), Id(1), false, &mut previous);
	assert!(rows.is_empty());
	set_permission(&mut rows, (0, Id(1)), p::VIEW_CHANNEL, 1);
	set_private_view(&mut rows, Id(2), Id(1), true, &mut previous);
	set_private_view(&mut rows, Id(2), Id(1), false, &mut previous);
	assert_eq!(rows[0].allow, p::VIEW_CHANNEL);
}

fn set_permission(rows: &mut Vec<p::Overwrite>, key: (u8, Id), bit: u128, value: i8) {
	if !rows.iter().any(|o| (o.kind, o.id) == key) {
		if rows.len() >= p::MAX_OVERWRITES {
			return;
		}
		rows.reserve_exact(1);
		rows.push(p::Overwrite {
			id: key.1,
			kind: key.0,
			allow: 0,
			deny: 0,
		});
	}
	let row = rows.iter_mut().find(|o| (o.kind, o.id) == key).unwrap();
	row.allow = (row.allow & !bit) | if value == 1 { bit } else { 0 };
	row.deny = (row.deny & !bit) | if value == -1 { bit } else { 0 };
}

#[test]
fn wave_e_channel_permission_bits_filter_by_channel_kind() {
	assert_eq!(channel_kind_flag(0), KIND_TEXT);
	assert_eq!(channel_kind_flag(2), KIND_VOICE);
	assert_eq!(channel_kind_flag(4), KIND_CATEGORY);
	assert_eq!(channel_kind_flag(13), KIND_STAGE);
	assert!(KIND_VOICE_OR_STAGE_OR_CAT & channel_kind_flag(2) != 0);
	assert!(KIND_VOICE_OR_STAGE_OR_CAT & channel_kind_flag(13) != 0);
	assert!(KIND_VOICE_OR_STAGE_OR_CAT & channel_kind_flag(0) == 0);
	assert!(KIND_STAGE_OR_CAT & channel_kind_flag(13) != 0);
	assert!(KIND_STAGE_OR_CAT & channel_kind_flag(2) == 0);

	let a = vec![
		p::Overwrite {
			id: Id(1),
			kind: 0,
			allow: p::SEND_POLLS | p::BYPASS_SLOWMODE,
			deny: 0,
		},
		p::Overwrite {
			id: Id(2),
			kind: 1,
			allow: p::REQUEST_TO_SPEAK,
			deny: p::USE_SOUNDBOARD,
		},
	];
	let b = vec![a[1], a[0]];
	assert!(overwrites_match(&a, &b));
	assert!(!overwrites_match(&a, &a[..1]));
}
