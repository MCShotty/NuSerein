//! Deliberate thread member changes; reads and writes share existing session correlation.
use client_core::{Command, State, channel_actions::Action};
use model::Id;

#[derive(Default)]
pub(super) struct Dialog {
	target: Option<(u64, Id)>,
	requested: bool,
	submitted: Option<u64>,
	filter: String,
	member_search: crate::member_search::Search,
	user_id: String,
	remove: Option<Id>,
}
impl Dialog {
	pub fn open(&mut self, state: &State, thread: Id) {
		*self = Self {
			target: Some((state.generation, thread)),
			..Self::default()
		};
	}
	pub fn show(&mut self, ctx: &egui::Context, state: &mut State, commands: &mut Vec<Command>) {
		let Some((generation, thread)) = self.target else {
			return;
		};
		if state.generation != generation
			|| state.selected != Some(thread)
			|| !state.is_thread_channel(thread)
			|| !state.can_view(thread)
		{
			*self = Self::default();
			return;
		}
		let connected = state.demo
			|| (state.auth == client_core::auth::AuthState::Authenticated
				&& state.gateway_connected);
		if connected && !self.requested {
			if let Some(command) = state.request_members() {
				commands.push(command);
				self.requested = true;
			}
			if state.post_details(thread).is_none()
				&& let Some(command) = state.request_channel_action(thread, Action::PostLoad)
			{
				commands.push(command);
			}
		}
		if let Some(request) = self.submitted
			&& let Some(success) = state.channel_action_completed(thread, request)
		{
			self.submitted = None;
			if success && let Some(command) = state.request_members() {
				commands.push(command);
			}
		}
		self.member_search.sync(ctx, state, thread, 1, commands);
		let busy = state.channel_action_pending() || self.submitted.is_some();
		let mut reload = false;
		let mut add = None;
		let mut remove = None;
		let mut close = false;
		let response = crate::dialog::Dialog::new(
			"thread-members",
			crate::i18n::translate("thread-members-title"),
		)
		.width(460.0)
		.show(ctx, |dialog| {
			dialog.scroll(170.0, |ui| {
				if let Some(user) = self.remove {
					ui.label(crate::i18n::translate_args(
						"thread-members-remove-confirm",
						&[("user", &user.to_string())],
					));
					return;
				}
				if let Some(status) = state.channel_action_status(thread) {
					ui.weak(crate::i18n::translate_if_key(status));
					ui.add_space(4.0);
				}
				let colors = crate::design::palette(ui);
				if input_with_button(
					ui,
					&mut self.filter,
					"thread-members-search",
					64,
					"group-members-refresh",
					!busy && connected,
				) {
					reload = true;
				}
				ui.add_space(6.0);
				let query = self.filter.trim().to_lowercase();
				let mut found = false;
				if let Some(members) = state
					.members
					.as_ref()
					.filter(|members| members.channel == thread)
				{
					if members.freshness == model::Freshness::Loading {
						for _ in 0..3 {
							member_row_skeleton(ui, &colors);
						}
					}
					for member in members
						.slots
						.iter()
						.flatten()
						.filter_map(|slot| {
							if let model::MemberSlot::Person(member) = slot {
								Some(member)
							} else {
								None
							}
						})
						.filter(|member| {
							query.is_empty()
								|| state
									.user_display_name(&member.user)
									.to_lowercase()
									.contains(&query)
						}) {
						found = true;
						let can_remove = state.can_remove_thread_member(thread, member.user.id);
						let name = state.user_display_name(&member.user);
						let clicked = ui
							.push_id(("thread-member", member.user.id), |ui| {
								member_action_row(
									ui,
									&colors,
									name,
									can_remove.then_some("group-members-remove"),
									!busy && connected,
									true,
								)
							})
							.inner;
						if clicked {
							self.remove = Some(member.user.id);
						}
					}
				}
				if !found {
					let loading = state.members.as_ref().is_some_and(|members| {
						members.channel == thread && members.freshness == model::Freshness::Loading
					});
					if !loading {
						ui.weak(crate::i18n::translate("thread-members-empty"));
					}
				}
				ui.add_space(6.0);
				ui.separator();
				ui.add_space(4.0);
				ui.weak(crate::i18n::translate("thread-members-invite-help"));
				ui.add_space(4.0);
				crate::design::input(
					ui,
					egui::TextEdit::singleline(&mut self.member_search.text)
						.align(egui::Align2::LEFT_CENTER)
						.desired_width(f32::INFINITY)
						.char_limit(64)
						.hint_text(crate::i18n::translate("thread-members-guild-search-hint")),
				);
				let guild_query = self.member_search.text.trim().to_lowercase();
				if !guild_query.is_empty() {
					ui.add_space(4.0);
					let mut seen = Vec::new();
					let search_rows = state.member_search[1]
						.rows
						.iter()
						.chain(&state.member_search[1].retained);
					for member in search_rows {
						let uid = member.user.id;
						if seen.contains(&uid) || !state.can_add_thread_member(thread, uid) {
							continue;
						}
						let display = member
							.nick
							.as_deref()
							.unwrap_or(&member.user.name)
							.to_owned();
						if !display.to_lowercase().contains(&guild_query)
							&& !member.user.name.to_lowercase().contains(&guild_query)
						{
							continue;
						}
						seen.push(uid);
						let clicked = ui
							.push_id(("thread-guild-search", uid), |ui| {
								member_action_row(
									ui,
									&colors,
									&display,
									Some("thread-members-invite"),
									!busy && connected,
									false,
								)
							})
							.inner;
						if clicked {
							add = Some(uid);
						}
						if seen.len() >= 15 {
							break;
						}
					}
					for user in crate::mentions::known_users(state, thread) {
						if seen.len() >= 15 {
							break;
						}
						if seen.contains(&user.id) || !state.can_add_thread_member(thread, user.id)
						{
							continue;
						}
						let display = state.user_display_name(&user);
						if !display.to_lowercase().contains(&guild_query) {
							continue;
						}
						seen.push(user.id);
						let clicked = ui
							.push_id(("thread-guild-known", user.id), |ui| {
								member_action_row(
									ui,
									&colors,
									display,
									Some("thread-members-invite"),
									!busy && connected,
									false,
								)
							})
							.inner;
						if clicked {
							add = Some(user.id);
						}
					}
					if seen.is_empty() && state.member_search[1].finished {
						ui.weak(crate::i18n::translate("thread-members-guild-search-empty"));
					}
				}
				ui.add_space(6.0);
				let user = self
					.user_id
					.parse::<u64>()
					.ok()
					.filter(|id| *id != 0)
					.map(Id);
				if input_with_button(
					ui,
					&mut self.user_id,
					"thread-members-user-id",
					20,
					"thread-members-invite",
					!busy
						&& connected && user
						.is_some_and(|user| state.can_add_thread_member(thread, user)),
				) {
					add = user;
				}
				ui.add_space(4.0);
				for friend in state
					.friends()
					.filter(|friend| {
						state.can_add_thread_member(thread, friend.id)
							&& (query.is_empty()
								|| state
									.user_display_name(friend)
									.to_lowercase()
									.contains(&query))
					})
					.take(10)
				{
					let name = state.user_display_name(friend);
					let clicked = ui
						.push_id(("thread-invite", friend.id), |ui| {
							member_action_row(
								ui,
								&colors,
								name,
								Some("thread-members-invite"),
								!busy && connected,
								false,
							)
						})
						.inner;
					if clicked {
						add = Some(friend.id);
					}
				}
			});
			dialog.footer(|ui| {
				if let Some(user) = self.remove {
					if ui
						.add_enabled_ui(
							!busy && connected && state.can_remove_thread_member(thread, user),
							|ui| {
								crate::dialog::action(
									ui,
									"group-members-remove",
									crate::dialog::Action::Danger,
								)
							},
						)
						.inner
						.clicked()
					{
						remove = Some(user);
					}
					if crate::dialog::action(
						ui,
						"group-members-cancel",
						crate::dialog::Action::Neutral,
					)
					.clicked()
					{
						self.remove = None;
					}
				} else if crate::dialog::action(
					ui,
					"group-members-done",
					crate::dialog::Action::Neutral,
				)
				.clicked()
				{
					close = true;
				}
			});
		});
		if reload {
			if let Some(command) = state.request_members() {
				commands.push(command);
			}
			if let Some(command) = state.request_channel_action(thread, Action::PostLoad) {
				commands.push(command);
			}
		}
		let action = add
			.map(Action::PostAddMember)
			.or_else(|| remove.map(Action::PostRemoveMember));
		if let Some(action) = action
			&& let Some(command) = state.request_channel_action(thread, action)
		{
			if let Command::ChannelAction { request, .. } = &command {
				self.submitted = Some(*request);
			}
			commands.push(command);
			self.remove = None;
		}
		if close || response.close {
			*self = Self::default();
		}
	}
}

