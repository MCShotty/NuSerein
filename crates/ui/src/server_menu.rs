//! Server actions start from explicit menu choices, with one session-scoped dialog.
use crate::{avatars::Avatars, design, dialog, icons, server_invite::InviteDialog};
use client_core::{Command, State};
use model::Id;

#[derive(Clone, Copy)]
enum Dialog {
	Invite { guild: Id, channel: Option<Id> },
	Leave(Id),
	Notifications(Id),
}

impl Dialog {
	fn guild(self) -> Id {
		match self {
			Self::Invite { guild, .. } | Self::Leave(guild) | Self::Notifications(guild) => guild,
		}
	}
}

#[derive(Default)]
pub(super) struct ServerMenu {
	pub guide_requested: Option<Id>,
	pub force_sync_requested: Option<Id>,
	pub browse_requested: Option<Id>,
	pub channel_preferences_requested: Option<(Id, client_core::channel_actions::Action)>,
	pub settings_requested: Option<(u64, Id)>,
	pub events_requested: Option<Id>,
	pub create_event_requested: Option<(u64, Id)>,
	pub create_channel_requested: Option<Id>,
	pub create_category_requested: Option<Id>,
	pub profile_requested: Option<Id>,
	pub privacy_requested: Option<Id>,
	pub boost_requested: Option<Id>,
	pub mark_read_requested: Option<Id>,
	pub mark_all_read_requested: bool,
	pub mark_read_folder_requested: Option<Vec<Id>>,

	mute_requested: Option<(u64, Id, client_core::channel_actions::Mute)>,
	folder_mute_requested: Option<(u64, Vec<Id>, client_core::channel_actions::Mute)>,
	preference_refresh_requested: Option<(u64, Id)>,
	dialog: Option<Dialog>,
	generation: u64,
	invite: InviteDialog,
	notifications: crate::server_notifications::Editor,
}

