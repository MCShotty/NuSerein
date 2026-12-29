//! Friends overview using the retained relationship/presence state and existing user actions.
use crate::{
	MessagingUi,
	design::{self, LazyHover as _},
	icons::{self, Icon},
	profiles, user_menu,
};
use client_core::{Command, State};
use egui::{Color32, RichText, vec2};

#[derive(Default)]
pub(super) struct Friends {
	pub(super) presence_warning_dismissed: Option<u64>,
	tab: Tab,
	query: String,
	username: String,
	request_note: String,
	requests: RequestView,
	direct_requests: Option<(u64, bool)>,
	spam_confirm: Option<(u64, model::Id)>,
	spam_close_confirm: Option<(u64, model::Id)>,
	spam_block_confirm: Option<(u64, model::Id, model::Id)>,
	spam_report_pending: Option<(u64, model::Id)>,
	spam_handoff: Option<(u64, model::Id)>,
	list_key: Option<ListKey>,
	list_query: String,
	list: Box<[model::Id]>,
	#[cfg(feature = "demo")]
	focus_search: bool,
}
#[derive(PartialEq, Eq)]
struct ListKey {
	generation: u64,
	relationships: u64,
	online: Option<(bool, u64)>,
	tab: Tab,
}
#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Tab {
	#[default]
	Online,
	All,
	Pending,
	Restricted,
	Add,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum RequestView {
	#[default]
	Incoming,
	Outgoing,
	Spam,
}
impl RequestView {
	const ALL: [Self; 3] = [Self::Incoming, Self::Outgoing, Self::Spam];
	fn for_row(incoming: bool, spam: bool) -> Self {
		match (incoming, spam) {
			(false, _) => Self::Outgoing,
			(true, true) => Self::Spam,
			(true, false) => Self::Incoming,
		}
	}
	fn label(self) -> &'static str {
		match self {
			Self::Incoming => "friends-incoming",
			Self::Outgoing => "friends-outgoing",
			Self::Spam => "friends-requests-spam",
		}
	}
	fn empty(self) -> &'static str {
		match self {
			Self::Incoming => "friends-no-incoming",
			Self::Outgoing => "friends-no-outgoing",
			Self::Spam => "friends-no-spam-requests",
		}
	}
	fn empty_help(self) -> &'static str {
		match self {
			Self::Incoming => "friends-no-incoming-help",
			Self::Outgoing => "friends-no-outgoing-help",
			Self::Spam => "friends-no-spam-requests-help",
		}
	}
}
impl Friends {
	fn matches(&self, state: &State, user: &model::User, query: &str) -> bool {
		if self.tab == Tab::Online {
			let (status, _, _, _) = profiles::presence(state, user.id, None);
			if !matches!(status, Some("online" | "idle" | "dnd")) {
				return false;
			}
		}
		let username = if self.tab == Tab::Restricted {
			state
				.restricted_user(user.id)
				.map(|(_, name, _)| name.as_str())
		} else {
			state.friend_username(user.id)
		};
		query.is_empty()
			|| user.name.to_lowercase().contains(query)
			|| state.user_display_name(user).to_lowercase().contains(query)
			|| username.is_some_and(|name| name.to_lowercase().contains(query))
	}
	fn sync_list(&mut self, state: &State) -> bool {
		let key = ListKey {
			generation: state.generation,
			relationships: state.relationship_view(),
			online: (self.tab == Tab::Online)
				.then(|| (state.gateway_connected, state.direct_presence_epoch())),
			tab: self.tab,
		};
		if self.list_key.as_ref() == Some(&key) && self.list_query == self.query {
			return false;
		}
		let query = self.query.trim().to_lowercase();
		// ponytail: cold Online builds scan bounded presences; index only if rebuilds warrant it.
		let mut friends: Vec<_> = if self.tab == Tab::Restricted {
			state
				.restricted_users()
				.map(|(user, _, _)| user)
				.filter(|user| self.matches(state, user, &query))
				.collect()
		} else {
			state
				.friends()
				.filter(|user| self.matches(state, user, &query))
				.collect()
		};
		friends.sort_unstable_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
		// At most MAX_RELATIONSHIPS fixed-size IDs (32,000 bytes); no profiles retained.
		self.list = friends.into_iter().map(|user| user.id).collect();
		self.list_query = self.query.clone();
		self.list_key = Some(key);
		true
	}
}
impl MessagingUi {
	pub(super) fn direct_requests_open(&self, state: &State) -> bool {
		self.guild.is_none()
			&& state.selected.is_none()
			&& self
				.friends
				.direct_requests
				.is_some_and(|(generation, _)| generation == state.generation)
	}
	pub(super) fn close_direct_requests(&mut self) {
		self.friends.direct_requests = None;
	}
	pub(super) fn open_direct_requests(&mut self, state: &mut State) {
		if self.guild.is_some() || self.direct_requests_open(state) {
			return;
		}
		let spam = state.direct_request_channels(false).next().is_none();
		if spam && state.direct_request_channels(true).next().is_none() {
			return;
		}
		state.open_home();
		self.search.open = false;
		self.friends.direct_requests = Some((state.generation, spam));
	}
	fn direct_requests_page(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		let Some((generation, mut spam)) = self.friends.direct_requests else {
			return;
		};
		let mut selected = None;
		egui::Frame::new()
			.inner_margin(egui::Margin::symmetric(design::WORKSPACE_INSET, 12))
			.show(ui, |ui| {
				ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
					ui.spacing_mut().item_spacing.x = 8.0;
					self.inbox_header_button(ui, state, commands);
					let width = ui.available_width();
					ui.allocate_ui_with_layout(
						vec2(width, 0.0),
						egui::Layout::top_down(egui::Align::Min),
						|ui| {
							ui.set_width(width);
							ui.horizontal_wrapped(|ui| {
								ui.label(design::workspace_title(
									ui,
									crate::i18n::translate("channel-list-heading-message-requests"),
								));
								if design::text_action(ui, "dm-requests-back-to-friends").clicked()
								{
									self.close_direct_requests();
								}
							});
						},
					);
				});
				if self.friends.direct_requests.is_none() {
					return;
				}
				ui.add_space(6.0);
				if let Some(index) = design::segmented(
					ui,
					&["dm-requests-pending", "dm-requests-spam"],
					usize::from(spam),
				) {
					spam = index == 1;
					self.friends.direct_requests = Some((generation, spam));
					crate::scroll::reset_wheel(ui.ctx());
				}
				ui.add_space(6.0);
				design::card_divider(ui);
				ui.add_space(6.0);
				if spam {
					design::notice(ui, design::Level::Info, "dm-requests-spam-read-only");
					ui.add_space(6.0);
				}
				let mut rows: Vec<_> = state.direct_request_channels(spam).collect();
				rows.sort_unstable_by_key(|channel| {
					std::cmp::Reverse((state.channel_activity(channel), channel.id))
				});
				if rows.is_empty() {
					let label = if spam {
						"dm-requests-no-spam"
					} else {
						"dm-requests-no-pending"
					};
					design::empty_state(ui, Icon::People, label, "");
					return;
				}
				self.scroll
					.attach(
						ui,
						("direct-request-inbox", generation, spam),
						egui::ScrollArea::vertical(),
					)
					.show_rows(ui, 36.0, rows.len(), |ui, range| {
						for channel in &rows[range] {
							ui.push_id(channel.id, |ui| {
								let label = if channel.kind == 1 {
									channel
										.recipients
										.first()
										.map(|user| state.user_display_name(user))
										.unwrap_or(channel.name.as_str())
								} else {
									channel.name.as_str()
								};
								let icon = if channel.kind == 1 {
									Icon::Profile
								} else {
									Icon::People
								};
								if direct_request_row(ui, icon, label).clicked() {
									selected = Some(channel.id);
								}
							});
						}
					});
			});
		if let Some(channel) = selected {
			self.open_direct_request(state, channel, spam, commands);
		}
	}
	fn open_direct_request(
		&mut self,
		state: &mut State,
		channel: model::Id,
		spam: bool,
		commands: &mut Vec<Command>,
	) {
		if !self.direct_requests_open(state)
			|| self.friends.direct_requests != Some((state.generation, spam))
		{
			return;
		}
		if spam {
			if state.can_review_spam_direct(channel) {
				commands.extend(state.select(channel));
			}
		} else if state.message_request(channel) && !state.spam_direct(channel) {
			self.close_direct_requests();
			commands.extend(state.select(channel));
		}
	}
	pub(super) fn sync_spam_review(&mut self, state: &mut State) {
		if self
			.friends
			.spam_handoff
			.is_some_and(|(generation, channel)| {
				generation != state.generation
					|| state.selected != Some(channel)
					|| !state.can_review_spam_direct(channel)
			}) {
			self.friends.spam_handoff = None;
		}
		if self
			.friends
			.spam_confirm
			.is_some_and(|(generation, channel)| {
				generation != state.generation
					|| state.selected != Some(channel)
					|| !state.spam_request_is_resolvable(channel)
			}) {
			self.friends.spam_confirm = None;
		}
		if self
			.friends
			.spam_close_confirm
			.is_some_and(|(generation, channel)| {
				generation != state.generation
					|| state.selected != Some(channel)
					|| !state.can_review_spam_direct(channel)
			}) {
			self.friends.spam_close_confirm = None;
		}
		if self
			.friends
			.spam_block_confirm
			.is_some_and(|(generation, channel, _)| {
				generation != state.generation
					|| state.selected != Some(channel)
					|| !state.can_review_spam_direct(channel)
			}) {
			self.friends.spam_block_confirm = None;
		}
		if self
			.friends
			.spam_report_pending
			.is_some_and(|(generation, channel)| {
				generation != state.generation
					|| state.selected != Some(channel)
					|| !state.can_review_spam_direct(channel)
			}) {
			self.friends.spam_report_pending = None;
		}
		if let Some(channel) = state.take_ignored_spam()
			&& state.channel(channel).is_none()
			&& state.selected.is_none_or(|selected| selected == channel)
		{
			state.arrived_home();
			self.guild = None;
			self.search.open = false;
			self.friends.direct_requests = Some((state.generation, true));
		}
	}
	pub(super) fn show_spam_direct(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		channel: model::Id,
		commands: &mut Vec<Command>,
	) {
		use model::Freshness;
		let allowed = state.selected == Some(channel) && state.can_review_spam_direct(channel);
		let scope = (state.generation, channel);
		if self.friends.spam_report_pending == Some(scope)
			&& !state.first_direct_message_loading(channel)
		{
			self.friends.spam_report_pending = None;
			if let Some(first) = state.first_direct_message(channel) {
				let target = model::reporting::Target::first_dm(channel, first.id);
				if let Some(command) = state.open_report(target) {
					commands.push(command);
				}
			}
		}
		let colors = design::palette(ui);
		egui::Frame::new()
			.inner_margin(egui::Margin::symmetric(design::WORKSPACE_INSET, 12))
			.show(ui, |ui| {
				ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
					ui.spacing_mut().item_spacing.x = 8.0;
					self.inbox_header_button(ui, state, commands);
					let width = ui.available_width();
					ui.allocate_ui_with_layout(
						vec2(width, 0.0),
						egui::Layout::top_down(egui::Align::Min),
						|ui| {
							ui.set_width(width);
							ui.horizontal_wrapped(|ui| {
								ui.label(design::workspace_title(
									ui,
									crate::i18n::translate("dm-requests-spam"),
								));
								if design::text_action(ui, "dm-requests-back-to-requests").clicked()
								{
									state.open_home();
									self.guild = None;
									self.search.open = false;
									self.friends.direct_requests = Some((state.generation, true));
								}
							});
						},
					);
				});
				if state.selected != Some(channel) {
					return;
				}
				if !allowed {
					ui.add_space(6.0);
					ui.weak(crate::i18n::translate("dm-requests-review-unavailable"));
					return;
				}
				ui.add_space(6.0);
				design::notice(ui, design::Level::Info, "dm-requests-review-text-only");
				ui.add_space(8.0);
				let resolvable = state.spam_request_is_resolvable(channel);
				let reload_clicked =
					self.spam_review_actions(ui, state, channel, resolvable, commands);
				if state.spam_request_waiting(channel) {
					ui.add_space(4.0);
					ui.horizontal_wrapped(|ui| {
						ui.add(design::Busy::new());
						ui.label(crate::i18n::translate("dm-requests-review-confirming"));
					});
				} else if let Some(failure) = state.spam_request_failure(channel) {
					ui.add_space(4.0);
					design::notice(ui, design::Level::Error, failure.label());
				}
				let first_loading = state.first_direct_message_loading(channel);
				let first_error = state.first_direct_message_error(channel);
				let first_missing = state.first_direct_message_loaded(channel)
					&& state.first_direct_message(channel).is_none();
				if first_loading {
					ui.add_space(4.0);
					ui.horizontal_wrapped(|ui| {
						ui.add(design::Busy::new());
						ui.label(crate::i18n::translate(
							"dm-requests-review-loading-first-message",
						));
					});
				} else if let Some(error) = first_error {
					ui.add_space(4.0);
					design::notice(ui, design::Level::Error, error.label());
				} else if first_missing {
					ui.add_space(4.0);
					design::hint(ui, "dm-requests-review-no-first-message");
				}
				if state.freshness == Freshness::Loading || state.history_pending {
					ui.add_space(4.0);
					ui.horizontal_wrapped(|ui| {
						ui.add(design::Busy::new());
						ui.label(crate::i18n::translate("dm-review-loading-history"));
					});
				}
				ui.add_space(4.0);
				self.spam_request_handoff(
					ui,
					state,
					channel,
					resolvable,
					first_error.is_some() || first_missing,
				);
				if reload_clicked {
					commands.push(state.history(None));
					return;
				}
				ui.add_space(6.0);
				ui.separator();
				if state.freshness == Freshness::Unavailable {
					ui.add_space(6.0);
					ui.weak(crate::i18n::translate("dm-requests-review-unavailable"));
					return;
				}
				let rows: Vec<_> = state
					.timeline
					.display_iter()
					.rev()
					.filter(|message| {
						message.channel == channel
							&& !message.ephemeral && !state.timeline.is_deleted(message.id)
					})
					.take(50)
					.cloned()
					.collect();
				if !state.history_pending {
					if state.history_failure().is_some() {
						ui.add_space(6.0);
						design::notice(
							ui,
							design::Level::Warning,
							if rows.is_empty() {
								"dm-review-history-failed"
							} else {
								"dm-review-history-failed-cached"
							},
						);
					} else if state.freshness == Freshness::Stale {
						design::hint(
							ui,
							if rows.is_empty() {
								"dm-review-history-stale-empty"
							} else {
								"dm-review-history-cached"
							},
						);
					} else if rows.is_empty() && state.freshness == Freshness::Fresh {
						ui.add_space(6.0);
						ui.weak(crate::i18n::translate("dm-requests-review-no-history"));
					}
				}
				let mut report_message = None;
				self.scroll
					.attach(
						ui,
						("spam-direct-review", state.generation, channel),
						egui::ScrollArea::vertical(),
					)
					.show(ui, |ui| {
						for message in rows.into_iter().rev() {
							let target = model::reporting::Target::message(channel, message.id);
							let reportable = state.can_report_message(target);
							egui::Frame::new()
								.inner_margin(egui::Margin::symmetric(4, 8))
								.show(ui, |ui| {
									ui.set_width(ui.available_width());
									if state.user_blocked(message.author.id) == Some(true)
										|| state.user_ignored(message.author.id) == Some(true)
									{
										ui.weak(crate::i18n::translate(
											"dm-requests-review-hidden",
										));
									} else {
										ui.horizontal(|ui| {
											ui.set_width(ui.available_width());
											ui.with_layout(
												egui::Layout::right_to_left(egui::Align::Center),
												|ui| {
													if reportable
														&& design::text_action(
															ui,
															"dm-requests-review-report-message",
														)
														.clicked()
													{
														report_message = Some(target);
													}
													ui.with_layout(
														egui::Layout::left_to_right(
															egui::Align::Center,
														),
														|ui| {
															ui.spacing_mut().item_spacing.x = 8.0;
															design::truncated_label(
																ui,
																design::semibold(
																	ui,
																	&message.author.name,
																	14.0,
																)
																.color(colors.text_strong),
															);
															if let Some(time) =
																spam_message_timestamp(message.id)
															{
																ui.label(
																	RichText::new(
																		crate::local_time::header(
																			time,
																		),
																	)
																	.size(12.0)
																	.color(colors.muted),
																)
																.on_hover_text_with(|| {
																	crate::local_time::full(time)
																});
															}
														},
													);
												},
											);
										});
										ui.add_space(4.0);
										if message.content.is_empty()
											|| crate::embeds::has_spoilers(&message)
										{
											ui.weak(crate::i18n::translate(
												"dm-requests-review-hidden",
											));
										} else {
											paint_spam_preview_text(ui, &message.content);
										}
									}
								});
							ui.separator();
						}
					});
				if let Some(target) = report_message
					&& let Some(command) = state.open_report(target)
				{
					commands.push(command);
				}
			});
	}
	fn spam_review_actions(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		channel: model::Id,
		resolvable: bool,
		commands: &mut Vec<Command>,
	) -> bool {
		use model::Freshness;
		let scope = (state.generation, channel);
		let mut reload_clicked = false;
		let mut ignore_btn = None;
		let mut close_btn = None;
		let mut block_btn = None;

		let connected_for_user_actions = !state.demo
			&& state.auth == client_core::auth::AuthState::Authenticated
			&& state.gateway_connected
			&& !state.user_action_pending();
		let recipient = (!resolvable)
			.then(|| {
				state
					.channel(channel)
					.filter(|c| c.guild.is_none() && c.kind == 1)
					.and_then(|c| c.recipients.first().map(|u| (u.id, u.name.clone())))
			})
			.flatten();
		let can_close = !resolvable
			&& connected_for_user_actions
			&& state
				.channel(channel)
				.is_some_and(|c| c.guild.is_none() && c.kind == 1);
		let can_block = !resolvable
			&& connected_for_user_actions
			&& recipient
				.as_ref()
				.is_some_and(|(id, _)| state.user_blocked(*id) != Some(true));
		let can_ignore_user = !resolvable
			&& connected_for_user_actions
			&& recipient.as_ref().is_some_and(|(id, _)| {
				state.user_blocked(*id) == Some(false) && state.user_ignored(*id) == Some(false)
			});
		let no_modal = self.friends.spam_handoff.is_none()
			&& self.friends.spam_confirm.is_none()
			&& self.friends.spam_close_confirm.is_none()
			&& self.friends.spam_block_confirm.is_none();

		let can_resolve =
			self.friends.spam_handoff.is_none() && state.can_resolve_spam_request(channel);
		let report_loading = state.first_direct_message_loading(channel);
		let connected_for_report = state.demo
			|| (state.auth == client_core::auth::AuthState::Authenticated
				&& state.gateway_connected);
		let can_report = connected_for_report && !report_loading && no_modal;
		let history_busy = state.freshness == Freshness::Loading || state.history_pending;
		let can_reload = (state.demo || state.gateway_connected) && !history_busy && no_modal;

		ui.push_id(("spam-review-actions", scope), |ui| {
			ui.horizontal_wrapped(|ui| {
				ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
				if resolvable {
					if design::button_enabled(
						ui,
						can_resolve,
						"dm-requests-review-accept",
						design::ButtonKind::Primary,
					)
					.clicked() && self.friends.spam_confirm.is_none()
						&& let Some(command) = state.resolve_spam_request(channel, true)
					{
						commands.push(command);
						ui.ctx().request_repaint();
					}
					ignore_btn = Some(design::button_enabled(
						ui,
						can_resolve,
						"dm-requests-review-ignore",
						design::ButtonKind::Outline,
					));
				} else {
					close_btn = Some(design::button_enabled(
						ui,
						can_close && no_modal,
						"dm-requests-review-close-dm",
						design::ButtonKind::Outline,
					));
					if let Some((user_id, _)) = &recipient {
						if design::button_enabled(
							ui,
							can_ignore_user && no_modal,
							"dm-requests-review-ignore-sender",
							design::ButtonKind::Outline,
						)
						.clicked() && let Some(command) = state.set_user_ignored(*user_id, true)
						{
							commands.push(command);
							ui.ctx().request_repaint();
						}
						block_btn = Some(design::button_enabled(
							ui,
							can_block && no_modal,
							"dm-requests-review-block-sender",
							design::ButtonKind::Danger,
						));
					}
				}
				if design::button_enabled(
					ui,
					can_report,
					"dm-requests-review-report-request",
					design::ButtonKind::Outline,
				)
				.clicked()
				{
					if let Some(first) = state.first_direct_message(channel) {
						let target = model::reporting::Target::first_dm(channel, first.id);
						if let Some(command) = state.open_report(target) {
							commands.push(command);
							ui.ctx().request_repaint();
						}
					} else if let Some(command) = state.request_first_direct_message(channel) {
						self.friends.spam_report_pending = Some(scope);
						commands.push(command);
						ui.ctx().request_repaint();
					}
				}
				if !history_busy
					&& design::button_enabled(
						ui,
						can_reload,
						"dm-requests-reload-history",
						design::ButtonKind::Outline,
					)
					.clicked()
				{
					reload_clicked = true;
				}
			});
		});

		if let Some(ignore) = &ignore_btn
			&& ignore.clicked()
		{
			self.friends.spam_confirm = Some(scope);
		}
		if self.friends.spam_confirm == Some(scope)
			&& let Some(choice) = crate::dialog::Confirm::new(
				("ignore-spam-request", scope),
				"dm-requests-review-ignore-title",
				"dm-requests-review-ignore-description",
			)
			.confirm_label("dm-requests-review-ignore")
			.danger()
			.enabled(state.can_resolve_spam_request(channel))
			.show(ui.ctx())
		{
			self.friends.spam_confirm = None;
			if let Some(ignore) = &ignore_btn {
				ignore.request_focus();
			}
			if choice == crate::dialog::Choice::Confirmed
				&& let Some(command) = state.resolve_spam_request(channel, false)
			{
				commands.push(command);
				ui.ctx().request_repaint();
			}
		}
		if let Some(close) = &close_btn
			&& close.clicked()
		{
			self.friends.spam_close_confirm = Some(scope);
		}
		if self.friends.spam_close_confirm == Some(scope)
			&& let Some(choice) = crate::dialog::Confirm::new(
				("close-spam-dm", scope),
				"dm-requests-review-close-dm-title",
				"dm-requests-review-close-dm-description",
			)
			.confirm_label("dm-requests-review-close-dm")
			.danger()
			.enabled(can_close)
			.show(ui.ctx())
		{
			self.friends.spam_close_confirm = None;
			if let Some(close) = &close_btn {
				close.request_focus();
			}
			if choice == crate::dialog::Choice::Confirmed
				&& let Some(command) = state.close_dm(channel)
			{
				commands.push(command);
				ui.ctx().request_repaint();
			}
		}
		if let Some(btn) = &block_btn
			&& btn.clicked()
			&& let Some((user_id, _)) = &recipient
		{
			self.friends.spam_block_confirm = Some((state.generation, channel, *user_id));
		}
		if let Some((generation, ch, user_id)) = self.friends.spam_block_confirm
			&& (generation, ch) == scope
			&& let Some(choice) = crate::dialog::Confirm::new(
				("block-spam-sender", scope, user_id),
				"dm-requests-review-block-title",
				"dm-requests-review-block-description",
			)
			.confirm_label("dm-requests-review-block-sender")
			.danger()
			.enabled(can_block)
			.show(ui.ctx())
		{
			self.friends.spam_block_confirm = None;
			if let Some(btn) = &block_btn {
				btn.request_focus();
			}
			if choice == crate::dialog::Choice::Confirmed
				&& let Some(command) = state.set_user_blocked(user_id, true)
			{
				commands.push(command);
				ui.ctx().request_repaint();
			}
		}
		reload_clicked
	}
	fn spam_request_handoff(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		channel: model::Id,
		resolvable: bool,
		report_unavailable: bool,
	) {
		let scope = (state.generation, channel);
		if !resolvable {
			design::hint(ui, "dm-requests-review-accept-in-discord");
		} else if report_unavailable {
			design::hint(ui, "dm-requests-review-report-in-discord");
		}
		let button = ui
			.add_enabled_ui(
				self.friends.spam_confirm.is_none()
					&& self.friends.spam_close_confirm.is_none()
					&& self.friends.spam_block_confirm.is_none(),
				|ui| design::text_action(ui, "dm-requests-review-open-discord"),
			)
			.inner;
		if button.clicked() {
			self.friends.spam_handoff = Some(scope);
		}
		if self.friends.spam_handoff == Some(scope)
			&& let Some(choice) = crate::dialog::Confirm::new(
				("spam-request-handoff", scope),
				"dm-requests-review-open-discord-title",
				"dm-requests-review-open-discord-description",
			)
			.confirm_label("dm-requests-review-open-discord-confirm")
			.show(ui.ctx())
		{
			self.friends.spam_handoff = None;
			button.request_focus();
			if choice == crate::dialog::Choice::Confirmed
				&& state.selected == Some(channel)
				&& state.can_review_spam_direct(channel)
			{
				ui.ctx()
					.open_url(egui::OpenUrl::new_tab("https://discord.com/app"));
			}
		}
	}
	#[cfg(feature = "demo")]
	pub fn prepare_friends_sample(&mut self) {
		self.friends.tab = Tab::Online;
		self.friends.query.clear();
		self.friends.focus_search = true;
	}
	#[cfg(feature = "demo")]
	pub fn preview_friends_tab(&mut self, tab: &str) {
		self.friends.tab = match tab {
			"all" => Tab::All,
			"pending" => Tab::Pending,
			"blocked" => Tab::Restricted,
			"add" => Tab::Add,
			_ => Tab::Online,
		};
	}
	#[cfg(feature = "demo")]
	pub fn friends_sample_focused(&self, ctx: &egui::Context) -> bool {
		ctx.memory(|memory| memory.has_focus(egui::Id::unique("friends-search")))
	}
	fn add_friend_page(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		let colors = design::palette(ui);
		let language = self.language;
		egui::Frame::new().inner_margin(24).show(ui, |ui| {
			ui.label(
				design::semibold(ui, language.text("friends-add"), 20.0).color(colors.text_strong),
			);
			ui.add(
				egui::Label::new(
					RichText::new(language.text("friends-add-description"))
						.size(14.0)
						.color(colors.muted),
				)
				.wrap(),
			);
			ui.add_space(16.0);
			design::label(ui, &language.text("friends-username"));
			let busy = state.user_action_pending();
			let enabled = !busy
				&& !self.friends.username.trim().is_empty()
				&& (state.demo
					|| (state.gateway_connected
						&& state.auth == client_core::auth::AuthState::Authenticated));
			let label = if busy {
				language.text("friends-sending")
			} else {
				language.text("friends-send-request")
			};
			let mut send = false;
			let mut field = |ui: &mut egui::Ui, width: f32| {
				ui.allocate_ui(vec2(width, design::BUTTON_HEIGHT), |ui| {
					let input = design::input(
						ui,
						egui::TextEdit::singleline(&mut self.friends.username)
							.align(egui::Align2::LEFT_CENTER)
							.hint_text(language.text("friends-enter-username"))
							.char_limit(33),
					);
					enabled
						&& input.lost_focus()
						&& ui.input(|input| input.key_pressed(egui::Key::Enter))
				})
				.inner
			};
			let action = |ui: &mut egui::Ui| {
				ui.add_enabled_ui(enabled, |ui| {
					design::button(ui, &label, design::ButtonKind::Primary)
				})
				.inner
				.clicked()
			};
			// The button claims its natural width at the right edge when wide and drops below otherwise.
			if ui.available_width() >= 360.0 {
				ui.allocate_ui_with_layout(
					vec2(ui.available_width(), design::BUTTON_HEIGHT),
					egui::Layout::right_to_left(egui::Align::Center),
					|ui| {
						ui.spacing_mut().item_spacing.x = 8.0;
						send |= action(ui);
						send |= field(ui, ui.available_width().max(120.0));
					},
				);
			} else {
				send |= field(ui, ui.available_width());
				ui.add_space(8.0);
				send |= action(ui);
			}
			ui.add_space(10.0);
			design::label(ui, &language.text("friends-request-note-label"));
			design::input(
				ui,
				egui::TextEdit::singleline(&mut self.friends.request_note)
					.align(egui::Align2::LEFT_CENTER)
					.hint_text(language.text("friends-request-note-placeholder"))
					.char_limit(client_core::user_actions::MAX_FRIEND_REQUEST_NOTE_CHARS),
			);
			if send {
				let note = self.friends.request_note.trim();
				let note = (!note.is_empty()).then_some(note);
				if let Some(command) = state.add_friend_with_note(&self.friends.username, note) {
					self.friends.request_note.clear();
					commands.push(command);
				}
			}
			if state.demo {
				design::hint(
					ui,
					&crate::i18n::translate(
						"friends-add-friend-page-offline-demo-actions-are-simulated",
					),
				);
			} else if !state.gateway_connected {
				design::hint(ui, &language.text("friends-reconnect"));
			}
			design::divider(ui);
			ui.label(
				design::semibold(ui, language.text("friends-other-places"), 16.0)
					.color(colors.text_strong),
			);
			ui.add(
				egui::Label::new(
					RichText::new(language.text("friends-discover-description"))
						.size(14.0)
						.color(colors.muted),
				)
				.wrap(),
			);
			ui.add_space(8.0);
			ui.hyperlink_to(
				language.text("friends-explore-servers"),
				crate::join_server::PUBLIC_SERVER_DIRECTORY,
			);
		});
	}
	fn friend_requests_page(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		let colors = design::palette(ui);
		let language = self.language;
		let mut resolve = None;
		egui::Frame::new()
			.inner_margin(egui::Margin::symmetric(24, 16))
			.show(ui, |ui| {
				let known = state.friend_requests_known();
				let mut counts = [0; 3];
				if known {
					for (user, _, incoming) in state.pending_friends() {
						let request =
							RequestView::for_row(*incoming, state.friend_request_is_spam(user.id));
						counts[request as usize] += 1;
					}
				}
				let labels = RequestView::ALL.map(|view| {
					let label = language.text(view.label());
					if known {
						format!("{label} — {}", counts[view as usize])
					} else {
						label
					}
				});
				let mut reset_scroll = false;
				let shown = if counts[RequestView::Spam as usize] != 0
					|| self.friends.requests == RequestView::Spam
				{
					3
				} else {
					2
				};
				let tabs = [&labels[0][..], &labels[1][..], &labels[2][..]];
				if let Some(index) =
					design::segmented(ui, &tabs[..shown], self.friends.requests as usize)
				{
					let next = RequestView::ALL[index];
					if next != self.friends.requests {
						self.friends.requests = next;
						reset_scroll = true;
					}
				}
				ui.add_space(12.0);
				let search = search(
					ui,
					&mut self.friends.query,
					egui::Id::unique(("friend-requests-search", state.generation)),
					&language.text("friends-search-requests"),
				);
				reset_scroll |= search.changed();
				if reset_scroll {
					crate::scroll::reset_wheel(ui.ctx());
				}
				ui.add_space(12.0);
				let query = self.friends.query.trim().to_lowercase();
				let mut rows: Vec<_> = state
					.pending_friends()
					.filter(|(user, name, incoming)| {
						RequestView::for_row(*incoming, state.friend_request_is_spam(user.id))
							== self.friends.requests
							&& (user.name.to_lowercase().contains(&query)
								|| state
									.user_display_name(user)
									.to_lowercase()
									.contains(&query) || name.to_lowercase().contains(&query))
					})
					.collect();
				rows.sort_unstable_by(|a, b| a.0.name.cmp(&b.0.name).then(a.0.id.cmp(&b.0.id)));
				if rows.is_empty() {
					if !known {
						design::skeleton_rows(ui, 4, ROW, true);
						return;
					}
					let (title, detail) = if !query.is_empty() {
						("friends-no-request-search", "friends-try-different")
					} else {
						(
							self.friends.requests.empty(),
							self.friends.requests.empty_help(),
						)
					};
					design::empty_state(
						ui,
						Icon::People,
						&language.text(title),
						&language.text(detail),
					);
					return;
				}
				ui.spacing_mut().item_spacing.y = 0.0;
				section_label(
					ui,
					&format!(
						"{} \u{2014} {}",
						language.text(self.friends.requests.label()),
						rows.len()
					),
				);
				let enabled = known
					&& !state.user_action_pending()
					&& (state.demo || state.gateway_connected);
				let mut after_hot = false;
				let scroll = self.scroll.attach(
					ui,
					("friend-requests", state.generation, self.friends.requests),
					egui::ScrollArea::vertical().auto_shrink([false, false]),
				);
				let scroll = if reset_scroll {
					scroll.vertical_scroll_offset(0.0)
				} else {
					scroll
				};
				scroll.show_rows(ui, ROW, rows.len(), |ui, range| {
					for (user, name, incoming) in &rows[range] {
						ui.push_id(user.id.0, |ui| {
							// Requests have no conversation to open, so the row opens the
							// profile like member lists; the round buttons stay on top.
							let (rect, response, hot) =
								person_row(ui, after_hot, egui::Sense::click());
							after_hot = hot;
							let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
							response.widget_info(|| {
								egui::WidgetInfo::labeled(egui::Role::Button, true, &user.name)
							});
							self.profile.person_click(ui, &response, None, user);
							user_menu::show(
								&response,
								state,
								user,
								&mut self.profile,
								&mut self.user_action,
							);
							let actions = if *incoming { 2 } else { 1 };
							let layout = RowLayout::new(rect, actions);
							self.avatars.show_plain(
								&mut ui.new_child(egui::UiBuilder::new().max_rect(layout.avatar)),
								user,
								AVATAR,
								state.demo,
							);
							let mut text = ui.new_child(
								egui::UiBuilder::new()
									.max_rect(layout.text)
									.layout(egui::Layout::top_down(egui::Align::Min)),
							);
							text.style_mut().interaction.selectable_labels = false;
							text.spacing_mut().item_spacing.y = 1.0;
							text.spacing_mut().interact_size.y = 0.0;
							design::truncated_label(
								&mut text,
								design::semibold(ui, state.user_display_name(user), 15.0)
									.color(colors.text_strong),
							);
							design::truncated_label(
								&mut text,
								RichText::new(if *incoming {
									format!(
										"{name} · {}",
										language.text("friends-incoming-request")
									)
								} else {
									format!(
										"{name} · {}",
										language.text("friends-outgoing-request")
									)
								})
								.size(13.0)
								.color(colors.muted),
							);
							let mut row = ui.new_child(
								egui::UiBuilder::new()
									.max_rect(layout.actions)
									.layout(egui::Layout::left_to_right(egui::Align::Center)),
							);
							row.spacing_mut().item_spacing.x = ACTION_GAP;
							row.add_enabled_ui(enabled, |ui| {
								ui.spacing_mut().item_spacing.x = ACTION_GAP;
								let reject_label = language.text(if *incoming {
									"friends-decline-request"
								} else {
									"friends-cancel-request"
								});
								if *incoming
									&& round_action(
										ui,
										Icon::Check,
										&language.text("friends-accept-request"),
										colors.positive,
										hot,
									)
									.clicked()
								{
									resolve = Some((user.id, true));
								}
								if round_action(ui, Icon::Close, &reject_label, colors.danger, hot)
									.clicked()
								{
									resolve = Some((user.id, false));
								}
							});
						});
					}
				});
			});
		if let Some((user, accept)) = resolve
			&& let Some(command) = state.resolve_friend_request(user, accept)
		{
			commands.push(command);
		}
	}
	pub(super) fn friends_page(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		if self.direct_requests_open(state) {
			self.direct_requests_page(ui, state, commands);
			return;
		}
		let colors = design::palette(ui);
		let language = self.language;
		egui::Frame::new()
			.inner_margin(egui::Margin::symmetric(design::WORKSPACE_INSET, 8))
			.show(ui, |ui| {
				ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
					ui.spacing_mut().item_spacing.x = 4.0;
					self.inbox_header_button(ui, state, commands);
					if icons::button(
						ui,
						Icon::AddPeople,
						32.0,
						&crate::i18n::translate("group-create-title"),
					)
					.clicked()
					{
						self.group_create.open(state);
					}
					let width = ui.available_width();
					ui.allocate_ui_with_layout(
						vec2(width, 0.0),
						egui::Layout::top_down(egui::Align::Min),
						|ui| {
							ui.set_width(width);
							ui.horizontal_wrapped(|ui| {
								ui.set_min_height(32.0);
								ui.spacing_mut().item_spacing.x = 8.0;
								icons::inline(ui, Icon::People, 20.0, colors.muted);
								ui.label(design::workspace_title(ui, language.text("friends")));
								let (rule, _) =
									ui.allocate_exact_size(vec2(9.0, 24.0), egui::Sense::hover());
								ui.painter().vline(
									rule.center().x,
									rule.y_range(),
									egui::Stroke::new(1.0, colors.border),
								);
								if let Some(tab) =
									header_tabs(ui, state, language, self.friends.tab)
								{
									self.friends.tab = tab;
									self.friends.query.clear();
								}
							});
						},
					);
				});
			});
		let rule = ui.separator().rect;
		let inset = f32::from(design::WORKSPACE_INSET);
		design::destination_signal(
			ui,
			egui::Id::unique("friends-header"),
			egui::Id::unique(self.friends.tab as u8),
			rule.shrink2(egui::vec2(inset, rule.height() * 0.5)),
		);
		if matches!(self.friends.tab, Tab::Online | Tab::All)
			&& state.gateway_connected
			&& state.startup_warnings.presence
			&& self.friends.presence_warning_dismissed != Some(state.generation)
		{
			egui::Frame::new()
				.inner_margin(egui::Margin::symmetric(24, 6))
				.show(ui, |ui| {
					egui::Frame::new()
						.fill(colors.warning.gamma_multiply(0.11))
						.stroke(egui::Stroke::new(1.0, colors.warning.gamma_multiply(0.38)))
						.corner_radius(design::RADIUS_CONTROL)
						.inner_margin(egui::Margin::symmetric(12, 8))
						.show(ui, |ui| {
							ui.set_width(ui.available_width());
							ui.horizontal_top(|ui| {
								ui.spacing_mut().item_spacing.x = 8.0;
								icons::inline(ui, Icon::ShieldWarning, 18.0, colors.warning);
								ui.with_layout(
									egui::Layout::right_to_left(egui::Align::TOP),
									|ui| {
										if icons::button(
											ui,
											Icon::Close,
											22.0,
											&language.text("friends-dismiss-warning"),
										)
										.clicked()
										{
											self.friends.presence_warning_dismissed =
												Some(state.generation);
										}
										ui.with_layout(
											egui::Layout::left_to_right(egui::Align::TOP),
											|ui| {
												ui.add(
													egui::Label::new(
														RichText::new(
															language.text("friends-status-warning"),
														)
														.size(13.0)
														.color(colors.text),
													)
													.wrap(),
												);
											},
										);
									},
								);
							});
						});
				});
		}
		if ui.available_width() >= 760.0 {
			let sidebar_width = (ui.available_width() * 0.32).clamp(260.0, 320.0);
			egui::Panel::right("friends-active-now")
				.exact_size(sidebar_width)
				.resizable(false)
				.frame(
					egui::Frame::new()
						.fill(colors.chat)
						.stroke(egui::Stroke::NONE)
						.inner_margin(egui::Margin::same(16)),
				)
				.show(ui, |ui| {
					let rect = ui.max_rect();
					ui.painter().vline(
						rect.left() - 16.0,
						rect.y_range(),
						egui::Stroke::new(1.0, colors.border),
					);
					self.active_now_sidebar(ui, state, commands);
				});
		}
		if self.friends.tab == Tab::Add {
			self.scroll
				.attach(
					ui,
					"friends-add",
					egui::ScrollArea::vertical().auto_shrink([false, false]),
				)
				.show(ui, |ui| self.add_friend_page(ui, state, commands));
			return;
		}
		if self.friends.tab == Tab::Pending {
			self.friend_requests_page(ui, state, commands);
			return;
		}
		let voice_users = profiles::voice_users(state);
		let mut selected = None;
		egui::Frame::new()
			.inner_margin(egui::Margin::symmetric(24, 16))
			.show(ui, |ui| {
				let search = search(
					ui,
					&mut self.friends.query,
					egui::Id::unique("friends-search"),
					&language.text("friends-search"),
				);
				#[cfg(feature = "demo")]
				if std::mem::take(&mut self.friends.focus_search) {
					search.request_focus();
				}
				#[cfg(not(feature = "demo"))]
				let _ = search;
				ui.add_space(12.0);
				self.friends.sync_list(state);
				ui.spacing_mut().item_spacing.y = 0.0;
				if self.friends.list.is_empty() {
					let restricted = self.friends.tab == Tab::Restricted;
					let searching = !self.friends.query.trim().is_empty();
					if (restricted && !state.restricted_users_known())
						|| (!restricted && !state.friends_known())
					{
						design::skeleton_rows(ui, 5, ROW, true);
						return;
					}
					let (title, detail) = if searching {
						(
							if restricted {
								"friends-no-blocked-search"
							} else {
								"friends-no-search"
							},
							"friends-try-different",
						)
					} else if restricted {
						("friends-no-blocked", "friends-blocked-help")
					} else if self.friends.tab == Tab::All {
						("friends-none-yet", "friends-add-help")
					} else {
						("friends-none-online", "friends-none-online-help")
					};
					design::empty_state(
						ui,
						if restricted {
							Icon::ShieldWarning
						} else {
							Icon::People
						},
						&language.text(title),
						&language.text(detail),
					);
					return;
				}
				section_label(
					ui,
					&format!(
						"{} \u{2014} {}",
						match self.friends.tab {
							Tab::All => language.text("friends-all-heading"),
							Tab::Restricted => language.text("friends-blocked-heading"),
							_ => language.text("friends-online"),
						},
						self.friends.list.len()
					),
				);
				let mut after_hot = false;
				self.scroll
					.attach(
						ui,
						if self.friends.tab == Tab::Restricted {
							"restricted-users"
						} else {
							"friends-list"
						},
						egui::ScrollArea::vertical().auto_shrink([false, false]),
					)
					.show_rows(ui, ROW, self.friends.list.len(), |ui, range| {
						for index in range {
							let restricted = (self.friends.tab == Tab::Restricted)
								.then(|| state.restricted_user(self.friends.list[index]))
								.flatten();
							let user = restricted
								.map(|(user, _, _)| user)
								.or_else(|| state.friend(self.friends.list[index]));
							let Some(user) = user else {
								continue;
							};
							ui.push_id(user.id.0, |ui| {
								let (status, custom, activities, clients) = if restricted.is_some()
								{
									(None, None, &[][..], model::ClientPlatforms::default())
								} else {
									let (status, custom, activities, clients) =
										profiles::presence(state, user.id, None);
									(
										profiles::shown_status(state, user.id, status),
										custom,
										activities,
										clients,
									)
								};
								let dm = restricted
									.is_none()
									.then(|| {
										state.channels.iter().find(|c| {
											c.guild.is_none()
												&& c.kind == 1 && c
												.recipients
												.iter()
												.any(|u| u.id == user.id)
										})
									})
									.flatten();
								let can_message = restricted.is_none()
									&& (dm.is_some()
										|| (!state.user_action_pending()
											&& (state.demo
												|| (state.gateway_connected
													&& state.auth == client_core::auth::AuthState::Authenticated))));
								let (rect, response, hot) =
									person_row(ui, after_hot, egui::Sense::click());
								after_hot = hot;
								let response = if can_message {
									response.on_hover_cursor(egui::CursorIcon::PointingHand)
								} else {
									response
								};
								response.widget_info(|| {
									egui::WidgetInfo::labeled(
										egui::Role::Button,
										can_message,
										&user.name,
									)
								});
								if can_message && response.clicked() {
									selected = Some(user.id);
								}
								user_menu::show(
									&response,
									state,
									user,
									&mut self.profile,
									&mut self.user_action,
								);
								let layout =
									RowLayout::new(rect, if restricted.is_none() { 2 } else { 1 });
								let avatar = self.avatars.show_plain(
									&mut ui
										.new_child(egui::UiBuilder::new().max_rect(layout.avatar)),
									user,
									AVATAR,
									state.demo,
								);
								if let Some(status) = status {
									profiles::presence_badge(
										ui,
										avatar.rect,
										status,
										clients,
										if hot { colors.hover } else { colors.chat },
									);
								}
								let mut text = ui.new_child(
									egui::UiBuilder::new()
										.max_rect(layout.text)
										.layout(egui::Layout::top_down(egui::Align::Min)),
								);
								text.style_mut().interaction.selectable_labels = false;
								text.spacing_mut().item_spacing.y = 1.0;
								text.spacing_mut().interact_size.y = 0.0;
								text.horizontal(|ui| {
									ui.spacing_mut().item_spacing.x = 6.0;
									design::truncated_label(
										ui,
										design::semibold(ui, state.user_display_name(user), 15.0)
											.color(colors.text_strong),
									);
									let username = restricted
										.map(|(_, name, _)| name.as_str())
										.or_else(|| state.friend_username(user.id));
									if hot && let Some(username) = username {
										design::truncated_label(
											ui,
											RichText::new(username).size(13.0).color(colors.muted),
										);
									}
								});
								let subtitle = restricted
									.map(|(_, _, ignored)| {
										language.text(if *ignored {
											"friends-ignored"
										} else {
											"friends-blocked"
										})
									})
									.or_else(|| profiles::subtitle(custom, activities))
									.unwrap_or_else(|| {
										status.map_or_else(
											|| language.text("friends-presence-unavailable"),
											|status| profiles::presence_label(status).to_owned(),
										)
									});
								let status_emoji = restricted
									.is_none()
									.then(|| profiles::custom_status_emoji(state, user.id, None))
									.flatten();
								text.horizontal(|ui| {
									ui.spacing_mut().item_spacing.x = 4.0;
									profiles::voice_badge(
										ui,
										restricted.is_none() && voice_users.contains(&user.id),
										true,
									);
									if let Some(emoji) = status_emoji
										&& (custom.is_some() || activities.is_empty())
									{
										profiles::custom_status_row(
											ui,
											&mut self.avatars,
											state.demo,
											Some(emoji),
											custom.or(Some(subtitle.as_str())),
											13.0,
											colors.muted,
											false,
										);
									} else {
										if let Some(activity) = activities.first() {
											icons::inline(
												ui,
												if activity.kind == 2 {
													Icon::Spotify
												} else {
													Icon::GameController
												},
												14.0,
												colors.positive,
											);
										}
										design::truncated_label(
											ui,
											RichText::new(&subtitle).size(13.0).color(colors.muted),
										);
									}
								});
								let mut actions = ui.new_child(
									egui::UiBuilder::new()
										.max_rect(layout.actions)
										.layout(egui::Layout::left_to_right(egui::Align::Center)),
								);
								actions.spacing_mut().item_spacing.x = ACTION_GAP;
								if restricted.is_none() {
									let message = actions
										.add_enabled_ui(can_message, |ui| {
											round_action(
												ui,
												Icon::Threads,
												&language.text("friends-message"),
												colors.text_strong,
												hot,
											)
										})
										.inner;
									if message.clicked() {
										selected = Some(user.id);
									}
								}
								let more = round_action(
									&mut actions,
									Icon::More,
									&language.text("friends-more"),
									colors.text_strong,
									hot,
								);
								egui::Popup::menu(&more).show(|ui| {
									user_menu::contents(
										ui,
										state,
										user,
										&mut self.profile,
										&mut self.user_action,
										None,
									)
								});
							});
						}
					});
			});
		if let Some(user) = selected
			&& let Some(command) = state.open_friend_dm(user)
		{
			commands.push(command);
		}
	}

	/// Right-hand Active Now sidebar inside Friends showing friends with live rich presence or voice.
	fn active_now_sidebar(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		let colors = design::palette(ui);
		let language = self.language;
		ui.label(
			design::semibold(ui, language.text("friends-active-now"), 18.0)
				.color(colors.text_strong),
		);
		ui.add_space(12.0);
		let voice_channels: std::collections::BTreeMap<model::Id, String> = state
			.voice
			.roster
			.iter()
			.map(|entry| {
				let channel_name = state
					.channel(entry.channel)
					.map(|c| c.name.clone())
					.unwrap_or_else(|| "Voice".into());
				(entry.participant.user, channel_name)
			})
			.collect();
		let mut active: Vec<(model::User, Vec<model::RichActivity>, Option<String>)> = state
			.friends()
			.filter_map(|user| {
				let (_, _, activities, _) = profiles::presence(state, user.id, None);
				let voice = voice_channels.get(&user.id).cloned();
				if activities.is_empty() && voice.is_none() {
					return None;
				}
				Some((user.clone(), activities.to_vec(), voice))
			})
			.take(32)
			.collect();
		active.sort_unstable_by(|a, b| a.0.name.cmp(&b.0.name).then(a.0.id.cmp(&b.0.id)));
		if active.is_empty() {
			design::card(ui, |ui| {
				ui.label(
					design::semibold(ui, language.text("friends-active-now-empty"), 14.0)
						.color(colors.text_strong),
				);
				ui.add_space(4.0);
				ui.add(
					egui::Label::new(
						RichText::new(language.text("friends-active-now-empty-desc"))
							.size(12.5)
							.color(colors.muted),
					)
					.wrap(),
				);
			});
			return;
		}
		let mut open_dm = None;
		let mut open_profile = None;
		self.scroll
			.attach(
				ui,
				"friends-active-now-scroll",
				egui::ScrollArea::vertical().auto_shrink([false, false]),
			)
			.show(ui, |ui| {
				ui.spacing_mut().item_spacing.y = 10.0;
				for (user, activities, voice_channel) in &active {
					let card_id = ui.scope_id().with(("active-now-card", user.id));
					let rect_key = card_id.with("rect");
					let prev_rect = ui.data(|d| d.get_temp::<egui::Rect>(rect_key));
					let bg = prev_rect
						.filter(|r| ui.is_rect_visible(*r))
						.map(|r| ui.interact(r, card_id, egui::Sense::click()));
					let hot = bg
						.as_ref()
						.is_some_and(|r| ui.rect_contains_pointer(r.rect) || r.has_focus());
					let frame = egui::Frame::new()
						.fill(if hot {
							design::row_highlight(ui, colors.hover, 1.0)
						} else {
							colors.raised
						})
						.corner_radius(design::RADIUS_OVERLAY)
						.inner_margin(12)
						.show(ui, |ui| {
							ui.set_width(ui.available_width());
							ui.horizontal(|ui| {
								ui.spacing_mut().item_spacing.x = 8.0;
								let avatar = self.avatars.show(ui, user, 32.0, state.demo);
								if avatar.clicked() {
									open_profile = Some(user.clone());
								}
								ui.vertical(|ui| {
									ui.spacing_mut().item_spacing.y = 1.0;
									ui.label(
										design::semibold(
											ui,
											state.user_display_name(user),
											design::FONT_BODY,
										)
										.color(colors.text_strong),
									);
									if let Some(channel_name) = voice_channel {
										ui.label(
											RichText::new(crate::i18n::translate_args(
												"friends-active-now-in-voice",
												&[("channel", channel_name)],
											))
											.size(design::FONT_CAPTION)
											.color(colors.positive),
										);
									}
								});
							});
							if let Some(first) = activities.first() {
								ui.add_space(6.0);
								profiles::activity_card(
									ui,
									first,
									&mut self.avatars,
									state.demo,
									(colors.base, colors.muted),
								);
							}
							ui.add_space(6.0);
							ui.horizontal_wrapped(|ui| {
								ui.spacing_mut().item_spacing.x = 6.0;
								if design::compact_button(
									ui,
									&language.text("friends-active-now-message"),
									design::ButtonKind::Outline,
								)
								.clicked()
								{
									open_dm = Some(user.id);
								}
							});
						});
					ui.data_mut(|d| d.insert_temp(rect_key, frame.response.rect));
					if let Some(bg) = bg {
						bg.widget_info(|| {
							egui::WidgetInfo::labeled(
								egui::Role::Button,
								true,
								state.user_display_name(user),
							)
						});
						design::focus_outline(ui, &bg, design::RADIUS_OVERLAY);
						if bg.clicked() && open_dm.is_none() {
							open_profile = Some(user.clone());
						}
					}
				}
			});
		if let Some(user_id) = open_dm
			&& let Some(command) = state.open_friend_dm(user_id)
		{
			commands.push(command);
		}
		if let Some(user) = open_profile {
			self.profile.command_open(user);
		}
	}
}

