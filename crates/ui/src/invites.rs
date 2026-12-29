//! Fixed-height native invite cards; only visible cards request bounded metadata.
use crate::avatars::{Avatars, Surface};
use client_core::invites::valid_code;
use model::Message;

pub(crate) enum Action {
	Join(String),
	OpenGuild(model::Id),
}
fn code(raw: &str) -> Option<String> {
	let normalized;
	let raw = if raw.starts_with("discord.gg/") || raw.starts_with("discord.com/invite/") {
		normalized = format!("https://{raw}");
		&normalized
	} else {
		raw
	};
	let url = url::Url::parse(raw).ok()?;
	if !matches!(url.scheme(), "https" | "http")
		|| !url.username().is_empty()
		|| url.password().is_some()
		|| url.port().is_some()
	{
		return None;
	}
	let path = url.path().trim_end_matches('/');
	let code = match url.host_str()? {
		"discord.gg" | "www.discord.gg" => path.strip_prefix('/')?,
		"discord.com" | "www.discord.com" | "discordapp.com" | "www.discordapp.com" => {
			path.strip_prefix("/invite/")?
		}
		_ => return None,
	};
	valid_code(code).then(|| code.to_owned())
}
pub(super) fn input_code(raw: &str) -> Option<String> {
	if raw.len() > 2048 {
		return None;
	}
	let raw = raw.trim();
	if valid_code(raw) {
		Some(raw.to_owned())
	} else {
		code(raw)
	}
}
fn contains_ascii_case_insensitive(haystack: &str, needle: &[u8]) -> bool {
	haystack
		.as_bytes()
		.windows(needle.len())
		.any(|window| window.eq_ignore_ascii_case(needle))
}

