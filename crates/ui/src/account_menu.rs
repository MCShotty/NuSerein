//! Session-scoped account menu; the host owns presence publication.
use crate::{MessagingUi, design, dialog, icons, profiles};
use client_core::{Command, State};
use egui::{RichText, vec2};
use model::PresenceStatus;

#[derive(Default)]
pub(super) struct AccountMenu {
	open: bool,
	/// Set inside the popout: the popup owns `open` until its frame finishes.
	close: bool,
	generation: Option<u64>,
	draft: String,
	emoji_draft: Option<model::CustomStatusEmoji>,
	emoji_picker: crate::emoji_picker::Picker,
	custom_open: bool,
	pub(crate) custom_dialog_deferred: bool,
	/// Chosen while the editor is open; only Apply commits it to a deadline.
	clear_after: ClearAfter,
}

/// Discord's own "Clear after" choices. The deadline is absolute once applied, so a status
/// set for an hour still clears an hour later even if the editor is reopened meanwhile.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ClearAfter {
	#[default]
	Never,
	Minutes30,
	Hour,
	Hours4,
	Today,
}

impl ClearAfter {
	const ALL: [Self; 5] = [
		Self::Never,
		Self::Minutes30,
		Self::Hour,
		Self::Hours4,
		Self::Today,
	];
	fn label(self) -> String {
		crate::i18n::translate_if_key(match self {
			Self::Never => "account-menu-label-don-t-clear",
			Self::Minutes30 => "account-menu-label-30-minutes",
			Self::Hour => "account-menu-label-1-hour",
			Self::Hours4 => "account-menu-label-4-hours",
			Self::Today => "account-menu-label-today",
		})
	}
	fn expiration(self, now: time::OffsetDateTime) -> Option<time::OffsetDateTime> {
		let at = match self {
			Self::Never => return None,
			Self::Minutes30 => now.checked_add(time::Duration::minutes(30))?,
			Self::Hour => now.checked_add(time::Duration::hours(1))?,
			Self::Hours4 => now.checked_add(time::Duration::hours(4))?,
			Self::Today => return crate::local_time::next_midnight(now),
		};
		Some(crate::local_time::local(at))
	}
	/// Absolute deadline in milliseconds since the Unix epoch; `None` never clears.
	fn deadline(self) -> Option<u64> {
		let seconds = self.expiration(crate::local_time::now())?.unix_timestamp();
		u64::try_from(seconds).ok()?.checked_mul(1000)
	}
	/// Plain-language moment this choice lands on, for the line under the dropdown.
	fn clears_at(self) -> Option<String> {
		let now = crate::local_time::now();
		let at = self.expiration(now)?;
		let clock = crate::local_time::clock(at);
		Some(if at.date() == now.date() {
			format!(
				"{} {clock}",
				crate::i18n::translate("account-menu-clears-at-at")
			)
		} else {
			format!(
				"{} {clock} {}",
				crate::i18n::translate("account-menu-clears-at-at"),
				crate::i18n::translate("account-menu-clears-at-tomorrow")
			)
		})
	}
	/// Nearest choice for an existing deadline, so reopening the editor shows what is set.
	fn nearest(expires: Option<u64>) -> Self {
		let Some(expires) = expires else {
			return Self::Never;
		};
		Self::ALL
			.into_iter()
			.skip(1)
			.find(|choice| {
				choice
					.deadline()
					.is_some_and(|deadline| expires <= deadline)
			})
			.unwrap_or(Self::Today)
	}
}

impl AccountMenu {
	/// Fixture-only: show the popout on the first frame of a demo capture.
	#[cfg(any(test, feature = "demo"))]
	pub(super) fn preview(&mut self, generation: u64) {
		self.open = true;
		self.generation = Some(generation);
	}
	/// Fixture-only: open the custom-status editor over the popout.
	#[cfg(any(test, feature = "demo"))]
	pub(super) fn preview_editor(&mut self, generation: u64, draft: String) {
		self.preview(generation);
		self.clear_after = ClearAfter::Hour;
		self.draft = draft;
		self.custom_open = true;
	}
}

impl MessagingUi {
	pub fn adopt_account_presence(&mut self, presence: model::OwnPresence) {
		if presence.has_custom_status() && !presence.valid() {
			return;
		}
		if self.account_menu.draft == self.own_presence.custom_status
			&& self.account_menu.emoji_draft == self.own_presence.emoji
		{
			self.account_menu.draft.clone_from(&presence.custom_status);
			self.account_menu.emoji_draft.clone_from(&presence.emoji);
			self.account_menu.clear_after = ClearAfter::nearest(presence.expires_at_ms);
		}
		self.own_presence_expires = presence.expires_at_ms;
		self.own_presence.expires_at_ms = presence.expires_at_ms;
		self.own_presence.status = presence.status;
		self.own_presence.custom_status = presence.custom_status;
		self.own_presence.emoji = presence.emoji;
	}

	pub(super) fn account_menu(
		&mut self,
		anchor: &egui::Response,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		if let Some(generation) = self.account_menu.generation {
			if generation != state.generation {
				self.account_menu = AccountMenu {
					generation: Some(state.generation),
					custom_dialog_deferred: self.account_menu.custom_dialog_deferred,
					..Default::default()
				};
			}
		} else {
			self.account_menu.generation = Some(state.generation);
		}
		if anchor.clicked() {
			self.account_menu.open = !self.account_menu.open;
			if self.account_menu.open {
				self.account_menu.draft = self.own_presence.custom_status.clone();
				self.account_menu.emoji_draft = self.own_presence.emoji.clone();
				self.profile.hide();
				if state.own_profile.data.is_none()
					&& !state.own_profile.loading
					&& let Some(command) = state.load_own_profile()
				{
					commands.push(command);
				}
			}
		}
		let colors = design::palette_for(&anchor.ctx);
		let popout_width = design::clamped_popup_width(&anchor.ctx, 340.0);
		let mut open = self.account_menu.open;
		egui::Popup::from_response(anchor)
			.id(anchor.id.with("account-menu"))
			.open_bool(&mut open)
			.align(egui::RectAlign::TOP_START)
			.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
			.width(popout_width)
			.frame(
				egui::Frame::popup(&anchor.ctx.style_of(anchor.ctx.theme()))
					.fill(colors.raised)
					.inner_margin(0)
					.corner_radius(design::RADIUS_OVERLAY),
			)
			.show(|ui| {
				ui.set_width(popout_width);
				let height = (ui.ctx().content_rect().height() - 90.0).clamp(180.0, 620.0);
				// Expand egui's default 400px Area allowance so the menu can show its full height.
				ui.set_max_height(height);
				egui::ScrollArea::vertical()
					.max_height(height)
					.auto_shrink([false, true])
					.show(ui, |ui| self.account_menu_contents(ui, state, commands));
			});
		self.account_menu.open = open && !std::mem::take(&mut self.account_menu.close);
		if !self.account_menu.custom_dialog_deferred {
			let ctx = anchor.ctx.clone();
			self.show_custom_status_dialog(&ctx, state);
		}
	}