impl ServerMenu {
	pub fn boost_item(&mut self, ui: &mut egui::Ui, state: &State, guild: Id) -> bool {
		if state.guild(guild).is_some()
			&& menu_row(
				ui,
				icons::Icon::Boost,
				"sidebar-server-boosts",
				design::palette(ui).text,
			)
			.clicked()
		{
			self.boost_requested = Some(guild);
			ui.close();
			return true;
		}
		false
	}
	pub fn create_channel_item(&mut self, ui: &mut egui::Ui, state: &State, guild: Id) -> bool {
		if !state.can_manage_guild_channels(guild) {
			return false;
		}
		let enabled = (state.demo || state.gateway_connected) && !state.channel_action_pending();
		if ui
			.add_enabled_ui(enabled, |ui| {
				menu_row(
					ui,
					icons::Icon::Plus,
					"channel-menu-context-create-channel",
					design::palette(ui).text,
				)
			})
			.inner
			.clicked()
		{
			self.create_channel_requested = Some(guild);
			ui.close();
			return true;
		}
		false
	}
	pub fn create_category_item(&mut self, ui: &mut egui::Ui, state: &State, guild: Id) -> bool {
		if !state.can_manage_guild_channels(guild) {
			return false;
		}
		let enabled = (state.demo || state.gateway_connected) && !state.channel_action_pending();
		if ui
			.add_enabled_ui(enabled, |ui| {
				menu_row(
					ui,
					icons::Icon::Folder,
					"channel-menu-context-create-category",
					design::palette(ui).text,
				)
			})
			.inner
			.clicked()
		{
			self.create_category_requested = Some(guild);
			ui.close();
			return true;
		}
		false
	}
	pub fn create_event_item(&mut self, ui: &mut egui::Ui, state: &State, guild: Id) -> bool {
		if crate::community::CommunityUi::can_offer_create(state, guild)
			&& ui
				.add_enabled_ui(!state.community.pending(), |ui| {
					menu_row(
						ui,
						icons::Icon::Calendar,
						"server-events-create",
						design::palette(ui).text,
					)
					.clicked()
				})
				.inner
		{
			self.create_event_requested = Some((state.generation, guild));
			ui.close();
			return true;
		}
		false
	}
	pub fn profile_item(&mut self, ui: &mut egui::Ui, state: &State, guild: Id) -> bool {
		if state.guild(guild).is_some()
			&& menu_row(
				ui,
				icons::Icon::Pencil,
				"server-menu-edit-server-profile",
				design::palette(ui).text,
			)
			.clicked()
		{
			self.profile_requested = Some(guild);
			ui.close();
			return true;
		}
		false
	}
	pub fn privacy_item(&mut self, ui: &mut egui::Ui, state: &State, guild: Id) -> bool {
		if state.guild(guild).is_some()
			&& menu_row(
				ui,
				icons::Icon::Lock,
				"server-menu-privacy-settings",
				design::palette(ui).text,
			)
			.clicked()
		{
			self.privacy_requested = Some(guild);
			ui.close();
			return true;
		}
		false
	}
	pub fn hide_muted_item(&mut self, ui: &mut egui::Ui, state: &State, guild: Id) {
		let mut hide = state.hides_muted_channels(guild) == Some(true);
		let available =
			state.hides_muted_channels(guild).is_some() && (state.demo || state.gateway_connected);
		if ui
			.add_enabled_ui(available, |ui| {
				menu_toggle_row(
					ui,
					icons::Icon::EyeSlash,
					"channel-menu-sidebar-context-hide-muted-channels",
					&mut hide,
					Some("server-menu-hide-muted-channels-tip"),
				)
			})
			.inner
		{
			self.channel_preferences_requested =
				Some((guild, client_core::channel_actions::Action::HideMuted(hide)));
			ui.close();
		}
	}
	pub fn show_all_item(&mut self, ui: &mut egui::Ui, state: &State, guild: Id) {
		let mut show_all = state.personally_shows_all_channels(guild);
		if ui
			.add_enabled_ui(state.personal_channel_controls_available(guild), |ui| {
				menu_toggle_row(
					ui,
					icons::Icon::Hash,
					"browse-channels-show-all",
					&mut show_all,
					Some("server-menu-show-all-channels-tip"),
				)
			})
			.inner && let Some(action) = state.personal_show_all_change(guild, show_all)
		{
			self.channel_preferences_requested = Some((guild, action));
			ui.close();
		}
	}
	pub fn copy_id_item(&self, ui: &mut egui::Ui, guild: Id) {
		if menu_row(
			ui,
			icons::Icon::Copy,
			"server-menu-copy-server-id",
			design::palette(ui).text,
		)
		.clicked()
		{
			ui.ctx().copy_text(guild.to_string());
			ui.close();
		}
	}
	pub fn folder_mute_item(&mut self, ui: &mut egui::Ui, state: &State, guilds: &[Id]) {
		let eligible: Vec<Id> = guilds
			.iter()
			.copied()
			.filter(|guild| {
				state.can_update_server_notifications(*guild)
					&& state.server_notification_settings(*guild).muted.is_some()
			})
			.collect();
		let all_muted = !eligible.is_empty()
			&& eligible
				.iter()
				.all(|guild| state.server_notification_settings(*guild).muted == Some(true));
		ui.add_enabled_ui(!eligible.is_empty(), |ui| {
			if all_muted {
				if menu_row(
					ui,
					icons::Icon::Bell,
					"guild-folders-unmute-folder",
					design::palette(ui).text,
				)
				.clicked()
				{
					self.folder_mute_requested = Some((
						state.generation,
						eligible,
						client_core::channel_actions::Mute::Unmute,
					));
					ui.close();
				}
			} else if let Some(mute) = mute_submenu_row(ui, "guild-folders-mute-folder") {
				self.folder_mute_requested = Some((state.generation, eligible, mute));
				ui.close();
			}
		});
	}
	pub fn force_sync_item(&mut self, ui: &mut egui::Ui, state: &State, guild: Id) {
		ui.add_enabled_ui(
			state.guild(guild).is_some() && (state.demo || state.gateway_connected),
			|ui| {
				if menu_row(
					ui,
					icons::Icon::Reload,
					"force-sync-server",
					design::palette(ui).text,
				)
				.clicked()
				{
					self.force_sync_requested = Some(guild);
					ui.close();
				}
			},
		);
	}
	pub fn guide_item(&mut self, ui: &mut egui::Ui, state: &State, guild: Id) -> bool {
		if state.guild(guild).is_some()
			&& menu_row(
				ui,
				icons::Icon::Bookmark,
				"community-guide",
				design::palette(ui).text,
			)
			.clicked()
		{
			self.guide_requested = Some(guild);
			ui.close();
			return true;
		}
		false
	}
	pub fn open_notifications(&mut self, state: &mut State, guild: Id) {
		state.clear_server_action_result(guild);
		self.dialog = Some(Dialog::Notifications(guild));
		self.generation = state.generation;
		self.notifications = crate::server_notifications::Editor::default();
	}
	pub fn notifications_item(&mut self, ui: &mut egui::Ui, state: &mut State, guild: Id) -> bool {
		if menu_row(
			ui,
			icons::Icon::Bell,
			"server-notifications-title",
			design::palette(ui).text,
		)
		.clicked()
		{
			self.open_notifications(state, guild);
			ui.close();
			return true;
		}
		false
	}
	pub fn read_item(&mut self, ui: &mut egui::Ui, state: &State, guild: Id) -> bool {
		if ui
			.add_enabled_ui(state.can_mark_guild_read(guild), |ui| {
				menu_row(
					ui,
					icons::Icon::Check,
					"server-menu-read-item-mark-as-read",
					design::palette(ui).text,
				)
			})
			.inner
			.clicked()
		{
			self.mark_read_requested = Some(guild);
			ui.close();
			return true;
		}
		false
	}
	/// Every server in a folder, as one bulk acknowledgement.
	pub fn folder_read_item(&mut self, ui: &mut egui::Ui, state: &State, guilds: &[Id]) {
		if ui
			.add_enabled_ui(state.can_mark_guilds_read(guilds), |ui| {
				menu_row(
					ui,
					icons::Icon::Check,
					"server-menu-read-item-mark-as-read",
					design::palette(ui).text,
				)
			})
			.inner
			.clicked()
		{
			self.mark_read_folder_requested = Some(guilds.to_vec());
			ui.close();
		}
	}
	pub fn mute_item(&mut self, ui: &mut egui::Ui, state: &State, guild: Id) {
		use client_core::preferences_sync::Status;
		let muted = state.server_notification_settings(guild).muted;
		let available = state.can_update_server_notifications(guild);
		let status = state.channel_preference_status(guild, None);
		ui.add_enabled_ui(available && muted.is_some(), |ui| {
			if muted == Some(true)
				&& menu_row(
					ui,
					icons::Icon::Bell,
					"qol-unmute-server",
					design::palette(ui).text,
				)
				.clicked()
			{
				self.mute_requested = Some((
					state.generation,
					guild,
					client_core::channel_actions::Mute::Unmute,
				));
				ui.close();
			}
			if let Some(mute) = mute_submenu_row(ui, "qol-mute-server") {
				self.mute_requested = Some((state.generation, guild, mute));
				ui.close();
			}
		});
		if muted.is_none() && status != Some(Status::Saving) {
			dialog::hint(ui, "server-notifications-unknown");
		}
		if !available {
			dialog::hint(ui, "server-notifications-offline");
		}
		if let Some(status) = status {
			let label = match status {
				Status::Saving if muted.is_none() => "invites-show-loading",
				Status::Saving => "contact-editor-show-saving",
				Status::Failed(_) => "browse-channels-not-saved",
				Status::Unconfirmed => "browse-channels-not-confirmed",
				Status::Conflict => "browse-channels-changed-discord",
			};
			let response = ui.small(crate::i18n::translate(label));
			if let Status::Failed(error) = status {
				response.on_hover_text(error);
			}
		}
		if (muted.is_none()
			|| matches!(
				status,
				Some(Status::Failed(_) | Status::Unconfirmed | Status::Conflict)
			)) && ui
			.add_enabled_ui(available && status != Some(Status::Saving), |ui| {
				menu_row(
					ui,
					icons::Icon::Reload,
					"screen-body-refresh",
					design::palette(ui).text,
				)
			})
			.inner
			.clicked()
		{
			self.preference_refresh_requested = Some((state.generation, guild));
			ui.close();
		}
	}
	/// Every server and direct message, from the home tile.
	pub fn all_read_item(&mut self, ui: &mut egui::Ui, state: &State) {
		if ui
			.add_enabled_ui(state.can_mark_all_read(), |ui| {
				menu_row(
					ui,
					icons::Icon::Check,
					"server-menu-all-read-item-mark-all-as-read",
					design::palette(ui).text,
				)
			})
			.inner
			.clicked()
		{
			self.mark_all_read_requested = true;
			ui.close();
		}
	}
	pub fn settings_item(&mut self, ui: &mut egui::Ui, state: &State, guild: Id) -> bool {
		if crate::server_settings::Editor::available(state, guild)
			&& menu_row(
				ui,
				icons::Icon::Gear,
				"server-menu-settings-item-server-settings",
				design::palette(ui).text,
			)
			.clicked()
		{
			self.settings_requested = Some((state.generation, guild));
			ui.close();
			return true;
		}
		false
	}
	pub fn leave_item(&mut self, ui: &mut egui::Ui, state: &mut State, guild: Id) -> bool {
		if state.leave_server_reason(guild).is_some() {
			return false;
		}
		let available = !state.server_action_pending()
			&& !state.server_invite_pending()
			&& (state.demo || state.gateway_connected);
		if ui
			.add_enabled_ui(available, |ui| {
				menu_row(
					ui,
					icons::Icon::SignOut,
					"server-menu-leave-item-leave-server",
					design::palette(ui).danger,
				)
			})
			.inner
			.clicked()
		{
			state.clear_server_action_result(guild);
			self.dialog = Some(Dialog::Leave(guild));
			self.generation = state.generation;
			ui.close();
			return true;
		}
		false
	}
	/// Both server menus use the same actionable destination or disabled explanation.
	pub fn invite_item(&mut self, ui: &mut egui::Ui, state: &mut State, guild: Id) -> bool {
		let Some(channel) = state.invite_channel(guild) else {
			ui.add_enabled_ui(false, |ui| {
				menu_row(
					ui,
					icons::Icon::AddPeople,
					"server-menu-header-create-invite",
					design::palette(ui).accent,
				)
			})
			.inner
			.on_disabled_hover_text(crate::i18n::translate(
				"server-invite-picker-no-eligible-channel",
			));
			return false;
		};
		let available = !state.server_action_pending()
			&& !state.server_invite_pending()
			&& (state.demo || state.gateway_connected);
		if ui
			.add_enabled_ui(available, |ui| {
				menu_row(
					ui,
					icons::Icon::AddPeople,
					"server-menu-header-create-invite",
					design::palette(ui).accent,
				)
			})
			.inner
			.clicked()
		{
			self.open_invite(state, guild, channel);
			ui.close();
			return true;
		}
		false
	}
	pub fn open_invite(&mut self, state: &mut State, guild: Id, channel: Id) {
		if !state.can_create_server_invite(guild, channel) {
			return;
		}
		state.clear_server_action_result(guild);
		self.dialog = Some(Dialog::Invite {
			guild,
			channel: Some(channel),
		});
		self.generation = state.generation;
		self.invite.open();
	}
	pub fn header(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		title: &str,
	) -> egui::Response {
		self.header_inner(ui, state, guild, title, false)
	}
	pub fn header_over_banner(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		title: &str,
	) -> egui::Response {
		self.header_inner(ui, state, guild, title, true)
	}
	fn header_inner(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		title: &str,
		over_banner: bool,
	) -> egui::Response {
		ui.push_id(("server-menu", guild), |ui| {
			let colors = design::palette(ui);
			let button = ui.add_sized(
				[ui.available_width(), 40.0],
				egui::Button::new(()).frame(false),
			);
			if button.hovered() || button.has_focus() {
				ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
				let fill = if over_banner {
					egui::Color32::from_black_alpha(68)
				} else {
					design::row_highlight(ui, colors.hover, 1.0)
				};
				ui.painter().rect_filled(
					button.rect.expand2(egui::vec2(4.0, -4.0)),
					design::RADIUS_CONTROL,
					fill,
				);
			}
			design::focus_outline(ui, &button, design::RADIUS_CONTROL);
			let text_color = if over_banner {
				egui::Color32::WHITE
			} else {
				colors.text_strong
			};
			let chevron_color = if over_banner {
				egui::Color32::from_white_alpha(230)
			} else {
				colors.muted
			};
			if over_banner {
				let shadow = egui::Color32::from_black_alpha(150);
				egui::ContainerAtom::new((
					design::semibold(ui, title, 15.0).color(shadow),
					egui::Atom::paint(egui::Vec2::splat(14.0), |ui, args| {
						icons::paint(ui.painter(), icons::Icon::ChevronDown, args.rect, shadow);
					}),
				))
				.gap(5.0)
				.align2(egui::Align2::LEFT_CENTER)
				.wrap_mode(egui::TextWrapMode::Truncate)
				.fallback_text_color(shadow)
				.measure(ui, button.rect.size())
				.paint_at(ui, button.rect.translate(egui::vec2(0.0, 1.0)));
			}
			egui::ContainerAtom::new((
				design::semibold(ui, title, 15.0).color(text_color),
				egui::Atom::paint(egui::Vec2::splat(14.0), |ui, args| {
					icons::paint(
						ui.painter(),
						icons::Icon::ChevronDown,
						args.rect,
						chevron_color,
					);
				}),
			))
			.gap(5.0)
			.align2(egui::Align2::LEFT_CENTER)
			.wrap_mode(egui::TextWrapMode::Truncate)
			.fallback_text_color(text_color)
			.measure(ui, button.rect.size())
			.paint_at(ui, button.rect);
			button.widget_info(|| {
				egui::WidgetInfo::labeled(
					egui::Role::Button,
					ui.is_enabled(),
					format!(
						"{}, {title}",
						crate::i18n::translate("server-menu-header-server-menu")
					),
				)
			});
			egui::Popup::menu(&button)
				.frame(popup_frame(ui.ctx()))
				.show(|ui| {
					menu_body(ui, |ui| {
						let available = !state.server_action_pending()
							&& !state.server_invite_pending()
							&& (state.demo || state.gateway_connected);
						self.read_item(ui, state, guild);
						menu_separator(ui);
						self.boost_item(ui, state, guild);
						self.invite_item(ui, state, guild);
						self.settings_item(ui, state, guild);
						self.create_channel_item(ui, state, guild);
						self.create_category_item(ui, state, guild);
						self.create_event_item(ui, state, guild);
						menu_separator(ui);
						self.guide_item(ui, state, guild);
						if menu_row(
							ui,
							icons::Icon::Compass,
							"browse-channels-title",
							colors.text,
						)
						.clicked()
						{
							self.browse_requested = Some(guild);
							ui.close();
						}
						self.show_all_item(ui, state, guild);
						self.hide_muted_item(ui, state, guild);
						menu_separator(ui);
						self.notifications_item(ui, state, guild);
						self.mute_item(ui, state, guild);
						self.privacy_item(ui, state, guild);
						self.profile_item(ui, state, guild);
						menu_separator(ui);
						self.force_sync_item(ui, state, guild);
						self.copy_id_item(ui, guild);
						self.leave_item(ui, state, guild);
						if !available {
							ui.add_space(4.0);
							ui.small(crate::i18n::translate_if_key(
								if state.server_action_pending() {
									"server-menu-header-a-server-action-is-in-progress"
								} else {
									"server-menu-header-reconnect-to-manage-this-server"
								},
							));
						}
					});
				});
			button
		})
		.inner
	}

