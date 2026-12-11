//! Explicit group invitations and owner-only removals, with a fresh bounded member snapshot.
use client_core::{Command, State};
use model::Id;

#[derive(Default)]
pub(super) struct Dialog {
	target: Option<(u64, Id)>,
	filter: String,
	requested: bool,
	remove: Option<Id>,
	transfer: bool,
}
impl Dialog {
	pub fn open(&mut self, state: &State, channel: Id) {
		*self = Self {
			target: Some((state.generation, channel)),
			..Self::default()
		};
	}
	pub fn show(&mut self, ctx: &egui::Context, state: &mut State, commands: &mut Vec<Command>) {
		let Some((generation, channel)) = self.target else {
			return;
		};
		if state.generation != generation || !state.is_group_dm(channel) {
			*self = Self::default();
			return;
		}
		if !self.requested
			&& let Some(command) = state.request_group_members(channel)
		{
			commands.push(command);
			self.requested = true;
		}
		let mut close = false;
		let mut add = None;
		let mut remove = None;
		let mut reload = false;
		let busy = state.group_action_pending();
		let connected = state.demo
			|| (state.gateway_connected
				&& state.auth == client_core::auth::AuthState::Authenticated);
		let response = crate::dialog::Dialog::new(
			"group-members",
			crate::i18n::translate("group-members-title"),
		)
		.width(440.0)
		.show(ctx, |dialog| {
			dialog.scroll(160.0, |ui| {
				if let Some(user) = self.remove {
					let name = state
						.channel(channel)
						.and_then(|group| group.recipients.iter().find(|member| member.id == user))
						.map_or_else(
							|| user.to_string(),
							|member| state.user_display_name(member).to_owned(),
						);
					ui.label(crate::i18n::translate_args(
						if self.transfer {
							"group-members-transfer-confirm"
						} else {
							"group-members-remove-confirm"
						},
						&[("name", &name)],
					));
					return;
				}
				if let Some(status) = state.group_action_status(channel) {
					ui.weak(crate::i18n::translate_if_key(status));
				}
				if busy {
					ui.add(crate::design::Busy::new());
				}
				if state.group_members(channel).is_none() {
					ui.weak(crate::i18n::translate("group-members-refresh-help"));
				}
				if ui
					.add_enabled(
						!busy && connected,
						egui::Button::new(crate::i18n::translate("group-members-refresh")),
					)
					.clicked()
				{
					reload = true;
				}
				ui.separator();
				if let Some(group) = state.channel(channel) {
					ui.label(crate::i18n::translate_args(
						"group-members-count",
						&[("count", &(group.recipients.len() + 1).to_string())],
					));
					if let Some(user) = &state.user {
						ui.horizontal_wrapped(|ui| {
							ui.label(state.user_display_name(user));
							if state
								.group_members(channel)
								.is_some_and(|members| members.owner == user.id)
							{
								ui.weak(crate::i18n::translate("group-members-owner"));
							}
						});
					}
					for member in &group.recipients {
						ui.push_id(("group-member", member.id), |ui| {
							ui.horizontal_wrapped(|ui| {
								ui.label(state.user_display_name(member));
								if state
									.group_members(channel)
									.is_some_and(|members| members.owner == member.id)
								{
									ui.weak(crate::i18n::translate("group-members-owner"));
								}
								if state.can_remove_group_member(channel, member.id)
									&& ui
										.add_enabled(
											!busy && connected,
											egui::Button::new(crate::i18n::translate(
												"group-members-remove",
											)),
										)
										.clicked()
								{
									self.remove = Some(member.id);
									self.transfer = false;
								}
								if state.can_remove_group_member(channel, member.id)
									&& ui
										.add_enabled(
											!busy && connected,
											egui::Button::new(crate::i18n::translate(
												"group-members-transfer",
											)),
										)
										.clicked()
								{
									self.remove = Some(member.id);
									self.transfer = true;
								}
							})
						});
					}
				}
				ui.separator();
				ui.label(crate::i18n::translate("group-members-add-heading"));
				ui.add(
					egui::TextEdit::singleline(&mut self.filter)
						.char_limit(64)
						.hint_text(crate::i18n::translate("group-members-search")),
				);
				let query = self.filter.trim().to_lowercase();
				let mut found = false;
				egui::ScrollArea::vertical()
					.max_height(180.0)
					.show(ui, |ui| {
						for friend in state
							.friends()
							.filter(|friend| {
								state.can_add_group_member(channel, friend.id)
									&& (query.is_empty()
										|| state
											.user_display_name(friend)
											.to_lowercase()
											.contains(&query))
							})
							.take(20)
						{
							found = true;
							ui.push_id(("group-invite", friend.id), |ui| {
								ui.horizontal_wrapped(|ui| {
									ui.label(state.user_display_name(friend));
									if ui
										.add_enabled(
											!busy && connected,
											egui::Button::new(crate::i18n::translate(
												"group-members-add",
											)),
										)
										.clicked()
									{
										add = Some(friend.id);
									}
								})
							});
						}
					});
				if !found {
					ui.weak(crate::i18n::translate("group-members-no-friends"));
				}
			});
			dialog.footer(|ui| {
				if let Some(user) = self.remove {
					if ui
						.add_enabled(
							!busy && connected && state.can_remove_group_member(channel, user),
							egui::Button::new(crate::i18n::translate(if self.transfer {
								"group-members-transfer"
							} else {
								"group-members-remove"
							})),
						)
						.clicked()
					{
						remove = Some(user);
					}
					if ui
						.button(crate::i18n::translate("group-members-cancel"))
						.clicked()
					{
						self.remove = None;
					}
				} else if ui
					.button(crate::i18n::translate("group-members-done"))
					.clicked()
				{
					close = true;
				}
			});
		});
		if reload && let Some(command) = state.request_group_members(channel) {
			commands.push(command);
		}
		if let Some(user) = add
			&& let Some(command) = state.add_group_member(channel, user)
		{
			commands.push(command);
		}
		if let Some(user) = remove
			&& let Some(command) = if self.transfer {
				state.transfer_group_owner(channel, user)
			} else {
				state.remove_group_member(channel, user)
			} {
			commands.push(command);
			self.remove = None;
		}
		if close || response.close {
			*self = Self::default();
		}
	}
}

