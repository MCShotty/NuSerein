//! Guild channel actions share one context menu and a session-scoped editor.
use crate::shortcuts::ShortcutView;
use crate::{design, dialog, icons, user_menu};
use client_core::{
	Command, State,
	channel_actions::{Action, CreateKind, Edit, Mute},
};
use model::{Channel, Id, Shortcut};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
	Edit,
	Duplicate,
	Create,
	CreateCategory,
	Delete,
}

enum Intent {
	Read,
	Dialog(Kind),
	Write(Box<Action>),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Page {
	Overview,
	Permissions,
	Invites,
	Integrations,
}

const MAX_PRIVATE_CREATE_TARGETS: usize = 25;

struct Dialog {
	channel: Id,
	guild: Id,
	kind: Kind,
	create_kind: CreateKind,
	create_parent: model::Patch<Id>,
	private_channel: bool,
	private_roles: std::collections::BTreeSet<Id>,
	private_members: std::collections::BTreeSet<Id>,
	private_query: String,
	draft: Edit,
	before: Edit,
	loaded: bool,
	submitted: bool,
	page: Page,
	invites: crate::server_invites::InvitesUi,
	invites_opened: bool,
	integrations: crate::server_integrations::IntegrationsUi,
	integrations_opened: bool,
	discard: bool,
	permissions: crate::channel_permissions::PermissionsUi,
	forum: crate::forum_settings::ForumSettingsUi,
}

#[derive(Default)]
pub(super) struct ChannelMenu {
	posts: crate::post_menu::PostMenu,
	pub invite_requested: Option<(Id, Id)>,
	pub voice_status_requested: Option<Id>,
	pub shortcut_requested: Option<crate::shortcuts::Intent>,
	pub device_shortcut_requested: Option<crate::shortcuts::Intent>,
	pub categories_collapsed_requested: Option<bool>,
	pub spoiler_toggle_requested: Option<(Id, bool)>,
	pub reload_requested: Option<Id>,
	requested: Option<(Id, Intent)>,
	requested_guild: Option<(Id, Kind)>,
	requested_parent: model::Patch<Id>,
	dialog: Option<Dialog>,
	feedback: Option<Id>,
	preference_feedback: Option<Id>,
	preference_error: bool,
	generation: u64,
}

impl ChannelMenu {
	pub fn open_create_in_category(&mut self, state: &State, category: Id) {
		if (state.demo || state.gateway_connected)
			&& !state.channel_action_pending()
			&& state.can_manage_channel(category)
		{
			self.generation = state.generation;
			self.requested_parent = model::Patch::Value(category);
			self.requested_guild = None;
			self.requested = Some((category, Intent::Dialog(Kind::Create)));
		}
	}

	pub fn open_create_channel(&mut self, state: &State, guild: Id) {
		if !(state.demo || state.gateway_connected)
			|| state.channel_action_pending()
			|| !state.can_manage_guild_channels(guild)
		{
			return;
		}
		self.generation = state.generation;
		self.requested_parent = model::Patch::Null;
		self.requested = None;
		self.requested_guild = Some((guild, Kind::Create));
	}

	pub fn open_create_category(&mut self, state: &State, guild: Id) {
		if !(state.demo || state.gateway_connected)
			|| state.channel_action_pending()
			|| !state.can_manage_guild_channels(guild)
		{
			return;
		}
		self.generation = state.generation;
		self.requested_parent = model::Patch::Absent;
		self.requested = None;
		self.requested_guild = Some((guild, Kind::CreateCategory));
	}

	pub fn take_webhook_avatar_request(&mut self) -> Option<(u64, Id, Option<Id>, u64)> {
		let dialog = self.dialog.as_mut()?;
		let (webhook, request) = dialog.integrations.take_avatar_request()?;
		Some((self.generation, dialog.guild, webhook, request))
	}
	pub fn webhook_avatar_active(&self, scope: (u64, Id, Option<Id>, u64)) -> bool {
		self.generation == scope.0
			&& self.dialog.as_ref().is_some_and(|dialog| {
				dialog.guild == scope.1 && dialog.integrations.avatar_active(scope.2, scope.3)
			})
	}
	pub fn accept_webhook_avatar(
		&mut self,
		ctx: &egui::Context,
		scope: (u64, Id, Option<Id>, u64),
		result: Result<Option<(String, egui::ColorImage)>, &'static str>,
	) {
		if self.webhook_avatar_active(scope)
			&& let Some(dialog) = &mut self.dialog
		{
			dialog
				.integrations
				.accept_avatar(ctx, scope.2, scope.3, result);
		}
	}

	pub fn is_open(&self) -> bool {
		self.dialog.is_some()
	}

	/// Keep the trailing hit box and label space stable through a row hover or press.
	pub(super) fn settings_lane(state: &State, channel: Id, width: f32) -> f32 {
		if width >= 116.0 && state.can_view(channel) && state.can_open_channel_settings(channel) {
			30.0
		} else {
			0.0
		}
	}

	fn edit_available(state: &State, channel: Id) -> bool {
		(state.demo || state.gateway_connected)
			&& (!state.channel_action_pending() || state.channel_description_pending())
			&& state.can_view(channel)
			&& state.can_open_channel_settings(channel)
	}

	pub(super) fn row_settings(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		channel: &Channel,
		row: egui::Rect,
		row_id: egui::Id,
	) {
		if Self::settings_lane(state, channel.id, row.width()) == 0.0 {
			return;
		}
		let rect = egui::Rect::from_center_size(
			row.right_center() - egui::vec2(16.0, 0.0),
			egui::Vec2::splat(26.0),
		);
		let label =
			crate::i18n::translate_args("channel-menu-row-settings", &[("channel", &channel.name)]);
		// Register the reserved lane before a pointer can enter and press in the same frame.
		// Only its paint is hidden; keyboard focus can also reveal the control.
		let scope = row_id.with("edit-channel");
		let mut control = ui.new_child(
			egui::UiBuilder::new()
				.scope_id(scope)
				.max_rect(rect)
				.layout(egui::Layout::left_to_right(egui::Align::Center)),
		);
		let control_id = control.next_auto_id();
		if !ui.rect_contains_pointer(row)
			&& !ui.memory(|memory| memory.has_focus(row_id) || memory.has_focus(control_id))
		{
			control.set_opacity(0.0);
		}
		if !Self::edit_available(state, channel.id) {
			control.disable();
		}
		let button = icons::button(&mut control, icons::Icon::Gear, 26.0, &label);
		if button.clicked() {
			self.settings_requested(state, channel.id);
		}
	}

	fn settings_requested(&mut self, state: &State, channel: Id) {
		if Self::edit_available(state, channel) {
			self.generation = state.generation;
			self.requested_parent = model::Patch::Absent;
			self.requested = Some((channel, Intent::Dialog(Kind::Edit)));
		}
	}

	/// Fixture-only: open the settings dialog for `channel`, as its context menu would.
	#[cfg(feature = "demo")]
	pub fn preview_settings(&mut self, channel: Id, generation: u64) {
		self.generation = generation;
		self.requested_parent = model::Patch::Absent;
		self.requested = Some((channel, Intent::Dialog(Kind::Edit)));
	}

	/// Fixture-only: open the same creation dialog used by the channel menu.
	#[cfg(feature = "demo")]
	pub fn preview_creation(&mut self, channel: Id, generation: u64) {
		debug_assert_eq!(CreateKind::Announcement.wire_kind(), 5);
		self.generation = generation;
		self.requested_parent = model::Patch::Absent;
		self.requested = Some((channel, Intent::Dialog(Kind::Create)));
	}

	/// Shows the shared "full" feedback so DM, group and guild pins report capacity alike.
	pub fn report_capacity(&mut self, generation: u64) {
		self.preference_error = true;
		self.generation = generation;
	}

	pub fn context(
		&mut self,
		response: &egui::Response,
		state: &State,
		channel: &Channel,
		view: ShortcutView<'_>,
	) {
		let Some(guild) = channel.guild else { return };
		// Forum posts and text-channel threads both use the thread menu (close, rename, delete).
		if matches!(channel.kind, 10..=12) && state.is_thread_channel(channel.id) {
			self.posts.context(response, state, channel, view);
			if let Some(intent) = self.posts.shortcut_requested.take() {
				self.shortcut_requested = Some(intent);
			}
			if let Some(intent) = self.posts.device_shortcut_requested.take() {
				self.device_shortcut_requested = Some(intent);
			}
			self.generation = state.generation;
			return;
		}
		user_menu::popup(
			response,
			response.id.with(("channel-menu", state.generation)),
		)
		.frame(crate::server_menu::popup_frame(&response.ctx))
		.show(|ui| {
			crate::server_menu::menu_body(ui, |ui| {
				let available = (state.demo || state.gateway_connected)
					&& (!state.channel_action_pending() || state.channel_description_pending())
					&& state.can_view(channel.id);
				let mut intent = None;
				if row(
					ui,
					"channel-menu-context-mark-as-read",
					state.can_mark_channel_read(channel.id),
					false,
				)
				.clicked()
				{
					intent = Some(Intent::Read);
				}
				if channel.supports_text() {
					let can_reload = (state.demo || state.gateway_connected)
						&& state.can_view(channel.id)
						&& state.can_read_history(channel.id)
						&& (state.selected != Some(channel.id)
							|| (!state.history_pending
								&& state.freshness != model::Freshness::Loading));
					if row(ui, "channel-menu-reload-messages", can_reload, false).clicked() {
						self.reload_requested = Some(channel.id);
						self.generation = state.generation;
						ui.close();
					}
				}
				ui.separator();
				if channel.kind != 4
					&& row(
						ui,
						if state.channel_account_favorite(channel.id) {
							"channel-menu-context-remove-from-favorites"
						} else {
							"channel-menu-context-add-to-favorites"
						},
						state.personal_channel_controls_available(guild),
						false,
					)
					.on_hover_text(crate::i18n::translate(
						"channel-favorites-synced-description",
					))
					.clicked()
				{
					self.shortcut_requested = Some(crate::shortcuts::Intent {
						channel: channel.id,
						kind: Shortcut::Favorite,
						on: !state.channel_account_favorite(channel.id),
					});
					self.generation = state.generation;
					ui.close();
				}
				if view.contains(Shortcut::Favorite, channel.id)
					&& row(
						ui,
						&crate::i18n::translate(
							"channel-menu-context-remove-from-device-favorites",
						),
						view.available(),
						false,
					)
					.clicked()
				{
					self.device_shortcut_requested =
						Some(view.toggle(Shortcut::Favorite, channel.id));
					self.generation = state.generation;
					ui.close();
				}
				if !matches!(channel.kind, 10..=12) {
					let shown = if channel.kind == 4 {
						state
							.channels
							.iter()
							.filter(|row| {
								row.parent_id == Some(channel.id) && state.can_view(row.id)
							})
							.any(|row| state.channel_personally_selected(row.id))
					} else {
						state.channel_personally_selected(channel.id)
					};
					let label = crate::i18n::translate(match (channel.kind == 4, shown) {
						(true, true) => "channel-menu-context-hide-category",
						(true, false) => "channel-menu-context-show-category",
						(false, true) => "channel-menu-context-hide-channel",
						(false, false) => "channel-menu-context-show-channel",
					});
					if row(
						ui,
						&label,
						state.personal_channel_controls_available(guild),
						false,
					)
					.clicked() && let Some(action) =
						state.personal_visibility_change(channel.id, !shown)
					{
						intent = Some(Intent::Write(Box::new(action)));
					}
				}
				ui.separator();
				if state.can_create_server_invite(guild, channel.id)
					&& row(
						ui,
						"channel-menu-context-invite-to-channel",
						available
							&& !state.server_invite_pending()
							&& !state.server_action_pending(),
						false,
					)
					.clicked()
				{
					self.invite_requested = Some((guild, channel.id));
					self.generation = state.generation;
					ui.close();
				}
				if channel.kind == 2
					&& state.can_set_voice_channel_status(channel.id)
					&& row(
						ui,
						"voice-status-set-action",
						!state.voice_status_edit_pending(channel.id),
						false,
					)
					.clicked()
				{
					self.voice_status_requested = Some(channel.id);
					self.generation = state.generation;
					ui.close();
				}
				if row(ui, "channel-menu-context-copy-link", true, false).clicked() {
					ui.ctx().copy_text(format!(
						"https://discord.com/channels/{guild}/{}",
						channel.id
					));
					ui.close();
				}
				ui.separator();
				ui.add_enabled_ui(
					state.personal_channel_controls_available(guild)
						&& state.guild_channel_muted(channel.id).is_some(),
					|ui| {
						if state.guild_channel_muted(channel.id) == Some(true)
							&& row(
								ui,
								if channel.kind == 4 {
									"qol-unmute-category"
								} else {
									"channel-menu-context-unmute-channel"
								},
								true,
								false,
							)
							.clicked()
						{
							intent = Some(Intent::Write(Box::new(Action::Mute(Mute::Unmute))));
						}
						if let Some(mute) = crate::server_notifications::mute_menu(
							ui,
							if channel.kind == 4 {
								"qol-mute-category"
							} else {
								"channel-menu-context-mute-channel"
							},
						) {
							intent = Some(Intent::Write(Box::new(Action::Mute(mute))));
						}
						ui.menu_button(
							crate::i18n::translate("channel-menu-context-notification-settings"),
							|ui| {
								let level = state.channel_notification_level(channel.id);
								for (value, label) in [
									(0, "channel-menu-report-capacity-all-messages"),
									(1, "channel-menu-report-capacity-only-mentions"),
									(2, "channel-menu-report-capacity-nothing"),
									(3, "qol-use-inherited"),
								] {
									if ui
										.selectable_label(
											level == Some(value),
											crate::i18n::translate_if_key(label),
										)
										.clicked()
									{
										intent = Some(Intent::Write(Box::new(
											Action::Notifications(value),
										)));
									}
								}
							},
						);
					},
				);
				ui.add_enabled_ui(state.personal_channel_controls_available(guild), |ui| {
					ui.menu_button(crate::i18n::translate("channel-unread-badges"), |ui| {
						let mask = model::channel_visibility::UNREADS_ONLY_MENTIONS
							| model::channel_visibility::UNREADS_ALL_MESSAGES;
						for (label, bits) in [
							("channel-use-notification-setting", 0),
							(
								"channel-all-new",
								model::channel_visibility::UNREADS_ALL_MESSAGES,
							),
							(
								"server-notifications-mentions",
								model::channel_visibility::UNREADS_ONLY_MENTIONS,
							),
						] {
							if ui
								.selectable_label(
									state
										.personal_channel_flags(channel.id)
										.is_some_and(|flags| flags & mask == bits),
									crate::i18n::translate(label),
								)
								.clicked() && let Some(action) =
								state.personal_channel_flag_change(channel.id, mask, bits)
							{
								intent = Some(Intent::Write(Box::new(action)));
							}
						}
					});
					if matches!(channel.kind, 15 | 16) {
						ui.menu_button(
							crate::i18n::translate("channel-new-post-notifications"),
							|ui| {
								let mask = model::channel_visibility::NEW_FORUM_THREADS_OFF
									| model::channel_visibility::NEW_FORUM_THREADS_ON;
								for (label, bits) in [
									("channel-server-default", 0),
									(
										"channel-show-unread-posts",
										model::channel_visibility::NEW_FORUM_THREADS_ON,
									),
									(
										"channel-hide-unread-posts",
										model::channel_visibility::NEW_FORUM_THREADS_OFF,
									),
								] {
									if ui
										.selectable_label(
											state
												.personal_channel_flags(channel.id)
												.is_some_and(|flags| flags & mask == bits),
											crate::i18n::translate(label),
										)
										.clicked() && let Some(action) =
										state.personal_channel_flag_change(channel.id, mask, bits)
									{
										intent = Some(Intent::Write(Box::new(action)));
									}
								}
							},
						);
					}
				});
				if channel.kind != 4 && !matches!(channel.kind, 10..=12) {
					let spoiler = view.is_spoiler(channel.id);
					if row(
						ui,
						if spoiler {
							"channel-menu-context-unmark-spoiler"
						} else {
							"channel-menu-context-mark-spoiler"
						},
						view.available(),
						false,
					)
					.on_hover_text(crate::i18n::translate("channel-menu-context-spoiler-hint"))
					.clicked()
					{
						self.spoiler_toggle_requested = Some((channel.id, !spoiler));
						self.generation = state.generation;
						ui.close();
					}
				}
				if state.can_open_channel_settings(channel.id) {
					ui.separator();
					if row(
						ui,
						if channel.kind == 4 {
							"channel-menu-context-edit-category"
						} else {
							"channel-menu-context-edit-channel"
						},
						available,
						false,
					)
					.clicked()
					{
						intent = Some(Intent::Dialog(Kind::Edit));
					}
				}
				if state.can_manage_channel(channel.id) {
					if channel.kind != 4 && !matches!(channel.kind, 10..=12) {
						let mut categories: Vec<_> = state
							.channels
							.iter()
							.filter(|c| c.guild == Some(guild) && c.kind == 4)
							.collect();
						categories.sort_unstable_by_key(|c| (c.position, c.id));
						ui.add_enabled_ui(available, |ui| {
							ui.menu_button(
								crate::i18n::translate("channel-menu-context-move-to"),
								|ui| {
									if ui
										.selectable_label(
											channel.parent_id.is_none(),
											crate::i18n::translate("channel-menu-move-top-level"),
										)
										.clicked() && let Some(action) =
										crate::categories::move_to_category(state, channel, None)
									{
										intent = Some(Intent::Write(Box::new(action)));
									}
									if !categories.is_empty() {
										ui.separator();
									}
									for category in &categories {
										if ui
											.selectable_label(
												channel.parent_id == Some(category.id),
												&category.name,
											)
											.clicked() && let Some(action) =
											crate::categories::move_to_category(
												state,
												channel,
												Some(category.id),
											) {
											intent = Some(Intent::Write(Box::new(action)));
										}
									}
								},
							);
						});
					}
					for (label, kind) in [
						(
							if channel.kind == 4 {
								"channel-menu-report-capacity-duplicate-category"
							} else {
								"channel-menu-report-capacity-duplicate-channel"
							},
							Kind::Duplicate,
						),
						("channel-menu-report-capacity-create-channel", Kind::Create),
						(
							if channel.kind == 4 {
								"channel-menu-report-capacity-delete-category"
							} else {
								"channel-menu-report-capacity-delete-channel"
							},
							Kind::Delete,
						),
					] {
						if row(ui, label, available, kind == Kind::Delete).clicked() {
							intent = Some(Intent::Dialog(kind));
						}
					}
				}
				ui.separator();
				if row(ui, "channel-menu-context-copy-channel-id", true, false).clicked() {
					ui.ctx().copy_text(channel.id.to_string());
					ui.close();
				}
				if let Some(intent) = intent {
					self.requested_parent = model::Patch::Absent;
					self.requested = Some((channel.id, intent));
					self.generation = state.generation;
					ui.close();
				}
			});
		});
	}