	pub fn show(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		active: Option<Id>,
		commands: &mut Vec<Command>,
		avatars: &mut Avatars,
	) {
		if let Some((generation, guild, mute)) = self.mute_requested.take()
			&& generation == state.generation
			&& state.server_notification_settings(guild).muted.is_some()
		{
			commands.extend(state.set_server_mute(guild, mute));
		}
		if let Some((generation, guilds, mute)) = self.folder_mute_requested.take()
			&& generation == state.generation
		{
			for guild in guilds {
				if state.server_notification_settings(guild).muted.is_some() {
					commands.extend(state.set_server_mute(guild, mute));
				}
			}
		}
		if let Some((generation, guild)) = self.preference_refresh_requested.take()
			&& generation == state.generation
		{
			commands.extend(state.refresh_channel_preferences(guild));
		}
		let Some(mut dialog) = self.dialog else {
			return;
		};
		let guild = dialog.guild();
		if self.generation != state.generation || active != Some(guild) {
			self.dialog = None;
			self.invite = InviteDialog::default();
			self.notifications = crate::server_notifications::Editor::default();
			return;
		}
		let Some(name) = state
			.guilds
			.iter()
			.find(|g| g.id == guild)
			.map(|g| g.name.clone())
		else {
			self.dialog = None;
			self.invite = InviteDialog::default();
			self.notifications = crate::server_notifications::Editor::default();
			return;
		};
		if let Dialog::Invite { channel, .. } = &mut dialog {
			let close = self
				.invite
				.show(ctx, state, (guild, &name), channel, avatars, commands);
			self.dialog = if close { None } else { Some(dialog) };
			if close {
				self.invite = InviteDialog::default();
			}
			return;
		}
		if let Dialog::Notifications(_) = dialog {
			if self.notifications.show(ctx, state, guild, &name, commands) {
				self.dialog = None;
				self.notifications = crate::server_notifications::Editor::default();
			}
			return;
		}
		let pending = state.server_action_pending();
		let reason = state.leave_server_reason(guild);
		let mut leave = false;
		let mut close = false;
		let response = dialog::Dialog::new(
			"server-action-dialog",
			crate::i18n::translate("server-menu-show-leave-server"),
		)
		.danger()
		.width(440.0)
		.show(ctx, |d| {
			d.content(|ui| {
				let colors = design::palette(ui);
				ui.spacing_mut().item_spacing.y = 10.0;
				ui.add(
					egui::Label::new(
						egui::RichText::new(format!(
							"{} {name}? {}",
							crate::i18n::translate(
								"server-menu-show-are-you-sure-you-want-to-leave"
							),
							crate::i18n::translate(
								"server-menu-show-you-will-not-be-able-to-rejoin-this-server-unless"
							)
						))
						.size(14.0)
						.color(colors.text),
					)
					.wrap(),
				);
				if let Some(reason) = reason {
					dialog::notice(ui, dialog::Level::Warning, reason);
				}
				if let Some(status) = state.server_action_status(guild) {
					dialog::notice(ui, dialog::Level::Error, status);
				}
				if state.demo {
					dialog::hint(ui, "server-menu-show-offline-preview-no-server-changes");
				}
			});
			d.footer(|ui| {
				ui.add_enabled_ui(!pending && reason.is_none(), |ui| {
					leave = dialog::action(
						ui,
						if pending {
							"server-menu-show-leaving"
						} else {
							"server-menu-show-leave-server-2"
						},
						dialog::Action::Danger,
					)
					.clicked();
				});
				close |= dialog::action(
					ui,
					if pending {
						"server-menu-show-close"
					} else {
						"server-menu-show-cancel"
					},
					dialog::Action::Neutral,
				)
				.clicked();
			});
		});
		if leave && let Some(command) = state.leave_server(guild) {
			commands.push(command);
		}
		self.dialog = if close || response.close {
			None
		} else {
			Some(dialog)
		};
	}
}