	/// Renders the custom status dialog at top level so it remains reachable in compact mode.
	pub(super) fn show_custom_status_dialog(&mut self, ctx: &egui::Context, state: &mut State) {
		if let Some(generation) = self.account_menu.generation {
			if generation != state.generation {
				self.account_menu = AccountMenu {
					generation: Some(state.generation),
					custom_dialog_deferred: self.account_menu.custom_dialog_deferred,
					..Default::default()
				};
			}
		} else {
			self.account_menu.generation = Some(state.generation);
		}
		if self.account_menu.custom_open {
			let response = crate::dialog::Dialog::new(
				"custom-status-editor",
				crate::i18n::translate("account-menu-account-menu-custom-status"),
			)
			.subtitle(crate::i18n::translate(
				"account-menu-account-menu-shown-next-to-your-name-across-discord",
			))
			.width(420.0)
			.show(ctx, |d| {
				d.content(|ui| self.custom_status_editor(ui, state));
				d.footer(|ui| self.custom_status_actions(ui));
			});
			if response.close {
				self.account_menu.custom_open = false;
			}
		}
	}

	fn account_menu_contents(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		let colors = design::palette(ui);
		let (banner, _) =
			ui.allocate_exact_size(vec2(ui.available_width(), 64.0), egui::Sense::hover());
		let corner = egui::CornerRadius {
			nw: design::RADIUS_OVERLAY,
			ne: design::RADIUS_OVERLAY,
			sw: 0,
			se: 0,
		};
		if let Some(profile) = &state.own_profile.data {
			self.avatars
				.paint_banner(ui, profile, banner, corner, state.demo);
		} else {
			ui.painter().rect_filled(
				banner,
				corner,
				design::mix(colors.accent, colors.base, 0.55),
			);
		}
		if let Some(user) = &state.user {
			let avatar = egui::Rect::from_min_size(
				banner.left_bottom() + vec2(14.0, -38.0),
				vec2(72.0, 72.0),
			);
			// Thick popover-coloured ring, as Discord punches the avatar out of the banner.
			ui.painter()
				.circle_filled(avatar.center(), 42.0, colors.raised);
			ui.scope_builder(egui::UiBuilder::new().max_rect(avatar), |ui| {
				self.avatars.with_avatar_animation(true, |avatars| {
					avatars.show(ui, user, 72.0, state.demo)
				});
			});
			// Same 6 px ring as the avatar, so the dot is cut out of the banner alike.
			let dot = avatar.right_bottom() - egui::Vec2::splat(12.0);
			ui.painter().circle_filled(dot, 17.5, colors.raised);
			presence_dot(
				ui.painter(),
				dot,
				11.5,
				self.own_presence.status,
				colors.raised,
			);
			ui.add_space((avatar.bottom() + 12.0 - ui.cursor().top()).max(0.0));
		} else {
			ui.add_space(12.0);
		}
		egui::Frame::new()
			.inner_margin(egui::Margin {
				left: 12,
				right: 12,
				top: 0,
				bottom: 12,
			})
			.show(ui, |ui| {
				ui.set_width(ui.available_width());
				self.account_identity_card(ui, state, commands);
				if let Some(user) = &state.user {
					let guild = state
						.selected
						.and_then(|id| state.channel(id))
						.and_then(|c| c.guild);
					let (_, _, activities, _) = profiles::presence(state, user.id, guild);
					if !activities.is_empty() {
						ui.add_space(8.0);
						profiles::activity_list(
							ui,
							egui::Id::unique(("account-activity", user.id)),
							activities,
							&mut self.avatars,
							state.demo,
							(colors.base, colors.muted),
						);
					}
				}
				ui.add_space(8.0);
				ui.spacing_mut().item_spacing.y = 2.0;
				self.account_status_row(ui);
				self.account_custom_status_row(ui);
				self.account_switcher(ui, state);
			});
	}

	/// Other accounts remembered on this device, plus a row to remember one more.
	fn account_switcher(&mut self, ui: &mut egui::Ui, state: &State) {
		let colors = design::palette(ui);
		let current = state.user.as_ref().map(|user| user.id);
		// Bounded by MAX_SAVED_ACCOUNTS; cloned so the avatar cache stays mutably borrowable.
		let others: Vec<model::SavedAccount> = self
			.accounts
			.iter()
			.filter(|account| Some(account.id) != current)
			.cloned()
			.collect();
		ui.add_space(10.0);
		let (line, _) =
			ui.allocate_exact_size(vec2(ui.available_width(), 1.0), egui::Sense::hover());
		ui.painter().rect_filled(line, 0, colors.border);
		ui.add_space(10.0);
		ui.label(design::eyebrow(
			ui,
			crate::i18n::translate("account-menu-account-switcher-switch-accounts"),
			colors.muted,
		));
		ui.add_space(4.0);
		for account in &others {
			self.account_switcher_row(ui, account, state.demo);
		}
		let response = ui
			.scope(|ui| {
				let width = ui.available_width();
				ui.spacing_mut().button_padding = vec2(34.0, 10.0);
				ui.add(
					egui::Button::new(())
						.left_text(
							design::medium(
								ui,
								crate::i18n::translate(
									"account-menu-account-switcher-add-an-account",
								),
								design::FONT_BODY,
							)
							.color(colors.text_strong),
						)
						.frame_when_inactive(false)
						.corner_radius(design::RADIUS_CONTROL)
						.min_size(vec2(width, 40.0)),
				)
			})
			.inner;
		icons::paint(
			ui.painter(),
			icons::Icon::Plus,
			egui::Rect::from_center_size(
				egui::pos2(response.rect.left() + 17.0, response.rect.center().y),
				egui::Vec2::splat(17.0),
			),
			colors.muted,
		);
		if response.clicked() {
			self.add_account_requested = true;
			self.account_menu.close = true;
		}
	}