/// List heading aligned with the row content inset: 12px semibold caps with open tracking,
/// set closer to the rows it labels than to the controls above it.
fn section_label(ui: &mut egui::Ui, text: &str) {
	let colors = design::palette(ui);
	ui.horizontal(|ui| {
		ui.spacing_mut().interact_size.y = 0.0;
		ui.add_space(10.0);
		ui.label(design::eyebrow(ui, text, colors.muted).extra_letter_spacing(0.24));
	});
	ui.add_space(8.0);
}

/// Row height shared by the friend, request and restricted lists.
const ROW: f32 = 62.0;
const AVATAR: f32 = 32.0;
const ACTION: f32 = 36.0;
const ACTION_GAP: f32 = 10.0;

/// Avatar, text and right-aligned action slots inside one person row.
struct RowLayout {
	avatar: egui::Rect,
	text: egui::Rect,
	actions: egui::Rect,
}
impl RowLayout {
	fn new(rect: egui::Rect, actions: usize) -> Self {
		let inner = rect.shrink2(vec2(10.0, 0.0));
		let width = actions as f32 * ACTION + actions.saturating_sub(1) as f32 * ACTION_GAP;
		let actions = egui::Rect::from_min_max(
			egui::pos2(inner.right() - width, rect.center().y - ACTION / 2.0),
			egui::pos2(inner.right(), rect.center().y + ACTION / 2.0),
		);
		let text_left = inner.left() + AVATAR + 12.0;
		Self {
			avatar: egui::Rect::from_min_size(
				egui::pos2(inner.left(), rect.center().y - AVATAR / 2.0),
				egui::Vec2::splat(AVATAR),
			),
			text: egui::Rect::from_min_max(
				egui::pos2(text_left, rect.center().y - 20.0),
				egui::pos2(
					(actions.left() - 12.0).max(text_left + 1.0),
					rect.center().y + 20.0,
				),
			),
			actions,
		}
	}
}