const MEMBER_ROW_HEIGHT: f32 = 36.0;

fn member_row_skeleton(ui: &mut egui::Ui, colors: &crate::design::Palette) {
	let (rect, _) = ui.allocate_exact_size(
		egui::vec2(ui.available_width(), MEMBER_ROW_HEIGHT),
		egui::Sense::hover(),
	);
	if ui.is_rect_visible(rect) {
		let bar = egui::Rect::from_min_size(
			egui::pos2(rect.left() + 8.0, rect.center().y - 6.0),
			egui::vec2((rect.width() * 0.48).min(180.0), 12.0),
		);
		ui.painter()
			.rect_filled(bar, crate::design::RADIUS_MICRO, colors.hover);
	}
}

fn member_action_row(
	ui: &mut egui::Ui,
	colors: &crate::design::Palette,
	name: &str,
	action_key: Option<&str>,
	enabled: bool,
	danger: bool,
) -> bool {
	let interactive = action_key.is_some() && enabled;
	let sense = if interactive {
		egui::Sense::click()
	} else {
		egui::Sense::hover()
	};
	let (rect, response) =
		ui.allocate_exact_size(egui::vec2(ui.available_width(), MEMBER_ROW_HEIGHT), sense);
	let response = if interactive {
		response.on_hover_cursor(egui::CursorIcon::PointingHand)
	} else {
		response
	};
	let action_label = action_key.map(crate::i18n::translate);
	if ui.is_rect_visible(rect) {
		if interactive && (response.hovered() || response.has_focus()) {
			ui.painter()
				.rect_filled(rect, crate::design::RADIUS_CONTROL, colors.hover);
		}
		if interactive {
			crate::design::focus_outline(ui, &response, crate::design::RADIUS_CONTROL);
		}
		let mut right_edge = rect.right() - 10.0;
		if let Some(label) = &action_label {
			let color = if !enabled {
				colors.muted.gamma_multiply(0.55)
			} else if danger {
				colors.danger
			} else {
				colors.link
			};
			let galley = ui.painter().layout_no_wrap(
				label.clone(),
				egui::FontId::new(13.0, crate::design::medium_family(ui.ctx())),
				color,
			);
			let pos = egui::pos2(
				rect.right() - 10.0 - galley.size().x,
				rect.center().y - galley.size().y * 0.5,
			);
			right_edge = pos.x - 10.0;
			ui.painter().galley(pos, galley, color);
		}
		let text_left = rect.left() + 10.0;
		let max_name_width = (right_edge - text_left).max(1.0);
		let mut job = egui::text::LayoutJob::simple_singleline(
			name.to_owned(),
			egui::FontId::new(14.0, crate::design::medium_family(ui.ctx())),
			colors.text_strong,
		);
		job.wrap = egui::text::TextWrapping::truncate_at_width(max_name_width);
		let galley = ui.painter().layout_job(job);
		ui.painter().galley(
			egui::pos2(text_left, rect.center().y - galley.size().y * 0.5),
			galley,
			colors.text_strong,
		);
	}
	if let Some(label) = &action_label {
		response.widget_info(|| {
			egui::WidgetInfo::labeled(egui::Role::Button, enabled, format!("{label} {name}"))
		});
	}
	interactive && response.clicked()
}