	/// One saved account: click to switch, trailing bin to forget it on this device.
	fn account_switcher_row(
		&mut self,
		ui: &mut egui::Ui,
		account: &model::SavedAccount,
		demo: bool,
	) {
		let colors = design::palette(ui);
		let (rect, _) =
			ui.allocate_exact_size(vec2(ui.available_width(), 44.0), egui::Sense::hover());
		let bin = egui::Rect::from_center_size(
			egui::pos2(rect.right() - 20.0, rect.center().y),
			egui::Vec2::splat(28.0),
		);
		let user = account.user();
		let avatar = egui::Rect::from_center_size(
			egui::pos2(rect.left() + 22.0, rect.center().y),
			egui::Vec2::splat(32.0),
		);
		let text = egui::Rect::from_min_max(
			egui::pos2(rect.left() + 48.0, rect.top() + 3.0),
			egui::pos2(bin.left() - 8.0, rect.bottom() - 3.0),
		);
		let enabled = ui.is_enabled();
		let bg_slot = ui.painter().add(egui::Shape::Noop);
		ui.scope_builder(egui::UiBuilder::new().max_rect(avatar), |ui| {
			self.avatars.show_plain(ui, &user, 32.0, demo);
		});
		ui.scope_builder(egui::UiBuilder::new().max_rect(text), |ui| {
			ui.spacing_mut().item_spacing.y = 0.0;
			ui.add(
				egui::Label::new(
					design::medium(ui, account.label(), design::FONT_BODY)
						.color(colors.text_strong),
				)
				.truncate()
				.selectable(false),
			);
			ui.add(
				egui::Label::new(
					RichText::new(&account.name)
						.size(design::FONT_CAPTION)
						.color(colors.muted),
				)
				.truncate()
				.selectable(false),
			);
		});
		// Registered after the contents so the row, not a label, receives the click.
		let row = ui.interact(
			rect,
			ui.scope_id().with(("switch-account", account.id.0)),
			egui::Sense::click(),
		);
		let forget = ui.interact(
			bin,
			ui.scope_id().with(("forget-account", account.id.0)),
			egui::Sense::click(),
		);
		let row_radius = design::RADIUS_CONTROL;
		let bin_radius = design::inner_radius(row_radius, 2);
		let row_hot = enabled && (row.hovered() || row.has_focus());
		let forget_hot = enabled && (forget.hovered() || forget.has_focus());
		if row_hot {
			ui.painter().set(
				bg_slot,
				egui::Shape::rect_filled(rect, row_radius, colors.hover),
			);
		}
		if forget_hot {
			ui.painter()
				.rect_filled(bin, bin_radius, colors.danger.gamma_multiply(0.16));
		}
		// Same affordance as the sign-in screen's saved accounts.
		icons::paint(
			ui.painter(),
			icons::Icon::Close,
			bin.shrink(8.0),
			if forget_hot {
				colors.danger
			} else {
				colors.muted
			},
		);
		if row.has_focus() {
			design::focus_outline(ui, &row, row_radius);
		}
		if forget.has_focus() {
			design::focus_outline(ui, &forget, bin_radius);
		}
		row.widget_info(|| {
			egui::WidgetInfo::labeled(
				egui::Role::Button,
				enabled,
				format!(
					"{} {}",
					crate::i18n::translate("account-menu-account-switcher-row-switch-to"),
					account.label()
				),
			)
		});
		forget.widget_info(|| {
			egui::WidgetInfo::labeled(
				egui::Role::Button,
				enabled,
				format!(
					"{} {}",
					crate::i18n::translate("account-menu-account-switcher-row-forget"),
					account.label()
				),
			)
		});
		let forget = forget.on_hover_text(crate::i18n::translate(
			"account-menu-account-switcher-row-forget-this-account-on-this-device",
		));
		if forget.clicked() {
			self.forget_account_requested = Some(account.id);
			self.account_menu.close = true;
		} else if row.clicked() {
			self.switch_account_requested = Some(account.id);
			self.account_menu.close = true;
		}
	}

	/// Name, handle and current custom status, grouped on the sunken card Discord uses.
	fn account_identity_card(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		let colors = design::palette(ui);
		egui::Frame::new()
			.fill(colors.base)
			.corner_radius(design::RADIUS_CONTROL)
			.inner_margin(12)
			.show(ui, |ui| {
				ui.set_width(ui.available_width());
				ui.spacing_mut().item_spacing.y = 2.0;
				let profile = state.own_profile.data.as_ref();
				let name = profile
					.and_then(|p| p.global_name.as_deref())
					.or_else(|| state.user.as_ref().map(|u| u.name.as_str()))
					.map(str::to_owned)
					.unwrap_or_else(|| crate::i18n::translate("your-account"));
				ui.add(
					egui::Label::new(
						design::semibold(ui, &name, design::FONT_PAGE_COMPACT)
							.color(colors.text_strong),
					)
					.wrap(),
				);
				if let Some(profile) = profile {
					ui.add(
						egui::Label::new(
							design::medium(ui, &profile.username, design::FONT_BODY)
								.color(colors.muted),
						)
						.wrap(),
					);
					if !profile.pronouns.is_empty() {
						ui.add(
							egui::Label::new(
								RichText::new(&profile.pronouns)
									.size(design::FONT_CAPTION)
									.color(colors.muted),
							)
							.wrap(),
						);
					}
				}
				if self.own_presence.has_custom_status() {
					ui.add_space(10.0);
					let (line, _) = ui
						.allocate_exact_size(vec2(ui.available_width(), 1.0), egui::Sense::hover());
					ui.painter().rect_filled(line, 0, colors.border);
					ui.add_space(10.0);
					let mut clear_clicked = false;
					ui.allocate_ui_with_layout(
						vec2(ui.available_width(), 24.0),
						egui::Layout::right_to_left(egui::Align::Center),
						|ui| {
							ui.spacing_mut().item_spacing.x = 6.0;
							if icons::button(
								ui,
								icons::Icon::Close,
								22.0,
								&crate::i18n::translate("profiles-status-clear"),
							)
							.clicked()
							{
								clear_clicked = true;
							}
							ui.with_layout(
								egui::Layout::left_to_right(egui::Align::Center),
								|ui| {
									profiles::custom_status_row(
										ui,
										&mut self.avatars,
										state.demo,
										self.own_presence.emoji.as_ref(),
										(!self.own_presence.custom_status.is_empty())
											.then_some(self.own_presence.custom_status.as_str()),
										design::FONT_BODY,
										colors.text,
										true,
									);
								},
							);
						},
					);
					if clear_clicked {
						self.clear_custom_status();
					}
				}
				if state.own_profile.loading {
					ui.add_space(6.0);
					ui.label(
						RichText::new(crate::i18n::translate(
							"account-menu-account-identity-card-loading-profile",
						))
						.small()
						.color(colors.muted),
					);
				}
				if let Some(error) = state.own_profile.error {
					ui.add_space(6.0);
					design::notice(ui, design::Level::Error, error);
					ui.add_space(6.0);
					if design::compact_button(
						ui,
						"account-menu-account-identity-card-reload-profile",
						design::ButtonKind::Outline,
					)
					.clicked() && let Some(command) = state.load_own_profile()
					{
						commands.push(command);
					}
				}
			});
	}

	/// Presence row: status dot, label and a chevron opening the status menu.
	fn account_status_row(&mut self, ui: &mut egui::Ui) {
		let colors = design::palette(ui);
		let status = self.own_presence.status;
		let label = design::medium(
			ui,
			crate::i18n::translate_if_key(presence_status_key(status)),
			14.0,
		)
		.color(colors.text_strong);
		let response = ui
			.scope(|ui| {
				let width = ui.available_width();
				ui.spacing_mut().button_padding = vec2(34.0, 10.0);
				egui::containers::menu::MenuButton::from_button(
					egui::Button::new(())
						.left_text(label)
						.frame_when_inactive(false)
						.corner_radius(design::RADIUS_CONTROL)
						.min_size(vec2(width, 40.0)),
				)
				.ui(ui, |ui| self.presence_menu(ui))
				.0
			})
			.inner;
		let rect = response.rect;
		let background = if response.is_pointer_button_down_on() {
			colors.selected
		} else if response.hovered() || response.has_focus() {
			ui.visuals().widgets.hovered.weak_bg_fill
		} else {
			colors.raised
		};
		design::focus_outline(ui, &response, design::RADIUS_CONTROL);
		presence_dot(
			ui.painter(),
			egui::pos2(rect.left() + 17.0, rect.center().y),
			5.0,
			status,
			background,
		);
		icons::paint(
			ui.painter(),
			icons::Icon::ChevronRight,
			egui::Rect::from_center_size(
				egui::pos2(rect.right() - 18.0, rect.center().y),
				egui::Vec2::splat(16.0),
			),
			colors.muted,
		);
	}