/// Full-width person row with a rounded hover fill and inset dividers that step aside for
/// the hovered row. Returns whether the row is hot so the next row can hide its divider.
fn person_row(
	ui: &mut egui::Ui,
	after_hot: bool,
	sense: egui::Sense,
) -> (egui::Rect, egui::Response, bool) {
	let colors = design::palette(ui);
	let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), sense);
	let hot = response.contains_pointer() || response.has_focus();
	if hot {
		ui.painter().rect_filled(
			rect,
			design::RADIUS_CONTROL,
			design::row_highlight(ui, colors.hover, 1.0),
		);
	} else if !after_hot {
		ui.painter().hline(
			egui::Rangef::new(rect.left() + 10.0, rect.right() - 10.0),
			rect.top(),
			egui::Stroke::new(1.0, colors.border),
		);
	}
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	(rect, response, hot)
}

/// Round row action. It rests quietly on the list and strengthens with its row, so a row's
/// actions read as one group; `tint` colours the glyph while the button itself is targeted.
fn round_action(
	ui: &mut egui::Ui,
	icon: Icon,
	label: &str,
	tint: Color32,
	row_hot: bool,
) -> egui::Response {
	let colors = design::palette(ui);
	let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(ACTION), egui::Sense::click());
	let enabled = ui.is_enabled();
	let hot = enabled && (response.hovered() || response.has_focus());
	let semantic = tint != colors.text_strong;
	// A 100 ms hand-off between rest and row hover; snaps under Reduce interface motion.
	let lift = ui.ctx().animate_bool_with_time(
		response.id.with("row-hot"),
		row_hot || hot,
		design::motion_duration(ui, 0.1),
	);
	let rest = colors.raised;
	let hover_fill = if semantic {
		design::mix(colors.hover, tint, 0.16)
	} else {
		colors.hover
	};
	let fill = if enabled && response.is_pointer_button_down_on() {
		if semantic {
			design::mix(colors.selected, tint, 0.22)
		} else {
			colors.selected
		}
	} else if hot {
		hover_fill
	} else {
		rest.lerp_to_gamma(colors.hover, lift * 0.5)
	};
	let border = if hot && semantic {
		tint.gamma_multiply(0.45)
	} else {
		colors.border
	};
	let painter = ui.painter();
	painter.circle(
		rect.center(),
		ACTION / 2.0,
		fill,
		egui::Stroke::new(1.0, border),
	);
	if response.has_focus() {
		painter.circle_stroke(
			rect.center(),
			ACTION / 2.0 - 1.0,
			egui::Stroke::new(2.0, colors.link),
		);
	}
	icons::paint(
		painter,
		icon,
		egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(18.0)),
		if !enabled {
			colors.muted.gamma_multiply(0.5)
		} else if hot {
			tint
		} else {
			colors.muted.lerp_to_gamma(colors.text, lift)
		},
	);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
	response.on_hover_text(label)
}