	pub fn sidebar_context(
		&mut self,
		response: &egui::Response,
		state: &State,
		guild: Id,
		hide_muted: &mut bool,
	) {
		user_menu::popup(
			response,
			response.id.with(("server-channel-area", state.generation)),
		)
		.frame(crate::server_menu::popup_frame(&response.ctx))
		.show(|ui| {
			crate::server_menu::menu_body(ui, |ui| {
				if ui
					.add_enabled_ui(
						state.hides_muted_channels(guild).is_some()
							&& (state.demo || state.gateway_connected),
						|ui| {
							toggle_row(
								ui,
								"channel-menu-sidebar-context-hide-muted-channels",
								hide_muted,
							)
						},
					)
					.inner
					.changed()
				{
					ui.close();
				}
				ui.separator();
				let available =
					(state.demo || state.gateway_connected) && !state.channel_action_pending();
				let anchor = state.channels.iter().find(|channel| {
					channel.guild == Some(guild) && state.can_manage_channel(channel.id)
				});
				for (collapsed, label) in [
					(true, "qol-collapse-categories"),
					(false, "qol-expand-categories"),
				] {
					if row(ui, label, true, false).clicked() {
						self.categories_collapsed_requested = Some(collapsed);
						self.generation = state.generation;
						ui.close();
					}
				}
				if let Some(anchor) = anchor {
					for (label, kind) in [
						("channel-menu-context-create-channel", Kind::Create),
						("channel-menu-context-create-category", Kind::CreateCategory),
					] {
						if row(ui, label, available, false).clicked() {
							self.requested = Some((anchor.id, Intent::Dialog(kind)));
							self.generation = state.generation;
							ui.close();
						}
					}
				}
				if let Some(channel) = state
					.invite_channel(guild)
					.filter(|channel| state.can_create_server_invite(guild, *channel))
					&& row(
						ui,
						"channel-menu-sidebar-context-invite-to-server",
						available
							&& !state.server_invite_pending()
							&& !state.server_action_pending(),
						false,
					)
					.clicked()
				{
					self.invite_requested = Some((guild, channel));
					self.generation = state.generation;
					ui.close();
				}
			});
		});
	}