	fn presence_menu(&mut self, ui: &mut egui::Ui) {
		let colors = design::palette(ui);
		let width = 260.0_f32
			.min(ui.ctx().content_rect().width() - 48.0)
			.max(160.0);
		ui.set_width(width);
		for status in PresenceStatus::ALL {
			let label = crate::i18n::translate_if_key(presence_status_key(status));
			let description = crate::i18n::translate_if_key(match status {
				PresenceStatus::DoNotDisturb => {
					"account-menu-presence-menu-you-will-not-receive-desktop-notifications"
				}
				PresenceStatus::Invisible => "account-menu-presence-menu-you-will-appear-offline",
				_ => "",
			});
			let desc_galley = (!description.is_empty()).then(|| {
				ui.painter().layout(
					description,
					egui::FontId::proportional(12.0),
					colors.muted,
					(width - 46.0).max(80.0),
				)
			});
			let height = desc_galley
				.as_ref()
				.map_or(40.0, |galley| (galley.size().y + 38.0).max(58.0));
			let response = ui.add_sized(
				[ui.available_width(), height],
				egui::Button::new("")
					.frame_when_inactive(false)
					.corner_radius(design::RADIUS_CONTROL),
			);
			response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
			design::focus_outline(ui, &response, design::RADIUS_CONTROL);
			let x = response.rect.left() + 34.0;
			let y = response.rect.top() + if desc_galley.is_none() { 11.0 } else { 10.0 };
			let background = if response.is_pointer_button_down_on() {
				colors.selected
			} else if response.hovered() || response.has_focus() {
				ui.visuals().widgets.hovered.weak_bg_fill
			} else {
				ui.visuals().window_fill
			};
			let dot_y = if desc_galley.is_none() {
				response.rect.center().y
			} else {
				y + 9.0
			};
			presence_dot(
				ui.painter(),
				egui::pos2(response.rect.left() + 17.0, dot_y),
				5.0,
				status,
				background,
			);
			let mut label_job = egui::text::LayoutJob::simple_singleline(
				label.clone(),
				egui::FontId::new(14.0, design::medium_family(ui.ctx())),
				colors.text_strong,
			);
			label_job.wrap = egui::text::TextWrapping::truncate_at_width((width - 46.0).max(40.0));
			let label_galley = ui.painter().layout_job(label_job);
			ui.painter()
				.galley(egui::pos2(x, y), label_galley, colors.text_strong);
			if let Some(galley) = desc_galley {
				ui.painter()
					.galley(egui::pos2(x, y + 21.0), galley, colors.muted);
			}
			if response.clicked() {
				if self.own_presence.status != status {
					self.own_presence.status = status;
					self.own_presence_changed = true;
				}
				ui.close();
			}
			if status == PresenceStatus::Online {
				ui.separator();
			}
		}
	}

	/// Custom status row: smiley to write one, pencil once a status is set.
	fn account_custom_status_row(&mut self, ui: &mut egui::Ui) {
		let colors = design::palette(ui);
		let set = self.own_presence.has_custom_status();
		let label = if set {
			"account-menu-custom-status-edit"
		} else {
			"account-menu-custom-status-set"
		};
		let text = design::medium(ui, crate::i18n::translate_if_key(label), design::FONT_BODY)
			.color(colors.text_strong);
		let response = ui
			.scope(|ui| {
				let width = ui.available_width();
				ui.spacing_mut().button_padding = vec2(34.0, 10.0);
				ui.add(
					egui::Button::new(())
						.left_text(text)
						.frame_when_inactive(false)
						.corner_radius(design::RADIUS_CONTROL)
						.min_size(vec2(width, 40.0)),
				)
			})
			.inner;
		icons::paint(
			ui.painter(),
			if set {
				icons::Icon::Pencil
			} else {
				icons::Icon::Smile
			},
			egui::Rect::from_center_size(
				egui::pos2(response.rect.left() + 17.0, response.rect.center().y),
				egui::Vec2::splat(17.0),
			),
			colors.muted,
		);
		if response.clicked() {
			self.open_custom_status_editor();
		}
	}
	/// Opens the custom status dialog on the current status, as its pencil does.
	pub(super) fn open_custom_status_editor(&mut self) {
		self.account_menu
			.draft
			.clone_from(&self.own_presence.custom_status);
		self.account_menu
			.emoji_draft
			.clone_from(&self.own_presence.emoji);
		self.account_menu.clear_after = ClearAfter::nearest(self.own_presence_expires);
		self.account_menu.custom_open = true;
	}
	/// Clears the custom status and its deadline; the presence update follows.
	pub(super) fn clear_custom_status(&mut self) {
		self.account_menu.draft.clear();
		self.account_menu.emoji_draft = None;
		self.account_menu.clear_after = ClearAfter::Never;
		self.own_presence_expires = None;
		self.own_presence.expires_at_ms = None;
		if self.own_presence.has_custom_status() {
			self.own_presence.custom_status.clear();
			self.own_presence.emoji = None;
			self.own_presence_changed = true;
		}
	}
	/// "Clear after" dropdown, matching the presence rows: value on the left, chevron right.
	fn clear_after_row(&mut self, ui: &mut egui::Ui) -> egui::Response {
		let colors = design::palette(ui);
		let chosen = self.account_menu.clear_after;
		let label = design::medium(ui, chosen.label(), 14.0).color(colors.text_strong);
		let response = ui
			.scope(|ui| {
				let width = ui.available_width();
				ui.spacing_mut().button_padding = vec2(14.0, 10.0);
				egui::containers::menu::MenuButton::from_button(
					egui::Button::new(())
						.left_text(label)
						.frame_when_inactive(false)
						.corner_radius(8)
						.min_size(vec2(width, 44.0)),
				)
				.ui(ui, |ui| {
					ui.set_width(220.0_f32.min(ui.ctx().content_rect().width() - 48.0));
					for choice in ClearAfter::ALL {
						let picked = choice == chosen;
						let response = ui.add_sized(
							[ui.available_width(), 36.0],
							egui::Button::new(())
								.left_text(
									design::medium(ui, choice.label(), 14.0)
										.color(colors.text_strong),
								)
								.frame_when_inactive(picked)
								.corner_radius(6),
						);
						if response.clicked() {
							self.account_menu.clear_after = choice;
							ui.close();
						}
					}
				})
				.0
			})
			.inner;
		let rect = response.rect;
		ui.painter().rect_stroke(
			rect,
			8,
			egui::Stroke::new(1.0, colors.border),
			egui::StrokeKind::Inside,
		);
		icons::paint(
			ui.painter(),
			icons::Icon::ChevronDown,
			egui::Rect::from_center_size(
				egui::pos2(rect.right() - 18.0, rect.center().y),
				egui::Vec2::splat(14.0),
			),
			colors.muted,
		);
		response
	}