/// Incoming, non-spam friend requests, as shown on the Pending tab badge.
fn pending_badge(state: &State) -> u32 {
	if !state.friend_requests_known() {
		return 0;
	}
	let count = state
		.pending_friends()
		.filter(|(user, _, incoming)| *incoming && !state.friend_request_is_spam(user.id))
		.count();
	u32::try_from(count).unwrap_or(u32::MAX)
}

/// The Friends header: Online, All, Pending and Blocked as gliding header tabs, then the
/// filled Add Friend button. Returns the destination chosen this frame.
fn header_tabs(
	ui: &mut egui::Ui,
	state: &State,
	language: crate::i18n::Language,
	current: Tab,
) -> Option<Tab> {
	const TABS: [Tab; 4] = [Tab::Online, Tab::All, Tab::Pending, Tab::Restricted];
	let labels = [
		language.text("friends-online"),
		language.text("friends-all"),
		language.text("friends-pending"),
		language.text("friends-blocked-ignored"),
	];
	let labels = labels.each_ref().map(String::as_str);
	// Out of range while Add Friend is open, so no header tab claims the selection.
	let selected = TABS
		.iter()
		.position(|tab| *tab == current)
		.unwrap_or(TABS.len());
	let mut chosen = design::tab_bar(
		ui,
		"friends-tabs",
		&labels,
		&[(2, pending_badge(state))],
		selected,
	)
	.map(|index| TABS[index]);
	if add_friend_button(ui, &language.text("friends-add"), current == Tab::Add).clicked()
		&& current != Tab::Add
	{
		chosen = Some(Tab::Add);
	}
	chosen
}