const MENU_ROW_HEIGHT: f32 = 26.0;
const MENU_FONT_SIZE: f32 = 13.5;
const MENU_ICON_SIZE: f32 = 16.0;
const MENU_GAP: f32 = 8.0;

pub(super) fn popup_frame(ctx: &egui::Context) -> egui::Frame {
	let colors = design::palette_for(ctx);
	egui::Frame::popup(&ctx.style_of(ctx.theme()))
		.fill(colors.raised.to_opaque())
		.stroke(egui::Stroke::new(1.0, colors.border))
		.corner_radius(design::RADIUS_OVERLAY)
		.inner_margin(6)
}

pub(super) fn menu_body<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
	let width = design::clamped_popup_width(ui.ctx(), 240.0);
	// Default egui floating areas cap height at 400pt; expand to the viewport
	// before ScrollArea decides its contents need clipping.
	let max_height = (ui.ctx().content_rect().height() - 24.0).max(120.0);
	ui.set_width(width);
	ui.set_max_height(max_height);
	ui.spacing_mut().interact_size.y = MENU_ROW_HEIGHT;
	ui.spacing_mut().item_spacing.y = 1.0;
	ui.spacing_mut().button_padding = egui::vec2(8.0, 3.0);
	egui::ScrollArea::vertical()
		.max_height(max_height)
		.show(ui, |ui| {
			crate::scroll::claim_wheel_content(ui);
			ui.set_width(ui.available_width());
			add(ui)
		})
		.inner
}