	pub fn show(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		active: Option<Id>,
		avatars: &mut crate::avatars::Avatars,
		commands: &mut Vec<Command>,
	) {
		if self.generation != state.generation {
			*self = Self::default();
			return;
		}
		self.posts.show(ctx, state, active, commands);
		if let Some((id, intent)) = self.requested.take()
			&& let Some(channel) = state.channel(id)
			&& let Some(guild) = channel.guild.filter(|g| Some(*g) == active)
		{
			match intent {
				Intent::Read => {
					if let Some(command) = state.prepare_mark_channel_read(id) {
						commands.push(command);
					}
				}
				Intent::Write(action) => {
					let action = *action;
					if matches!(
						action,
						Action::Personal(_)
							| Action::HideMuted(_)
							| Action::Mute(_) | Action::Notifications(_)
					) {
						commands.extend(state.request_channel_action(id, action));
						self.preference_feedback = Some(id);
						self.feedback = None;
						return;
					}
					commands.extend(state.request_channel_action(id, action));
					self.feedback = Some(id);
				}
				Intent::Dialog(Kind::Edit) if !Self::edit_available(state, id) => {}
				Intent::Dialog(kind) => {
					let name = if matches!(kind, Kind::Create | Kind::CreateCategory) {
						String::new()
					} else {
						channel.name.chars().take(100).collect()
					};
					let create_parent =
						match std::mem::replace(&mut self.requested_parent, model::Patch::Absent) {
							model::Patch::Absent => {
								if channel.kind == 4 {
									model::Patch::Value(channel.id)
								} else {
									channel
										.parent_id
										.map_or(model::Patch::Null, model::Patch::Value)
								}
							}
							explicit => explicit,
						};
					if let Some(previous) = &self.dialog {
						state.retire_channel_settings_read(previous.channel);
					}
					self.dialog = Some(Dialog {
						channel: id,
						guild,
						kind,
						create_kind: CreateKind::Text,
						create_parent,
						private_channel: false,
						private_roles: Default::default(),
						private_members: Default::default(),
						private_query: String::new(),
						draft: Edit {
							name,
							topic: String::new(),
							slowmode: 0,
							nsfw: false,
							auto_archive_duration: None,
							kind: None,
							overwrites: vec![],
							forum: None,
							voice: None,
						},
						loaded: kind != Kind::Edit,
						before: Edit::default(),
						submitted: false,
						page: Page::Overview,
						invites: crate::server_invites::InvitesUi::for_channel(id),
						invites_opened: false,
						integrations: crate::server_integrations::IntegrationsUi::for_channel(id),
						integrations_opened: false,
						discard: false,
						permissions: Default::default(),
						forum: Default::default(),
					});
					state.clear_channel_action_result(id);
					if kind == Kind::Edit
						&& let Some(command) = state.request_channel_action(id, Action::Load)
					{
						commands.push(command);
					}
				}
			}
		}

		if let Some((guild, kind)) = self.requested_guild.take()
			&& Some(guild) == active
			&& state.guild(guild).is_some()
			&& state.can_manage_guild_channels(guild)
		{
			let anchor = state
				.channels
				.iter()
				.find(|c| c.guild == Some(guild) && state.can_manage_channel(c.id))
				.map_or(Id(0), |c| c.id);
			let create_parent =
				match std::mem::replace(&mut self.requested_parent, model::Patch::Absent) {
					model::Patch::Absent if kind == Kind::Create => model::Patch::Null,
					explicit => explicit,
				};
			if let Some(previous) = &self.dialog {
				state.retire_channel_settings_read(previous.channel);
			}
			self.dialog = Some(Dialog {
				channel: anchor,
				guild,
				kind,
				create_kind: CreateKind::Text,
				create_parent,
				private_channel: false,
				private_roles: Default::default(),
				private_members: Default::default(),
				private_query: String::new(),
				draft: Edit {
					name: String::new(),
					topic: String::new(),
					slowmode: 0,
					nsfw: false,
					auto_archive_duration: None,
					kind: None,
					overwrites: vec![],
					forum: None,
					voice: None,
				},
				loaded: true,
				before: Edit::default(),
				submitted: false,
				page: Page::Overview,
				invites: crate::server_invites::InvitesUi::for_channel(anchor),
				invites_opened: false,
				integrations: crate::server_integrations::IntegrationsUi::for_channel(anchor),
				integrations_opened: false,
				discard: false,
				permissions: Default::default(),
				forum: Default::default(),
			});
			if anchor != Id(0) {
				state.clear_channel_action_result(anchor);
			}
		}

		if let Some(id) = self.preference_feedback {
			let scope = state.channel(id).and_then(|channel| channel.guild);
			if scope != active
				|| scope
					.is_none_or(|guild| state.channel_preference_status(guild, Some(id)).is_none())
			{
				self.preference_feedback = None;
			} else if state.browse_channels.is_none()
				&& let Some(guild) = scope
			{
				egui::Area::new(egui::Id::unique("channel-preference-feedback"))
					.anchor(egui::Align2::RIGHT_BOTTOM, [-24.0, -24.0])
					.order(egui::Order::Foreground)
					.show(ctx, |ui| {
						egui::Frame::popup(ui.style())
							.inner_margin(12)
							.show(ui, |ui| {
								ui.set_max_width(design::clamped_popup_width(ctx, 300.0));
								crate::browse_channels::preference_feedback(
									ui,
									state,
									guild,
									Some(id),
									commands,
								);
								if design::text_action(
									ui,
									&crate::i18n::translate("channel-menu-show-feedback-dismiss"),
								)
								.clicked()
								{
									self.preference_feedback = None;
								}
							});
					});
			}
		}
		self.show_feedback(ctx, state, active);
		let Some(dialog) = &mut self.dialog else {
			return;
		};
		// Saved settings stay open, as in Discord: the saved values become the new baseline.
		if dialog.kind == Kind::Edit
			&& dialog.submitted
			&& state.channel_action_succeeded(dialog.channel)
		{
			dialog.submitted = false;
			state.clear_channel_action_result(dialog.channel);
			if let Some(details) = state.channel_details(dialog.channel) {
				dialog.before = details.clone();
			} else if let Some(command) = state.request_channel_action(dialog.channel, Action::Load)
			{
				// The service echo retired the cached snapshot; fetch the saved one again.
				commands.push(command);
				dialog.loaded = false;
			} else {
				dialog.before.clone_from(&dialog.draft);
			}
		}
		let guild_level_create = matches!(dialog.kind, Kind::Create | Kind::CreateCategory)
			&& dialog.channel == Id(0)
			&& state.guild(dialog.guild).is_some();
		if active != Some(dialog.guild)
			|| (!guild_level_create && state.channel(dialog.channel).is_none())
			|| (dialog.submitted && state.channel_action_succeeded(dialog.channel))
		{
			if dialog.integrations_opened || dialog.invites_opened {
				state.close_server_admin();
			}
			state.retire_channel_settings_read(dialog.channel);
			self.dialog = None;
			return;
		}
		dialog.integrations.sync(state, dialog.guild);
		dialog.invites.sync(state, dialog.guild);
		if dialog.page == Page::Integrations {
			if !dialog.integrations_opened {
				state.close_server_admin();
				dialog.integrations_opened = true;
				dialog.invites_opened = false;
			}
			if let Some(command) = dialog.integrations.load(state, dialog.guild) {
				commands.push(command);
			}
		} else if dialog.page == Page::Invites {
			if !dialog.invites_opened {
				state.close_server_admin();
				dialog.invites_opened = true;
				dialog.integrations_opened = false;
			}
			if let Some(command) = dialog.invites.load(state, dialog.guild) {
				commands.push(command);
			}
		}
		let pending = state.channel_action_pending();
		if !dialog.loaded
			&& !pending
			&& state.channel_action_status(dialog.channel).is_none()
			&& let Some(details) = state.channel_details(dialog.channel)
		{
			dialog.draft = details.clone();
			dialog.before = details.clone();
			dialog.loaded = true;
		}
		let pending_now = pending;
		let allowed = match dialog.kind {
			Kind::Edit => state.can_open_channel_settings(dialog.channel),
			Kind::CreateCategory => state.can_manage_guild_channels(dialog.guild),
			Kind::Create => match dialog.create_parent {
				model::Patch::Null => state.can_manage_guild_channels(dialog.guild),
				model::Patch::Value(category) => state.can_manage_channel(category),
				model::Patch::Absent => {
					if dialog.channel == Id(0) {
						state.can_manage_guild_channels(dialog.guild)
					} else {
						state.can_manage_channel(dialog.channel)
					}
				}
			},
			Kind::Duplicate | Kind::Delete => state.can_manage_channel(dialog.channel),
		};
		let category = state.channel(dialog.channel).is_some_and(|c| c.kind == 4);
		let current = dialog.kind != Kind::Edit || state.channel_details(dialog.channel).is_some();
		let (title, subtitle) = match dialog.kind {
			Kind::Edit => (
				if category {
					"channel-menu-dialog-category-settings"
				} else {
					"channel-menu-dialog-channel-settings"
				},
				"channel-menu-dialog-settings-subtitle",
			),
			Kind::Duplicate => (
				if category {
					"channel-menu-report-capacity-duplicate-category"
				} else {
					"channel-menu-report-capacity-duplicate-channel"
				},
				"channel-menu-dialog-duplicate-subtitle",
			),
			Kind::Create => (
				"channel-menu-report-capacity-create-channel",
				"channel-menu-dialog-create-channel-subtitle",
			),
			Kind::CreateCategory => (
				"channel-menu-context-create-category",
				"channel-menu-dialog-create-category-subtitle",
			),
			Kind::Delete => (
				if category {
					"channel-menu-dialog-delete-category-title"
				} else {
					"dialog-module-delete-channel"
				},
				if category {
					"channel-menu-dialog-delete-category-subtitle"
				} else {
					"channel-menu-dialog-delete-channel-subtitle"
				},
			),
		};
		let (close, delete_requested) = if dialog.kind == Kind::Edit {
			dialog.settings(
				ctx,
				state,
				avatars,
				commands,
				(allowed, pending_now, current),
				self.generation,
			)
		} else {
			let mut close = false;
			let mut builder = dialog::Dialog::new(("channel-dialog", self.generation), title)
				.subtitle(subtitle)
				.width(if dialog.kind == Kind::Create {
					500.0
				} else {
					420.0
				});
			if dialog.kind == Kind::Delete {
				builder = builder.danger();
			}
			let response = builder.show(ctx, |d| {
				d.scroll(
					if dialog.kind == Kind::Create {
						410.0
					} else {
						220.0
					},
					|ui| {
						ui.spacing_mut().item_spacing.y = 10.0;
						let gate = (allowed, pending_now, current);
						dialog.guarded(ui, state, commands, gate, |dialog, ui, state, _| {
							if dialog.kind == Kind::Delete {
								let colors = design::palette(ui);
								let key = if category {
									"channel-menu-delete-category-confirm"
								} else {
									"channel-menu-delete-channel-confirm"
								};
								ui.add(
									egui::Label::new(
										egui::RichText::new(crate::i18n::translate_args(
											key,
											&[("name", &dialog.draft.name)],
										))
										.size(14.0)
										.color(colors.text),
									)
									.wrap(),
								);
							} else {
								let channel = state.channel(dialog.channel).cloned();
								if channel.is_some()
									|| matches!(dialog.kind, Kind::Create | Kind::CreateCategory)
								{
									ui.add_enabled_ui(allowed && !pending_now, |ui| {
										dialog.overview(ui, state, channel.as_ref())
									});
									if dialog.kind == Kind::Create {
										let parent_id = match dialog.create_parent {
											model::Patch::Value(id) => Some(id),
											model::Patch::Null => None,
											model::Patch::Absent => {
												channel.as_ref().and_then(|c| {
													if c.kind == 4 {
														Some(c.id)
													} else {
														c.parent_id
													}
												})
											}
										};
										if let Some(parent) =
											parent_id.and_then(|id| state.channel(id))
										{
											dialog::hint(
												ui,
												&crate::i18n::translate_args(
													"channel-menu-dialog-in-category",
													&[("category", &parent.name)],
												),
											);
										} else if parent_id.is_some() {
											dialog::hint(
												ui,
												"channel-menu-show-in-this-channels-category-inherits-category-permissions",
											);
										} else {
											dialog::hint(
												ui,
												"channel-menu-show-at-the-top-of-this-server-uses-server-permissions",
											);
										}
									}
								}
							}
						});
					},
				);
				d.footer(|ui| {
					let valid = dialog.kind == Kind::Delete
						|| if dialog.kind == Kind::Edit {
							dialog.draft.valid()
						} else {
							client_core::channel_actions::valid_name(&dialog.draft.name)
						};
					let label = if pending_now {
						"theme-editor-toolbar-working"
					} else {
						match dialog.kind {
							Kind::Edit => "design-save-bar-save-changes",
							Kind::Duplicate => {
								if category {
									"channel-menu-report-capacity-duplicate-category"
								} else {
									"channel-menu-report-capacity-duplicate-channel"
								}
							}
							Kind::Create => "channel-menu-report-capacity-create-channel",
							Kind::CreateCategory => "channel-menu-context-create-category",
							Kind::Delete => {
								if category {
									"channel-menu-report-capacity-delete-category"
								} else {
									"channel-menu-report-capacity-delete-channel"
								}
							}
						}
					};
					let kind = if dialog.kind == Kind::Delete {
						dialog::Action::Danger
					} else {
						dialog::Action::Primary
					};
					let admin_saving = (dialog.integrations_opened || dialog.invites_opened)
						&& state.server_admin.saving;
					if dialog.page != Page::Integrations && dialog.page != Page::Invites {
						ui.add_enabled_ui(
							allowed
								&& dialog.loaded && current
								&& valid && !pending_now && !dialog.integrations.has_changes()
								&& !admin_saving && (dialog.kind != Kind::Edit
								|| dialog.draft != dialog.before)
								&& (state.demo || state.gateway_connected),
							|ui| {
								if dialog::action(ui, label, kind).clicked() {
									let action = match dialog.kind {
										Kind::Edit => Action::Edit {
											before: dialog.before.clone(),
											after: dialog.draft.clone(),
										},
										Kind::Duplicate => Action::Duplicate {
											name: dialog.draft.name.clone(),
										},
										Kind::Create => Action::Create {
											name: dialog.draft.name.clone(),
											kind: dialog.create_kind,
											parent: dialog.create_parent.clone(),
											overwrites: dialog.private_create_overwrites(state),
										},
										Kind::CreateCategory => Action::CreateCategory {
											name: dialog.draft.name.clone(),
										},
										Kind::Delete => Action::Delete,
									};
									let target = if dialog.channel == Id(0) {
										state
											.channels
											.iter()
											.find(|c| {
												c.guild == Some(dialog.guild)
													&& state.can_manage_channel(c.id)
											})
											.map_or(Id(0), |c| c.id)
									} else {
										dialog.channel
									};
									let command = if target == Id(0) {
										state.request_guild_channel_action(dialog.guild, action)
									} else {
										state.request_channel_action(target, action)
									};
									if let Some(command) = command {
										dialog.channel = target;
										commands.push(command);
										dialog.submitted = true;
									}
								}
							},
						);
					}
					close |= dialog::action(
						ui,
						if pending_now {
							"channel-menu-show-close"
						} else {
							"channel-menu-show-cancel"
						},
						dialog::Action::Neutral,
					)
					.clicked();
					// Status lives at the start of the footer, the way Discord's save bar reads.
					if state.demo {
						ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
							let colors = design::palette(ui);
							ui.add(
								egui::Label::new(
									egui::RichText::new(crate::i18n::translate(
										"channel-menu-show-offline-preview-no-server-changes",
									))
									.size(12.0)
									.color(colors.muted),
								)
								.truncate(),
							);
						});
					}
				});
			});
			(close || response.close, false)
		};
		let overlay_was_open = dialog.integrations.overlay_open() || dialog.invites.overlay_open();
		dialog
			.integrations
			.overlays(ctx, state, dialog.guild, commands);
		dialog
			.invites
			.overlays(ctx, state, dialog.guild, avatars, commands);
		let mut dismiss = close && !overlay_was_open;
		let unsaved_settings = dialog.kind == Kind::Edit
			&& dialog.loaded
			&& !dialog.submitted
			&& dialog.draft != dialog.before;
		let admin_opened = dialog.integrations_opened || dialog.invites_opened;
		if dismiss
			&& (unsaved_settings
				|| dialog.integrations.has_changes()
				|| state.server_admin.saving && admin_opened)
		{
			dialog.discard = true;
			dismiss = false;
		}
		let confirmed_discard = ctx
			.data_mut(|data| {
				data.remove_temp::<bool>(egui::Id::unique((
					"channel-settings-discard",
					dialog.channel,
				)))
			})
			.unwrap_or(false);
		if confirmed_discard {
			dismiss = true;
			dialog.discard = false;
		}
		if delete_requested {
			self.requested = Some((dialog.channel, Intent::Dialog(Kind::Delete)));
			if admin_opened {
				state.close_server_admin();
			}
			state.retire_channel_settings_read(dialog.channel);
			self.dialog = None;
		} else if dismiss {
			if admin_opened {
				state.close_server_admin();
			}
			state.retire_channel_settings_read(dialog.channel);
			if state.channel_action_pending() {
				self.feedback = Some(dialog.channel);
			}
			self.dialog = None;
		}
	}

	fn show_feedback(&mut self, ctx: &egui::Context, state: &State, active: Option<Id>) {
		if self.feedback.is_some_and(|id| {
			state.channel_action_succeeded(id)
				|| state.channel(id).is_none_or(|c| c.guild != active)
		}) {
			self.feedback = None;
		}
		if self.feedback.is_none() && !self.preference_error {
			return;
		}
		let mut message = String::new();
		if self.preference_error {
			message.push_str(&crate::i18n::translate(
				"channel-menu-feedback-preferences-full",
			));
		}
		if let Some(id) = self.feedback {
			if !message.is_empty() {
				message.push_str("\n\n");
			}
			if state.channel_action_pending() {
				message.push_str(&crate::i18n::translate("channel-menu-feedback-updating"));
			} else if let Some(status) = state.channel_action_status(id) {
				message.push_str(&crate::i18n::translate_if_key(status));
			} else {
				message.push_str(&crate::i18n::translate(
					"channel-menu-feedback-start-failed",
				));
			}
		}
		let dismissed = dialog::Dialog::new(
			"channel-feedback",
			crate::i18n::translate("channel-menu-show-feedback-channel-action"),
		)
		.width(380.0)
		.show(ctx, |d| {
			let mut dismissed = false;
			d.content(|ui| dialog::notice(ui, dialog::Level::Warning, &message));
			d.footer(|ui| {
				dismissed = dialog::action(
					ui,
					"channel-menu-show-feedback-dismiss",
					dialog::Action::Primary,
				)
				.clicked();
			});
			dismissed
		});
		if dismissed.inner || dismissed.close {
			self.feedback = None;
			self.preference_error = false;
		}
	}
}

impl Dialog {
	fn private_create_overwrites(&self, state: &State) -> Vec<model::permissions::Overwrite> {
		use model::permissions::{self as p, Overwrite};
		if !self.private_channel {
			return Vec::new();
		}
		let mut overwrites = Vec::with_capacity(
			1 + self
				.private_roles
				.len()
				.saturating_add(self.private_members.len())
				.min(MAX_PRIVATE_CREATE_TARGETS)
				+ 1,
		);
		overwrites.push(Overwrite {
			id: self.guild,
			kind: 0,
			allow: 0,
			deny: p::VIEW_CHANNEL,
		});
		let mut added = 0usize;
		for &role in &self.private_roles {
			if added >= MAX_PRIVATE_CREATE_TARGETS || role == self.guild {
				break;
			}
			overwrites.push(Overwrite {
				id: role,
				kind: 0,
				allow: p::VIEW_CHANNEL,
				deny: 0,
			});
			added += 1;
		}
		for &member in &self.private_members {
			if added >= MAX_PRIVATE_CREATE_TARGETS {
				break;
			}
			overwrites.push(Overwrite {
				id: member,
				kind: 1,
				allow: p::VIEW_CHANNEL,
				deny: 0,
			});
			added += 1;
		}
		if let Some(own) = state.user.as_ref().map(|u| u.id)
			&& state
				.permissions
				.guilds
				.get(&self.guild)
				.is_none_or(|meta| meta.owner != Some(own))
			&& !self.private_members.contains(&own)
			&& overwrites.len() < p::MAX_OVERWRITES
		{
			overwrites.push(Overwrite {
				id: own,
				kind: 1,
				allow: p::VIEW_CHANNEL,
				deny: 0,
			});
		}
		overwrites
	}