/// Discord's small filled Add Friend button after the header tabs. It reads as a call to
/// action until its page opens, then settles into a tinted selected state.
fn add_friend_button(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
	let colors = design::palette(ui);
	let galley = ui.painter().layout_no_wrap(
		label.to_owned(),
		egui::FontId::new(14.0, design::medium_family(ui.ctx())),
		Color32::WHITE,
	);
	let (rect, response) =
		ui.allocate_exact_size(vec2(galley.size().x + 20.0, 28.0), egui::Sense::click());
	let enabled = ui.is_enabled();
	response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, enabled, selected, label));
	let hot = enabled && (response.hovered() || response.has_focus());
	// Cross-fade between call to action and open page; snaps under Reduce interface motion.
	let open = ui.ctx().animate_bool_with_time(
		response.id.with("open"),
		selected,
		design::motion_duration(ui, 0.15),
	);
	let call = colors.positive_fill();
	let call = if enabled && response.is_pointer_button_down_on() {
		design::mix(call, Color32::BLACK, 0.12)
	} else if hot {
		design::mix(call, Color32::WHITE, 0.08)
	} else {
		call
	};
	let tint = colors
		.positive
		.gamma_multiply(if hot { 0.22 } else { 0.16 });
	let (fill, text) = if enabled {
		(
			call.lerp_to_gamma(tint, open),
			Color32::WHITE.lerp_to_gamma(colors.positive, open),
		)
	} else {
		(colors.raised, colors.muted)
	};
	let painter = ui.painter();
	painter.rect_filled(rect, design::RADIUS_CONTROL, fill);
	painter.galley_with_override_text_color(
		egui::pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0),
		galley,
		text,
	);
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	response
}