/// One friend-selection draft, with no side effects until the explicit Create action.
#[derive(Default)]
pub(super) struct NewGroup {
	context: Option<(u64, Option<Id>)>,
	filter: String,
	users: Vec<Id>,
	submitted: Option<u64>,
}
impl NewGroup {
	pub fn open(&mut self, state: &mut State) {
		*self = Self {
			context: Some((state.generation, state.selected)),
			..Self::default()
		};
		state.clear_group_action_result(Id(0));
	}
	pub fn show(&mut self, ctx: &egui::Context, state: &mut State, commands: &mut Vec<Command>) {
		let Some((generation, view)) = self.context else {
			return;
		};
		if generation != state.generation || view != state.selected {
			*self = Self::default();
			return;
		}
		if let Some(request) = self.submitted
			&& let Some(success) = state.group_action_completed(Id(0), request)
		{
			self.submitted = None;
			if success {
				let created = state.created_group(request);
				*self = Self::default();
				if let Some(channel) = created
					&& let Some(command) = state.select(channel)
				{
					commands.push(command);
				}
				return;
			}
		}
		let busy = state.group_action_pending() || self.submitted.is_some();
		let connected = state.demo
			|| (state.auth == client_core::auth::AuthState::Authenticated
				&& state.gateway_connected);
		let mut close = false;
		let response = crate::dialog::Dialog::new(
			"create-group",
			crate::i18n::translate("group-create-title"),
		)
		.subtitle(crate::i18n::translate("group-create-detail"))
		.width(440.0)
		.show(ctx, |dialog| {
			dialog.scroll(160.0, |ui| {
				ui.add(
					egui::TextEdit::singleline(&mut self.filter)
						.char_limit(64)
						.hint_text(crate::i18n::translate("group-members-search")),
				);
				let query = self.filter.trim().to_lowercase();
				ui.weak(crate::i18n::translate_args(
					"group-create-count",
					&[("count", &self.users.len().to_string())],
				));
				// Keep selected friends visible regardless of the search and show a bounded
				// slice of other matches. Only IDs and one 64-character filter are retained.
				for user in self.users.clone() {
					let name = state
						.friends()
						.find(|friend| friend.id == user)
						.map(|friend| state.user_display_name(friend).to_owned())
						.unwrap_or_else(|| user.to_string());
					let mut selected = true;
					if ui
						.push_id(("selected-group-friend", user), |ui| {
							ui.add_enabled(!busy, egui::Checkbox::new(&mut selected, name))
						})
						.inner
						.changed()
					{
						self.users.retain(|id| *id != user);
					}
				}
				ui.separator();
				for friend in state
					.friends()
					.filter(|friend| {
						!self.users.contains(&friend.id)
							&& state.user_blocked(friend.id) == Some(false)
							&& (query.is_empty()
								|| state
									.user_display_name(friend)
									.to_lowercase()
									.contains(&query))
					})
					.take(40)
					.collect::<Vec<_>>()
				{
					let mut selected = false;
					if ui
						.push_id(("new-group-friend", friend.id), |ui| {
							ui.add_enabled(
								!busy && self.users.len() < 9,
								egui::Checkbox::new(&mut selected, state.user_display_name(friend)),
							)
						})
						.inner
						.changed() && selected
					{
						self.users.push(friend.id);
					}
				}
				if let Some(status) = state.group_action_status(Id(0)) {
					ui.weak(crate::i18n::translate_if_key(status));
				}
			});
			dialog.footer(|ui| {
				let count = self.users.len();
				let one_dm = count == 1;
				let can_submit = if one_dm {
					!busy
						&& connected && !state.user_action_pending()
						&& state.friends().any(|friend| friend.id == self.users[0])
				} else {
					!busy && connected && state.can_create_group(&self.users)
				};
				let button_label = if one_dm {
					"group-create-dm-action"
				} else {
					"group-create-title"
				};
				if ui
					.add_enabled(
						can_submit,
						egui::Button::new(crate::i18n::translate(button_label)),
					)
					.clicked()
				{
					if one_dm {
						let user = self.users[0];
						if let Some(command) = state.open_friend_dm(user) {
							commands.push(command);
						}
						*self = Self::default();
						return;
					} else if let Some(command) = state.create_group(self.users.clone()) {
						if let Command::GroupAction { request, .. } = &command {
							self.submitted = Some(*request);
						}
						commands.push(command);
					}
				}
				close = ui
					.button(crate::i18n::translate("group-members-cancel"))
					.clicked();
			});
		});
		if close || response.close {
			*self = Self::default();
		}
	}
}