pub(super) fn menu_separator(ui: &mut egui::Ui) {
	let colors = design::palette(ui);
	let (rect, _) =
		ui.allocate_exact_size(egui::vec2(ui.available_width(), 9.0), egui::Sense::hover());
	ui.painter().hline(
		(rect.left() + 6.0)..=(rect.right() - 6.0),
		rect.center().y,
		egui::Stroke::new(1.0, colors.border.gamma_multiply(0.75)),
	);
}

pub(super) fn menu_row(
	ui: &mut egui::Ui,
	icon: icons::Icon,
	label: &str,
	color: egui::Color32,
) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let enabled = ui.is_enabled();
	ui.scope(|ui| {
		ui.spacing_mut().interact_size.y = MENU_ROW_HEIGHT;
		ui.spacing_mut().button_padding = egui::vec2(8.0, 3.0);
		ui.visuals_mut().widgets.hovered.bg_stroke = egui::Stroke::NONE;
		ui.visuals_mut().widgets.active.bg_stroke = egui::Stroke::NONE;
		let response = ui.add(
			egui::Button::new((
				icons::atom(icon, MENU_ICON_SIZE, color),
				design::medium(ui, &label, MENU_FONT_SIZE).color(color),
				egui::Atom::grow(),
			))
			.gap(MENU_GAP)
			.wrap_mode(egui::TextWrapMode::Truncate)
			.min_size(egui::vec2(ui.available_width(), MENU_ROW_HEIGHT))
			.frame_when_inactive(false)
			.corner_radius(design::RADIUS_CONTROL),
		);
		if enabled && response.hovered() {
			ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
		}
		design::focus_outline(ui, &response, design::RADIUS_CONTROL);
		response.accessible_name(label)
	})
	.inner
}

fn menu_toggle_row(
	ui: &mut egui::Ui,
	icon: icons::Icon,
	label: &str,
	checked: &mut bool,
	tooltip: Option<&str>,
) -> bool {
	let label = crate::i18n::translate_if_key(label);
	let colors = design::palette(ui);
	let enabled = ui.is_enabled();
	let is_checked = *checked;
	let checkbox = egui::Atom::paint(egui::Vec2::splat(16.0), move |ui, args| {
		let rect = args.rect;
		let radius = 4.0;
		if is_checked {
			ui.painter().rect_filled(rect, radius, colors.accent);
			icons::paint(
				ui.painter(),
				icons::Icon::Check,
				rect.shrink(2.5),
				egui::Color32::WHITE,
			);
		} else {
			ui.painter().rect(
				rect,
				radius,
				egui::Color32::TRANSPARENT,
				egui::Stroke::new(1.5, colors.muted),
				egui::StrokeKind::Inside,
			);
		}
	});
	let response = ui
		.scope(|ui| {
			ui.spacing_mut().interact_size.y = MENU_ROW_HEIGHT;
			ui.spacing_mut().button_padding = egui::vec2(8.0, 3.0);
			ui.visuals_mut().widgets.hovered.bg_stroke = egui::Stroke::NONE;
			ui.visuals_mut().widgets.active.bg_stroke = egui::Stroke::NONE;
			let mut response = ui.add(
				egui::Button::new((
					icons::atom(icon, MENU_ICON_SIZE, colors.text),
					design::medium(ui, &label, MENU_FONT_SIZE).color(colors.text),
					egui::Atom::grow(),
					checkbox,
				))
				.gap(MENU_GAP)
				.wrap_mode(egui::TextWrapMode::Truncate)
				.min_size(egui::vec2(ui.available_width(), MENU_ROW_HEIGHT))
				.frame_when_inactive(false)
				.corner_radius(design::RADIUS_CONTROL),
			);
			if let Some(tip) = tooltip {
				response = response.on_hover_text(crate::i18n::translate(tip));
			}
			if enabled && response.hovered() {
				ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
			}
			design::focus_outline(ui, &response, design::RADIUS_CONTROL);
			response.widget_info(|| {
				egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, is_checked, &label)
			});
			response.accessible_name(label)
		})
		.inner;
	if response.clicked() {
		*checked = !*checked;
		true
	} else {
		false
	}
}

fn muted_bell_atom(color: egui::Color32, open: bool) -> egui::Atom<'static> {
	egui::Atom::paint(egui::Vec2::splat(MENU_ICON_SIZE), move |ui, args| {
		let rect = args.rect;
		let colors = design::palette(ui);
		let hovered = ui.ctx().pointer_hover_pos().is_some_and(|pos| {
			ui.max_rect().x_range().contains(pos.x) && rect.y_range().contains(pos.y)
		});
		let surface = if open {
			colors.selected.to_opaque()
		} else if hovered {
			colors.hover.to_opaque()
		} else {
			colors.raised.to_opaque()
		};
		icons::paint(ui.painter(), icons::Icon::Bell, rect, color);
		let a = rect.left_top() + egui::vec2(2.0, 2.0);
		let b = rect.right_bottom() - egui::vec2(2.0, 2.0);
		ui.painter()
			.line_segment([a, b], egui::Stroke::new(3.0, surface));
		ui.painter()
			.line_segment([a, b], egui::Stroke::new(1.6, color));
	})
}