	/// Live preview, bounded field and footer actions, styled like Discord's dialog.
	fn custom_status_editor(&mut self, ui: &mut egui::Ui, state: &mut State) {
		let colors = design::palette(ui);
		let draft = self.account_menu.draft.trim().to_owned();
		let emoji_draft = self.account_menu.emoji_draft.clone();
		egui::Frame::new()
			.fill(colors.base)
			.corner_radius(8)
			.inner_margin(12)
			.show(ui, |ui| {
				ui.set_width(ui.available_width());
				ui.horizontal(|ui| {
					ui.spacing_mut().item_spacing.x = 10.0;
					let name = if let Some(user) = &state.user {
						self.avatars.show(ui, user, 40.0, state.demo);
						state
							.own_profile
							.data
							.as_ref()
							.and_then(|p| p.global_name.as_deref())
							.unwrap_or(user.name.as_str())
							.to_owned()
					} else {
						design::avatar(ui, &crate::i18n::translate("pending-show-you"), 40.0);
						crate::i18n::translate("your-account")
					};
					let width = ui.available_width();
					ui.vertical(|ui| {
						ui.set_width(width);
						ui.spacing_mut().item_spacing.y = 2.0;
						ui.add(
							egui::Label::new(
								design::semibold(ui, &name, 15.0).color(colors.text_strong),
							)
							.truncate(),
						);
						if draft.is_empty() && emoji_draft.is_none() {
							ui.add(
								egui::Label::new(
									RichText::new(crate::i18n::translate(
										"account-menu-custom-status-editor-no-custom-status",
									))
									.size(13.0)
									.color(colors.muted),
								)
								.truncate(),
							);
						} else {
							profiles::custom_status_row(
								ui,
								&mut self.avatars,
								state.demo,
								emoji_draft.as_ref(),
								(!draft.is_empty()).then_some(draft.as_str()),
								13.0,
								colors.text,
								false,
							);
						}
					});
				});
			});
		ui.add_space(16.0);
		let label = dialog::label(ui, "account-menu-custom-status-editor-status-text");
		let emoji_channel = state.selected.unwrap_or(model::Id(0));
		ui.horizontal(|ui| {
			ui.spacing_mut().item_spacing.x = 6.0;
			let (trigger_rect, trigger) =
				ui.allocate_exact_size(vec2(38.0, 38.0), egui::Sense::click());
			let hot = trigger.hovered() || trigger.has_focus();
			ui.painter().rect(
				trigger_rect,
				8,
				if hot { colors.hover } else { colors.base },
				egui::Stroke::new(1.0, colors.border),
				egui::StrokeKind::Inside,
			);
			if let Some(emoji) = &self.account_menu.emoji_draft {
				if let Some(id) = emoji.id {
					if let Some(image) =
						self.avatars
							.custom_emoji(ui.ctx(), id, emoji.animated, 20.0, state.demo)
					{
						image.paint_at(
							ui,
							egui::Rect::from_center_size(trigger_rect.center(), vec2(20.0, 20.0)),
						);
					} else {
						ui.painter().text(
							trigger_rect.center(),
							egui::Align2::CENTER_CENTER,
							":",
							egui::FontId::proportional(14.0),
							colors.text_strong,
						);
					}
				} else {
					ui.painter().text(
						trigger_rect.center(),
						egui::Align2::CENTER_CENTER,
						&emoji.name,
						egui::FontId::proportional(18.0),
						colors.text_strong,
					);
				}
			} else {
				icons::paint(
					ui.painter(),
					icons::Icon::Smile,
					egui::Rect::from_center_size(trigger_rect.center(), vec2(18.0, 18.0)),
					colors.muted,
				);
			}
			let trigger = trigger.on_hover_text(crate::i18n::translate("custom-status-pick-emoji"));
			if trigger.clicked() {
				self.account_menu.emoji_picker.open_choice(
					state,
					emoji_channel,
					&trigger,
					self.account_menu.emoji_draft.is_some(),
				);
			}
			if let Some(choice) = self.account_menu.emoji_picker.show_choice(
				ui,
				state,
				emoji_channel,
				&mut self.avatars,
				&trigger,
			) {
				self.account_menu.emoji_draft = choice.and_then(|picked| {
					let name = picked.name?;
					let animated = picked.id.is_some_and(|id| {
						state.guilds.iter().any(|guild| {
							guild
								.emojis
								.as_ref()
								.is_some_and(|list| list.iter().any(|e| e.id == id && e.animated))
						})
					});
					let emoji = model::CustomStatusEmoji {
						id: picked.id,
						name,
						animated,
					};
					emoji.valid().then_some(emoji)
				});
			}
			if self.account_menu.emoji_draft.is_some()
				&& icons::button(
					ui,
					icons::Icon::Close,
					24.0,
					&crate::i18n::translate("custom-status-clear-emoji"),
				)
				.clicked()
			{
				self.account_menu.emoji_draft = None;
			}
			dialog::input(
				ui,
				egui::TextEdit::singleline(&mut self.account_menu.draft)
					.align(egui::Align2::LEFT_CENTER)
					.id_salt(("account-custom-status", state.generation))
					.hint_text(crate::i18n::translate(
						"account-menu-custom-status-editor-what-s-on-your-mind",
					))
					.char_limit(128),
			)
			.labelled_by(label.id);
		});
		let (_, valid, _) = self.custom_status_draft();
		ui.add_space(4.0);
		// A bounded row: a bare right-to-left layout here takes the dialog's whole remaining
		// height and the size never settles.
		ui.horizontal(|ui| {
			ui.set_height(14.0);
			ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
				let used = self.account_menu.draft.chars().count();
				ui.label(
					RichText::new(format!("{used}/128"))
						.font(design::numeric_font(design::FONT_CAPTION))
						.color(if used > 112 {
							colors.danger
						} else {
							colors.muted
						}),
				);
			});
		});
		ui.add_space(12.0);
		let label = dialog::label(ui, "account-menu-custom-status-editor-clear-after");
		self.clear_after_row(ui).labelled_by(label.id);
		// The deadline is local to this client, so name the moment rather than implying
		// Discord will clear it for you.
		if let Some(clears) = self.account_menu.clear_after.clears_at() {
			dialog::hint(
				ui,
				&format!(
					"{} {clears}.",
					crate::i18n::translate("account-menu-custom-status-editor-serein-clears-it")
				),
			);
		}
		if !valid {
			ui.add_space(8.0);
			dialog::notice(
				ui,
				dialog::Level::Error,
				"account-menu-custom-status-editor-use-up-to-128-characters-without-control-characters",
			);
		}
		if !self.own_presence_status.is_empty() {
			dialog::hint(ui, self.own_presence_status);
		}
	}

	/// Trimmed draft, whether it is publishable, and whether it differs from what is live.
	fn custom_status_draft(&self) -> (String, bool, bool) {
		let draft = self.account_menu.draft.trim().to_owned();
		let has_status = !draft.is_empty() || self.account_menu.emoji_draft.is_some();
		let valid = model::OwnPresence {
			status: self.own_presence.status,
			custom_status: draft.clone(),
			emoji: self.account_menu.emoji_draft.clone(),
			expires_at_ms: None,
		}
		.valid();
		let changed = draft != self.own_presence.custom_status
			|| self.account_menu.emoji_draft != self.own_presence.emoji
			|| (has_status
				&& ClearAfter::nearest(self.own_presence_expires) != self.account_menu.clear_after);
		(draft, valid, changed)
	}

	/// Footer actions: Apply publishes the draft, Clear removes the live status.
	fn custom_status_actions(&mut self, ui: &mut egui::Ui) {
		let (draft, valid, changed) = self.custom_status_draft();
		let has_status = !draft.is_empty() || self.account_menu.emoji_draft.is_some();
		if ui
			.add_enabled_ui(valid && changed, |ui| {
				dialog::action(
					ui,
					"account-menu-custom-status-actions-apply",
					dialog::Action::Primary,
				)
			})
			.inner
			.clicked()
		{
			self.own_presence.custom_status = draft;
			self.own_presence.emoji = self.account_menu.emoji_draft.clone();
			self.account_menu
				.draft
				.clone_from(&self.own_presence.custom_status);
			self.own_presence_expires = has_status
				.then(|| self.account_menu.clear_after.deadline())
				.flatten();
			self.own_presence.expires_at_ms = self.own_presence_expires;
			self.own_presence_changed = true;
		}
		let clearable = self.own_presence.has_custom_status()
			|| !self.account_menu.draft.is_empty()
			|| self.account_menu.emoji_draft.is_some();
		if ui
			.add_enabled_ui(clearable, |ui| {
				dialog::action(
					ui,
					"account-menu-custom-status-actions-clear",
					dialog::Action::Outline,
				)
			})
			.inner
			.clicked()
		{
			self.clear_custom_status();
		}
	}
}