const MAX_BULK_LEAVE_GROUPS: usize = 100;

/// Bounded modal for reviewing inactive Group DMs and leaving selected groups sequentially.
#[derive(Default)]
pub(super) struct BulkLeaveGroups {
	open: bool,
	generation: u64,
	filter: String,
	selected: std::collections::BTreeSet<Id>,
	confirming: bool,
	queue: std::collections::VecDeque<Id>,
	in_flight: Option<(Id, u64)>,
	left_count: usize,
	total_queued: usize,
	error: Option<&'static str>,
}

impl BulkLeaveGroups {
	pub fn open(&mut self, state: &State) {
		*self = Self {
			open: true,
			generation: state.generation,
			..Self::default()
		};
	}

	pub fn is_open(&self) -> bool {
		self.open
	}

	/// Returns Group DM channels sorted oldest-activity first (bounded to `MAX_BULK_LEAVE_GROUPS`).
	pub(super) fn inactive_groups<'a>(state: &'a State, filter: &str) -> Vec<&'a model::Channel> {
		let needle = filter.trim().to_lowercase();
		let mut groups: Vec<_> = state
			.channels
			.iter()
			.filter(|c| {
				c.guild.is_none()
					&& c.kind == 3 && (needle.is_empty()
					|| state.conversation_name(c).to_lowercase().contains(&needle))
			})
			.collect();
		groups.sort_unstable_by_key(|c| (c.last_message.unwrap_or(c.id).0, c.id.0));
		groups.truncate(MAX_BULK_LEAVE_GROUPS);
		groups
	}

	pub fn show(&mut self, ctx: &egui::Context, state: &mut State, commands: &mut Vec<Command>) {
		if !self.open {
			return;
		}
		if self.generation != state.generation {
			*self = Self::default();
			return;
		}
		// Advance sequential leave queue.
		if let Some((channel, request)) = self.in_flight
			&& let Some(success) = state.group_action_completed(channel, request)
		{
			self.in_flight = None;
			if success {
				self.left_count += 1;
				self.selected.remove(&channel);
			} else {
				self.error = state
					.group_action_status(channel)
					.or(Some("Could not leave group conversation"));
				self.queue.clear();
				self.confirming = false;
			}
		}
		if self.in_flight.is_none() && !state.group_action_pending() {
			while let Some(next) = self.queue.pop_front() {
				if !state.is_group_dm(next) {
					self.left_count += 1;
					self.selected.remove(&next);
					continue;
				}
				if let Some(command) = state.leave_group(next) {
					if let Command::GroupAction { request, .. } = &command {
						self.in_flight = Some((next, *request));
					}
					commands.push(command);
					break;
				} else {
					self.error = state
						.group_action_status(next)
						.or(Some("Could not leave group conversation"));
					self.queue.clear();
					self.confirming = false;
					break;
				}
			}
			if self.in_flight.is_none() && self.queue.is_empty() && self.total_queued > 0 {
				self.total_queued = 0;
				self.confirming = false;
			}
		}

		// Prune selected IDs that are no longer valid Group DMs.
		self.selected.retain(|id| state.is_group_dm(*id));

		let running = self.in_flight.is_some() || !self.queue.is_empty();
		let connected = state.demo
			|| (state.auth == client_core::auth::AuthState::Authenticated
				&& state.gateway_connected);
		let groups: Vec<(Id, String, usize, Id)> = Self::inactive_groups(state, &self.filter)
			.into_iter()
			.map(|c| {
				(
					c.id,
					state.conversation_name(c).to_owned(),
					c.recipients.len() + 1,
					c.last_message.unwrap_or(c.id),
				)
			})
			.collect();
		let mut close = false;
		let response = crate::dialog::Dialog::new(
			"bulk-leave-groups",
			crate::i18n::translate("group-bulk-leave-title"),
		)
		.subtitle(crate::i18n::translate("group-bulk-leave-subtitle"))
		.width(480.0)
		.show(ctx, |dialog| {
			dialog.scroll(240.0, |ui| {
				if running {
					ui.horizontal(|ui| {
						ui.add(crate::design::Busy::new());
						ui.label(crate::i18n::translate_args(
							"group-bulk-leave-progress",
							&[
								("done", &self.left_count.to_string()),
								("total", &self.total_queued.to_string()),
							],
						));
					});
					return;
				}
				if self.confirming {
					crate::dialog::notice(
						ui,
						crate::dialog::Level::Warning,
						&crate::i18n::translate_args(
							"group-bulk-leave-confirm-text",
							&[("count", &self.selected.len().to_string())],
						),
					);
					return;
				}
				ui.add(
					egui::TextEdit::singleline(&mut self.filter)
						.char_limit(64)
						.desired_width(f32::INFINITY)
						.hint_text(crate::i18n::translate("group-bulk-leave-filter")),
				);
				ui.horizontal(|ui| {
					if ui
						.small_button(crate::i18n::translate("group-bulk-leave-select-all"))
						.clicked()
					{
						for (id, _, _, _) in &groups {
							if state.leave_group_reason(*id).is_none() {
								self.selected.insert(*id);
							}
						}
					}
					if ui
						.small_button(crate::i18n::translate("group-bulk-leave-clear"))
						.clicked()
					{
						self.selected.clear();
					}
					ui.weak(crate::i18n::translate_args(
						"group-bulk-leave-selected-count",
						&[("count", &self.selected.len().to_string())],
					));
				});
				ui.separator();
				if groups.is_empty() {
					ui.weak(crate::i18n::translate("group-bulk-leave-empty"));
				}
				let colors = crate::design::palette(ui);
				for (id, name, members, activity_id) in &groups {
					let blocked = state.leave_group_reason(*id);
					let mut checked = self.selected.contains(id);
					let stamp = if activity_id.0 >= (1 << 22) {
						let seconds = ((activity_id.0 >> 22) + 1_420_070_400_000) / 1000;
						time::OffsetDateTime::from_unix_timestamp(seconds as i64)
							.ok()
							.map(crate::local_time::calendar)
					} else {
						None
					};
					ui.push_id(("bulk-leave-row", *id), |ui| {
						ui.horizontal(|ui| {
							let resp = ui.add_enabled(
								blocked.is_none(),
								egui::Checkbox::new(&mut checked, name),
							);
							if resp.changed() {
								if checked {
									self.selected.insert(*id);
								} else {
									self.selected.remove(id);
								}
							}
							ui.with_layout(
								egui::Layout::right_to_left(egui::Align::Center),
								|ui| {
									let detail = match stamp {
										Some(ts) => format!("{members} · {ts}"),
										None => format!("{members}"),
									};
									ui.label(
										egui::RichText::new(detail).size(11.5).color(colors.muted),
									);
								},
							);
						});
					});
				}
				if let Some(error) = self.error {
					crate::dialog::notice(ui, crate::dialog::Level::Error, error);
				}
			});
			dialog.footer(|ui| {
				if running {
					if crate::dialog::action(
						ui,
						"group-members-cancel",
						crate::dialog::Action::Neutral,
					)
					.clicked()
					{
						self.queue.clear();
					}
				} else if self.confirming {
					ui.add_enabled_ui(connected && !self.selected.is_empty(), |ui| {
						if crate::dialog::action(
							ui,
							"group-bulk-leave-confirm-action",
							crate::dialog::Action::Danger,
						)
						.clicked()
						{
							self.error = None;
							self.left_count = 0;
							self.queue = self.selected.iter().copied().collect();
							self.total_queued = self.queue.len();
							self.confirming = false;
						}
					});
					if crate::dialog::action(
						ui,
						"group-members-cancel",
						crate::dialog::Action::Neutral,
					)
					.clicked()
					{
						self.confirming = false;
					}
				} else {
					ui.add_enabled_ui(connected && !self.selected.is_empty(), |ui| {
						if crate::dialog::action(
							ui,
							"group-bulk-leave-action",
							crate::dialog::Action::Danger,
						)
						.clicked()
						{
							self.confirming = true;
							self.error = None;
						}
					});
					close = crate::dialog::action(
						ui,
						"group-members-done",
						crate::dialog::Action::Neutral,
					)
					.clicked();
				}
			});
		});
		if (close || response.close) && !running {
			*self = Self::default();
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn bulk_leave_sorts_inactive_group_dms_oldest_first_and_bounds_list() {
		let mut state = test_support::demo_state();
		state.channels.clear();
		for i in 0..120u64 {
			state.channels.push(model::Channel {
				id: Id(1000 + i),
				guild: None,
				parent_id: None,
				kind: 3,
				position: 0,
				name: format!("Group {i}"),
				topic: None,
				icon: None,
				recipients: vec![],
				last_message: Some(Id(5000 - i)),
				rate_limit_per_user: 0,
				user_limit: 0,
				nsfw: false,
				last_pin_timestamp: None,
				member_list_id: None,
				message_count: None,
				tags: None,
			});
		}
		let ordered = BulkLeaveGroups::inactive_groups(&state, "");
		assert_eq!(ordered.len(), MAX_BULK_LEAVE_GROUPS);
		// Oldest last_message (5000 - 119 = 4881) comes first.
		assert_eq!(ordered[0].id, Id(1119));
		assert!(
			ordered
				.windows(2)
				.all(|w| w[0].last_message.unwrap().0 <= w[1].last_message.unwrap().0)
		);
	}
}