fn menu_submenu_atom_row<R>(
	ui: &mut egui::Ui,
	icon: impl FnOnce(bool) -> egui::Atom<'static>,
	label: &str,
	color: egui::Color32,
	content: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
	let label = crate::i18n::translate_if_key(label);
	let colors = design::palette(ui);
	let enabled = ui.is_enabled();
	let response = ui
		.scope(|ui| {
			let my_id = ui.next_auto_id();
			let open = egui::containers::menu::MenuState::from_ui(ui, |state, _| {
				state.open_item == Some(egui::containers::menu::SubMenu::id_from_widget_id(my_id))
			});
			let inactive = ui.style().visuals.widgets.inactive;
			ui.visuals_mut().widgets.hovered.bg_stroke = egui::Stroke::NONE;
			ui.visuals_mut().widgets.active.bg_stroke = egui::Stroke::NONE;
			if open {
				let mut open_visuals = ui.style().visuals.widgets.open;
				open_visuals.bg_stroke = egui::Stroke::NONE;
				ui.style_mut().visuals.widgets.inactive = open_visuals;
			}
			ui.spacing_mut().interact_size.y = MENU_ROW_HEIGHT;
			ui.spacing_mut().button_padding = egui::vec2(8.0, 3.0);
			let response = ui.add(
				egui::Button::new((
					icon(open),
					design::medium(ui, &label, MENU_FONT_SIZE).color(color),
					egui::Atom::grow(),
					icons::atom(icons::Icon::ChevronRight, 14.0, colors.muted),
				))
				.gap(MENU_GAP)
				.wrap_mode(egui::TextWrapMode::Truncate)
				.min_size(egui::vec2(ui.available_width(), MENU_ROW_HEIGHT))
				.frame_when_inactive(open)
				.corner_radius(design::RADIUS_CONTROL),
			);
			ui.style_mut().visuals.widgets.inactive = inactive;
			if enabled && response.hovered() {
				ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
			}
			design::focus_outline(ui, &response, design::RADIUS_CONTROL);
			response.accessible_name(label)
		})
		.inner;
	egui::containers::menu::SubMenu::new()
		.show(ui, &response, content)
		.map(|inner| inner.inner)
}

pub(super) fn menu_submenu_row<R>(
	ui: &mut egui::Ui,
	icon: icons::Icon,
	label: &str,
	color: egui::Color32,
	content: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
	menu_submenu_atom_row(
		ui,
		move |_| icons::atom(icon, MENU_ICON_SIZE, color),
		label,
		color,
		content,
	)
}

pub(super) fn mute_submenu_row(
	ui: &mut egui::Ui,
	label: &str,
) -> Option<client_core::channel_actions::Mute> {
	let colors = design::palette(ui);
	menu_submenu_atom_row(
		ui,
		move |open| muted_bell_atom(colors.text, open),
		label,
		colors.text,
		crate::server_notifications::mute_duration_items,
	)
	.flatten()
}

pub(super) fn plain_menu_row(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let colors = design::palette(ui);
	let enabled = ui.is_enabled();
	let tint = if selected {
		colors.text_strong
	} else {
		colors.text
	};
	ui.scope(|ui| {
		ui.spacing_mut().interact_size.y = MENU_ROW_HEIGHT;
		ui.spacing_mut().button_padding = egui::vec2(8.0, 3.0);
		ui.visuals_mut().widgets.hovered.bg_stroke = egui::Stroke::NONE;
		ui.visuals_mut().widgets.active.bg_stroke = egui::Stroke::NONE;
		let mut atoms = egui::Atoms::default();
		atoms.push_right(design::medium(ui, &label, MENU_FONT_SIZE).color(tint));
		atoms.push_right(egui::Atom::grow());
		if selected {
			atoms.push_right(icons::atom(icons::Icon::Check, 14.0, colors.accent));
		}
		let response = ui.add(
			egui::Button::new(atoms)
				.gap(MENU_GAP)
				.wrap_mode(egui::TextWrapMode::Truncate)
				.min_size(egui::vec2(ui.available_width(), MENU_ROW_HEIGHT))
				.frame_when_inactive(false)
				.corner_radius(design::RADIUS_CONTROL),
		);
		if enabled && response.hovered() {
			ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
		}
		design::focus_outline(ui, &response, design::RADIUS_CONTROL);
		response.accessible_name(label)
	})
	.inner
}

#[cfg(test)]
mod tests {
	use super::*;
	use egui::{Event, Pos2, Rect};