pub(super) fn presence_status_key(status: PresenceStatus) -> &'static str {
	match status {
		PresenceStatus::Online => "status-online",
		PresenceStatus::Idle => "status-idle",
		PresenceStatus::DoNotDisturb => "status-dnd",
		PresenceStatus::Invisible => "account-menu-status-invisible",
	}
}

/// Presence dot with Discord's status glyphs punched out in the surface colour.
fn presence_dot(
	painter: &egui::Painter,
	center: egui::Pos2,
	radius: f32,
	status: PresenceStatus,
	background: egui::Color32,
) {
	profiles::paint_status(
		painter,
		center,
		radius,
		status.wire(),
		false,
		(background, 0.0),
	);
}

#[cfg(test)]
mod tests {
	use super::*;
	use egui::{Event, Pos2, Rect};

	#[test]
	fn status_expiration_uses_the_offset_at_each_deadline() {
		let _zone = crate::local_time::pin_timezone("America/New_York");
		crate::local_time::set_format(
			model::TimeFormat::TwentyFourHour,
			crate::i18n::Language::English,
		);
		for (now, midnight, hour_label) in [
			(1_772_951_400, 1_773_028_800, "03:30"),
			(1_793_511_000, 1_793_595_600, "01:30"),
		] {
			let _clock =
				crate::local_time::pin_now(time::OffsetDateTime::from_unix_timestamp(now).unwrap());
			assert_eq!(ClearAfter::Today.deadline(), Some(midnight * 1000));
			assert!(ClearAfter::Hour.clears_at().unwrap().contains(hour_label));
		}
	}

	#[test]
	fn status_today_handles_a_skipped_local_midnight() {
		let _zone = crate::local_time::pin_timezone("America/Sao_Paulo");
		crate::local_time::set_format(
			model::TimeFormat::TwentyFourHour,
			crate::i18n::Language::English,
		);
		let _clock = crate::local_time::pin_now(
			time::OffsetDateTime::from_unix_timestamp(1_541_257_200).unwrap(),
		);
		assert_eq!(ClearAfter::Today.deadline(), Some(1_541_300_400_000));
		assert!(ClearAfter::Today.clears_at().unwrap().contains("01:00"));
	}