fn codes(message: &Message) -> Vec<String> {
	if message.embeds_suppressed
		|| message.content.contains("||")
		|| !contains_ascii_case_insensitive(&message.content, b"discord")
	{
		return Vec::new();
	}
	let input = &message.content[..message
		.content
		.floor_char_boundary(crate::markdown::MAX_INPUT)];
	let mut found = Vec::new();
	let mut in_code = false;
	for event in pulldown_cmark::Parser::new(input).take(512) {
		use pulldown_cmark::{Event, Tag, TagEnd};
		match event {
			Event::Start(Tag::CodeBlock(_)) => in_code = true,
			Event::End(TagEnd::CodeBlock) => in_code = false,
			Event::Start(Tag::Link { dest_url, .. }) if !in_code => {
				if let Some(code) = code(&dest_url)
					&& !found.contains(&code)
				{
					found.push(code);
				}
			}
			Event::Text(text) if !in_code => {
				for token in text.split_whitespace() {
					let token = token.trim_matches(|c: char| {
						matches!(
							c,
							'<' | '>' | '(' | ')' | '[' | ']' | ',' | '.' | '!' | '?' | ';' | '"'
						)
					});
					if let Some(code) = code(token)
						&& !found.contains(&code)
					{
						found.push(code);
					}
					if found.len() == 3 {
						break;
					}
				}
			}
			_ => {}
		}
		if found.len() == 3 {
			break;
		}
	}
	found
}
const CARD_HEIGHT: f32 = 108.0;
pub fn estimated_height(message: &Message) -> f32 {
	codes(message).len() as f32 * (CARD_HEIGHT + 4.0)
}
/// Splits the protocol's "● N online · M members" description into its two counts.
pub(super) fn counts(description: &str) -> Option<(&str, &str)> {
	let (online, members) = description.split_once(" · ")?;
	let online = online
		.trim_start_matches('●')
		.trim()
		.strip_suffix(" online")?;
	let members = members.trim().strip_suffix(" members")?;
	Some((online, members))
}
pub(super) fn dot_stat(ui: &mut egui::Ui, color: egui::Color32, value: &str, label: &str) {
	let colors = crate::design::palette(ui);
	let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
	ui.painter().circle_filled(rect.center(), 4.0, color);
	ui.add_space(-2.0);
	ui.label(
		egui::RichText::new(format!("{value} {}", crate::i18n::translate_if_key(label)))
			.size(crate::design::FONT_CAPTION)
			.color(colors.muted),
	);
}
pub fn show(
	ui: &mut egui::Ui,
	message: &Message,
	state: &client_core::State,
	images: &mut Avatars,
	requests: &mut Vec<String>,
	action: &mut Option<Action>,
) {
	let demo = state.demo;
	let hide_invites = crate::streamer_mode::hiding_invites(ui.ctx());
	for code in codes(message) {
		ui.push_id(("invite", &code), |ui| {
			let colors = crate::design::palette(ui);
			let width = ui.available_width().clamp(1.0, 432.0);
			if hide_invites {
				egui::Frame::new()
					.fill(colors.raised)
					.corner_radius(8)
					.stroke(egui::Stroke::new(1.0, colors.border))
					.inner_margin(12)
					.show(ui, |ui| {
						ui.set_width((width - 24.0).max(1.0));
						ui.label(
							egui::RichText::new(crate::i18n::translate(
								"streamer-mode-hidden-invite",
							))
							.size(13.0)
							.color(colors.muted),
						);
					});
				return;
			}
			let entry = state
				.invites
				.get(&code)
				.filter(|(at, _)| at.elapsed().as_secs() < 300);
			let preview = entry
				.and_then(|(_, value)| value.as_ref())
				.and_then(|r| r.as_ref().ok());
			let member = preview.is_some_and(|p| state.guild(p.guild).is_some());
			let embed = preview.map(|p| &p.embed);
			let failed = entry.is_some_and(|(_, v)| matches!(v, Some(Err(_))));
			if !demo && entry.is_none() && requests.len() < 8 && !requests.contains(&code) {
				requests.push(code.clone());
			}
			let current = state.invite_join.code == code;
			let verification = current && state.invite_challenge().is_some();
			let pending = current && state.invite_join.pending;
			let accepted = current && matches!(state.invite_join.result, Some(Ok(_)));
			let join_error = current
				.then_some(state.invite_join.result.as_ref())
				.flatten()
				.and_then(|r| r.as_ref().err());

			ui.allocate_ui_with_layout(
				egui::vec2(width, CARD_HEIGHT),
				egui::Layout::top_down(egui::Align::Min),
				|ui| {
					let loading = !demo && !failed && embed.is_none();
					egui::Frame::new()
						.fill(colors.raised)
						.corner_radius(crate::design::RADIUS_OVERLAY)
						.stroke(egui::Stroke::new(1.0, colors.border))
						.inner_margin(16)
						.show(ui, |ui| {
							ui.set_width((width - 32.0).max(1.0));
							ui.set_height((CARD_HEIGHT - 32.0).max(1.0));
							ui.spacing_mut().item_spacing.y = 0.0;
							if loading {
								let fill = colors.hover;
								let (kicker_rect, _) = ui.allocate_exact_size(
									egui::vec2((width - 32.0).clamp(1.0, 148.0), 12.0),
									egui::Sense::hover(),
								);
								ui.painter().rect_filled(
									kicker_rect,
									crate::design::RADIUS_MICRO,
									fill,
								);
								ui.add_space(12.0);
								ui.horizontal(|ui| {
									ui.spacing_mut().item_spacing.x = 16.0;
									let (icon_rect, _) = ui.allocate_exact_size(
										egui::vec2(50.0, 50.0),
										egui::Sense::hover(),
									);
									ui.painter().rect_filled(
										icon_rect,
										crate::design::RADIUS_CONTROL,
										fill,
									);
									ui.with_layout(
										egui::Layout::right_to_left(egui::Align::Center),
										|ui| {
											let (btn_rect, _) = ui.allocate_exact_size(
												egui::vec2(72.0, crate::design::BUTTON_HEIGHT),
												egui::Sense::hover(),
											);
											ui.painter().rect_filled(
												btn_rect,
												crate::design::RADIUS_CONTROL,
												fill,
											);
											ui.with_layout(
												egui::Layout::top_down(egui::Align::Min),
												|ui| {
													ui.spacing_mut().item_spacing.y = 8.0;
													ui.add_space(6.0);
													let avail = ui.available_width().max(1.0);
													let (title_rect, _) = ui.allocate_exact_size(
														egui::vec2((avail * 0.72).max(1.0), 15.0),
														egui::Sense::hover(),
													);
													ui.painter().rect_filled(
														title_rect,
														crate::design::RADIUS_MICRO,
														fill,
													);
													let (meta_rect, _) = ui.allocate_exact_size(
														egui::vec2((avail * 0.5).max(1.0), 11.0),
														egui::Sense::hover(),
													);
													ui.painter().rect_filled(
														meta_rect,
														crate::design::RADIUS_MICRO,
														fill,
													);
												},
											);
										},
									);
								});
								return;
							}
							let eyebrow = crate::i18n::translate_if_key(if member {
								"invites-show-you-re-a-member-of"
							} else if failed {
								"invites-show-invite-unavailable"
							} else {
								"invites-show-you-ve-been-invited-to-join-a-server"
							});
							ui.label(crate::design::eyebrow(ui, eyebrow, colors.muted));
							ui.add_space(12.0);
							ui.horizontal(|ui| {
								ui.spacing_mut().item_spacing.x = 16.0;
								let (icon_rect, _) = ui.allocate_exact_size(
									egui::vec2(50.0, 50.0),
									egui::Sense::hover(),
								);
								if let Some(icon) = embed.and_then(|e| e.thumbnail.as_ref()) {
									let mut icon_ui =
										ui.new_child(egui::UiBuilder::new().max_rect(icon_rect));
									images.show_media(
										&mut icon_ui,
										icon,
										icon_rect.size(),
										demo,
										Surface::Inline,
									);
								} else {
									ui.painter().rect_filled(
										icon_rect,
										crate::design::RADIUS_CONTROL,
										colors.sidebar,
									);
									if let Some(initial) = embed
										.and_then(|e| e.title.as_deref())
										.and_then(|t| t.chars().next())
										.map(|c| c.to_uppercase().to_string())
									{
										ui.painter().text(
											icon_rect.center(),
											egui::Align2::CENTER_CENTER,
											initial,
											egui::FontId::proportional(20.0),
											colors.text_strong,
										);
									} else {
										crate::icons::paint(
											ui.painter(),
											crate::icons::Icon::Servers,
											egui::Rect::from_center_size(
												icon_rect.center(),
												egui::Vec2::splat(24.0),
											),
											colors.muted,
										);
									}
								}

								// Action first so the text column gets whatever width remains.
								let label = crate::i18n::translate_if_key(if member {
									"invites-show-go-to-server"
								} else if verification {
									"invites-show-verify"
								} else if pending {
									"invites-show-joining"
								} else if accepted {
									"invites-show-accepted"
								} else {
									"invites-show-join"
								});
								ui.with_layout(
									egui::Layout::right_to_left(egui::Align::Center),
									|ui| {
										let enabled =
											member || verification || state.can_join_invite(&code);
										ui.add_enabled_ui(enabled, |ui| {
											let (fill, text) = if verification {
												(colors.accent, colors.accent_text)
											} else if enabled {
												(colors.positive_fill(), egui::Color32::WHITE)
											} else {
												(colors.selected, colors.muted)
											};
											let button = egui::Button::new(
												crate::design::semibold(
													ui,
													label,
													crate::design::FONT_BODY,
												)
												.color(text),
											)
											.fill(fill)
											.stroke(egui::Stroke::NONE)
											.corner_radius(crate::design::RADIUS_CONTROL)
											.min_size(egui::vec2(
												72.0,
												crate::design::BUTTON_HEIGHT,
											));
											if ui.add(button).clicked() {
												*action = Some(
													if let Some(preview) =
														preview.filter(|_| member)
													{
														Action::OpenGuild(preview.guild)
													} else {
														Action::Join(code.clone())
													},
												);
											}
										});
										ui.with_layout(
											egui::Layout::top_down(egui::Align::Min),
											|ui| {
												ui.spacing_mut().item_spacing.y = 4.0;
												ui.add_space(4.0);
												let title = embed
													.and_then(|e| e.title.clone())
													.unwrap_or_else(|| {
														crate::i18n::translate_if_key(if failed {
															"invites-show-invite-expired-or-invalid"
														} else {
															"invites-show-server-preview"
														})
													});
												ui.add(
													egui::Label::new(
														crate::design::semibold(ui, title, 16.0)
															.color(colors.text_strong),
													)
													.truncate()
													.selectable(false),
												);
												ui.horizontal(|ui| {
													ui.spacing_mut().item_spacing.x = 6.0;
													match embed
														.and_then(|e| e.description.as_deref())
														.and_then(counts)
														.filter(|_| {
															join_error.is_none() && !verification
														}) {
														Some((online, members)) => {
															dot_stat(
																ui,
																colors.positive,
																online,
																"Online",
															);
															ui.add_space(6.0);
															dot_stat(
																ui,
																colors.muted,
																members,
																"Members",
															);
														}
														None => {
															let text = if verification {
																crate::i18n::translate(
																	"invites-show-verification-required",
																)
															} else if let Some(f) = join_error {
																f.label().to_owned()
															} else if let Some(d) =
																embed.and_then(|e| {
																	e.description.as_deref()
																}) {
																d.to_owned()
															} else if demo {
																crate::i18n::translate(
																	"invites-show-preview-unavailable-offline",
																)
															} else {
																crate::i18n::translate(
																	"invites-show-this-invite-may-have-expired",
																)
															};
															ui.add(
																egui::Label::new(
																	egui::RichText::new(&text)
																		.size(
																			crate::design::FONT_CAPTION,
																		)
																		.color(if verification {
																			colors.accent
																		} else if join_error
																			.is_some()
																		{
																			colors.danger
																		} else {
																			colors.muted
																		}),
																)
																.truncate()
																.selectable(false),
															)
															.on_hover_text(&text);
														}
													}
												});
											},
										);
									},
								);
							});
						});
				},
			);
			ui.add_space(4.0);
		});
	}
}
#[cfg(test)]
mod tests {
	#[test]
	fn standalone_invites_accept_codes_without_turning_plain_messages_into_cards() {
		assert_eq!(
			super::input_code("  synthetic-123  ").as_deref(),
			Some("synthetic-123")
		);
		assert_eq!(
			super::input_code("https://discord.gg/synthetic").as_deref(),
			Some("synthetic")
		);
		assert!(super::code("synthetic").is_none());
		for raw in [
			"",
			"../bad",
			"https://discord.gg.evil.test/code",
			"https://user@discord.gg/code",
			"https://discord.gg/a/b",
			"two codes",
		] {
			assert!(super::input_code(raw).is_none(), "{raw}");
		}
		assert!(super::input_code(&"a".repeat(2049)).is_none());
	}
	#[test]
	fn invite_urls_are_origin_and_path_checked() {
		assert_eq!(
			super::code("https://discord.gg/abc-123").as_deref(),
			Some("abc-123")
		);
		assert_eq!(
			super::code("https://discord.com/invite/abc").as_deref(),
			Some("abc")
		);
		for bad in [
			"https://discord.gg.evil.test/abc",
			"https://discord.gg@evil.test/abc",
			"https://evil@discord.gg/abc",
			"https://discord.gg/a/b",
			"https://discord.gg/%2e%2e",
			"https://discord.gg/",
		] {
			assert!(super::code(bad).is_none());
		}
	}

