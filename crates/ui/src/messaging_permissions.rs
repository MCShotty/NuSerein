//! Account messaging preferences in the existing settings shell.
use crate::{MessagingUi, design};
use client_core::{Command, State};
use model::{
	Id,
	messaging_permissions::{Change, MAX_GUILDS},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Tab {
	#[default]
	Spam,
	DirectMessages,
	FriendRequests,
	ConnectedGames,
}
impl Tab {
	pub const ALL: [Self; 4] = [
		Self::Spam,
		Self::DirectMessages,
		Self::FriendRequests,
		Self::ConnectedGames,
	];
	pub fn label(self) -> &'static str {
		match self {
			Self::Spam => "messaging-permissions-tab-spam",
			Self::DirectMessages => "messaging-permissions-tab-direct-messages",
			Self::FriendRequests => "messaging-permissions-tab-friend-requests",
			Self::ConnectedGames => "messaging-permissions-tab-connected-games",
		}
	}
	fn heading(self) -> &'static str {
		match self {
			Self::Spam => "messaging-permissions-heading-spam",
			Self::DirectMessages => "messaging-permissions-heading-direct-messages",
			Self::FriendRequests => "messaging-permissions-heading-friend-requests",
			Self::ConnectedGames => "messaging-permissions-heading-connected-games",
		}
	}
}
#[derive(Default)]
pub(super) struct Navigation {
	pub active: Tab,
	pub jump: Option<Tab>,
	pub requested: bool,
	pub(super) generation: u64,
	pub(super) guild: Option<Id>,
}
impl Navigation {
	fn heading(&mut self, ui: &mut egui::Ui, tab: Tab) {
		if tab != Tab::Spam {
			ui.add_space(12.0);
		}
		let heading = ui.label(design::eyebrow(
			ui,
			crate::i18n::translate_if_key(tab.heading()),
			design::palette(ui).muted,
		));
		if heading.rect.top() <= ui.clip_rect().top() + 28.0 {
			self.active = tab;
		}
		if self.jump == Some(tab) {
			ui.scroll_to_rect(heading.rect.expand(8.0), Some(egui::Align::Min));
			self.jump = None;
		}
	}
}
fn toggle(ui: &mut egui::Ui, label: &str, detail: Option<&str>, mut value: bool) -> Option<bool> {
	design::switch(ui, label, detail, &mut value)
		.changed()
		.then_some(value)
}
impl MessagingUi {
	pub(super) fn messaging_permissions_settings(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		self.account_preferences_header(ui, state, commands);
		let nav = &mut self.settings.messaging_permissions;
		if nav
			.guild
			.is_some_and(|id| !state.guilds.iter().any(|guild| guild.id == id))
		{
			nav.guild = None;
		}
		if ui.available_width() < 500.0 {
			let labels: Vec<&str> = Tab::ALL.iter().map(|tab| tab.label()).collect();
			let selected = Tab::ALL
				.iter()
				.position(|tab| *tab == nav.active)
				.unwrap_or(0);
			egui::ScrollArea::horizontal()
				.id_salt("messaging-permissions-narrow-tabs-scroll")
				.show(ui, |ui| {
					if let Some(index) = design::tab_bar(
						ui,
						"messaging-permissions-narrow-tabs",
						&labels,
						&[],
						selected,
					) && let Some(&tab) = Tab::ALL.get(index)
					{
						nav.jump = Some(tab);
					}
				});
			ui.add_space(6.0);
		}
		let busy = state.messaging_permissions.pending;
		if state.messaging_permissions.snapshot.is_none() {
			self.missing_preferences_state(ui, state, commands);
			return;
		}
		let nav = &mut self.settings.messaging_permissions;
		let Some(settings) = state.messaging_permissions.snapshot.as_ref() else {
			return;
		};
		let mut change = None;
		ui.add_enabled_ui(!busy && !state.messaging_permissions.reload_required, |ui| {
			nav.heading(ui, Tab::Spam);
			design::card(ui, |ui| {
				design::section(
					ui,
					&crate::i18n::translate("messaging-permissions-messaging-permissions-settings-automatically-filter-suspected-spam-messages"),
					Some(&crate::i18n::translate("messaging-permissions-messaging-permissions-settings-discord-can-filter-out-some-messages-that-contain-spam-these")),
				);
				for (value, label, hint) in [
					(3, "messaging-permissions-spam-filter-all", None),
					(
						2,
						"messaging-permissions-spam-filter-non-friends",
						Some("messaging-permissions-spam-filter-recommended"),
					),
					(1, "messaging-permissions-spam-filter-none", None),
				] {
					let selected = settings.spam_filter == value || (settings.spam_filter == 0 && value == 2);
					let label = crate::i18n::translate(label);
					let hint = hint.map(crate::i18n::translate);
					if design::radio_row(ui, selected, &label, hint.as_deref()).clicked() && !selected {
						change = Some(Change::SpamFilter(value));
					}
				}
				if settings.spam_filter > 3 {
					design::hint(ui, &crate::i18n::translate("messaging-permissions-messaging-permissions-settings-your-account-uses-a-custom-spam-filter-setting-select-an"));
				}
			});

			nav.heading(ui, Tab::DirectMessages);
			design::card(ui, |ui| {
				let label = nav
					.guild
					.and_then(|id| state.guilds.iter().find(|guild| guild.id == id))
					.map_or_else(
						|| crate::i18n::translate("messaging-permissions-messaging-permissions-settings-all-servers"),
						|guild| guild.name.clone(),
					);
				let allow = settings.allow_dms(nav.guild);
				let filter = settings.filter_requests(nav.guild);
				let all = nav.guild.is_none();
				let mixed = all && state.guilds.iter().any(|guild| settings.allow_dms(Some(guild.id)) != allow || settings.filter_requests(Some(guild.id)) != filter);
				design::row(
					ui,
					"messaging-permissions-messaging-permissions-settings-server",
					Some(if mixed {
						"messaging-permissions-messaging-permissions-settings-some-servers-have-different-preferences-choose-a-server-to-review"
					} else if all {
						"messaging-permissions-messaging-permissions-settings-changes-apply-to-all-current-servers-and-set-the-default"
					} else {
						"messaging-permissions-messaging-permissions-settings-changes-apply-to-this-server-only"
					}),
					|ui| {
						egui::ComboBox::from_id_salt("messaging-permissions-guild")
							.selected_text(label)
							.width(ui.available_width().min(design::CONTROL_DROPDOWN_WIDTH))
							.height(280.0)
							.show_ui(ui, |ui| {
								ui.selectable_value(
									&mut nav.guild,
									None,
									crate::i18n::translate("messaging-permissions-messaging-permissions-settings-all-servers"),
								);
								for guild in &state.guilds {
									ui.selectable_value(&mut nav.guild, Some(guild.id), &guild.name);
								}
							});
					},
				);
				design::card_divider(ui);
				ui.add_enabled_ui(!all || state.guilds.len() <= MAX_GUILDS, |ui| {
					if let Some(enabled) = toggle(
						ui,
						&crate::i18n::translate("messaging-permissions-dm-allow-server-members"),
						None,
						allow,
					) {
						change = Some(match nav.guild {
							Some(id) => Change::AllowGuildDms(id, enabled),
							None => Change::AllowAllDms { guilds: state.guilds.iter().map(|guild| guild.id).collect(), enabled },
						});
					}
					design::card_divider(ui);
					if let Some(enabled) = toggle(
						ui,
						&crate::i18n::translate("messaging-permissions-dm-filter-unknown-members"),
						Some(&crate::i18n::translate(
							"messaging-permissions-dm-filter-unknown-members-desc",
						)),
						filter,
					) {
						change = Some(match nav.guild {
							Some(id) => Change::FilterGuildRequests(id, enabled),
							None => Change::FilterAllRequests { guilds: state.guilds.iter().map(|guild| guild.id).collect(), enabled },
						});
					}
				});
				if all && state.guilds.len() > MAX_GUILDS {
					design::hint(ui, &crate::i18n::translate("messaging-permissions-messaging-permissions-settings-there-are-too-many-servers-to-update-together-choose-an"));
				}
			});

			nav.heading(ui, Tab::FriendRequests);
			design::card(ui, |ui| {
				design::section(ui, &crate::i18n::translate("messaging-permissions-messaging-permissions-settings-allow-friend-requests-from"), Some(&crate::i18n::translate("messaging-permissions-messaging-permissions-settings-control-who-can-send-you-friend-requests-and-how-they")));
				for (label, bit, make, description) in [
					(
						"messaging-permissions-friends-everyone",
						8,
						Change::Everyone as fn(bool) -> Change,
						None,
					),
					(
						"messaging-permissions-friends-of-friends",
						2,
						Change::FriendsOfFriends,
						None,
					),
					(
						"messaging-permissions-friends-server-members",
						4,
						Change::ServerMembers,
						Some("messaging-permissions-friends-server-members-desc"),
					),
				] {
					let label = crate::i18n::translate(label);
					let description = description.map(crate::i18n::translate);
					if let Some(value) = toggle(
						ui,
						&label,
						description.as_deref(),
						settings.friend_source_flags & bit != 0,
					) {
						change = Some(make(value));
					}
				}
				design::card_divider(ui);
				if let Some(value) = toggle(
					ui,
					&crate::i18n::translate("messaging-permissions-friends-personalized-messages"),
					Some(&crate::i18n::translate(
						"messaging-permissions-friends-personalized-messages-desc",
					)),
					settings.personalized_requests,
				) {
					change = Some(Change::PersonalizedRequests(value));
				}
			});

			nav.heading(ui, Tab::ConnectedGames);
			design::card(ui, |ui| {
				design::hint(ui, &crate::i18n::translate("messaging-permissions-messaging-permissions-settings-settings-for-games-that-use-discord-to-power-their-social"));
				ui.add_space(4.0);
				if let Some(value) = toggle(
					ui,
					&crate::i18n::translate("messaging-permissions-games-allow-friend-dms"),
					Some(&crate::i18n::translate(
						"messaging-permissions-games-allow-friend-dms-desc",
					)),
					settings.game_friend_dms,
				) {
					change = Some(Change::GameFriendDms(value));
				}
				design::card_divider(ui);
				design::section(ui, &crate::i18n::translate("messaging-permissions-messaging-permissions-settings-show-direct-messages-in-games"), Some(&crate::i18n::translate("messaging-permissions-messaging-permissions-settings-read-and-respond-to-dms-directly-from-in-game-chats")));
				for (value, label) in [
					(1, "messaging-permissions-games-dms-all"),
					(2, "messaging-permissions-games-dms-shared-game"),
					(3, "messaging-permissions-games-dms-none"),
				] {
					let selected = settings.game_dms == value || (settings.game_dms == 0 && value == 1);
					if design::radio_row(ui, selected, &crate::i18n::translate(label), None).clicked() && !selected {
						change = Some(Change::GameDms(value));
					}
				}
				if settings.game_dms > 3 {
					design::hint(ui, &crate::i18n::translate("messaging-permissions-messaging-permissions-settings-your-account-uses-a-custom-in-game-dm-setting-select"));
				}
			});
		});
		if let Some(change) = change
			&& let Some(command) = state.update_messaging_permissions(change)
		{
			commands.push(command);
		}
	}
}