	fn overview(&mut self, ui: &mut egui::Ui, state: &State, channel: Option<&Channel>) {
		if self.kind == Kind::Create {
			dialog::label(ui, "channel-menu-overview-channel-type");
			let create_choices = [
				(
					CreateKind::Text,
					"channel-menu-create-type-text",
					"channel-menu-create-type-text-desc",
				),
				(
					CreateKind::Voice,
					"channel-menu-create-type-voice",
					"channel-menu-create-type-voice-desc",
				),
				(
					CreateKind::Announcement,
					"channel-menu-create-type-announcement",
					"channel-menu-create-type-announcement-desc",
				),
				(
					CreateKind::Forum,
					"channel-menu-create-type-forum",
					"channel-menu-create-type-forum-desc",
				),
				(
					CreateKind::Stage,
					"channel-menu-create-type-stage",
					"channel-menu-create-type-stage-desc",
				),
				(
					CreateKind::Media,
					"channel-menu-create-type-media",
					"channel-menu-create-type-media-desc",
				),
			];
			design::card(ui, |ui| {
				ui.spacing_mut().item_spacing = egui::vec2(10.0, 4.0);
				ui.horizontal_wrapped(|ui| {
					for (kind, label, _) in create_choices {
						if design::choice_chip(
							ui,
							self.create_kind == kind,
							&crate::i18n::translate(label),
						)
						.clicked()
						{
							self.create_kind = kind;
						}
					}
				});
				if let Some((_, _, description)) = create_choices
					.iter()
					.find(|(kind, _, _)| *kind == self.create_kind)
				{
					dialog::hint(ui, description);
				}
			});
			ui.add_space(4.0);
			let mut categories: Vec<_> = state
				.channels
				.iter()
				.filter(|c| c.guild == Some(self.guild) && c.kind == 4)
				.collect();
			categories.sort_unstable_by_key(|c| (c.position, c.id));
			if !categories.is_empty() {
				dialog::label(ui, "channel-menu-create-category-label");
				let current_parent = match self.create_parent {
					model::Patch::Value(id) => Some(id),
					model::Patch::Null => None,
					model::Patch::Absent => {
						channel.and_then(|c| if c.kind == 4 { Some(c.id) } else { c.parent_id })
					}
				};
				let selected_text = current_parent.and_then(|id| state.channel(id)).map_or_else(
					|| crate::i18n::translate("channel-menu-move-top-level"),
					|c| c.name.clone(),
				);
				egui::ComboBox::from_id_salt("create-channel-parent")
					.width(ui.available_width())
					.selected_text(selected_text)
					.show_ui(ui, |ui| {
						if ui
							.selectable_label(
								current_parent.is_none(),
								crate::i18n::translate("channel-menu-move-top-level"),
							)
							.clicked()
						{
							self.create_parent = model::Patch::Null;
						}
						for cat in &categories {
							if ui
								.selectable_label(current_parent == Some(cat.id), &cat.name)
								.clicked()
							{
								self.create_parent = model::Patch::Value(cat.id);
							}
						}
					});
				ui.add_space(6.0);
			}
		}
		let is_category_target = channel.is_some_and(|c| c.kind == 4);
		let label = dialog::label(
			ui,
			if self.kind == Kind::CreateCategory
				|| (is_category_target && self.kind != Kind::Create)
			{
				"channel-menu-overview-category-name"
			} else {
				"channel-menu-overview-channel-name"
			},
		);
		let name = dialog::input(
			ui,
			egui::TextEdit::singleline(&mut self.draft.name)
				.align(egui::Align2::LEFT_CENTER)
				.hint_text(crate::i18n::translate_if_key(
					&(if self.kind == Kind::CreateCategory {
						crate::i18n::translate("channel-menu-overview-new-category")
					} else {
						crate::i18n::translate("channel-menu-overview-new-channel")
					}),
				))
				.char_limit(100),
		)
		.labelled_by(label.id);
		if name.changed() {
			self.draft.name.shrink_to_fit();
		}
		if self.kind == Kind::Create {
			ui.add_space(6.0);
			design::switch(
				ui,
				"channel-menu-create-private-channel",
				Some("channel-menu-create-private-channel-desc"),
				&mut self.private_channel,
			);
			if self.private_channel {
				let selected_total = self.private_roles.len() + self.private_members.len();
				let at_limit = selected_total >= MAX_PRIVATE_CREATE_TARGETS;
				ui.add_space(4.0);
				dialog::input(
					ui,
					egui::TextEdit::singleline(&mut self.private_query)
						.hint_text(crate::i18n::translate(
							"channel-menu-create-private-search-hint",
						))
						.char_limit(64),
				);
				let query = self.private_query.trim().to_lowercase();
				let mut roles: Vec<_> = state
					.permissions
					.guilds
					.get(&self.guild)
					.and_then(|meta| meta.roles.as_deref())
					.into_iter()
					.flatten()
					.filter(|role| {
						role.id != self.guild
							&& (query.is_empty() || role.name.to_lowercase().contains(&query))
					})
					.collect();
				roles.sort_unstable_by(|a, b| b.cmp_hierarchy(a));
				let mut seen_members = std::collections::BTreeSet::new();
				let mut members: Vec<(Id, String)> = Vec::new();
				for list in state.members.iter().filter(|m| m.guild == Some(self.guild)) {
					for slot in list.slots.iter().flatten() {
						if let model::MemberSlot::Person(member) = slot
							&& seen_members.insert(member.user.id)
						{
							let display = member.nick.as_deref().unwrap_or(&member.user.name);
							if query.is_empty()
								|| display.to_lowercase().contains(&query)
								|| member
									.user
									.username
									.as_deref()
									.is_some_and(|u| u.to_lowercase().contains(&query))
							{
								members.push((member.user.id, display.to_owned()));
							}
							if members.len() >= 100 {
								break;
							}
						}
					}
					if members.len() >= 100 {
						break;
					}
				}
				egui::ScrollArea::vertical()
					.id_salt("create-channel-private-targets")
					.max_height(150.0)
					.show(ui, |ui| {
						if !roles.is_empty() {
							dialog::label(ui, "channel-menu-create-private-roles");
							for role in roles.iter().take(64) {
								let mut checked = self.private_roles.contains(&role.id);
								let enabled = checked || !at_limit;
								if ui
									.add_enabled(
										enabled,
										egui::Checkbox::new(&mut checked, &role.name),
									)
									.changed()
								{
									if checked {
										self.private_roles.insert(role.id);
									} else {
										self.private_roles.remove(&role.id);
									}
								}
							}
						}
						if !members.is_empty() {
							dialog::label(ui, "channel-menu-create-private-members");
							for (id, display) in members.iter().take(64) {
								let mut checked = self.private_members.contains(id);
								let enabled = checked || !at_limit;
								if ui
									.add_enabled(
										enabled,
										egui::Checkbox::new(&mut checked, display),
									)
									.changed()
								{
									if checked {
										self.private_members.insert(*id);
									} else {
										self.private_members.remove(id);
									}
								}
							}
						}
						if roles.is_empty() && members.is_empty() {
							dialog::hint(ui, "channel-menu-create-private-empty");
						}
					});
			}
		}
		if self.kind == Kind::Edit
			&& let Some(channel) = channel
			&& let Some(voice) = &mut self.draft.voice
		{
			ui.add_space(14.0);
			dialog::label(ui, "channel-voice-bitrate");
			let max_bitrate = state.max_voice_bitrate(self.guild, channel.kind == 13);
			let mut shown_bitrate = voice.bitrate.clamp(8000, max_bitrate);
			if ui
				.add(
					egui::Slider::new(&mut shown_bitrate, 8000..=max_bitrate)
						.suffix(" bps")
						.step_by(1000.0),
				)
				.changed()
			{
				voice.bitrate = shown_bitrate;
			}
			let max_kbps = (max_bitrate / 1000).to_string();
			dialog::hint(
				ui,
				&crate::i18n::translate_args(
					"channel-voice-bitrate-boost-hint",
					&[("kbps", &max_kbps)],
				),
			);
			dialog::label(ui, "channel-voice-user-limit");
			ui.add(egui::Slider::new(
				&mut voice.user_limit,
				0..=if channel.kind == 13 { 10000 } else { 99 },
			));
			dialog::hint(ui, "channel-voice-unlimited");
			dialog::label(ui, "channel-voice-region");
			egui::ComboBox::from_id_salt("voice-region")
				.selected_text(
					voice
						.region
						.as_ref()
						.map(|id| {
							voice
								.regions
								.iter()
								.find(|r| &r.id == id)
								.map_or_else(|| id.clone(), |r| r.name.clone())
						})
						.unwrap_or_else(|| crate::i18n::translate("channel-voice-automatic")),
				)
				.show_ui(ui, |ui| {
					ui.selectable_value(
						&mut voice.region,
						None,
						crate::i18n::translate("channel-voice-automatic"),
					);
					for region in &voice.regions {
						if !region.deprecated {
							ui.selectable_value(
								&mut voice.region,
								Some(region.id.clone()),
								&region.name,
							);
						}
					}
				});
			dialog::label(ui, "channel-voice-video-quality");
			if design::radio_row(
				ui,
				voice.video_quality == 1,
				&crate::i18n::translate("channel-voice-automatic"),
				None,
			)
			.clicked()
			{
				voice.video_quality = 1;
			}
			if design::radio_row(ui, voice.video_quality == 2, "720p", None).clicked() {
				voice.video_quality = 2;
			}
		}
		if self.kind == Kind::Edit
			&& let Some(channel) = channel
			&& matches!(channel.kind, 0 | 5)
		{
			ui.add_space(14.0);
			let label = dialog::label(ui, "channel-menu-overview-topic");
			let topic = dialog::input(
				ui,
				egui::TextEdit::multiline(&mut self.draft.topic)
					.hint_text(crate::i18n::translate(
						"channel-menu-overview-let-everyone-know-how-to-use-this-channel",
					))
					.char_limit(1024)
					.desired_rows(3),
			)
			.labelled_by(label.id);
			if topic.changed() {
				self.draft.topic.shrink_to_fit();
			}
			ui.add_space(10.0);
			dialog::label(ui, "channel-menu-overview-auto-archive");
			let current_archive = self.draft.auto_archive_duration.unwrap_or(1440);
			let archive_choices = [
				(60u32, "channel-auto-archive-1h"),
				(1440u32, "channel-auto-archive-24h"),
				(4320u32, "channel-auto-archive-3d"),
				(10080u32, "channel-auto-archive-1w"),
			];
			let selected_archive = archive_choices
				.iter()
				.find(|(v, _)| *v == current_archive)
				.map_or_else(
					|| crate::i18n::translate("channel-auto-archive-24h"),
					|(_, key)| crate::i18n::translate(key),
				);
			egui::ComboBox::from_id_salt("channel-default-auto-archive")
				.width(ui.available_width())
				.selected_text(selected_archive)
				.show_ui(ui, |ui| {
					for (value, key) in archive_choices {
						if ui
							.selectable_label(current_archive == value, crate::i18n::translate(key))
							.clicked()
						{
							self.draft.auto_archive_duration = Some(value);
						}
					}
				});
			dialog::hint(ui, "channel-menu-overview-auto-archive-hint");
			if state.can_convert_announcement(channel.id) {
				ui.add_space(8.0);
				let mut announcement = self.draft.kind.unwrap_or(channel.kind) == 5;
				if design::switch(
					ui,
					"channel-menu-overview-announcement-channel",
					Some("channel-menu-overview-announcement-channel-desc"),
					&mut announcement,
				)
				.changed()
				{
					self.draft.kind = Some(if announcement { 5 } else { 0 });
				}
			}
		}
		if self.kind == Kind::Edit
			&& let Some(channel) = channel
			&& matches!(channel.kind, 0 | 2 | 5 | 13)
		{
			ui.add_space(14.0);
			dialog::label(ui, "channel-menu-overview-slowmode");
			crate::forum_settings::slowmode(ui, "slowmode", &mut self.draft.slowmode);
			dialog::hint(
				ui,
				"channel-menu-overview-members-will-be-restricted-to-one-message-in-this-interval",
			);
			ui.add_space(6.0);
			design::switch(
				ui,
				"channel-menu-overview-age-restricted-channel",
				Some("channel-menu-overview-members-must-confirm-they-are-of-age-before-viewing"),
				&mut self.draft.nsfw,
			);
		}
	}
	/// Sidebar of settings pages, or inline tabs when `compact`. Returns whether the
	/// destructive "Delete Channel" entry was clicked.
	fn navigation(
		&mut self,
		ui: &mut egui::Ui,
		channel: &Channel,
		can_delete: bool,
		can_invites: bool,
		can_integrate: bool,
		compact: bool,
	) -> bool {
		let pages: Vec<(Page, &str)> = [
			(Page::Overview, "channel-menu-editor-overview"),
			(Page::Permissions, "server-roles-editor-permissions"),
			(Page::Invites, "server-settings-page-invites"),
			(Page::Integrations, "server-settings-page-integrations"),
		]
		.into_iter()
		.filter(|(page, _)| match page {
			Page::Invites => can_invites,
			Page::Integrations => can_integrate,
			_ => true,
		})
		.collect();
		if compact {
			let labels: Vec<&str> = pages.iter().map(|(_, label)| *label).collect();
			let selected = pages
				.iter()
				.position(|(page, _)| *page == self.page)
				.unwrap_or(usize::MAX);
			if let Some(index) = design::segmented(ui, &labels, selected) {
				self.page = pages[index].0;
			}
		} else {
			ui.add(
				egui::Label::new(design::eyebrow(
					ui,
					&channel.name,
					design::palette(ui).muted,
				))
				.truncate(),
			);
			ui.add_space(12.0);
			for (page, label) in &pages {
				if crate::settings::nav_item(ui, label, self.page == *page).clicked() {
					self.page = *page;
				}
			}
			ui.add_space(16.0);
			ui.separator();
			ui.add_space(12.0);
		}
		ui.add_enabled_ui(can_delete && !self.integrations.has_changes(), |ui| {
			dialog::danger_nav_item(
				ui,
				if channel.kind == 4 {
					"channel-menu-navigation-delete-category"
				} else {
					"channel-menu-navigation-delete-channel"
				},
			)
		})
		.inner
		.clicked()
	}