fn direct_request_row(ui: &mut egui::Ui, icon: Icon, label: &str) -> egui::Response {
	let colors = design::palette(ui);
	let (rect, response) =
		ui.allocate_exact_size(vec2(ui.available_width(), 36.0), egui::Sense::click());
	let hot = response.hovered() || response.has_focus();
	if hot {
		ui.painter().rect_filled(
			rect,
			design::RADIUS_CONTROL,
			design::row_highlight(ui, colors.hover, 1.0),
		);
	}
	let icon_color = if hot {
		colors.text_strong
	} else {
		colors.muted
	};
	let text_color = if hot { colors.text_strong } else { colors.text };
	let glyph = egui::Rect::from_center_size(
		rect.left_center() + vec2(18.0, 0.0),
		egui::Vec2::splat(18.0),
	);
	icons::paint(ui.painter(), icon, glyph, icon_color);
	let text_left = rect.left() + 36.0;
	let text_width = (rect.right() - 10.0 - text_left).max(1.0);
	let mut job = egui::text::LayoutJob::simple_singleline(
		label.to_owned(),
		egui::FontId::new(design::FONT_BODY, design::medium_family(ui.ctx())),
		text_color,
	);
	job.wrap = egui::text::TextWrapping::truncate_at_width(text_width);
	let galley = ui.painter().layout_job(job);
	let elided = galley.elided;
	ui.painter().galley(
		egui::pos2(text_left, rect.center().y - galley.size().y * 0.5),
		galley,
		text_color,
	);
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
	if elided {
		response.on_hover_text(label)
	} else {
		response
	}
}

fn spam_message_timestamp(id: model::Id) -> Option<time::OffsetDateTime> {
	let millis = id.0 >> 22;
	(millis > 0)
		.then(|| {
			time::OffsetDateTime::from_unix_timestamp((millis / 1000) as i64 + 1_420_070_400).ok()
		})
		.flatten()
}

/// Strictly read-only spam preview text: links are never clickable, media is never loaded,
/// and content is bounded to 1,200 characters while formatting fenced code blocks cleanly.
fn paint_spam_preview_text(ui: &mut egui::Ui, content: &str) {
	let colors = design::palette(ui);
	let mut text: String = content.chars().take(1200).collect();
	if text.len() < content.len() {
		text.push('…');
	}
	if !text.contains("```") {
		ui.add(egui::Label::new(RichText::new(text).color(colors.text)).wrap());
		return;
	}
	let mut plain = String::new();
	let mut code = String::new();
	let mut code_lang = String::new();
	let mut in_code = false;
	let flush_plain = |ui: &mut egui::Ui, buf: &mut String| {
		if !buf.is_empty() {
			ui.add(egui::Label::new(RichText::new(buf.as_str()).color(colors.text)).wrap());
			buf.clear();
		}
	};
	let flush_code = |ui: &mut egui::Ui, lang: &mut String, buf: &mut String| {
		if !lang.is_empty() || !buf.is_empty() {
			egui::Frame::new()
				.fill(colors.raised)
				.stroke(egui::Stroke::new(1.0, colors.border))
				.corner_radius(6)
				.inner_margin(egui::Margin::symmetric(10, 8))
				.show(ui, |ui| {
					ui.set_width(ui.available_width());
					if !lang.is_empty() {
						ui.label(
							RichText::new(lang.as_str())
								.monospace()
								.size(11.0)
								.color(colors.muted),
						);
					}
					if !buf.is_empty() {
						ui.add(
							egui::Label::new(
								RichText::new(buf.as_str())
									.monospace()
									.size(13.0)
									.color(colors.text),
							)
							.wrap(),
						);
					}
				});
		}
		lang.clear();
		buf.clear();
	};
	for line in text.lines() {
		if let Some(rest) = line.strip_prefix("```") {
			if in_code {
				flush_code(ui, &mut code_lang, &mut code);
				in_code = false;
			} else if let Some(inline) = rest.strip_suffix("```") {
				flush_plain(ui, &mut plain);
				code.push_str(inline);
				flush_code(ui, &mut code_lang, &mut code);
			} else {
				flush_plain(ui, &mut plain);
				code_lang = rest
					.trim()
					.chars()
					.take(24)
					.filter(|c| !c.is_control())
					.collect();
				in_code = true;
			}
		} else if in_code {
			if !code.is_empty() {
				code.push('\n');
			}
			code.push_str(line);
		} else {
			if !plain.is_empty() {
				plain.push('\n');
			}
			plain.push_str(line);
		}
	}
	if in_code {
		flush_code(ui, &mut code_lang, &mut code);
	} else {
		flush_plain(ui, &mut plain);
	}
}

/// Rounded search field delegated to the shared `design::search_input_with_id`.
fn search(ui: &mut egui::Ui, query: &mut String, id: egui::Id, hint: &str) -> egui::Response {
	design::search_input_with_id(ui, id, query, hint)
}

#[cfg(test)]
mod tests {
	use super::*;
	use client_core::{Envelope, Event, user_actions::Event as Relationship};
	use model::{Id, Patch};

