//! Incoming typing uses existing conversation identities, never profile or directory requests.
use client_core::State;
use model::Id;
use std::time::Instant;

fn name(state: &State, channel: Id, user: Id) -> Option<&str> {
	if let Some(Some(nick)) = state.member_nickname(channel, user) {
		return Some(nick);
	}
	if let Some(profile) = state
		.member_identity(channel, user)
		.and_then(|member| member.profile.as_ref())
	{
		return Some(state.user_display_name(profile));
	}
	if let Some(member) = state.display_member(channel, user) {
		return Some(state.user_display_name(&member.user));
	}
	state
		.channel(channel)
		.and_then(|channel| channel.recipients.iter().find(|entry| entry.id == user))
		.map(|user| state.user_display_name(user))
		.or_else(|| {
			state
				.timeline
				.iter()
				.rev()
				.filter(|message| message.channel == channel)
				.find_map(|message| {
					if message.author.id == user {
						Some(state.message_author_name(message))
					} else {
						message
							.mentions
							.iter()
							.find(|entry| entry.id == user)
							.map(|user| state.user_display_name(user))
					}
				})
		})
}

/// Text runs for the indicator; `true` marks a typist name rendered in the strong weight.
fn segments(state: &State, channel: Id, now: Instant) -> Option<Vec<(String, bool)>> {
	if state.selected != Some(channel) {
		return None;
	}
	let mut names = Vec::new();
	let mut count = 0;
	for user in state.typing_users(now) {
		count += 1;
		if names.len() < 3
			&& let Some(name) = name(state, channel, user)
		{
			let name: String = name
				.chars()
				.take(40)
				.map(|c| if c.is_control() { ' ' } else { c })
				.collect();
			if !name.trim().is_empty() {
				names.push(name);
			}
		}
	}
	if count == 0 {
		return None;
	}
	let verb = if count == 1 {
		" is typing…"
	} else {
		" are typing…"
	};
	if names.is_empty() {
		return Some(vec![(
			if count == 1 {
				"Someone is typing…".into()
			} else {
				crate::i18n::translate_count("typing-many-people", count, &[])
					.replace(['\u{2068}', '\u{2069}'], "")
			},
			false,
		)]);
	}
	let others = count - names.len();
	let mut out: Vec<(String, bool)> = Vec::with_capacity(names.len() * 2 + 2);
	let last_index = names.len() - 1 + usize::from(others > 0);
	for (index, name) in names.into_iter().enumerate() {
		if index > 0 {
			out.push((
				if index == last_index { " and " } else { ", " }.into(),
				false,
			));
		}
		out.push((name, true));
	}
	if others > 0 {
		out.push((
			format!(" and {others} other{}", if others == 1 { "" } else { "s" }),
			false,
		));
	}
	out.push((verb.into(), false));
	Some(out)
}

#[cfg(test)]
fn label(state: &State, channel: Id, now: Instant) -> Option<String> {
	segments(state, channel, now).map(|parts| parts.into_iter().map(|(text, _)| text).collect())
}

/// Height the timeline reserves for the indicator above the composer. The conversation keeps
/// the gap on idle frames, so typing never moves messages.
pub(super) const OVERLAY_HEIGHT: f32 = 22.0;
const TEXT_SIZE: f32 = 12.5;
const DOT_RADIUS: f32 = 2.5;
const DOT_STEP: f32 = 7.0;
const DOT_PERIOD: f64 = 1.2;

/// Whether the indicator has anything to say for this conversation right now.
pub(super) fn active(state: &State, channel: Id, now: Instant) -> bool {
	segments(state, channel, now).is_some()
}