	#[test]
	fn narrow_invite_cards_clamp_inner_dimensions_and_keep_accessible_button_fill() {
		let ctx = egui::Context::default();
		crate::design::apply(&ctx);
		let mut state = test_support::demo_state();
		state.demo = true;
		let mut message = test_support::message(1, model::Id(2));
		message.content = "https://discord.gg/synthetic".into();
		let mut images = crate::avatars::Avatars::default();
		let mut requests = Vec::new();
		let mut action = None;
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(12.0, 20.0),
				)),
				..Default::default()
			},
			|ui| {
				ui.set_max_width(8.0);
				super::show(
					ui,
					&message,
					&state,
					&mut images,
					&mut requests,
					&mut action,
				);
			},
		);
		output.drop_without_applying_deltas();
	}

	#[test]
	fn codes_fast_path_skips_non_discord_and_bounds_large_messages() {
		let mut message = test_support::message(1, model::Id(2));
		message.content = "hello world without invite".into();
		assert!(super::codes(&message).is_empty());

		message.content =
			"Join https://DISCORD.GG/upper123 and https://discordapp.com/invite/legacy1".into();
		assert_eq!(super::codes(&message), vec!["upper123", "legacy1"]);

		// Invite buried past MAX_INPUT is ignored cleanly without unbounded parsing.
		message.content = format!(
			"{} https://discord.gg/late123",
			"a ".repeat(crate::markdown::MAX_INPUT)
		);
		assert!(super::codes(&message).is_empty());
	}
}