/// Single-line input paired with a trailing compact button. The input is bounded inside
/// `allocate_ui_with_layout` so `design::input`'s `desired_width(f32::INFINITY)` cannot push
/// the button off the right edge of the dialog.
fn input_with_button(
	ui: &mut egui::Ui,
	text: &mut String,
	hint_key: &str,
	char_limit: usize,
	button_key: &str,
	button_enabled: bool,
) -> bool {
	let available = ui.available_width();
	let label = crate::i18n::translate(button_key);
	let label_width = ui
		.painter()
		.layout_no_wrap(
			label,
			egui::FontId::new(
				crate::design::FONT_CAPTION,
				crate::design::medium_family(ui.ctx()),
			),
			egui::Color32::WHITE,
		)
		.size()
		.x;
	// Match `design::compact_button_enabled` (20px horizontal padding, 60px min solid width)
	// plus stroke/rounding headroom so the button never clips on the right edge.
	let button_width = (label_width + 24.0).max(60.0);
	let gap = ui.spacing().item_spacing.x;
	let field_width = (available - button_width - gap).max(0.0);
	let mut clicked = false;
	ui.allocate_ui_with_layout(
		egui::vec2(available, crate::design::BUTTON_HEIGHT),
		egui::Layout::left_to_right(egui::Align::Center),
		|ui| {
			ui.allocate_ui_with_layout(
				egui::vec2(field_width, crate::design::BUTTON_HEIGHT),
				egui::Layout::left_to_right(egui::Align::Center),
				|ui| {
					crate::design::input(
						ui,
						egui::TextEdit::singleline(text)
							.align(egui::Align2::LEFT_CENTER)
							.char_limit(char_limit)
							.hint_text(crate::i18n::translate(hint_key)),
					);
				},
			);
			clicked = crate::design::compact_button_enabled(
				ui,
				button_enabled,
				button_key,
				crate::design::ButtonKind::Outline,
			)
			.clicked();
		},
	);
	clicked
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn search_and_user_id_buttons_stay_inside_modal() {
		let mut state = test_support::demo_state();
		let guild = state.guilds[0].id;
		let parent = state
			.channels
			.iter()
			.find(|c| c.guild == Some(guild))
			.unwrap()
			.id;
		let thread = Id(9001);
		state.channels.push(model::Channel {
			nsfw: false,
			last_pin_timestamp: None,
			topic: None,
			rate_limit_per_user: 0,
			user_limit: 0,
			id: thread,
			guild: Some(guild),
			parent_id: Some(parent),
			kind: 11,
			position: 0,
			name: "Synthetic thread".into(),
			recipients: vec![],
			last_message: None,
			member_list_id: None,
			tags: None,
			message_count: None,
			icon: None,
		});
		state.selected = Some(thread);
		state
			.permissions
			.replace(test_support::permission_snapshot(&state))
			.unwrap();
		for viewport in [egui::vec2(900.0, 700.0), egui::vec2(380.0, 560.0)] {
			let ctx = egui::Context::default();
			crate::design::apply(&ctx);
			let mut dialog = Dialog::default();
			dialog.open(&state, thread);
			let mut commands = Vec::new();
			let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, viewport);
			let mut text = Vec::new();
			for _ in 0..4 {
				text.clear();
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(screen),
						focused: true,
						..Default::default()
					},
					|_| dialog.show(&ctx, &mut state, &mut commands),
				);
				for shape in &output.shapes {
					crate::test_ui::logical_text(&shape.shape, &mut text);
				}
				output.drop_without_applying_deltas();
			}
			let modal_rect = ctx
				.memory(|m| m.area_rect(egui::Id::unique("thread-members")))
				.expect("thread-members modal rect");
			assert!(
				modal_rect.width() <= screen.width() + 1.0,
				"viewport={viewport:?}: modal {modal_rect:?} exceeds screen width"
			);
			for key in ["group-members-refresh", "thread-members-invite"] {
				let label = crate::i18n::translate(key);
				let (_, rect) = text
					.iter()
					.find(|(item, _)| item == &label)
					.unwrap_or_else(|| {
						panic!("viewport={viewport:?}: missing {label:?} in {text:?}")
					});
				assert!(
					modal_rect.expand(1.0).contains_rect(*rect),
					"viewport={viewport:?}: {label:?} rect {rect:?} escaped modal {modal_rect:?}"
				);
			}
		}
	}
}