	#[test]
	fn add_friend_page_scrolls_to_its_last_action_in_a_short_viewport() {
		let ctx = egui::Context::default();
		let mut state = test_support::friends_demo_state();
		let mut view = MessagingUi::default();
		view.friends.tab = Tab::Add;
		let label = view.language.text("friends-explore-servers");
		let mut commands = Vec::new();
		let mut time = 0.0;
		let mut frame = |events| {
			time += 1.0 / 60.0;
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(300.0, 260.0),
					)),
					time: Some(time),
					events,
					..Default::default()
				},
				|ui| view.friends_page(ui, &mut state, &mut commands),
			);
			let visible = output.shapes.iter().any(|shape| {
				if let egui::Shape::Text(text) = &shape.shape {
					text.galley.job.text == label
						&& shape
							.clip_rect
							.contains_rect(egui::Rect::from_min_size(text.pos, text.galley.size()))
				} else {
					false
				}
			});
			output.drop_without_applying_deltas();
			visible
		};
		frame(vec![]);
		assert!(!frame(vec![]), "fixture must require scrolling");
		frame(vec![
			egui::Event::PointerMoved(egui::pos2(150.0, 180.0)),
			egui::Event::MouseWheel {
				unit: egui::MouseWheelUnit::Point,
				delta: egui::vec2(0.0, -1000.0),
				phase: egui::TouchPhase::Move,
				source: egui::MouseWheelSource::Unknown,
				modifiers: egui::Modifiers::NONE,
			},
		]);
		let mut visible = false;
		for _ in 0..30 {
			visible |= frame(vec![]);
		}
		assert!(visible, "the final action cannot be reached by scrolling");
		assert!(commands.is_empty());
	}

	fn apply(state: &mut State, event: Event) {
		state.apply(Envelope {
			generation: state.generation,
			event,
		});
	}

	// Keep the pre-cache selection algorithm as a behavioral oracle.
	#[test]
	fn spam_dm_inbox_lists_known_metadata_without_selecting_or_dispatching() {
		let mut state = test_support::demo_state();
		let mut pending = state.channels[0].clone();
		pending.id = model::Id(900_001);
		pending.kind = 1;
		pending.guild = None;
		let mut sender = state.user.as_ref().unwrap().clone();
		sender.id = model::Id(900_002);
		sender.name = "Synthetic requester".into();
		pending.recipients = vec![sender];
		let mut spam = pending.clone();
		spam.id = model::Id(900_003);
		let (pending_id, spam_id) = (pending.id, spam.id);
		state.channels.extend([pending, spam]);
		for event in [
			client_core::user_actions::Event::MessageRequests(Some(vec![pending_id])),
			client_core::user_actions::Event::MessageSpams(Some(vec![(spam_id, false)])),
		] {
			state.apply(client_core::Envelope {
				generation: state.generation,
				event: client_core::Event::UserAction(event),
			});
		}
		assert_eq!(
			state
				.direct_request_channels(false)
				.map(|row| row.id)
				.collect::<Vec<_>>(),
			[pending_id]
		);
		assert_eq!(
			state
				.direct_request_channels(true)
				.map(|row| row.id)
				.collect::<Vec<_>>(),
			[spam_id]
		);
		let mut view = MessagingUi::default();
		view.open_direct_requests(&mut state);
		assert!(view.direct_requests_open(&state));
		view.friends.direct_requests = Some((state.generation, true));
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut commands = Vec::new();
		ctx.run_ui(egui::RawInput::default(), |ui| {
			view.friends_page(ui, &mut state, &mut commands)
		})
		.drop_without_applying_deltas();
		assert!(commands.is_empty() && state.selected.is_none());
		view.open_direct_request(&mut state, pending_id, true, &mut commands);
		assert!(commands.is_empty() && state.selected.is_none());
		view.open_direct_request(&mut state, spam_id, true, &mut commands);
		assert_eq!(state.selected, Some(spam_id));
		assert!(
			matches!(commands.as_slice(), [Command::History { channel, .. }] if *channel == spam_id)
		);
		assert!(!state.can_compose(spam_id));
		assert!(state.prepare_mark_read(model::Id(42)).is_none());
		assert!(state.prepare_mark_channel_read(spam_id).is_none());
		assert!(state.resolve_message_request(spam_id, true).is_none());
		view.friends.spam_handoff = Some((state.generation, spam_id));
		view.sync_spam_review(&mut state);
		assert!(view.friends.spam_handoff.is_some());
		state.open_home();
		view.sync_spam_review(&mut state);
		assert!(view.friends.spam_handoff.is_none());
		state.generation = state.generation.wrapping_add(1);
		assert!(!view.direct_requests_open(&state));
	}

	#[test]
	fn spam_friend_requests_are_distinct_from_other_pending_requests() {
		assert_eq!(RequestView::for_row(true, true), RequestView::Spam);
		assert_eq!(RequestView::for_row(true, false), RequestView::Incoming);
		assert_eq!(RequestView::for_row(false, false), RequestView::Outgoing);
		assert_eq!(RequestView::for_row(false, true), RequestView::Outgoing);
	}

	fn uncached(friends: &Friends, state: &State) -> Vec<Id> {
		let query = friends.query.trim().to_lowercase();
		let filter = |user: &&model::User| {
			let (status, _, _, _) = profiles::presence(state, user.id, None);
			(friends.tab != Tab::Online || matches!(status, Some("online" | "idle" | "dnd")))
				&& (user.name.to_lowercase().contains(&query)
					|| state
						.user_display_name(user)
						.to_lowercase()
						.contains(&query)
					|| if friends.tab == Tab::Restricted {
						state
							.restricted_user(user.id)
							.map(|(_, name, _)| name.as_str())
					} else {
						state.friend_username(user.id)
					}
					.is_some_and(|name| name.to_lowercase().contains(&query)))
		};
		let mut rows: Vec<_> = if friends.tab == Tab::Restricted {
			state
				.restricted_users()
				.map(|(user, _, _)| user)
				.filter(filter)
				.collect()
		} else {
			state.friends().filter(filter).collect()
		};
		rows.sort_unstable_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
		rows.into_iter().map(|user| user.id).collect()
	}

	fn check_cache(friends: &mut Friends, state: &State) {
		friends.sync_list(state);
		assert_eq!(&*friends.list, uncached(friends, state));
		assert!(
			!friends.sync_list(state),
			"unchanged paint rebuilt the list"
		);
	}

	#[test]
	fn friends_cache_matches_uncached_across_relationship_and_session_changes() {
		let mut state = test_support::friends_demo_state();
		let mut friends = Friends::default();
		check_cache(&mut friends, &state);
		for _ in 0..100 {
			assert!(!friends.sync_list(&state));
		}
		for event in [Event::Disconnected, Event::Resumed] {
			apply(&mut state, event);
			assert!(friends.sync_list(&state));
			check_cache(&mut friends, &state);
		}
		for tab in [Tab::All, Tab::Online, Tab::Restricted] {
			friends.tab = tab;
			for query in ["", "robin.synthetic", " CASEY ", "no-match"] {
				friends.query = query.into();
				check_cache(&mut friends, &state);
			}
		}
		friends.tab = Tab::All;
		friends.query = "renamed".into();
		check_cache(&mut friends, &state);
		let mut user = state.friend(Id(1001)).unwrap().clone();
		user.name = "Renamed".into();
		for event in [
			Relationship::FriendProfile((user.clone(), "new.username".into())),
			Relationship::Nickname {
				user: user.id,
				text: "Other name".into(),
			},
			Relationship::Nicknames(vec![(user.id, "Renamed nickname".into())]),
			Relationship::Relationship {
				user: user.id,
				blocked: true,
			},
			Relationship::Relationship {
				user: user.id,
				blocked: false,
			},
			Relationship::Friend {
				user: user.id,
				friend: true,
				profile: Some((user.clone(), "new.username".into())),
			},
			Relationship::Friend {
				user: user.id,
				friend: false,
				profile: None,
			},
			Relationship::Friends(Some(vec![(user, "new.username".into())])),
			Relationship::Relationships(None),
			Relationship::Relationships(Some(vec![(Id(1001), false)])),
			Relationship::Friends(None),
		] {
			apply(&mut state, Event::UserAction(event));
			check_cache(&mut friends, &state);
		}
		state.logout();
		check_cache(&mut friends, &state);
		assert!(friends.list.is_empty());

		{
			let mut state = test_support::friends_demo_state();
			let mut friends = Friends::default();
			check_cache(&mut friends, &state);
			for status in [
				Patch::Absent,
				Patch::Value("idle".into()),
				Patch::Value("dnd".into()),
			] {
				apply(
					&mut state,
					Event::DirectPresence(vec![client_core::presence::Update {
						user: Id(1001),
						status,
						custom_status: Patch::Null,
						custom_status_emoji: Patch::Null,
						activities: Patch::Value(vec![model::RichActivity {
							kind: 0,
							name: "Synthetic game".into(),
							details: None,
							state: None,
							image: None,
							small_image: None,
							large_text: None,
							small_text: None,
							party_size: None,
							sync_id: None,
							ends_at: None,
							started_at: None,
						}]),
						clients: Patch::Absent,
					}]),
				);
				assert!(!friends.sync_list(&state));
				let (_, custom, activities, _) = profiles::presence(&state, Id(1001), None);
				assert_eq!(
					profiles::subtitle(custom, activities).as_deref(),
					Some("Playing Synthetic game")
				);
				check_cache(&mut friends, &state);
			}
			for status in [
				Patch::Null,
				Patch::Value("online".into()),
				Patch::Value("offline".into()),
			] {
				apply(
					&mut state,
					Event::DirectPresence(vec![client_core::presence::Update {
						user: Id(1001),
						status,
						custom_status: Patch::Absent,
						custom_status_emoji: Patch::Absent,
						activities: Patch::Absent,
						clients: Patch::Absent,
					}]),
				);
				assert!(friends.sync_list(&state));
				check_cache(&mut friends, &state);
			}
			friends.tab = Tab::All;
			check_cache(&mut friends, &state);
			apply(&mut state, Event::Disconnected);
			assert!(!friends.sync_list(&state));
			apply(&mut state, Event::Resumed);
			assert!(!friends.sync_list(&state));
			state.apply(Envelope {
				generation: state.generation + 1,
				event: Event::UserAction(Relationship::Friends(None)),
			});
			assert!(!friends.sync_list(&state));
			apply(&mut state, Event::Resync);
			check_cache(&mut friends, &state);
		}
	}

	#[test]
	fn friends_cache_replaces_ready_rows_and_rolls_back_optimistic_blocks() {
		for tab in [Tab::Online, Tab::All] {
			let mut state = test_support::friends_demo_state();
			let mut friends = Friends {
				tab,
				..Default::default()
			};
			check_cache(&mut friends, &state);
			let previous = friends.list.clone();
			let replacement: Vec<_> = state
				.friends()
				.map(|user| {
					let mut replacement = user.clone();
					replacement.id = Id(user.id.0 + 10_000);
					(
						replacement,
						state.friend_username(user.id).unwrap().to_owned(),
					)
				})
				.collect();
			let target = replacement[0].0.id;
			let presence = replacement
				.iter()
				.enumerate()
				.map(|(index, (user, _))| client_core::presence::Update {
					user: user.id,
					status: Patch::Value(if index < 7 { "online" } else { "offline" }.into()),
					custom_status: Patch::Null,
					custom_status_emoji: Patch::Null,
					activities: Patch::Null,
					clients: Patch::Absent,
				})
				.collect();
			let owner = state.user.clone().unwrap();
			let generation = state.generation;
			apply(
				&mut state,
				Event::Ready {
					permissions: Default::default(),
					user: owner,
					guilds: vec![],
					channels: vec![],
				},
			);
			apply(
				&mut state,
				Event::UserAction(Relationship::Relationships(Some(vec![]))),
			);
			apply(
				&mut state,
				Event::UserAction(Relationship::Friends(Some(replacement))),
			);
			apply(&mut state, Event::DirectPresence(presence));
			// Keep the old UI cache through READY and repopulation: equal row counts are not a key.
			assert_eq!(state.generation, generation);
			assert!(friends.sync_list(&state));
			assert_eq!(friends.list.len(), previous.len());
			assert!(friends.list.iter().all(|id| !previous.contains(id)));
			check_cache(&mut friends, &state);
			let restored = friends.list.clone();
			let revision = state.revision;
			let command = state.set_user_blocked(target, true).unwrap();
			assert_eq!(state.revision, revision);
			assert!(friends.sync_list(&state));
			assert_eq!(friends.list.len() + 1, restored.len());
			assert!(!friends.list.contains(&target));
			check_cache(&mut friends, &state);
			state.command_rejected(command);
			assert_eq!(state.revision, revision);
			assert!(friends.sync_list(&state));
			assert_eq!(friends.list, restored);
			check_cache(&mut friends, &state);
		}
	}

	#[test]
	fn spam_review_hides_contradictory_report_copy_and_renders_code_read_only() {
		let mut state = test_support::demo_state();
		let mut spam = state.channels[0].clone();
		spam.id = Id(900_010);
		spam.kind = 1;
		spam.guild = None;
		let mut sender = state.user.as_ref().unwrap().clone();
		sender.id = Id(900_011);
		sender.name = "Synthetic spammer".into();
		spam.recipients = vec![sender.clone()];
		let spam_id = spam.id;
		state.channels.push(spam);
		apply(
			&mut state,
			Event::UserAction(Relationship::MessageSpams(Some(vec![(spam_id, true)]))),
		);
		let _ = state.select(spam_id);
		state.freshness = model::Freshness::Fresh;
		let mut msg = test_support::message(900_012, spam_id);
		msg.author = sender;
		msg.content = "Visit https://example.com\n```rust\nlet x = 1;\n```".into();
		state.timeline.clear();
		state.timeline.insert(msg, false, false).unwrap();

		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut view = MessagingUi::default();
		let mut commands = Vec::new();
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(720.0, 520.0),
				)),
				..Default::default()
			},
			|ui| view.show_spam_direct(ui, &mut state, spam_id, &mut commands),
		);
		let mut labels = Vec::new();
		for shape in &output.shapes {
			crate::test_ui::logical_text(&shape.shape, &mut labels);
		}
		output.drop_without_applying_deltas();

		let find = |needle: &str| {
			labels
				.iter()
				.find(|(text, _)| text == needle)
				.map(|(_, rect)| *rect)
		};
		let accept = find(&crate::i18n::translate("dm-requests-review-accept"))
			.expect("Accept request button");
		let ignore = find(&crate::i18n::translate("dm-requests-review-ignore"))
			.expect("Ignore request button");
		assert!(
			(accept.center().y - ignore.center().y).abs() < 4.0,
			"Accept and Ignore must sit horizontally on the same row: {accept:?} vs {ignore:?}"
		);
		assert!(
			find(&crate::i18n::translate("dm-requests-review-report-request")).is_some(),
			"native Report request button should be present"
		);
		let contradictory = crate::i18n::translate("dm-requests-review-report-in-discord");
		assert!(
			!labels.iter().any(|(text, _)| text == &contradictory),
			"must not show contradictory report-in-Discord copy while native report is available"
		);
		assert!(
			labels.iter().any(|(text, _)| text == "let x = 1;"),
			"fenced code body should render cleanly: {labels:?}"
		);
		assert!(
			!labels.iter().any(|(text, _)| text.contains("```")),
			"raw markdown fences should not leak into preview: {labels:?}"
		);
	}

	fn click(pos: egui::Pos2) -> Vec<egui::Event> {
		let button = |pressed| egui::Event::PointerButton {
			pos,
			button: egui::PointerButton::Primary,
			pressed,
			modifiers: egui::Modifiers::NONE,
		};
		vec![egui::Event::PointerMoved(pos), button(true), button(false)]
	}

	/// Runs one Friends page frame and returns its text labels and the root repaint delay.
	fn friends_frame(
		ctx: &egui::Context,
		view: &mut MessagingUi,
		state: &mut State,
		time: &mut f64,
		events: Vec<egui::Event>,
	) -> (Vec<(String, egui::Rect)>, std::time::Duration) {
		*time += 1.0 / 60.0;
		let mut commands = Vec::new();
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(960.0, 640.0),
				)),
				time: Some(*time),
				events,
				..Default::default()
			},
			|ui| view.friends_page(ui, state, &mut commands),
		);
		let mut labels = Vec::new();
		for shape in &output.shapes {
			crate::test_ui::logical_text(&shape.shape, &mut labels);
		}
		let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
		output.drop_without_applying_deltas();
		(labels, delay)
	}

	/// The topmost label with exactly this text: header tabs sit above any row status text.
	fn topmost(labels: &[(String, egui::Rect)], text: &str) -> egui::Rect {
		labels
			.iter()
			.filter(|(label, _)| label == text)
			.map(|(_, rect)| *rect)
			.min_by(|a, b| a.top().total_cmp(&b.top()))
			.unwrap_or_else(|| panic!("{text:?} missing from {labels:?}"))
	}

	#[test]
	fn friends_header_keeps_tabs_and_add_friend_on_one_row_and_switches_destinations() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		design::set_reduced_motion(&ctx, true);
		let mut state = test_support::friends_demo_state();
		let mut view = MessagingUi::default();
		let language = view.language;
		let mut time = 0.0;
		assert_eq!(pending_badge(&state), 1, "one incoming, non-spam request");

		friends_frame(&ctx, &mut view, &mut state, &mut time, vec![]);
		let (labels, _) = friends_frame(&ctx, &mut view, &mut state, &mut time, vec![]);
		let header = [
			"friends-online",
			"friends-all",
			"friends-pending",
			"friends-blocked-ignored",
			"friends-add",
		]
		.map(|key| topmost(&labels, &language.text(key)));
		for pair in header.windows(2) {
			assert!(
				(pair[0].center().y - pair[1].center().y).abs() < 4.0,
				"header destinations share one row: {header:?}"
			);
			assert!(
				pair[0].right() < pair[1].left(),
				"header reads left to right: {header:?}"
			);
		}
		let sections = labels
			.iter()
			.filter(|(text, _)| text.contains('\u{2014}'))
			.collect::<Vec<_>>();
		assert_eq!(sections.len(), 1, "one section label: {sections:?}");
		assert!(
			sections[0]
				.0
				.ends_with(&format!("\u{2014} {}", view.friends.list.len())),
			"the section label counts the listed friends: {sections:?}"
		);
		assert!(
			sections[0].0.starts_with(&language.text("friends-online")),
			"section labels keep sentence case: {sections:?}"
		);
		assert!(sections[0].1.top() > header[0].bottom());

		view.friends.query = "avery".into();
		friends_frame(
			&ctx,
			&mut view,
			&mut state,
			&mut time,
			click(header[4].center()),
		);
		assert!(view.friends.tab == Tab::Add, "Add Friend opens its page");
		assert!(
			view.friends.query.is_empty(),
			"switching destinations clears the search"
		);

		let (labels, _) = friends_frame(&ctx, &mut view, &mut state, &mut time, vec![]);
		let send_rect = topmost(&labels, &language.text("friends-send-request"));
		let note_rect = topmost(&labels, &language.text("friends-request-note-label"));
		assert!(
			send_rect.height() <= design::BUTTON_HEIGHT,
			"Add Friend row expanded unexpectedly: {send_rect:?}"
		);
		assert!(
			note_rect.top() > send_rect.bottom() && note_rect.bottom() <= 720.0,
			"Add a note should stay right below Add Friend row: send={send_rect:?} note={note_rect:?}"
		);
		let blocked = topmost(&labels, &language.text("friends-blocked-ignored"));
		friends_frame(
			&ctx,
			&mut view,
			&mut state,
			&mut time,
			click(blocked.center()),
		);
		assert!(
			view.friends.tab == Tab::Restricted,
			"header tabs leave Add Friend"
		);

		// Under Reduce interface motion the switch snaps: once the pointer leaves, the page
		// settles without scheduling another frame.
		friends_frame(
			&ctx,
			&mut view,
			&mut state,
			&mut time,
			vec![egui::Event::PointerGone],
		);
		let mut delay = std::time::Duration::ZERO;
		for _ in 0..4 {
			delay = friends_frame(&ctx, &mut view, &mut state, &mut time, vec![]).1;
		}
		assert_eq!(
			delay,
			std::time::Duration::MAX,
			"no idle repaints after a tab switch"
		);
	}

	#[test]
	fn friends_empty_search_uses_the_shared_empty_state_without_a_section_label() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut state = test_support::friends_demo_state();
		let mut view = MessagingUi::default();
		let language = view.language;
		view.friends.tab = Tab::Restricted;
		view.friends.query = "no synthetic user matches this".into();
		let mut time = 0.0;
		friends_frame(&ctx, &mut view, &mut state, &mut time, vec![]);
		let (labels, _) = friends_frame(&ctx, &mut view, &mut state, &mut time, vec![]);
		let has = |key: &str| {
			let text = language.text(key);
			labels.iter().any(|(label, _)| *label == text)
		};
		assert!(has("friends-no-blocked-search"), "{labels:?}");
		assert!(has("friends-try-different"), "{labels:?}");
		assert!(
			!labels.iter().any(|(text, _)| text.contains('\u{2014}')),
			"empty lists do not announce a count: {labels:?}"
		);
	}

	#[test]
	fn friends_active_now_sidebar_lists_playing_friends_and_friend_request_sends_note() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut state = test_support::friends_demo_state();
		let mut view = MessagingUi::default();
		view.friends.tab = Tab::Online;
		let mut time = 0.0;
		friends_frame(&ctx, &mut view, &mut state, &mut time, vec![]);
		let (labels, _) = friends_frame(&ctx, &mut view, &mut state, &mut time, vec![]);
		assert!(
			labels.iter().any(|(t, _)| t == "Active Now"),
			"wide Friends view should show Active Now sidebar: {labels:?}"
		);
		assert!(
			labels.iter().any(|(t, _)| t.contains("quiet for now")),
			"empty Active Now sidebar should show quiet state: {labels:?}"
		);

		let friend_id = state.friends().next().expect("demo friend").id;
		state.direct_presences.retain(|p| p.user != friend_id);
		state.direct_presences.push(model::MemberPresence {
			user: friend_id,
			status: Some("online".into()),
			custom_status: None,
			custom_status_emoji: None,
			activities: vec![model::RichActivity {
				kind: 0,
				name: "Stardew Valley".into(),
				details: Some("Spring Year 2".into()),
				state: Some("Co-op".into()),
				image: None,
				small_image: None,
				large_text: None,
				small_text: None,
				party_size: Some((2, 4)),
				sync_id: None,
				started_at: None,
				ends_at: None,
			}],
			clients: model::ClientPlatforms::default(),
		});
		let (labels, _) = friends_frame(&ctx, &mut view, &mut state, &mut time, vec![]);
		assert!(
			labels.iter().any(|(t, _)| t.contains("Stardew Valley")),
			"Active Now sidebar should show friend rich presence: {labels:?}"
		);

		// Friend request note is bounded and forwarded through client-core.
		state.demo = false;
		state.auth = client_core::auth::AuthState::Authenticated;
		state.gateway_connected = true;
		let command = state
			.add_friend_with_note("wave.d.peer", Some("Met in game lobby!"))
			.expect("friend request command");
		assert!(matches!(
			command,
			client_core::Command::UserAction {
				action: client_core::user_actions::Action::AddFriend {
					username,
					note: Some(note),
				},
				..
			} if username == "wave.d.peer" && note == "Met in game lobby!"
		));
	}
}