	/// Load, permission and freshness notices around `add`, which runs once settings loaded.
	/// `gate` is `(allowed, pending, current)`.
	fn guarded(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
		(allowed, pending, current): (bool, bool, bool),
		add: impl FnOnce(&mut Self, &mut egui::Ui, &mut State, &mut Vec<Command>),
	) {
		if !allowed {
			dialog::notice(
				ui,
				dialog::Level::Warning,
				"channel-menu-show-you-no-longer-have-permission-to-manage-this-channel",
			);
		}
		if !self.loaded {
			if pending {
				ui.horizontal(|ui| {
					ui.add(crate::design::Busy::new());
					ui.label(crate::i18n::translate(
						"channel-menu-show-loading-channel-settings",
					));
				});
			} else {
				dialog::notice(
					ui,
					dialog::Level::Error,
					"channel-menu-show-channel-settings-could-not-be-loaded",
				);
				if ui
					.add_enabled_ui(allowed, |ui| {
						dialog::action(ui, "channel-menu-show-retry", dialog::Action::Neutral)
					})
					.inner
					.clicked() && let Some(command) =
					state.request_channel_action(self.channel, Action::Load)
				{
					commands.push(command);
				}
			}
		} else {
			add(self, ui, state, commands);
		}
		if let Some(status) = state.channel_action_status(self.channel) {
			dialog::notice(ui, dialog::Level::Error, status);
		}
		if self.loaded && !current {
			dialog::notice(
				ui,
				dialog::Level::Warning,
				"channel-menu-show-channel-settings-need-to-be-refreshed-before-saving-reloading-replaces",
			);
			if ui
				.add_enabled_ui(allowed && !pending, |ui| {
					dialog::action(
						ui,
						"channel-menu-show-reload-channel",
						dialog::Action::Neutral,
					)
				})
				.inner
				.clicked() && let Some(command) =
				state.request_channel_action(self.channel, Action::Load)
			{
				commands.push(command);
				self.loaded = false;
			}
		}
	}

	/// Channel settings in the shared settings layer: page sidebar, page body and the
	/// unsaved-changes bar. Returns `(close requested, delete requested)`.
	fn settings(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		avatars: &mut crate::avatars::Avatars,
		commands: &mut Vec<Command>,
		gate: (bool, bool, bool),
		generation: u64,
	) -> (bool, bool) {
		let (allowed, pending, current) = gate;
		let Some(channel) = state.channel(self.channel).cloned() else {
			return (true, false);
		};
		let admin_saving =
			(self.integrations_opened || self.invites_opened) && state.server_admin.saving;
		let can_delete = state.can_manage_channel(channel.id) && !pending && !admin_saving;
		let can_invites = state.can_open_channel_invites(self.guild, channel.id);
		let can_integrate = state.can_manage_webhook_channel(self.guild, channel.id);
		if (self.page == Page::Integrations && !can_integrate)
			|| (self.page == Page::Invites && !can_invites)
		{
			self.page = Page::Overview;
		}
		let unsaved = self.loaded && self.draft != self.before;
		let mut delete = false;
		let close = dialog::SettingsShell::new(("channel-settings", generation))
			.save_bar(unsaved || self.discard || self.submitted && pending)
			.show(ctx, |ui, region| match region {
				dialog::ShellRegion::Navigation { compact } => {
					delete |= self.navigation(
						ui,
						&channel,
						can_delete,
						can_invites,
						can_integrate,
						compact,
					);
				}
				dialog::ShellRegion::SaveBar => {
					if self.discard {
						dialog::save_bar_frame(ctx).show(ui, |ui| {
							if let Some(confirmed) = crate::server_settings::inline_confirm_gated(
								ui,
								!state.server_admin.saving,
								"channel-menu-discard-message",
								"channel-menu-discard-confirm",
								"channel-menu-discard-keep",
								true,
							) {
								if confirmed {
									ctx.data_mut(|data| {
										data.insert_temp(
											egui::Id::unique((
												"channel-settings-discard",
												self.channel,
											)),
											true,
										);
									});
								} else {
									self.discard = false;
								}
							}
						});
					} else {
						dialog::save_bar_frame(ctx).show(ui, |ui| {
							self.save_bar(ui, state, commands, gate);
						});
					}
				}
				dialog::ShellRegion::Body => {
					let mut body = |this: &mut Self, ui: &mut egui::Ui| {
						ui.spacing_mut().item_spacing.y = 10.0;
						this.guarded(ui, state, commands, gate, |this, ui, state, commands| {
							ui.add_enabled_ui(allowed && !pending && current, |ui| {
								this.page(ui, state, &channel, can_delete, avatars, commands);
							});
						});
						if state.demo {
							dialog::hint(ui, "channel-menu-show-offline-preview-no-server-changes");
						}
					};
					// The integration lists virtualize their rows and own the page scroll.
					if self.page == Page::Integrations && self.integrations.scrolls_itself() {
						dialog::fixed_width(ui, |ui| body(self, ui));
					} else {
						dialog::settings_page(ui, ("channel-settings-page", self.page), |ui| {
							body(self, ui);
						});
					}
				}
			});
		(close, delete)
	}

	/// Discord's "Careful — you have unsaved changes!" bar for the channel draft.
	fn save_bar(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
		(allowed, pending, current): (bool, bool, bool),
	) {
		let admin_saving =
			(self.integrations_opened || self.invites_opened) && state.server_admin.saving;
		let can_save =
			allowed
				&& self.loaded
				&& current && self.draft.valid()
				&& !pending && self.draft != self.before
				&& !self.integrations.has_changes()
				&& !admin_saving
				&& (state.demo || state.gateway_connected);
		let (save, reset) = design::save_bar(
			ui,
			(self.submitted && pending).then_some("server-settings-save-bar-saving-changes"),
			can_save,
			!pending,
		);
		if reset {
			self.draft.clone_from(&self.before);
		}
		if save
			&& let Some(command) = state.request_channel_action(
				self.channel,
				Action::Edit {
					before: self.before.clone(),
					after: self.draft.clone(),
				},
			) {
			commands.push(command);
			self.submitted = true;
		}
	}

	/// The selected settings page, without scroll chrome.
	fn page(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		channel: &Channel,
		can_delete: bool,
		avatars: &mut crate::avatars::Avatars,
		commands: &mut Vec<Command>,
	) {
		match self.page {
			Page::Permissions => {
				design::page_header(ui, "server-roles-editor-permissions", None, |_| {});
				self.permissions
					.show(ui, state, channel, &mut self.draft.overwrites, commands);
			}
			Page::Invites => {
				self.invites.show(ui, state, self.guild, avatars, commands);
			}
			Page::Integrations => {
				self.integrations
					.show(ui, state, self.guild, avatars, commands);
			}
			Page::Overview => {
				design::page_header(ui, "channel-menu-editor-overview", None, |_| {});
				ui.add_enabled_ui(can_delete, |ui| {
					self.overview(ui, state, Some(channel));
					if matches!(channel.kind, 15 | 16) {
						self.forum
							.show(ui, state, self.guild, &mut self.draft, avatars);
					}
				});
			}
		}
	}
}

fn toggle_row(ui: &mut egui::Ui, label: &str, value: &mut bool) -> egui::Response {
	let mut response = row(ui, label, true, false);
	if response.clicked() {
		*value = !*value;
		response.mark_changed();
	}
	response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *value, label));
	let colors = design::palette(ui);
	let mark = egui::Rect::from_center_size(
		egui::pos2(response.rect.right() - 16.0, response.rect.center().y),
		egui::Vec2::splat(16.0),
	);
	ui.painter().rect(
		mark,
		4,
		if *value { colors.accent } else { colors.base },
		egui::Stroke::new(1.0, colors.border),
		egui::StrokeKind::Inside,
	);
	if *value {
		icons::paint(
			ui.painter(),
			icons::Icon::Check,
			mark.shrink(2.5),
			colors.text_strong,
		);
	}
	response
}

pub(super) fn row(ui: &mut egui::Ui, label: &str, enabled: bool, danger: bool) -> egui::Response {
	let colors = design::palette(ui);
	let label = crate::i18n::translate_if_key(label);
	ui.add_enabled(
		enabled,
		egui::Button::new(())
			.left_text(design::medium(ui, label, 13.5).color(if danger {
				colors.danger
			} else {
				colors.text
			}))
			.min_size(egui::vec2(ui.available_width(), 26.0))
			.frame_when_inactive(false)
			.corner_radius(design::RADIUS_CONTROL),
	)
}

/// Offline debug command: exercise the real selector, submit button and permission gate.
#[cfg(all(debug_assertions, feature = "demo"))]
pub(super) fn debug_creation(mut state: State) {
	fn locate(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
		match shape {
			egui::Shape::Text(text) if text.galley.job.text == label => {
				Some(text.galley.rect.translate(text.pos.to_vec2()).center())
			}
			egui::Shape::Vec(shapes) => shapes.iter().rev().find_map(|s| locate(s, label)),
			_ => None,
		}
	}
	let ctx = egui::Context::default();
	design::apply(&ctx);
	assert!(state.demo);
	let channel = state
		.channels
		.iter()
		.find(|c| state.can_manage_channel(c.id))
		.unwrap()
		.id;
	let guild = state.channel(channel).unwrap().guild;
	let mut menu = ChannelMenu::default();
	menu.preview_creation(channel, state.generation);
	let mut commands = Vec::new();
	let mut frame = |menu: &mut ChannelMenu, state: &mut State, events, label| {
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(760.0, 760.0),
				)),
				events,
				..Default::default()
			},
			|ui| {
				menu.show(
					ui.ctx(),
					state,
					guild,
					&mut crate::avatars::Avatars::default(),
					&mut commands,
				);
			},
		);
		let position = output
			.shapes
			.iter()
			.rev()
			.find_map(|s| locate(&s.shape, label));
		output.drop_without_applying_deltas();
		position
	};
	let pointer = |pos, pressed| {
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
	frame(&mut menu, &mut state, vec![], "Announcement");
	let choice = frame(&mut menu, &mut state, vec![], "Announcement").unwrap();
	for pressed in [true, false] {
		frame(
			&mut menu,
			&mut state,
			pointer(choice, pressed),
			"Announcement",
		);
	}
	assert_eq!(
		menu.dialog.as_ref().unwrap().create_kind,
		CreateKind::Announcement
	);
	menu.dialog.as_mut().unwrap().draft.name = "announcements".into();
	let permissions = state.permissions.clone();
	let metadata = state.permissions.guilds.get_mut(&guild.unwrap()).unwrap();
	metadata.owner = Some(Id(u64::MAX));
	for role in metadata.roles.as_mut().unwrap() {
		role.bits &= !(model::permissions::MANAGE_CHANNELS | model::permissions::ADMINISTRATOR);
	}
	state.permissions.clear_cache();
	assert!(state.can_view(channel) && !state.can_manage_channel(channel));
	assert!(
		state
			.request_channel_action(
				channel,
				Action::Create {
					name: "announcements".into(),
					kind: CreateKind::Announcement,
					parent: model::Patch::Absent,
					overwrites: vec![],
				}
			)
			.is_none()
	);
	frame(&mut menu, &mut state, vec![], "Create channel");
	let submit = frame(&mut menu, &mut state, vec![], "Create channel").unwrap();
	for pressed in [true, false] {
		frame(
			&mut menu,
			&mut state,
			pointer(submit, pressed),
			"Create channel",
		);
	}
	assert!(!menu.dialog.as_ref().unwrap().submitted);
	state.permissions = permissions;
	state.clear_channel_action_result(channel);
	frame(&mut menu, &mut state, vec![], "Create channel");
	let submit = frame(&mut menu, &mut state, vec![], "Create channel").unwrap();
	for pressed in [true, false] {
		frame(
			&mut menu,
			&mut state,
			pointer(submit, pressed),
			"Create channel",
		);
	}
	assert!(menu.dialog.as_ref().unwrap().submitted);
	assert!(matches!(commands.as_slice(), [Command::ChannelAction {
		action: Action::Create { name, kind: CreateKind::Announcement, .. }, ..
	}] if name == "announcements"));
}

#[cfg(test)]
mod tests {
	use super::*;
	use egui::{Event, Modifiers, PointerButton, Pos2, Rect};
	use model::ChannelPreferences;