/// Paints the indicator into `rect`, which the timeline reserves above the composer.
pub(super) fn overlay(
	ui: &mut egui::Ui,
	rect: egui::Rect,
	state: &State,
	channel: Id,
	now: Instant,
) {
	let colors = crate::design::palette(ui);
	let Some(segments) = segments(state, channel, now) else {
		return;
	};
	if !ui.is_rect_visible(rect) {
		return;
	}
	let response = ui.interact(
		rect,
		ui.make_persistent_id("typing-indicator"),
		egui::Sense::hover(),
	);
	let painter = ui.painter_at(rect);
	let animate = ui.input(|input| input.focused) && ui.style().animation_time > 0.0;
	let time = ui.input(|input| input.time);
	let dots_left = rect.left() + DOT_RADIUS + 2.0;
	for index in 0..3 {
		let phase = (time / DOT_PERIOD - f64::from(index) * 0.18).fract();
		let pulse = if animate {
			(0.5 - 0.5 * (phase * std::f64::consts::TAU).cos()) as f32
		} else {
			0.5
		};
		let center = egui::pos2(dots_left + index as f32 * DOT_STEP, rect.center().y);
		painter.circle_filled(
			center,
			DOT_RADIUS - 0.5 + pulse * 0.6,
			colors.muted.gamma_multiply(0.35 + 0.65 * pulse),
		);
	}
	let text_left = dots_left + 2.0 * DOT_STEP + DOT_RADIUS + 8.0;
	let mut job = egui::text::LayoutJob::default();
	job.wrap.max_width = (rect.right() - text_left).max(0.0);
	job.wrap.max_rows = 1;
	job.wrap.break_anywhere = true;
	let strong = crate::design::semibold_family(ui.ctx());
	for (text, is_name) in &segments {
		job.append(
			text,
			0.0,
			egui::TextFormat {
				font_id: egui::FontId::new(
					TEXT_SIZE,
					if *is_name {
						strong.clone()
					} else {
						egui::FontFamily::Proportional
					},
				),
				color: if *is_name {
					colors.text_strong
				} else {
					colors.muted
				},
				..Default::default()
			},
		);
	}
	let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
	let text_pos = egui::pos2(text_left, rect.center().y - galley.size().y / 2.0);
	painter.galley(text_pos, galley, colors.muted);
	response.widget_info(|| {
		let text: String = segments.iter().map(|(text, _)| text.as_str()).collect();
		egui::WidgetInfo::labeled(egui::Role::Label, true, text)
	});
	if let Some(deadline) = state.typing_deadline(now) {
		let frame = std::time::Duration::from_millis(80);
		let delay = deadline.saturating_duration_since(now);
		ui.ctx()
			.request_repaint_after(if animate { delay.min(frame) } else { delay });
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn guild_typing_uses_supplied_and_live_nicknames_without_sidebar() {
		use model::{MemberIdentity, Patch};
		let mut state = test_support::demo_state();
		state.demo = false;
		state.auth = client_core::auth::AuthState::Authenticated;
		state.history_pending = false;
		state.gateway_connected = true;
		let channel = state.selected.unwrap();
		let guild = state.channel(channel).unwrap().guild.unwrap();
		let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
		let now = Instant::now();
		let profile = test_support::message(999, channel).author;
		let user = profile.id;
		assert_ne!(Some(user), state.user.as_ref().map(|owner| owner.id));
		let identity = MemberIdentity {
			global_name: model::GlobalNameUpdate::Set,
			avatar: model::Patch::Absent,
			guild,
			user,
			profile: Some(profile.clone()),
			nick: Patch::Value("Server nickname".into()),
			roles: Patch::Value(vec![]),
			departed: false,
		};
		state.observe_typing_at(
			Signal {
				channel,
				user,
				timestamp: 100,
				member: Some(Box::new(identity.clone())),
			},
			wall,
			now,
		);
		assert_eq!(
			label(&state, channel, now).as_deref(),
			Some("Server nickname is typing…")
		);
		for (nick, expected) in [
			(Patch::Value("Changed nickname".into()), "Changed nickname"),
			(Patch::Null, profile.name.as_str()),
		] {
			state.apply(client_core::Envelope {
				generation: state.generation,
				event: client_core::Event::MemberIdentity(Box::new(MemberIdentity {
					avatar: model::Patch::Absent,
					nick,
					..identity.clone()
				})),
			});
			assert_eq!(
				label(&state, channel, now),
				Some(format!("{expected} is typing…"))
			);
		}
		// A stale signal must not restore a nickname that was explicitly removed.
		state.observe_typing_at(
			Signal {
				channel,
				user,
				timestamp: 1,
				member: Some(Box::new(identity)),
			},
			wall,
			now,
		);
		assert_eq!(
			label(&state, channel, now),
			Some(format!("{} is typing…", profile.name))
		);
		state.apply(client_core::Envelope {
			generation: state.generation,
			event: client_core::Event::Disconnected,
		});
		assert!(label(&state, channel, now).is_none());
	}
	use client_core::{auth::AuthState, typing::Signal};
	use model::{Channel, Freshness, User};
	use std::time::{Duration, SystemTime};

	fn state() -> State {
		State {
			auth: AuthState::Authenticated,
			gateway_connected: true,
			freshness: Freshness::Fresh,
			selected: Some(Id(10)),
			user: Some(User {
				member_avatar: None,
				username: None,
				id: Id(99),
				name: "You".into(),
				avatar: None,
				webhook: false,
				kind: Default::default(),
				discriminator: 0,
				primary_guild: None,
				cosmetics: None,
			}),
			channels: vec![Channel {
				nsfw: false,
				last_pin_timestamp: None,
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				id: Id(10),
				guild: None,
				parent_id: None,
				kind: 1,
				position: 0,
				name: "Synthetic typing conversation".into(),
				last_message: None,
				member_list_id: None,
				tags: None,
				message_count: None,
				icon: None,
				recipients: vec![
					User {
						member_avatar: None,
						username: None,
						id: Id(1),
						name: "Alex".into(),
						avatar: None,
						webhook: false,
						kind: Default::default(),
						discriminator: 0,
						primary_guild: None,
						cosmetics: None,
					},
					User {
						member_avatar: None,
						username: None,
						id: Id(2),
						name: "Robin".into(),
						avatar: None,
						webhook: false,
						kind: Default::default(),
						discriminator: 0,
						primary_guild: None,
						cosmetics: None,
					},
					User {
						member_avatar: None,
						username: None,
						id: Id(3),
						name: "Long name\n".repeat(100),
						avatar: None,
						webhook: false,
						kind: Default::default(),
						discriminator: 0,
						primary_guild: None,
						cosmetics: None,
					},
				],
			}],
			..Default::default()
		}
	}

	#[test]
	fn bounded_names_and_expiry_render_without_idle_repaints_or_scope_leaks() {
		let now = Instant::now();
		let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
		let mut state = state();
		for user in 1..=8 {
			state.observe_typing_at(
				Signal {
					channel: Id(10),
					user: Id(user),
					timestamp: 1_000,
					member: None,
				},
				wall,
				now,
			);
		}
		let text = label(&state, Id(10), now).unwrap();
		assert!(text.starts_with("Alex, Robin, Long name"));
		assert!(text.ends_with("and 5 others are typing…"));
		assert!(!text.contains('\n'));
		assert!(text.chars().count() < 160);
		assert!(label(&state, Id(11), now).is_none());
		for (width, focused, animate) in [
			(160.0, true, true),
			(760.0, true, true),
			(760.0, false, true),
			(760.0, true, false),
		] {
			let ctx = egui::Context::default();
			if !animate {
				ctx.global_style_mut(|style| style.animation_time = 0.0);
			}
			let mut row_height = None;
			let mut stationary_dots = None;
			for expired in [false, true] {
				let instant = if expired {
					now + Duration::from_secs(11)
				} else {
					now
				};
				for pass in 0..5 {
					let output = ctx.run_ui(
						egui::RawInput {
							focused,
							time: Some(f64::from(pass) * 0.2),
							screen_rect: Some(egui::Rect::from_min_size(
								egui::Pos2::ZERO,
								egui::vec2(width, 100.0),
							)),
							..Default::default()
						},
						|ui| {
							let rect = egui::Rect::from_min_size(
								egui::pos2(0.0, 100.0 - OVERLAY_HEIGHT),
								egui::vec2(width, OVERLAY_HEIGHT),
							);
							overlay(ui, rect, &state, Id(10), instant);
							assert!(rect.width() <= width);
							assert_eq!(*row_height.get_or_insert(rect.height()), rect.height());
						},
					);
					assert!(output.platform_output.commands.is_empty());
					let rendered = output.shapes.iter().any(|shape| {
						matches!(&shape.shape,
                        egui::Shape::Text(text) if text.galley.job.text.contains("typing"))
					});
					assert_eq!(rendered, !expired);
					if !animate && !expired {
						let dots: Vec<_> = output
							.shapes
							.iter()
							.filter_map(|shape| match &shape.shape {
								egui::Shape::Circle(circle) => {
									Some((circle.radius.to_bits(), circle.fill))
								}
								_ => None,
							})
							.collect();
						assert_eq!(dots.len(), 3);
						assert_eq!(stationary_dots.get_or_insert(dots.clone()), &dots);
					}
					if pass == 4 {
						let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
						if expired {
							assert_eq!(delay, Duration::MAX);
						} else if focused && animate {
							// Animation frames only while the window has focus.
							assert!(delay > Duration::ZERO && delay <= Duration::from_millis(80));
						} else {
							assert!(
								delay > Duration::from_millis(80)
									&& delay <= Duration::from_secs(10),
								"an unfocused or non-animated view must not ask for animation frames"
							);
						}
					}
					output.drop_without_applying_deltas();
				}
			}
		}
		state.gateway_connected = false;
		assert!(label(&state, Id(10), now).is_none());
		state.gateway_connected = true;
		state.selected = Some(Id(11));
		assert!(label(&state, Id(10), now).is_none());
		state.selected = Some(Id(10));
		state.freshness = Freshness::Stale;
		assert!(label(&state, Id(10), now).is_none());
	}

	#[test]
	fn unknown_typist_uses_generic_label_and_composer_keeps_draft_without_commands() {
		let now = Instant::now();
		let wall = SystemTime::now();
		let mut state = state();
		state.demo = true;
		let timestamp = wall
			.duration_since(SystemTime::UNIX_EPOCH)
			.unwrap()
			.as_secs();
		state.observe_typing_at(
			Signal {
				channel: Id(10),
				user: Id(8),
				timestamp,
				member: None,
			},
			wall,
			now,
		);
		assert_eq!(
			label(&state, Id(10), now).as_deref(),
			Some("Someone is typing…")
		);
		state.drafts.insert(Id(10), "My unsent draft".into());
		let mut messaging = crate::MessagingUi::default();
		let ctx = egui::Context::default();
		for pass in 0..3 {
			let mut commands = vec![];
			let mut output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(900.0, 500.0),
					)),
					..Default::default()
				},
				|ui| commands.extend(messaging.show(ui, &mut state)),
			);
			output.textures_delta.clear();
			assert!(commands.is_empty());
			assert!(output.platform_output.commands.is_empty());
			if pass > 0 {
				assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
                    egui::Shape::Text(text) if text.galley.job.text == "Someone is typing…")));
			}
			assert_eq!(state.drafts[&Id(10)], "My unsent draft");
			assert!(messaging.draft_changes.is_empty());
			output.drop_without_applying_deltas();
		}
	}
}