	fn frame(
		ctx: &egui::Context,
		view: &mut MessagingUi,
		state: &mut State,
		size: egui::Vec2,
		events: Vec<Event>,
	) -> Vec<(String, Rect)> {
		let mut text = vec![];
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
				events,
				..Default::default()
			},
			|ui| {
				egui::Panel::bottom("test-account-footer").show(ui, |ui| {
					let mut commands = vec![];
					view.account_card(ui, state, &mut commands);
					assert!(commands.is_empty());
				});
			},
		);
		fn collect(shape: &egui::Shape, labels: &mut Vec<(String, Rect)>) {
			match shape {
				egui::Shape::Text(t) => labels.push((
					t.galley.job.text.clone(),
					Rect::from_min_size(t.pos, t.galley.size()),
				)),
				egui::Shape::Vec(shapes) => {
					for shape in shapes {
						collect(shape, labels);
					}
				}
				_ => {}
			}
		}
		for shape in &output.shapes {
			collect(&shape.shape, &mut text);
		}
		assert!(output.platform_output.commands.is_empty());
		output.drop_without_applying_deltas();
		text
	}
	fn click(
		ctx: &egui::Context,
		view: &mut MessagingUi,
		state: &mut State,
		size: egui::Vec2,
		position: Pos2,
	) {
		for pressed in [true, false] {
			frame(
				ctx,
				view,
				state,
				size,
				vec![
					Event::PointerMoved(position),
					Event::PointerButton {
						pos: position,
						button: egui::PointerButton::Primary,
						pressed,
						modifiers: egui::Modifiers::NONE,
					},
				],
			);
		}
	}
	fn locate(text: &[(String, Rect)], label: &str) -> Pos2 {
		text.iter()
			.find(|(text, _)| text == label)
			.unwrap_or_else(|| panic!("Missing {label}: {text:?}"))
			.1
			.center()
	}
	fn alt_account() -> model::SavedAccount {
		model::SavedAccount {
			id: model::Id(424_242),
			name: "synthetic-alt".into(),
			display: Some("Synthetic Alt".into()),
			avatar: None,
			discriminator: 0,
			has_token: true,
		}
	}

	#[test]
	fn switcher_lists_other_accounts_without_the_signed_in_one() {
		let size = vec2(340.0, 900.0);
		for demo in [true, false] {
			let ctx = egui::Context::default();
			design::apply(&ctx);
			let mut state = test_support::demo_state();
			state.demo = demo;
			let own = state.user.as_ref().unwrap().clone();
			state.own_profile.data = Some(profiles::synthetic(&own, None));
			// The signed-in account is remembered too, and never offered as a switch target.
			let mut view = MessagingUi {
				accounts: vec![
					model::SavedAccount {
						id: own.id,
						name: own.name.clone(),
						display: Some("Signed in already".into()),
						avatar: None,
						discriminator: own.discriminator,
						has_token: true,
					},
					alt_account(),
				],
				..Default::default()
			};
			view.preview_account_menu(state.generation);
			for _ in 0..3 {
				frame(&ctx, &mut view, &mut state, size, vec![]);
			}
			let text = frame(&ctx, &mut view, &mut state, size, vec![]);
			let listed = |label: &str| text.iter().any(|(value, _)| value == label);
			assert!(listed("Switch accounts"));
			assert!(listed("Synthetic Alt"));
			assert!(listed("synthetic-alt"));
			assert!(listed("Add an account"));
			// The signed-in account is remembered but never listed as a switch target.
			assert!(!listed("Signed in already"));
			click(
				&ctx,
				&mut view,
				&mut state,
				size,
				locate(&text, "Add an account"),
			);
			assert!(view.add_account_requested);
			assert!(!view.account_menu.open);
			assert_eq!(view.switch_account_requested, None);
		}
	}

	#[test]
	fn account_menu_with_custom_status_stays_bounded_across_frames() {
		let size = vec2(400.0, 900.0);
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut state = test_support::demo_state();
		let own = state.user.as_ref().unwrap().clone();
		state.own_profile.data = Some(profiles::synthetic(&own, None));
		let mut view = MessagingUi {
			accounts: vec![alt_account()],
			..Default::default()
		};
		view.own_presence.custom_status = "Reviewing pull requests".into();
		view.preview_account_menu(state.generation);
		let mut last_text = Vec::new();
		for _ in 0..6 {
			last_text = frame(&ctx, &mut view, &mut state, size, vec![]);
		}
		let find_in_popup = |label: &str| {
			last_text
				.iter()
				.find(|(text, rect)| text == label && rect.bottom() < 850.0)
				.map(|(_, rect)| *rect)
				.unwrap_or_else(|| panic!("Missing popup {label}: {last_text:?}"))
		};
		let status_rect = find_in_popup("Reviewing pull requests");
		let add_rect = find_in_popup("Add an account");
		assert!(
			status_rect.height() < 40.0,
			"custom status row blew up: {status_rect:?}"
		);
		assert!(
			add_rect.top() > status_rect.bottom(),
			"menu rows should sit below custom status: status={status_rect:?} add={add_rect:?}"
		);
		assert!(
			add_rect.bottom() <= size.y,
			"account menu overflowed viewport: {add_rect:?}"
		);
	}

	#[test]
	fn switcher_row_separates_switching_from_forgetting() {
		let account = alt_account();
		let row = |view: &mut MessagingUi, ctx: &egui::Context, events: Vec<Event>| {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(300.0, 120.0))),
					events,
					..Default::default()
				},
				|ui| {
					ui.scope_builder(
						egui::UiBuilder::new()
							.max_rect(Rect::from_min_size(Pos2::ZERO, vec2(300.0, 44.0))),
						|ui| view.account_switcher_row(ui, &account, false),
					);
				},
			);
			output.drop_without_applying_deltas();
		};
		// The row spans the full width; the trailing bin owns only its own corner.
		for (position, switches) in [
			(Pos2::new(120.0, 22.0), true),
			(Pos2::new(280.0, 22.0), false),
		] {
			let ctx = egui::Context::default();
			design::apply(&ctx);
			let mut view = MessagingUi::default();
			// The pointer lands on widgets registered by an earlier frame.
			row(&mut view, &ctx, vec![]);
			for pressed in [true, false] {
				row(
					&mut view,
					&ctx,
					vec![
						Event::PointerMoved(position),
						Event::PointerButton {
							pos: position,
							button: egui::PointerButton::Primary,
							pressed,
							modifiers: egui::Modifiers::NONE,
						},
					],
				);
			}
			assert_eq!(
				view.switch_account_requested,
				switches.then_some(account.id)
			);
			assert_eq!(
				view.forget_account_requested,
				(!switches).then_some(account.id)
			);
			// The popout owns `open`; rows only ask it to close.
			assert!(view.account_menu.close);
		}
	}

	#[test]
	fn account_menu_opens_applies_clears_and_closes_across_themes_and_sizes() {
		for light in [false, true] {
			for size in [vec2(340.0, 760.0), vec2(760.0, 520.0)] {
				let ctx = egui::Context::default();
				ctx.set_theme(if light {
					egui::ThemePreference::Light
				} else {
					egui::ThemePreference::Dark
				});
				design::apply(&ctx);
				let mut state = test_support::demo_state();
				let own = state.user.as_ref().unwrap().clone();
				state.own_profile.data = Some(profiles::synthetic(&own, None));
				let mut view = MessagingUi::default();
				frame(&ctx, &mut view, &mut state, size, vec![]);
				let text = frame(&ctx, &mut view, &mut state, size, vec![]);
				if light {
					for key in [egui::Key::Tab, egui::Key::Enter] {
						frame(
							&ctx,
							&mut view,
							&mut state,
							size,
							vec![Event::Key {
								key,
								physical_key: None,
								pressed: true,
								repeat: false,
								modifiers: egui::Modifiers::NONE,
							}],
						);
					}
				} else {
					click(&ctx, &mut view, &mut state, size, locate(&text, &own.name));
				}
				for _ in 0..3 {
					frame(&ctx, &mut view, &mut state, size, vec![]);
				}
				assert!(view.account_menu.open);
				let text = frame(&ctx, &mut view, &mut state, size, vec![]);
				click(&ctx, &mut view, &mut state, size, locate(&text, "Online"));
				for _ in 0..3 {
					frame(&ctx, &mut view, &mut state, size, vec![]);
				}
				let text = frame(&ctx, &mut view, &mut state, size, vec![]);
				for status in PresenceStatus::ALL {
					let p = locate(&text, status.label());
					assert!(Rect::from_min_size(Pos2::ZERO, size).contains(p));
				}
				click(
					&ctx,
					&mut view,
					&mut state,
					size,
					locate(&text, "Invisible"),
				);
				assert_eq!(view.own_presence.status, PresenceStatus::Invisible);
				assert!(std::mem::take(&mut view.own_presence_changed));
				view.account_menu.open = true;
				for _ in 0..3 {
					frame(&ctx, &mut view, &mut state, size, vec![]);
				}
				let text = frame(&ctx, &mut view, &mut state, size, vec![]);
				click(
					&ctx,
					&mut view,
					&mut state,
					size,
					locate(&text, "Set a custom status"),
				);
				assert!(view.account_menu.custom_open);
				// A bounded draft is separate from the value published by the host.
				view.account_menu.draft = "  Synthetic status 🌙  ".into();
				assert!(view.own_presence.custom_status.is_empty());
				// Tall viewport keeps the editor in view; narrow/short mode additionally checks scrolling above.
				let size = vec2(size.x, 900.0);
				for _ in 0..3 {
					frame(&ctx, &mut view, &mut state, size, vec![]);
				}
				let text = frame(&ctx, &mut view, &mut state, size, vec![]);
				click(
					&ctx,
					&mut view,
					&mut state,
					size,
					locate(&text, "Save status"),
				);
				assert_eq!(view.own_presence.custom_status, "Synthetic status 🌙");
				assert!(std::mem::take(&mut view.own_presence_changed));
				let text = frame(&ctx, &mut view, &mut state, size, vec![]);
				click(&ctx, &mut view, &mut state, size, locate(&text, "Clear"));
				assert!(view.own_presence.custom_status.is_empty());
				assert!(view.own_presence_changed);
				frame(
					&ctx,
					&mut view,
					&mut state,
					size,
					vec![Event::Key {
						key: egui::Key::Escape,
						physical_key: None,
						pressed: true,
						repeat: false,
						modifiers: egui::Modifiers::NONE,
					}],
				);
				assert!(!view.account_menu.custom_open);
				view.account_menu.open = true;
				view.account_menu.draft = "Old account draft".into();
				state.generation += 1;
				frame(&ctx, &mut view, &mut state, size, vec![]);
				assert!(!view.account_menu.open && view.account_menu.draft.is_empty());
				assert!(view.take_avatar_requests().is_empty());
			}
		}
	}

	#[test]
	fn switcher_row_separates_keyboard_focus_hover_layers_and_enabled_state() {
		let account = alt_account();
		let run_step = |ctx: &egui::Context,
		                view: &mut MessagingUi,
		                events: Vec<Event>,
		                enabled: bool,
		                cover: bool| {
			let colors = design::palette_for(ctx);
			let bounds = Rect::from_min_size(Pos2::ZERO, vec2(300.0, 44.0));
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(300.0, 120.0))),
					focused: true,
					events,
					..Default::default()
				},
				|ui| {
					ui.scope_builder(egui::UiBuilder::new().max_rect(bounds), |ui| {
						ui.add_enabled_ui(enabled, |ui| {
							view.account_switcher_row(ui, &account, false);
						});
					});
					if cover {
						egui::Area::new(egui::Id::unique("submenu-cover"))
							.order(egui::Order::Foreground)
							.fixed_pos(Pos2::ZERO)
							.show(ui.ctx(), |ui| {
								ui.allocate_exact_size(vec2(300.0, 44.0), egui::Sense::click());
							});
					}
				},
			);
			let mut focus_widths = Vec::new();
			let mut row_hovered = false;
			let mut bin_danger = false;
			let danger_fill = colors.danger.gamma_multiply(0.16);
			for clipped in &output.shapes {
				if let egui::Shape::Rect(r) = &clipped.shape {
					if r.stroke.width == 2.0 && r.stroke.color == colors.link {
						focus_widths.push(r.rect.width());
					}
					if r.fill == colors.hover && (r.rect.width() - 300.0).abs() < 1.0 {
						row_hovered = true;
					}
					if r.fill == danger_fill && (r.rect.width() - 28.0).abs() < 1.0 {
						bin_danger = true;
					}
				}
			}
			let nodes = output
				.platform_output
				.accesskit_update
				.as_ref()
				.map(|u| u.nodes.clone())
				.unwrap_or_default();
			output.drop_without_applying_deltas();
			(focus_widths, row_hovered, bin_danger, nodes)
		};

		let ctx = egui::Context::default();
		ctx.enable_accesskit();
		design::apply(&ctx);
		let mut view = MessagingUi::default();
		let (_, _, _, nodes) = run_step(&ctx, &mut view, vec![], true, false);
		for prefix in ["Switch to ", "Forget "] {
			assert!(
				nodes.iter().any(|(_, n)| {
					n.role() == egui::Role::Button
						&& !n.is_disabled()
						&& n.label().is_some_and(|l| l.starts_with(prefix))
				}),
				"missing enabled {prefix} button: {nodes:?}"
			);
		}

		let tab = Event::Key {
			key: egui::Key::Tab,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: egui::Modifiers::NONE,
		};
		let (focus_row, row_hot, bin_hot, _) =
			run_step(&ctx, &mut view, vec![tab.clone()], true, false);
		assert_eq!(focus_row, [300.0], "row focus must outline only the row");
		assert!(row_hot && !bin_hot);

		let (focus_bin, row_hot, bin_hot, _) = run_step(&ctx, &mut view, vec![tab], true, false);
		assert_eq!(focus_bin, [28.0], "forget focus must outline only the bin");
		assert!(!row_hot && bin_hot);

		run_step(
			&ctx,
			&mut view,
			vec![Event::Key {
				key: egui::Key::Enter,
				physical_key: None,
				pressed: true,
				repeat: false,
				modifiers: egui::Modifiers::NONE,
			}],
			true,
			false,
		);
		assert_eq!(view.forget_account_requested, Some(account.id));
		assert_eq!(view.switch_account_requested, None);

		// Covered by a foreground submenu: hover must not bleed into row or bin.
		let cover_ctx = egui::Context::default();
		design::apply(&cover_ctx);
		let mut cover_view = MessagingUi::default();
		run_step(&cover_ctx, &mut cover_view, vec![], true, true);
		run_step(&cover_ctx, &mut cover_view, vec![], true, true);
		for pos in [Pos2::new(120.0, 22.0), Pos2::new(280.0, 22.0)] {
			let (_, row_hot, bin_hot, _) = run_step(
				&cover_ctx,
				&mut cover_view,
				vec![Event::PointerMoved(pos)],
				true,
				true,
			);
			assert!(
				!row_hot && !bin_hot,
				"hover bled beneath foreground cover at {pos:?}"
			);
		}

		// Disabled UI propagates disabled state to both buttons' WidgetInfo.
		let disabled_ctx = egui::Context::default();
		disabled_ctx.enable_accesskit();
		design::apply(&disabled_ctx);
		let mut disabled_view = MessagingUi::default();
		let (_, _, _, disabled_nodes) =
			run_step(&disabled_ctx, &mut disabled_view, vec![], false, false);
		for prefix in ["Switch to ", "Forget "] {
			assert!(
				disabled_nodes.iter().any(|(_, n)| {
					n.role() == egui::Role::Button
						&& n.is_disabled() && n.label().is_some_and(|l| l.starts_with(prefix))
				}),
				"disabled row must mark {prefix} button disabled"
			);
		}
	}

	#[test]
	fn custom_status_supports_emoji_only_apply_and_clears_emoji_with_status() {
		let mut view = MessagingUi::default();
		view.account_menu.draft.clear();
		view.account_menu.emoji_draft = Some(model::CustomStatusEmoji::unicode("🔥"));
		let (text, valid, changed) = view.custom_status_draft();
		assert!(text.is_empty());
		assert!(valid);
		assert!(changed);
		view.adopt_account_presence(model::OwnPresence {
			status: model::PresenceStatus::Online,
			custom_status: text,
			emoji: Some(model::CustomStatusEmoji::unicode("🔥")),
			expires_at_ms: None,
		});
		assert!(view.own_presence.has_custom_status());
		assert_eq!(
			view.own_presence.emoji,
			Some(model::CustomStatusEmoji::unicode("🔥"))
		);

		view.clear_custom_status();
		assert!(!view.own_presence.has_custom_status());
		assert!(view.own_presence.emoji.is_none());
		assert!(view.own_presence.custom_status.is_empty());
		assert!(view.own_presence_changed);
	}
}