	fn labels(shape: &egui::Shape, output: &mut Vec<(String, Rect)>) {
		match shape {
			egui::Shape::Text(text) => output.push((
				text.galley.job.text.clone(),
				text.galley.rect.translate(text.pos.to_vec2()),
			)),
			egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| labels(s, output)),
			_ => {}
		}
	}
	fn pointer(pos: Pos2, button: PointerButton, pressed: bool) -> Vec<Event> {
		vec![
			Event::PointerMoved(pos),
			Event::PointerButton {
				pos,
				button,
				pressed,
				modifiers: Modifiers::NONE,
			},
		]
	}
	struct Harness {
		state: State,
		menu: ChannelMenu,
		prefs: ChannelPreferences,
		commands: Vec<Command>,
		copied: Vec<String>,
		allow_radios: Vec<(String, Rect)>,
		width: f32,
	}
	impl Harness {
		fn frame(
			&mut self,
			ctx: &egui::Context,
			events: Vec<Event>,
		) -> (egui::Response, Vec<(String, Rect)>) {
			let mut row = None;
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(Rect::from_min_size(
						Pos2::ZERO,
						egui::vec2(self.width, 760.0),
					)),
					events,
					..Default::default()
				},
				|ui| {
					let response = ui.button("#getting-started");
					self.menu.context(
						&response,
						&self.state,
						self.state.channel(Id(20)).unwrap(),
						ShortcutView::new(&self.prefs, true),
					);
					row = Some(response);
					self.menu.show(
						ui.ctx(),
						&mut self.state,
						Some(Id(10)),
						&mut crate::avatars::Avatars::default(),
						&mut self.commands,
					);
				},
			);
			let mut text = vec![];
			for shape in &output.shapes {
				labels(&shape.shape, &mut text);
			}
			self.allow_radios.clear();
			let allow_prefix = format!(
				"{} ",
				crate::i18n::translate("channel-permissions-add-allow")
			);
			if let Some(update) = &output.platform_output.accesskit_update {
				for (_, node) in &update.nodes {
					if node.role() == egui::Role::RadioButton
						&& let Some(label) = node.label()
						&& label.starts_with(&allow_prefix)
						&& let Some(bounds) = node.bounds()
					{
						self.allow_radios.push((
							label.to_owned(),
							Rect::from_min_max(
								Pos2::new(bounds.x0 as f32, bounds.y0 as f32),
								Pos2::new(bounds.x1 as f32, bounds.y1 as f32),
							),
						));
					}
				}
			}
			for command in &output.platform_output.commands {
				if let egui::OutputCommand::CopyText(value) = command {
					self.copied.push(value.clone());
				}
			}
			output.drop_without_applying_deltas();
			(row.unwrap(), text)
		}
		fn click(&mut self, ctx: &egui::Context, pos: Pos2, button: PointerButton) {
			for pressed in [true, false] {
				self.frame(ctx, pointer(pos, button, pressed));
			}
		}
	}
	#[test]
	fn gear_opens_each_eligible_row_without_activating_it_or_dispatching_a_write() {
		for id in [Id(20), Id(25), Id(26)] {
			let ctx = egui::Context::default();
			let mut state = test_support::chat_demo_state();
			let mut permissions = test_support::permission_snapshot(&state);
			for guild in &mut permissions.guilds {
				guild.owner = state.user.as_ref().map(|user| user.id);
			}
			state.permissions.replace(permissions).unwrap();
			let channel = state.channel(id).unwrap().clone();
			let mut menu = ChannelMenu::default();
			let mut activated = false;
			let mut frame = |events| {
				let mut rect = Rect::NOTHING;
				ctx.run_ui(
					egui::RawInput {
						events,
						..Default::default()
					},
					|ui| {
						let (row, response) =
							ui.allocate_exact_size(egui::vec2(190.0, 34.0), egui::Sense::click());
						menu.row_settings(ui, &state, &channel, row, response.id);
						activated |= response.clicked();
						rect = row;
					},
				)
				.drop_without_applying_deltas();
				rect
			};
			let rect = frame(vec![]);
			let gear = rect.right_center() - egui::vec2(16.0, 0.0);
			for pressed in [true, false] {
				frame(pointer(gear, PointerButton::Primary, pressed));
			}
			assert!(!activated);
			assert!(
				matches!(menu.requested, Some((target, Intent::Dialog(Kind::Edit))) if target == id)
			);
			let mut commands = Vec::new();
			ctx.run_ui(egui::RawInput::default(), |ui| {
				menu.show(
					ui.ctx(),
					&mut state,
					channel.guild,
					&mut crate::avatars::Avatars::default(),
					&mut commands,
				);
			})
			.drop_without_applying_deltas();
			assert!(menu.is_open());
			assert!(matches!(
				commands.as_slice(),
				[Command::ChannelAction {
					action: Action::Load,
					..
				}]
			));
		}
	}

	#[test]
	fn queued_settings_open_rechecks_permission_and_conversation_scope() {
		for revoke in [false, true] {
			let ctx = egui::Context::default();
			let mut state = test_support::chat_demo_state();
			let mut permissions = test_support::permission_snapshot(&state);
			for guild in &mut permissions.guilds {
				guild.owner = state.user.as_ref().map(|user| user.id);
			}
			state.permissions.replace(permissions).unwrap();
			let mut menu = ChannelMenu::default();
			menu.settings_requested(&state, Id(20));
			assert!(menu.requested.is_some());
			if revoke {
				state.permissions.replace(Default::default()).unwrap();
			}
			let mut commands = Vec::new();
			ctx.run_ui(egui::RawInput::default(), |ui| {
				menu.show(
					ui.ctx(),
					&mut state,
					revoke.then_some(Id(10)),
					&mut crate::avatars::Avatars::default(),
					&mut commands,
				);
			})
			.drop_without_applying_deltas();
			assert!(!menu.is_open());
			assert!(commands.is_empty());
		}
	}

	#[test]
	fn leaving_channel_settings_retires_its_inflight_read() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut state = test_support::chat_demo_state();
		let mut permissions = test_support::permission_snapshot(&state);
		for guild in &mut permissions.guilds {
			guild.owner = state.user.as_ref().map(|user| user.id);
		}
		state.permissions.replace(permissions).unwrap();
		let mut h = Harness {
			state,
			menu: ChannelMenu::default(),
			prefs: Default::default(),
			commands: vec![],
			copied: vec![],
			allow_radios: vec![],
			width: 1000.0,
		};
		h.menu.generation = h.state.generation;
		h.menu.requested = Some((Id(20), Intent::Dialog(Kind::Edit)));
		h.frame(&ctx, vec![]);
		let key =
			client_core::server_admin::ReadKey::of(h.commands.last().unwrap(), h.state.generation)
				.unwrap();
		assert!(h.menu.is_open() && h.state.admin_read_scopes().contains(key));
		let output = ctx.run_ui(egui::RawInput::default(), |ui| {
			h.menu.show(
				ui.ctx(),
				&mut h.state,
				None,
				&mut crate::avatars::Avatars::default(),
				&mut h.commands,
			);
		});
		output.drop_without_applying_deltas();
		assert!(!h.menu.is_open() && !h.state.channel_action_pending());
		assert!(!h.state.admin_read_scopes().contains(key));
	}
	#[test]
	fn voice_and_stage_overviews_edit_message_controls_without_a_topic() {
		fn frame(
			ctx: &egui::Context,
			dialog: &mut Dialog,
			state: &State,
			channel: &Channel,
			events: Vec<Event>,
		) -> Vec<(String, Rect)> {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 1000.0))),
					events,
					..Default::default()
				},
				|ui| dialog.overview(ui, state, Some(channel)),
			);
			let mut text = vec![];
			for shape in &output.shapes {
				labels(&shape.shape, &mut text);
			}
			output.drop_without_applying_deltas();
			text
		}
		for kind in [2, 13] {
			let ctx = egui::Context::default();
			design::apply(&ctx);
			let state = test_support::chat_demo_state();
			let mut channel = state.channel(Id(20)).unwrap().clone();
			channel.kind = kind;
			let before = Edit {
				name: "Voice".into(),
				voice: Some(Box::new(client_core::channel_actions::VoiceEdit {
					bitrate: 64000,
					user_limit: 0,
					region: None,
					video_quality: 1,
					regions: vec![],
				})),
				..Default::default()
			};
			let mut dialog = Dialog {
				channel: channel.id,
				guild: Id(10),
				kind: Kind::Edit,
				create_kind: CreateKind::Text,
				create_parent: model::Patch::Absent,
				private_channel: false,
				private_roles: Default::default(),
				private_members: Default::default(),
				private_query: String::new(),
				draft: before.clone(),
				before,
				loaded: true,
				submitted: false,
				page: Page::Overview,
				invites: crate::server_invites::InvitesUi::for_channel(channel.id),
				invites_opened: false,
				integrations: crate::server_integrations::IntegrationsUi::for_channel(channel.id),
				integrations_opened: false,
				discard: false,
				permissions: Default::default(),
				forum: Default::default(),
			};
			let text = frame(&ctx, &mut dialog, &state, &channel, vec![]);
			assert!(
				!text
					.iter()
					.any(|(text, _)| text == &crate::i18n::translate("channel-menu-overview-topic"))
			);
			assert!(
				text.iter()
					.any(|(text, _)| text
						== &crate::i18n::translate("channel-menu-overview-slowmode"))
			);
			let switch = text
				.iter()
				.find(|(text, _)| {
					text == &crate::i18n::translate("channel-menu-overview-age-restricted-channel")
				})
				.unwrap()
				.1
				.center();
			for pressed in [true, false] {
				frame(
					&ctx,
					&mut dialog,
					&state,
					&channel,
					pointer(switch, PointerButton::Primary, pressed),
				);
			}
			assert!(dialog.draft.nsfw);
			let text = frame(&ctx, &mut dialog, &state, &channel, vec![]);
			let combo = text
				.iter()
				.find(|(text, _)| text == &crate::i18n::translate("forum-settings-module-off"))
				.unwrap()
				.1
				.center();
			for pressed in [true, false] {
				frame(
					&ctx,
					&mut dialog,
					&state,
					&channel,
					pointer(combo, PointerButton::Primary, pressed),
				);
			}
			let text = frame(&ctx, &mut dialog, &state, &channel, vec![]);
			let step = text
				.iter()
				.find(|(text, _)| {
					text == &crate::i18n::translate("forum-settings-module-10-seconds")
				})
				.unwrap()
				.1
				.center();
			for pressed in [true, false] {
				frame(
					&ctx,
					&mut dialog,
					&state,
					&channel,
					pointer(step, PointerButton::Primary, pressed),
				);
			}
			assert_eq!(dialog.draft.slowmode, 10);
			assert!(dialog.draft.topic.is_empty());
			assert!(
				Action::Edit {
					before: dialog.before,
					after: dialog.draft
				}
				.valid()
			);
		}
	}
	#[test]
	fn channel_integrations_load_and_create_in_the_selected_channel() {
		use model::server_integrations::{Action as IntegrationAction, Snapshot};
		for (width, light) in [(1120.0, false), (720.0, true)] {
			let ctx = egui::Context::default();
			design::apply(&ctx);
			if light {
				ctx.set_visuals(egui::Visuals::light());
			}
			let mut state = test_support::chat_demo_state();
			let mut permissions = test_support::permission_snapshot(&state);
			for guild in &mut permissions.guilds {
				guild.owner = state.user.as_ref().map(|u| u.id);
			}
			state.permissions.replace(permissions).unwrap();
			let mut h = Harness {
				state,
				menu: ChannelMenu::default(),
				prefs: Default::default(),
				commands: vec![],
				copied: vec![],
				allow_radios: vec![],
				width,
			};
			h.menu.generation = h.state.generation;
			h.menu.requested = Some((Id(20), Intent::Dialog(Kind::Edit)));
			h.frame(&ctx, vec![]);
			let Command::ChannelAction {
				guild,
				channel,
				request,
				..
			} = h.commands.pop().unwrap()
			else {
				panic!()
			};
			h.state.apply(client_core::Envelope {
				generation: h.state.generation,
				event: client_core::Event::ChannelAction(
					client_core::channel_actions::Event::Finished {
						guild,
						channel,
						request,
						result: Ok(client_core::channel_actions::Outcome::Details(Edit {
							name: "getting-started".into(),
							..Default::default()
						})),
					},
				),
			});
			let (_, text) = h.frame(&ctx, vec![]);
			let nav = text.iter().find(|(s, _)| s == "Integrations").unwrap().1;
			assert!(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 760.0)).contains_rect(nav));
			h.click(&ctx, nav.center(), PointerButton::Primary);
			h.frame(&ctx, vec![]);
			let Command::ServerAdmin {
				request, action, ..
			} = h.commands.pop().unwrap()
			else {
				panic!()
			};
			assert!(matches!(
				*action,
				model::server_admin::Action::Integrations(IntegrationAction::Load {
					channel: Some(Id(20)),
					integrations: false,
					webhooks: true
				})
			));
			h.state.apply(client_core::Envelope {
				generation: h.state.generation,
				event: client_core::Event::ServerAdmin(client_core::server_admin::Event {
					guild,
					request,
					result: Ok(model::server_admin::Result::Integrations(Snapshot {
						guild,
						channel: Some(channel),
						integrations: None,
						webhooks: Some(vec![]),
					})),
				}),
			});
			h.frame(&ctx, vec![]);
			let (_, text) = h.frame(&ctx, vec![]);
			h.click(
				&ctx,
				text.iter()
					.find(|(s, _)| s == "Webhooks")
					.unwrap()
					.1
					.center(),
				PointerButton::Primary,
			);
			let (_, text) = h.frame(&ctx, vec![]);
			assert!(
				text.iter().any(|(s, _)| s == "No webhooks yet."),
				"width {width}: {text:?}"
			);
			h.click(
				&ctx,
				text.iter()
					.find(|(s, _)| {
						s == &crate::i18n::translate("server-integrations-show-create-webhook")
					})
					.unwrap()
					.1
					.center(),
				PointerButton::Primary,
			);
			if width < 850.0 {
				h.frame(
					&ctx,
					vec![
						Event::PointerMoved(egui::pos2(width / 2.0, 500.0)),
						Event::MouseWheel {
							phase: egui::TouchPhase::Move,
							source: egui::MouseWheelSource::Unknown,
							unit: egui::MouseWheelUnit::Point,
							delta: egui::vec2(0.0, -260.0),
							modifiers: Modifiers::NONE,
						},
					],
				);
			}
			let (_, text) = h.frame(&ctx, vec![]);
			let save = text
				.iter()
				.find(|(s, _)| s == &crate::i18n::translate("profile-edit-show-save-changes"))
				.unwrap()
				.1;
			assert!(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 760.0)).contains_rect(save));
			h.click(&ctx, save.center(), PointerButton::Primary);
			assert!(h.commands.iter().any(|c| matches!(c, Command::ServerAdmin { action, .. } if matches!(action.as_ref(), model::server_admin::Action::Integrations(IntegrationAction::CreateWebhook { scope: Some(Id(20)), channel: Id(20), .. })))), "width {width}; commands {}; text {text:?}; error {:?}", h.commands.len(), h.state.server_admin.error);
		}
	}

	#[test]
	fn settings_pages_keep_one_modal_size_and_align_permission_toggles() {
		use model::server_integrations::Snapshot;
		for width in [1280.0, 1120.0, 760.0, 640.0] {
			let ctx = egui::Context::default();
			ctx.enable_accesskit();
			design::apply(&ctx);
			let mut state = test_support::chat_demo_state();
			let mut permissions = test_support::permission_snapshot(&state);
			for guild in &mut permissions.guilds {
				guild.owner = state.user.as_ref().map(|u| u.id);
			}
			state.permissions.replace(permissions).unwrap();
			let mut h = Harness {
				state,
				menu: ChannelMenu::default(),
				prefs: Default::default(),
				commands: vec![],
				copied: vec![],
				allow_radios: vec![],
				width,
			};
			h.menu.generation = h.state.generation;
			h.menu.requested = Some((Id(20), Intent::Dialog(Kind::Edit)));
			h.frame(&ctx, vec![]);
			let Command::ChannelAction {
				guild,
				channel,
				request,
				..
			} = h.commands.pop().unwrap()
			else {
				panic!()
			};
			h.state.apply(client_core::Envelope {
				generation: h.state.generation,
				event: client_core::Event::ChannelAction(
					client_core::channel_actions::Event::Finished {
						guild,
						channel,
						request,
						result: Ok(client_core::channel_actions::Outcome::Details(Edit {
							name: "getting-started".into(),
							..Default::default()
						})),
					},
				),
			});
			let area = egui::Id::unique(("channel-settings", h.state.generation));
			let delete_label = crate::i18n::translate("channel-menu-navigation-delete-channel");
			let measure = |h: &mut Harness| {
				for _ in 0..3 {
					h.frame(&ctx, vec![]);
				}
				let (_, text) = h.frame(&ctx, vec![]);
				let rect = ctx.memory(|memory| memory.area_rect(area)).unwrap();
				let delete = text
					.iter()
					.find(|(s, _)| *s == delete_label)
					.unwrap_or_else(|| panic!("width {width}: no Delete Channel in {text:?}"))
					.1;
				(rect, delete, text)
			};
			let (overview, delete, _) = measure(&mut h);
			let mut sizes = vec![("Overview", overview, delete)];
			for page in ["Permissions", "Integrations"] {
				let (_, text) = h.frame(&ctx, vec![]);
				let tab = text.iter().find(|(s, _)| s == page).unwrap().1;
				h.click(&ctx, tab.center(), PointerButton::Primary);
				if page == "Integrations"
					&& let Some(Command::ServerAdmin { request, .. }) = h.commands.pop()
				{
					h.state.apply(client_core::Envelope {
						generation: h.state.generation,
						event: client_core::Event::ServerAdmin(client_core::server_admin::Event {
							guild,
							request,
							result: Ok(model::server_admin::Result::Integrations(Snapshot {
								guild,
								channel: Some(channel),
								integrations: None,
								webhooks: Some(vec![]),
							})),
						}),
					});
				}
				let (rect, delete, _) = measure(&mut h);
				if page == "Permissions" {
					let toggles = |radios: &[(String, Rect)]| {
						radios.iter().map(|(_, r)| r.right()).collect::<Vec<f32>>()
					};
					let mut rights = toggles(&h.allow_radios);
					// Scroll the page so rows further down the list are measured too.
					for _ in 0..4 {
						let _ = h.frame(
							&ctx,
							vec![
								Event::PointerMoved(rect.center()),
								Event::MouseWheel {
									phase: egui::TouchPhase::Move,
									source: egui::MouseWheelSource::Unknown,
									unit: egui::MouseWheelUnit::Point,
									delta: egui::vec2(0.0, -300.0),
									modifiers: Modifiers::NONE,
								},
							],
						);
						rights.extend(toggles(&h.allow_radios));
					}
					assert!(rights.len() > 6, "width {width}: {rights:?}");
					assert!(
						rights.iter().all(|x| (x - rights[0]).abs() < 0.5),
						"width {width}: toggles drift {rights:?}"
					);
					assert!(rights[0] < rect.right(), "width {width}: toggles outside");
				}
				sizes.push((page, rect, delete));
			}
			let (_, first, first_delete) = sizes[0];
			for (page, rect, delete) in &sizes {
				assert!(
					(rect.size() - first.size()).length() < 0.5,
					"width {width}: {page} {rect:?} != Overview {first:?}"
				);
				// The page list stays put; only the page body changes.
				assert!(
					(delete.min - first_delete.min).length() < 0.5,
					"width {width}: {page} moved Delete Channel {delete:?} != {first_delete:?}"
				);
			}

			// An edit raises the unsaved-changes bar without resizing the layer; Reset drops it.
			let careful =
				crate::i18n::translate("design-save-bar-careful-you-have-unsaved-changes");
			let reset = crate::i18n::translate("design-save-bar-reset");
			let save = crate::i18n::translate("design-save-bar-save-changes");
			let has = |text: &[(String, Rect)], label: &str| {
				text.iter().find(|(s, _)| s == label).map(|(_, rect)| *rect)
			};
			let (_, _, text) = measure(&mut h);
			assert!(
				has(&text, &careful).is_none(),
				"width {width}: clean draft shows the bar"
			);
			h.menu.dialog.as_mut().unwrap().draft.name.push_str("-x");
			let (rect, _, text) = measure(&mut h);
			assert!((rect.size() - first.size()).length() < 0.5);
			let bar = has(&text, &careful).expect("unsaved changes bar");
			assert!(
				rect.contains_rect(bar),
				"width {width}: bar outside {bar:?}"
			);
			h.click(
				&ctx,
				has(&text, &reset).unwrap().center(),
				PointerButton::Primary,
			);
			let (_, _, text) = measure(&mut h);
			let dialog = h.menu.dialog.as_ref().unwrap();
			assert_eq!(dialog.draft, dialog.before);
			assert!(
				has(&text, &careful).is_none(),
				"width {width}: reset kept the bar"
			);

			// Save submits the draft and keeps the settings open on the saved baseline.
			h.menu.dialog.as_mut().unwrap().draft.name = "renamed".into();
			let (_, _, text) = measure(&mut h);
			h.click(
				&ctx,
				has(&text, &save).unwrap().center(),
				PointerButton::Primary,
			);
			let Some(Command::ChannelAction {
				request,
				action: Action::Edit { after, .. },
				..
			}) = h.commands.pop()
			else {
				panic!("width {width}: save must issue an edit")
			};
			assert_eq!(after.name, "renamed");
			h.state.apply(client_core::Envelope {
				generation: h.state.generation,
				event: client_core::Event::ChannelAction(
					client_core::channel_actions::Event::Finished {
						guild,
						channel,
						request,
						result: Ok(client_core::channel_actions::Outcome::Channel {
							channel: Box::new(model::Channel {
								name: "renamed".into(),
								..h.state.channel(channel).unwrap().clone()
							}),
							permissions: None,
						}),
					},
				),
			});
			h.frame(&ctx, vec![]);
			// The service echo can retire the cached snapshot; the layer then reloads it.
			if let Some(Command::ChannelAction {
				request,
				action: Action::Load,
				..
			}) = h.commands.pop()
			{
				h.state.apply(client_core::Envelope {
					generation: h.state.generation,
					event: client_core::Event::ChannelAction(
						client_core::channel_actions::Event::Finished {
							guild,
							channel,
							request,
							result: Ok(client_core::channel_actions::Outcome::Details(after)),
						},
					),
				});
			}
			let (_, _, text) = measure(&mut h);
			assert!(h.state.channel_action_status(channel).is_none());
			let dialog = h
				.menu
				.dialog
				.as_ref()
				.expect("settings stay open after saving");
			assert!(dialog.loaded && dialog.draft == dialog.before && !dialog.submitted);
			assert!(
				has(&text, &careful).is_none(),
				"width {width}: saved draft kept the bar"
			);

			// Closing with unsaved edits asks first.
			h.menu.dialog.as_mut().unwrap().draft.name.push_str("-y");
			h.frame(
				&ctx,
				vec![Event::Key {
					key: egui::Key::Escape,
					physical_key: None,
					pressed: true,
					repeat: false,
					modifiers: Modifiers::NONE,
				}],
			);
			let (_, _, text) = measure(&mut h);
			assert!(h.menu.dialog.as_ref().is_some_and(|d| d.discard));
			assert!(
				has(
					&text,
					&crate::i18n::translate("channel-menu-discard-message")
				)
				.is_some()
			);
		}
	}

	#[test]
	fn create_channel_selects_type_before_submitting() {
		for (kind, label, width, light) in [
			(CreateKind::Text, "Text", 1120.0, false),
			(CreateKind::Voice, "Voice", 760.0, true),
			(CreateKind::Forum, "Forum", 320.0, false),
		] {
			let ctx = egui::Context::default();
			design::apply(&ctx);
			ctx.set_visuals(if light {
				egui::Visuals::light()
			} else {
				egui::Visuals::dark()
			});
			let mut state = test_support::chat_demo_state();
			state
				.channels
				.iter_mut()
				.find(|c| c.id == Id(20))
				.unwrap()
				.kind = 4;
			let mut permissions = test_support::permission_snapshot(&state);
			for guild in &mut permissions.guilds {
				guild.owner = state.user.as_ref().map(|u| u.id);
			}
			state.permissions.replace(permissions).unwrap();
			let mut h = Harness {
				state,
				menu: ChannelMenu::default(),
				prefs: Default::default(),
				commands: vec![],
				copied: vec![],
				allow_radios: vec![],
				width,
			};
			let (row, _) = h.frame(&ctx, vec![]);
			h.click(&ctx, row.rect.center(), PointerButton::Secondary);
			let (_, text) = h.frame(&ctx, vec![]);
			h.click(
				&ctx,
				text.iter()
					.find(|(s, _)| s == "Create channel")
					.unwrap()
					.1
					.center(),
				PointerButton::Primary,
			);
			let (_, text) = h.frame(&ctx, vec![]);
			assert!(text.iter().any(|(s, _)| s == "Channel name"));
			assert!(!text.iter().any(|(s, _)| s == "Category name"));
			let viewport = Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 760.0));
			for choice in ["Text", "Voice", "Forum"] {
				assert!(viewport.contains_rect(text.iter().find(|(s, _)| s == choice).unwrap().1));
			}
			h.click(
				&ctx,
				text.iter().find(|(s, _)| s == label).unwrap().1.center(),
				PointerButton::Primary,
			);
			assert_eq!(h.menu.dialog.as_ref().unwrap().create_kind, kind);
			assert!(h.commands.is_empty());
			h.menu.dialog.as_mut().unwrap().draft.name = "new-space".into();
			let (_, text) = h.frame(&ctx, vec![]);
			let submit = text
				.iter()
				.rev()
				.find(|(s, _)| s == "Create channel")
				.unwrap()
				.1;
			assert!(viewport.contains_rect(submit));
			h.click(&ctx, submit.center(), PointerButton::Primary);
			assert!(matches!(h.commands.as_slice(), [Command::ChannelAction {
				action: Action::Create { name, kind: sent, .. }, ..
			}] if name == "new-space" && *sent == kind));
		}
	}

	#[test]
	fn category_and_channel_permissions_load_edit_and_submit_a_preserved_snapshot() {
		use client_core::channel_actions::{Event as ChannelEvent, Outcome};
		use model::permissions as p;
		for (kind, width) in [(4, 1120.0), (0, 720.0), (2, 1120.0)] {
			let ctx = egui::Context::default();
			ctx.enable_accesskit();
			design::apply(&ctx);
			let mut state = test_support::chat_demo_state();
			state
				.channels
				.iter_mut()
				.find(|c| c.id == Id(20))
				.unwrap()
				.kind = kind;
			let mut permissions = test_support::permission_snapshot(&state);
			for guild in &mut permissions.guilds {
				guild.owner = state.user.as_ref().map(|u| u.id);
			}
			state.permissions.replace(permissions).unwrap();
			let mut h = Harness {
				state,
				menu: ChannelMenu::default(),
				prefs: Default::default(),
				commands: vec![],
				copied: vec![],
				allow_radios: vec![],
				width,
			};
			let (row, _) = h.frame(&ctx, vec![]);
			h.click(&ctx, row.rect.center(), PointerButton::Secondary);
			let (_, text) = h.frame(&ctx, vec![]);
			let label = if kind == 4 {
				"Edit category"
			} else {
				"Edit channel"
			};
			h.click(
				&ctx,
				text.iter().find(|(s, _)| s == label).unwrap().1.center(),
				PointerButton::Primary,
			);
			let Command::ChannelAction {
				guild,
				channel,
				request,
				action: Action::Load,
			} = h.commands.pop().unwrap()
			else {
				panic!("open must load fresh settings")
			};
			let preserved = p::Overwrite {
				id: Id(88),
				kind: 1,
				allow: 1 << 90,
				deny: p::SEND_MESSAGES,
			};
			let before = Edit {
				name: "information".into(),
				overwrites: vec![preserved],
				..Default::default()
			};
			h.state.apply(client_core::Envelope {
				generation: h.state.generation,
				event: client_core::Event::ChannelAction(ChannelEvent::Finished {
					guild,
					channel,
					request,
					result: Ok(Outcome::Details(before.clone())),
				}),
			});
			let (_, text) = h.frame(&ctx, vec![]);
			h.click(
				&ctx,
				text.iter()
					.find(|(s, _)| s == "Permissions")
					.unwrap()
					.1
					.center(),
				PointerButton::Primary,
			);
			let (_, text) = h.frame(&ctx, vec![]);
			let private = if kind == 4 {
				"Private Category"
			} else {
				"Private Channel"
			};
			let rect = text.iter().find(|(s, _)| s == private).unwrap().1;
			assert!(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 760.0)).contains_rect(rect));
			h.click(&ctx, rect.center(), PointerButton::Primary);
			let (_, text) = h.frame(&ctx, vec![]);
			h.click(
				&ctx,
				text.iter()
					.find(|(s, _)| s == "Member 88")
					.unwrap()
					.1
					.center(),
				PointerButton::Primary,
			);
			let _ = h.frame(
				&ctx,
				vec![
					Event::PointerMoved(egui::pos2(width / 2.0, 420.0)),
					Event::MouseWheel {
						phase: egui::TouchPhase::Move,
						source: egui::MouseWheelSource::Unknown,
						unit: egui::MouseWheelUnit::Point,
						delta: egui::vec2(0.0, -240.0),
						modifiers: Modifiers::NONE,
					},
				],
			);
			let _ = h.frame(&ctx, vec![]);
			let allow = h
				.allow_radios
				.iter()
				.find(|(label, _)| label.contains("View Channel"))
				.unwrap()
				.1
				.center();
			h.click(&ctx, allow, PointerButton::Primary);
			let (_, text) = h.frame(&ctx, vec![]);
			let save = text
				.iter()
				.find(|(s, _)| s == &crate::i18n::translate("design-save-bar-save-changes"))
				.unwrap()
				.1;
			assert!(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 760.0)).contains_rect(save));
			h.click(&ctx, save.center(), PointerButton::Primary);
			let Command::ChannelAction {
				action: Action::Edit {
					before: sent_before,
					after,
				},
				..
			} = h.commands.pop().unwrap()
			else {
				panic!("save must issue an edit")
			};
			assert_eq!(sent_before, before);
			assert!(
				after.overwrites.contains(&p::Overwrite {
					allow: preserved.allow | p::VIEW_CHANNEL,
					..preserved
				}),
				"kind={kind} width={width} allow_pos={allow:?} after={:?} preserved={preserved:?} radios={:?}",
				after.overwrites,
				h.allow_radios,
			);
			assert!(
				after.overwrites.iter().any(|o| o.id == guild
					&& o.kind == 0 && o.deny & p::VIEW_CHANNEL != 0
					&& o.allow & p::VIEW_CHANNEL == 0)
			);
			assert_eq!(after.name, before.name);
			assert!(h.commands.is_empty());
		}
	}

	#[test]
	fn account_favorite_tooltip_uses_the_selected_language() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		ctx.all_styles_mut(|style| {
			style.interaction.tooltip_delay = 0.0;
			style.interaction.show_tooltips_only_when_still = false;
		});
		crate::i18n::set_current(crate::i18n::Language::Czech);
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
						overrides_known: true,
						..Default::default()
					}],
					replace: false,
				},
			),
		});
		assert!(state.personal_channel_controls_available(Id(10)));
		let mut h = Harness {
			state,
			menu: ChannelMenu::default(),
			prefs: Default::default(),
			commands: vec![],
			copied: vec![],
			allow_radios: vec![],
			width: 1000.0,
		};
		let (source, _) = h.frame(&ctx, vec![]);
		h.click(&ctx, source.rect.center(), PointerButton::Secondary);
		let (_, labels) = h.frame(&ctx, vec![]);
		let favorite = crate::i18n::translate("channel-menu-context-add-to-favorites");
		let position = labels
			.iter()
			.find(|(label, _)| label == &favorite)
			.expect("favorite action")
			.1
			.center();
		let expected = crate::i18n::translate("channel-favorites-synced-description");
		assert!(!expected.starts_with("Unknown localization key:"));
		let mut found = false;
		let mut last = Vec::new();
		for index in 0..8 {
			let events = if index == 0 {
				vec![Event::PointerMoved(position)]
			} else {
				vec![]
			};
			let (_, labels) = h.frame(&ctx, events);
			found |= labels.iter().any(|(label, _)| label == &expected);
			last = labels;
		}
		assert!(
			found,
			"account favorite tooltip must be localized and rendered: expected {expected:?}, pointer {position:?}, labels {last:?}"
		);
		assert!(h.commands.is_empty());
		assert!(h.menu.shortcut_requested.is_none());
		crate::i18n::set_current(crate::i18n::Language::English);
	}

	#[test]
	fn device_favorite_removal_has_a_separate_local_intent() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut h = Harness {
			state: test_support::chat_demo_state(),
			menu: ChannelMenu::default(),
			prefs: ChannelPreferences {
				favorites: vec![Id(20)],
				..Default::default()
			},
			commands: vec![],
			copied: vec![],
			allow_radios: vec![],
			width: 320.0,
		};
		let (source, _) = h.frame(&ctx, vec![]);
		h.click(&ctx, source.rect.center(), PointerButton::Secondary);
		let (_, text) = h.frame(&ctx, vec![]);
		assert!(text.iter().any(|(label, _)| label == "Add to favorites"));
		let remove = text
			.iter()
			.find(|(label, _)| label == "Remove from device favorites")
			.unwrap()
			.1;
		h.click(&ctx, remove.center(), PointerButton::Primary);
		assert_eq!(
			h.menu.device_shortcut_requested,
			Some(crate::shortcuts::Intent {
				channel: Id(20),
				kind: Shortcut::Favorite,
				on: false
			})
		);
		assert_eq!(h.menu.shortcut_requested, None);
		assert!(h.commands.is_empty());
	}

	#[test]
	fn context_menu_keyboard_mouse_permissions_and_delete_confirmation() {
		for light in [false, true] {
			for action in [
				"Add to favorites",
				"Copy channel ID",
				"Invite to channel",
				"Delete channel",
			] {
				let ctx = egui::Context::default();
				design::apply(&ctx);
				ctx.set_visuals(if light {
					egui::Visuals::light()
				} else {
					egui::Visuals::dark()
				});
				let mut state = test_support::chat_demo_state();
				let mut permissions = test_support::permission_snapshot(&state);
				for guild in &mut permissions.guilds {
					guild.owner = state.user.as_ref().map(|u| u.id);
				}
				state.permissions.replace(permissions).unwrap();
				let mut h = Harness {
					state,
					menu: ChannelMenu::default(),
					prefs: ChannelPreferences::default(),
					commands: vec![],
					copied: vec![],
					allow_radios: vec![],
					width: 320.0,
				};
				let (row, _) = h.frame(&ctx, vec![]);
				if light {
					row.request_focus();
					h.frame(
						&ctx,
						vec![Event::Key {
							key: egui::Key::F10,
							physical_key: None,
							pressed: true,
							repeat: false,
							modifiers: Modifiers::SHIFT,
						}],
					);
				} else {
					h.click(&ctx, row.rect.center(), PointerButton::Secondary);
				}
				let (_, text) = h.frame(&ctx, vec![]);
				for expected in [
					"Mark as read",
					"Add to favorites",
					"Invite to channel",
					"Copy link",
					"Mute channel",
					"Notification settings",
					"Edit channel",
					"Duplicate channel",
					"Create channel",
					"Delete channel",
					"Copy channel ID",
				] {
					let rect = text
						.iter()
						.find(|(label, _)| label == expected)
						.unwrap_or_else(|| panic!("Missing {expected}: {text:?}"))
						.1;
					assert!(
						Rect::from_min_size(Pos2::ZERO, egui::vec2(320.0, 760.0))
							.contains_rect(rect),
						"{expected} stays inside the viewport: {rect:?}"
					);
				}
				assert!(h.commands.is_empty());
				h.click(
					&ctx,
					text.iter()
						.find(|(label, _)| label == action)
						.unwrap()
						.1
						.center(),
					PointerButton::Primary,
				);
				assert!(
					h.commands.is_empty(),
					"Opening a dialog does not send a destructive action"
				);
				match action {
					"Add to favorites" => assert_eq!(
						h.menu.shortcut_requested,
						Some(crate::shortcuts::Intent {
							channel: Id(20),
							kind: Shortcut::Favorite,
							on: true,
						})
					),
					"Copy channel ID" => assert_eq!(h.copied, ["20"]),
					"Invite to channel" => {
						assert_eq!(h.menu.invite_requested, Some((Id(10), Id(20))))
					}
					_ => {
						let (_, text) = h.frame(&ctx, vec![]);
						h.click(
							&ctx,
							text.iter()
								.find(|(label, _)| label == "Delete channel")
								.unwrap()
								.1
								.center(),
							PointerButton::Primary,
						);
						assert_eq!(h.commands.len(), 1);
						assert!(matches!(
							&h.commands[0],
							Command::ChannelAction {
								channel: Id(20),
								action: Action::Delete,
								..
							}
						));
						h.state.generation += 1;
						h.frame(&ctx, vec![]);
						assert!(h.menu.dialog.is_none());
					}
				}
				// A fresh menu with unknown permissions never exposes administrative actions.
				egui::Popup::close_all(&ctx);
				h.state.permissions = Default::default();
				let (row, _) = h.frame(&ctx, vec![]);
				h.click(&ctx, row.rect.center(), PointerButton::Secondary);
				let (_, text) = h.frame(&ctx, vec![]);
				for hidden in [
					"Invite to channel",
					"Edit channel",
					"Duplicate channel",
					"Create channel",
					"Delete channel",
				] {
					assert!(!text.iter().any(|(label, _)| label == hidden));
				}
			}
		}
	}

	#[test]
	fn create_channel_and_category_open_in_empty_guild_with_guild_permission() {
		let run = |ctx: &egui::Context,
		           menu: &mut ChannelMenu,
		           state: &mut State,
		           guild: Id,
		           avatars: &mut crate::avatars::Avatars,
		           events: Vec<egui::Event>|
		 -> (Vec<Command>, Vec<(String, egui::Rect)>) {
			let mut commands = Vec::new();
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(800.0, 700.0),
					)),
					focused: true,
					events,
					..Default::default()
				},
				|ui| {
					menu.show(ui.ctx(), state, Some(guild), avatars, &mut commands);
				},
			);
			let mut labels = Vec::new();
			for shape in &output.shapes {
				crate::test_ui::visual_text(&shape.shape, &mut labels);
			}
			output.drop_without_applying_deltas();
			(commands, labels)
		};
		let click = |pos: egui::Pos2| {
			vec![
				egui::Event::PointerMoved(pos),
				egui::Event::PointerButton {
					pos,
					button: egui::PointerButton::Primary,
					pressed: true,
					modifiers: egui::Modifiers::NONE,
				},
				egui::Event::PointerButton {
					pos,
					button: egui::PointerButton::Primary,
					pressed: false,
					modifiers: egui::Modifiers::NONE,
				},
			]
		};

		let mut state = test_support::demo_state();
		let guild = state.guilds[0].id;
		state.channels.retain(|c| c.guild != Some(guild));
		let mut permissions = test_support::permission_snapshot(&state);
		for g in &mut permissions.guilds {
			if g.id == guild {
				g.owner = state.user.as_ref().map(|u| u.id);
			}
		}
		state.permissions.replace(permissions).unwrap();
		assert!(state.can_manage_guild_channels(guild));

		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut menu = ChannelMenu::default();
		let mut avatars = crate::avatars::Avatars::default();
		menu.open_create_channel(&state, guild);
		run(&ctx, &mut menu, &mut state, guild, &mut avatars, vec![]);
		assert!(
			menu.is_open(),
			"Create Channel dialog must open even with 0 channels"
		);
		menu.dialog.as_mut().unwrap().draft.name = "welcome".into();
		let (_, labels) = run(&ctx, &mut menu, &mut state, guild, &mut avatars, vec![]);
		let submit_pos = labels
			.iter()
			.rev()
			.find(|(text, _)| text == "Create channel")
			.expect("Create Channel button")
			.1
			.center();
		let (commands, _) = run(
			&ctx,
			&mut menu,
			&mut state,
			guild,
			&mut avatars,
			click(submit_pos),
		);
		assert!(
			commands.iter().any(|cmd| matches!(
				cmd,
				Command::ChannelAction {
					guild: g,
					channel: Id(0),
					action: Action::Create {
						name,
						parent: model::Patch::Null,
						..
					},
					..
				} if *g == guild && name == "welcome"
			)),
			"submitting Create Channel in empty guild must emit Command::ChannelAction (got {} commands)",
			commands.len()
		);

		let mut state = test_support::demo_state();
		state.channels.retain(|c| c.guild != Some(guild));
		let mut permissions = test_support::permission_snapshot(&state);
		for g in &mut permissions.guilds {
			if g.id == guild {
				g.owner = state.user.as_ref().map(|u| u.id);
			}
		}
		state.permissions.replace(permissions).unwrap();
		let ctx2 = egui::Context::default();
		design::apply(&ctx2);
		let mut menu = ChannelMenu::default();
		menu.open_create_category(&state, guild);
		run(&ctx2, &mut menu, &mut state, guild, &mut avatars, vec![]);
		assert!(
			menu.is_open(),
			"Create Category dialog must open even with 0 channels"
		);
		menu.dialog.as_mut().unwrap().draft.name = "General".into();
		let (_, labels) = run(&ctx2, &mut menu, &mut state, guild, &mut avatars, vec![]);
		let submit_pos = labels
			.iter()
			.rev()
			.find(|(text, _)| text == "Create category")
			.expect("Create Category button")
			.1
			.center();
		let (commands, _) = run(
			&ctx2,
			&mut menu,
			&mut state,
			guild,
			&mut avatars,
			click(submit_pos),
		);
		assert!(
			commands.iter().any(|cmd| matches!(
				cmd,
				Command::ChannelAction {
					guild: g,
					channel: Id(0),
					action: Action::CreateCategory { name },
					..
				} if *g == guild && name == "General"
			)),
			"submitting Create Category in empty guild must emit Command::ChannelAction (got {} commands)",
			commands.len()
		);
	}
}