	fn labels(shape: &egui::Shape, text: &mut Vec<(String, Rect)>) {
		match shape {
			egui::Shape::Text(t) => text.push((
				t.galley.job.text.clone(),
				t.galley.rect.translate(t.pos.to_vec2()),
			)),
			egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| labels(s, text)),
			_ => {}
		}
	}
	fn pointer(pos: Pos2, pressed: bool) -> Vec<Event> {
		vec![
			Event::PointerMoved(pos),
			Event::PointerButton {
				pos,
				button: egui::PointerButton::Primary,
				pressed,
				modifiers: egui::Modifiers::NONE,
			},
		]
	}
	fn frame(
		ctx: &egui::Context,
		width: f32,
		menu: &mut ServerMenu,
		state: &mut State,
		events: Vec<Event>,
		commands: &mut Vec<Command>,
	) -> (egui::Response, Vec<(String, Rect)>) {
		let copied_before = menu.invite.copied;
		let mut response = None;
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 550.0))),
				events,
				..Default::default()
			},
			|ui| {
				response = Some(menu.header(
					ui,
					state,
					Id(10),
					"A long synthetic server name for the narrow sidebar",
				));
				menu.show(
					ui.ctx(),
					state,
					Some(Id(10)),
					commands,
					&mut Avatars::default(),
				);
			},
		);
		let mut text = vec![];
		for shape in &output.shapes {
			labels(&shape.shape, &mut text);
		}
		if menu.invite.copied && !copied_before {
			assert!(output.platform_output.commands.iter().any(|command| {
				matches!(command, egui::OutputCommand::CopyText(link) if link == "https://discord.gg/synthetic-invite")
			}));
		}
		output.drop_without_applying_deltas();
		(response.unwrap(), text)
	}
	#[test]
	fn shared_server_items_hide_settings_without_access_and_leave_for_owners() {
		for (owner, known) in [(false, true), (true, true), (false, false)] {
			let ctx = egui::Context::default();
			design::apply(&ctx);
			let mut state = test_support::chat_demo_state();
			let guild = Id(10);
			let mut snapshot = test_support::permission_snapshot(&state);
			for permissions in &mut snapshot.guilds {
				permissions.owner = known.then_some(if owner {
					state.user.as_ref().unwrap().id
				} else {
					Id(u64::MAX)
				});
				if let Some(roles) = &mut permissions.roles {
					for role in roles {
						role.bits = 0;
					}
				}
			}
			state.apply(client_core::Envelope {
				generation: state.generation,
				event: client_core::Event::Permissions(client_core::permissions::Event::Snapshot(
					snapshot,
				)),
			});
			let mut menu = ServerMenu::default();
			let output = ctx.run_ui(egui::RawInput::default(), |ui| {
				ui.set_width(232.0);
				menu.settings_item(ui, &state, guild);
				menu.force_sync_item(ui, &state, guild);
				menu.leave_item(ui, &mut state, guild);
			});
			let mut text = vec![];
			for shape in &output.shapes {
				labels(&shape.shape, &mut text);
			}
			assert_eq!(
				text.iter().any(|(label, _)| label == "Server settings"),
				owner && known
			);
			assert_eq!(
				text.iter().any(|(label, _)| label == "Leave server"),
				!owner && known
			);
			assert!(text.iter().any(|(label, _)| label == "Sync server data"));
			assert!(menu.force_sync_requested.is_none());
			assert!(menu.settings_requested.is_none() && menu.dialog.is_none());
			output.drop_without_applying_deltas();
		}
	}
	#[test]
	fn server_menu_requires_explicit_invite_and_leave_confirmation() {
		for (light, width) in [(false, 320.0), (true, 320.0), (false, 960.0), (true, 960.0)] {
			for action in ["Create invite", "Leave server"] {
				let ctx = egui::Context::default();
				design::apply(&ctx);
				ctx.set_visuals(if light {
					egui::Visuals::light()
				} else {
					egui::Visuals::dark()
				});
				let mut state = test_support::chat_demo_state();
				let mut menu = ServerMenu::default();
				let mut commands = vec![];
				let (button, _) = frame(&ctx, width, &mut menu, &mut state, vec![], &mut commands);
				if light {
					button.request_focus();
					frame(
						&ctx,
						width,
						&mut menu,
						&mut state,
						vec![Event::Key {
							key: egui::Key::Enter,
							physical_key: None,
							pressed: true,
							repeat: false,
							modifiers: egui::Modifiers::NONE,
						}],
						&mut commands,
					);
				} else {
					for pressed in [true, false] {
						frame(
							&ctx,
							width,
							&mut menu,
							&mut state,
							pointer(button.rect.center(), pressed),
							&mut commands,
						);
					}
				}
				let (_, text) = frame(&ctx, width, &mut menu, &mut state, vec![], &mut commands);
				assert!(commands.is_empty());
				let position = text
					.iter()
					.find(|(t, _)| t == action)
					.unwrap_or_else(|| panic!("Missing {action}: {text:?}"))
					.1
					.center();
				for pressed in [true, false] {
					frame(
						&ctx,
						width,
						&mut menu,
						&mut state,
						pointer(position, pressed),
						&mut commands,
					);
				}
				let (_, text) = frame(&ctx, width, &mut menu, &mut state, vec![], &mut commands);
				assert_eq!(
					commands.len(),
					usize::from(action == "Create invite"),
					"Create invite is deliberate; Leave still requires confirmation"
				);
				if action == "Create invite" {
					assert!(
						text.iter()
							.any(|(t, _)| t.starts_with("Invite friends to "))
					);
					// The title sits beside the dialog icon; body sections share one left edge.
					let body = text
						.iter()
						.find(|(t, _)| t == "Recipients will land in")
						.unwrap()
						.1;
					let footer = text
						.iter()
						.find(|(t, _)| t == "Or, send a server invite link to a friend")
						.unwrap()
						.1;
					assert!(
						(body.left() - footer.left()).abs() < 1.0,
						"body sections align left: {body:?} {footer:?}"
					);
				}
				if action == "Leave server" {
					let position = text
						.iter()
						.rev()
						.find(|(t, _)| t == "Leave server")
						.unwrap()
						.1
						.center();
					for pressed in [true, false] {
						frame(
							&ctx,
							width,
							&mut menu,
							&mut state,
							pointer(position, pressed),
							&mut commands,
						);
					}
				}
				assert_eq!(
					commands.len(),
					1,
					"one explicit confirmation sends one command"
				);
				assert!(matches!(&commands[0], Command::ServerAction { .. }));
				frame(&ctx, width, &mut menu, &mut state, vec![], &mut commands);
				assert_eq!(commands.len(), 1);
				if action == "Create invite" {
					let Command::ServerAction { action, request } = &commands[0] else {
						unreachable!()
					};
					let (action, request) = (action.clone(), *request);
					state.apply(client_core::Envelope {
						generation: state.generation,
						event: client_core::Event::ServerAction(
							client_core::server_actions::Event::Written {
								action,
								request,
								result: Ok(Some("synthetic-invite".into())),
							},
						),
					});
					let (_, text) =
						frame(&ctx, width, &mut menu, &mut state, vec![], &mut commands);
					let copy = text.iter().find(|(t, _)| t == "Copy").unwrap().1;
					assert!(
						copy.left() >= 0.0 && copy.right() <= width,
						"copy stays inside the viewport"
					);
					for pressed in [true, false] {
						frame(
							&ctx,
							width,
							&mut menu,
							&mut state,
							pointer(copy.center(), pressed),
							&mut commands,
						);
					}
					assert!(menu.invite.copied);
					assert_eq!(commands.len(), 1, "copying does not create another invite");
				}
				state.generation += 1;
				frame(&ctx, width, &mut menu, &mut state, vec![], &mut commands);
				assert!(menu.dialog.is_none(), "old account dialogs close");
			}
		}
	}

	#[test]
	fn server_menu_rows_toggles_and_mute_submenu_share_alignment_and_typography() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut state = test_support::chat_demo_state();
		let mut menu = ServerMenu::default();
		let mut commands = Vec::new();
		let (trigger, _) = frame(&ctx, 800.0, &mut menu, &mut state, vec![], &mut commands);
		for pressed in [true, false] {
			frame(
				&ctx,
				800.0,
				&mut menu,
				&mut state,
				pointer(trigger.rect.center(), pressed),
				&mut commands,
			);
		}
		let (_, text) = frame(&ctx, 800.0, &mut menu, &mut state, vec![], &mut commands);
		let required = [
			"Mark as read",
			"Server boosts",
			"Browse channels",
			"Show all channels",
			"Hide muted channels",
			"Notification settings",
			"Mute server",
			"Privacy settings",
			"Edit server profile",
			"Sync server data",
			"Copy server ID",
		];
		let rects: Vec<_> = required
			.iter()
			.map(|name| {
				(
					*name,
					text.iter()
						.find(|(label, _)| label == name)
						.unwrap_or_else(|| panic!("missing menu row {name:?} in {text:?}"))
						.1,
				)
			})
			.collect();
		let baseline_x = rects[0].1.left();
		let baseline_h = rects[0].1.height();
		for (name, rect) in &rects {
			assert!(
				(rect.left() - baseline_x).abs() <= 0.5,
				"menu row {name:?} misaligned horizontally: left={:.2} vs baseline={baseline_x:.2}",
				rect.left()
			);
			assert!(
				(rect.height() - baseline_h).abs() <= 2.0,
				"menu row {name:?} mismatched font height: height={:.2} vs baseline={baseline_h:.2}",
				rect.height()
			);
		}
	}

	#[test]
	fn server_menu_single_accent_utility_sync_and_sign_out_icon() {
		fn text_colors(shape: &egui::Shape, out: &mut Vec<(String, Rect, egui::Color32)>) {
			match shape {
				egui::Shape::Text(t) => {
					let color = t
						.galley
						.job
						.sections
						.first()
						.map(|s| s.format.color)
						.unwrap_or(t.fallback_color);
					out.push((
						t.galley.job.text.clone(),
						t.galley.rect.translate(t.pos.to_vec2()),
						color,
					));
				}
				egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| text_colors(s, out)),
				_ => {}
			}
		}
		fn count_vector_strokes(shape: &egui::Shape, clip: Rect, count: &mut usize) {
			match shape {
				egui::Shape::LineSegment { points, .. } => {
					if clip.contains(points[0]) && clip.contains(points[1]) {
						*count += 1;
					}
				}
				egui::Shape::Path(path) => {
					if path.points.iter().any(|p| clip.contains(*p)) {
						*count += 1;
					}
				}
				egui::Shape::Vec(shapes) => {
					shapes
						.iter()
						.for_each(|s| count_vector_strokes(s, clip, count));
				}
				_ => {}
			}
		}

		let ctx = egui::Context::default();
		design::apply(&ctx);
		let colors = design::palette_for(&ctx);
		let mut state = test_support::chat_demo_state();
		let mut menu = ServerMenu::default();
		let mut commands = Vec::new();
		let (trigger, _) = frame(&ctx, 800.0, &mut menu, &mut state, vec![], &mut commands);
		for pressed in [true, false] {
			frame(
				&ctx,
				800.0,
				&mut menu,
				&mut state,
				pointer(trigger.rect.center(), pressed),
				&mut commands,
			);
		}
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 550.0))),
				..Default::default()
			},
			|ui| {
				menu.header(ui, &mut state, Id(10), "Synthetic server");
				menu.show(
					ui.ctx(),
					&mut state,
					Some(Id(10)),
					&mut commands,
					&mut Avatars::default(),
				);
			},
		);
		let mut items = Vec::new();
		for shape in &output.shapes {
			text_colors(&shape.shape, &mut items);
		}
		let find = |label: &str| {
			items
				.iter()
				.find(|(text, _, _)| text == label)
				.unwrap_or_else(|| panic!("missing menu row {label:?} in {items:?}"))
		};
		let invite = find("Create invite");
		let boosts = find("Server boosts");
		assert_eq!(invite.2, colors.accent, "Create invite keeps accent color");
		assert_eq!(boosts.2, colors.text, "Server boosts uses neutral text");
		let accent_labels: Vec<_> = items
			.iter()
			.filter(|(label, _, color)| *color == colors.accent && label != "Synthetic server")
			.map(|(label, _, _)| label.as_str())
			.collect();
		assert_eq!(
			accent_labels,
			vec!["Create invite"],
			"only Create invite should use accent color"
		);

		let profile_y = find("Edit server profile").1.center().y;
		let sync_y = find("Sync server data").1.center().y;
		let copy_y = find("Copy server ID").1.center().y;
		let leave = find("Leave server");
		assert!(
			profile_y < sync_y && sync_y < copy_y && copy_y < leave.1.center().y,
			"Sync server data should live in utility group before Copy server ID and Leave server"
		);

		let leave_icon_area = Rect::from_min_max(
			Pos2::new(leave.1.left() - 32.0, leave.1.top() - 8.0),
			Pos2::new(leave.1.left(), leave.1.bottom() + 8.0),
		);
		let mut strokes = 0;
		for shape in &output.shapes {
			count_vector_strokes(&shape.shape, leave_icon_area, &mut strokes);
		}
		assert!(
			strokes >= 3,
			"Leave server should paint vector SignOut icon, found {strokes} strokes"
		);
		output.drop_without_applying_deltas();
	}
}
