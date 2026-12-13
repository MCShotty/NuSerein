use crate::{avatars::Avatars, design, icons};
use client_core::State;
use model::{Channel, Guild, Id};
use std::collections::{BTreeMap, HashSet};

const QUERY_CHARS: usize = 128;
const QUERY_BYTES: usize = QUERY_CHARS * 4;
const RESULTS: usize = 20;
/// Bounded visited-channel frecency history retained per session.
pub(super) const MAX_VISITED_HISTORY: usize = 64;
const SWITCHER_MODAL_ID: &str = "conversation-switcher";

pub(crate) fn modal_layer() -> egui::LayerId {
	egui::LayerId::new(egui::Order::Foreground, egui::Id::unique(SWITCHER_MODAL_ID))
}

#[derive(Default)]
pub(super) struct Switcher {
	open: bool,
	query: String,
	selected: usize,
	focus: bool,
	previous_focus: Option<egui::Id>,
	composing: bool,
	/// Results for `searched`, rebuilt when the query changes and at most once a second otherwise.
	choices: Vec<Candidate>,
	searched: Option<(String, f64, FinderRevision)>,
	/// Bounded `(channel_id, visit_count)` ordered oldest to most recently visited.
	visited_generation: u64,
	visited: Vec<(Id, u32)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FinderRevision {
	generation: u64,
	selected: Option<Id>,
	channels: u64,
	catalog: u64,
	relationships: u64,
	visited_len: usize,
	visited_last: Option<Id>,
}

impl FinderRevision {
	fn capture(state: &State, visited: &[(Id, u32)]) -> Self {
		Self {
			generation: state.generation,
			selected: state.selected,
			channels: state.channel_list_revision(),
			catalog: state.catalog_revision(),
			relationships: state.relationship_view(),
			visited_len: visited.len(),
			visited_last: visited.last().map(|(id, _)| *id),
		}
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prefix {
	Any,
	Users,
	TextChannels,
	VoiceChannels,
	Servers,
}

fn parse_prefix(query: &str) -> (Prefix, &str) {
	let trimmed = query.trim_start();
	if let Some(rest) = trimmed.strip_prefix('@') {
		(Prefix::Users, rest.trim_start())
	} else if let Some(rest) = trimmed.strip_prefix('#') {
		(Prefix::TextChannels, rest.trim_start())
	} else if let Some(rest) = trimmed.strip_prefix('!') {
		(Prefix::VoiceChannels, rest.trim_start())
	} else if let Some(rest) = trimmed.strip_prefix('*') {
		(Prefix::Servers, rest.trim_start())
	} else {
		(Prefix::Any, trimmed)
	}
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
	Text,
	Voice,
	Forum,
	Direct,
	Group,
	Server,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) enum Target {
	Channel(Id),
	Friend(Id),
	Guild(Id),
}

struct Candidate {
	target: Target,
	kind: Kind,
	name: String,
	scope: String,
	current: bool,
	user: Option<model::User>,
	guild: Option<Guild>,
	unread: bool,
	mentions: u32,
	frecency: u16,
	relevance: u16,
	activity: Id,
}

impl Candidate {
	/// Full accessible label; also what tests and screen readers see.
	fn label(&self) -> String {
		let kind = match self.kind {
			Kind::Text => "#",
			Kind::Voice => "switcher-kind-voice-roster",
			Kind::Forum => "switcher-kind-forum",
			Kind::Server => "*",
			Kind::Direct | Kind::Group => "",
		};
		format!(
			"{} {} · {}",
			crate::i18n::translate_if_key(kind),
			self.name,
			self.scope
		)
	}
}

pub(super) fn bounded(value: &str) -> String {
	value.chars().take(QUERY_CHARS).collect()
}

/// Writes `bounded(value).to_lowercase()` into `buffer`, allocating only for non-ASCII text.
fn lowercase_bounded_into(buffer: &mut String, value: &str) {
	buffer.clear();
	if value.is_ascii() {
		buffer.push_str(&value[..value.len().min(QUERY_CHARS)]);
		buffer.make_ascii_lowercase();
	} else {
		let end = value
			.char_indices()
			.nth(QUERY_CHARS)
			.map_or(value.len(), |(index, _)| index);
		buffer.push_str(&value[..end].to_lowercase());
	}
}

fn is_word_boundary(text: &str, byte_index: usize) -> bool {
	if byte_index == 0 {
		return true;
	}
	text[..byte_index]
		.chars()
		.next_back()
		.is_some_and(|ch| !ch.is_alphanumeric())
}

/// Bounded match quality score for a lowercase query against a lowercase target label.
/// Exact (1000) > Prefix (850) > Word-boundary substring (700) > Substring (550) > Subsequence (100..=480) > None (0).
pub(super) fn fuzzy_score(query: &str, target: &str) -> u16 {
	if query.is_empty() || target.is_empty() {
		return 0;
	}
	if target == query {
		return 1000;
	}
	if target.starts_with(query) {
		return 850;
	}
	if let Some(pos) = target.find(query) {
		return if is_word_boundary(target, pos) {
			700
		} else {
			550
		};
	}
	// Ordered subsequence match across characters (bounded to QUERY_CHARS).
	let mut q_chars = query.chars().peekable();
	let mut consecutive: u16 = 0;
	let mut max_consecutive: u16 = 0;
	let mut boundary_hits: u16 = 0;
	let mut first_pos: Option<usize> = None;
	let mut last_pos: usize = 0;
	let mut prev_matched = false;
	let mut prev_boundary = true;
	let mut matched_count: u16 = 0;
	for (idx, ch) in target.chars().take(QUERY_CHARS).enumerate() {
		if q_chars.peek().copied() == Some(ch) {
			q_chars.next();
			matched_count = matched_count.saturating_add(1);
			if first_pos.is_none() {
				first_pos = Some(idx);
			}
			last_pos = idx;
			if prev_matched {
				consecutive = consecutive.saturating_add(1);
				max_consecutive = max_consecutive.max(consecutive);
			} else {
				consecutive = 1;
				max_consecutive = max_consecutive.max(1);
			}
			if prev_boundary {
				boundary_hits = boundary_hits.saturating_add(1);
			}
			prev_matched = true;
		} else {
			prev_matched = false;
		}
		prev_boundary = !ch.is_alphanumeric();
		if q_chars.peek().is_none() {
			break;
		}
	}
	if q_chars.peek().is_some() {
		return 0;
	}
	let span = first_pos.map_or(0, |first| last_pos.saturating_sub(first) + 1) as u16;
	let gaps = span.saturating_sub(matched_count);
	let bonus = max_consecutive
		.saturating_mul(22)
		.saturating_add(boundary_hits.saturating_mul(28))
		.saturating_add(if first_pos == Some(0) { 40 } else { 0 });
	let penalty = gaps.saturating_mul(8);
	120u16
		.saturating_add(bonus)
		.saturating_sub(penalty)
		.clamp(100, 480)
}

fn labels_match_score<'a>(
	labels: impl Iterator<Item = &'a str>,
	words: &[&str],
	label: &mut String,
	best_words: &mut [u16],
) -> u16 {
	if words.is_empty() {
		return 0;
	}
	best_words.fill(0);
	for value in labels {
		lowercase_bounded_into(label, value);
		for (word, best) in words.iter().zip(best_words.iter_mut()) {
			*best = (*best).max(fuzzy_score(word, label));
		}
	}
	if best_words.contains(&0) {
		return 0;
	}
	let sum: u32 = best_words.iter().map(|score| u32::from(*score)).sum();
	(sum / (best_words.len() as u32).max(1)) as u16
}

/// Whether every lowercase query word matches the conversation, server or recipient names.
pub(super) fn channel_matches(
	state: &State,
	channel: &Channel,
	words: &[&str],
	label: &mut String,
	matched: &mut [bool],
) -> bool {
	if words.is_empty() {
		return true;
	}
	let mut scores = vec![0u16; words.len()];
	let score = channel_match_score(state, channel, words, label, &mut scores);
	for (slot, word_score) in matched.iter_mut().zip(scores) {
		*slot = word_score > 0;
	}
	score > 0
}

fn channel_match_score(
	state: &State,
	channel: &Channel,
	words: &[&str],
	label: &mut String,
	best_words: &mut [u16],
) -> u16 {
	if words.is_empty() {
		return 1;
	}
	let guild = channel
		.guild
		.and_then(|id| state.guild(id))
		.map(|guild| guild.name.as_str());
	let recipients = channel.guild.is_none().then(|| {
		channel.recipients.iter().take(64).flat_map(|user| {
			[
				Some(user.name.as_str()),
				user.username.as_deref(),
				state.friend(user.id).map(|friend| friend.name.as_str()),
				state.friend_nickname(user.id),
				state.friend_username(user.id),
			]
			.into_iter()
			.flatten()
		})
	});
	let labels = std::iter::once(channel.name.as_str())
		.chain(guild)
		.chain(recipients.into_iter().flatten());
	labels_match_score(labels, words, label, best_words)
}

/// Exact, prefix, substring, or subsequence match against primary names.
fn primary_relevance<'a>(
	query: &str,
	labels: impl Iterator<Item = &'a str>,
	scratch: &mut String,
	fallback: u16,
) -> u16 {
	if query.is_empty() {
		return 0;
	}
	let mut best = 0;
	for value in labels {
		lowercase_bounded_into(scratch, value);
		best = best.max(fuzzy_score(query, scratch));
	}
	best.max(fallback)
}

fn frecency_map(visited: &[(Id, u32)]) -> BTreeMap<Id, u16> {
	let mut map = BTreeMap::new();
	for (index, (id, count)) in visited.iter().enumerate() {
		let recency = ((index + 1) as u16).saturating_mul(8);
		let frequency = (*count).min(32) as u16;
		map.insert(*id, recency.saturating_add(frequency));
	}
	map
}

fn channel_matches_prefix(channel: &Channel, prefix: Prefix) -> bool {
	match prefix {
		Prefix::Any => true,
		Prefix::Users => channel.guild.is_none(),
		Prefix::TextChannels => {
			channel.guild.is_some()
				&& !matches!(channel.kind, 2 | 13)
				&& (channel.supports_text() || matches!(channel.kind, 15 | 16))
		}
		Prefix::VoiceChannels => matches!(channel.kind, 2 | 13),
		Prefix::Servers => false,
	}
}

#[cfg(test)]
fn candidates(state: &State, query: &str) -> Vec<Candidate> {
	candidates_with_history(state, query, &[])
}

fn candidates_with_history(state: &State, query: &str, visited: &[(Id, u32)]) -> Vec<Candidate> {
	let bounded_query = bounded(query);
	let (prefix, raw_rest) = parse_prefix(&bounded_query);
	let rest_lower = raw_rest.to_lowercase();
	let words: Vec<_> = rest_lower.split_whitespace().collect();
	let trimmed_query = rest_lower.trim();
	let mention_counts = state.channel_mention_counts();
	let frecency = frecency_map(visited);
	// One reused buffer instead of a lowercase copy of every label per keystroke.
	let mut label = String::new();
	let mut word_scores = vec![0u16; words.len()];

	let mut choices = Vec::new();

	if prefix != Prefix::Servers {
		let mut found: Vec<_> = state
			.channels
			.iter()
			.filter_map(|channel| {
				if !(channel.supports_text()
					|| channel.kind == 13
					|| (channel.guild.is_some() && matches!(channel.kind, 15 | 16)))
					|| !state.can_view(channel.id)
					|| !channel_matches_prefix(channel, prefix)
				{
					return None;
				}
				let word_score =
					channel_match_score(state, channel, &words, &mut label, &mut word_scores);
				if !words.is_empty() && word_score == 0 {
					return None;
				}
				let names = std::iter::once(channel.name.as_str()).chain(
					channel.recipients.iter().take(64).flat_map(|user| {
						[
							Some(user.name.as_str()),
							user.username.as_deref(),
							state.friend_nickname(user.id),
							state.friend_username(user.id),
						]
						.into_iter()
						.flatten()
					}),
				);
				let relevance = if words.is_empty() {
					0
				} else {
					primary_relevance(trimmed_query, names, &mut label, word_score)
				};
				let muted = if channel.guild.is_some() {
					state.muted_for_guild_rail(channel)
				} else {
					state.dm_muted(channel.id) == Some(true)
				};
				let mentions = mention_counts.get(&channel.id).copied().unwrap_or(0);
				let unread =
					(!muted && state.channel_unread(channel) == Some(true)) || mentions > 0;
				let frec = frecency.get(&channel.id).copied().unwrap_or(0);
				Some((channel, relevance, unread, mentions, frec))
			})
			.collect();
		recent_first(
			&mut found,
			RESULTS,
			|(channel, relevance, unread, mentions, frec)| {
				if words.is_empty() {
					(
						0u16,
						*mentions > 0,
						*mentions,
						*unread,
						Some(channel.id) == state.selected,
						*frec,
						activity(channel),
					)
				} else {
					(
						*relevance,
						*mentions > 0,
						*mentions,
						*unread,
						Some(channel.id) == state.selected,
						*frec,
						activity(channel),
					)
				}
			},
		);
		for (channel, relevance, unread, mentions, frec) in found {
			let name = state.conversation_name(channel);
			let name = if name.is_empty() && channel.guild.is_none() {
				channel.recipients.first().map_or_else(
					|| crate::i18n::translate("switcher-kind-direct-message"),
					|user| state.user_display_name(user).to_owned(),
				)
			} else {
				name.to_owned()
			};
			let scope = channel.guild.and_then(|id| state.guild(id)).map_or_else(
				|| {
					crate::i18n::translate(if channel.guild.is_some() {
						"switcher-kind-server"
					} else if channel.kind == 3 {
						"switcher-kind-group-direct-message"
					} else {
						"switcher-kind-direct-message"
					})
				},
				|g| g.name.clone(),
			);
			let kind = if matches!(channel.kind, 2 | 13) {
				Kind::Voice
			} else if matches!(channel.kind, 15 | 16) {
				Kind::Forum
			} else if channel.guild.is_some() {
				Kind::Text
			} else if channel.kind == 3 {
				Kind::Group
			} else {
				Kind::Direct
			};
			choices.push(Candidate {
				target: Target::Channel(channel.id),
				kind,
				name: bounded(&name),
				scope: bounded(&scope),
				current: Some(channel.id) == state.selected,
				user: if kind == Kind::Direct {
					channel.recipients.first().cloned()
				} else {
					None
				},
				guild: None,
				unread,
				mentions,
				frecency: frec,
				relevance,
				activity: activity(channel),
			});
		}
	}

	// Servers/Guilds: always included for `*` prefix, and matched on explicit queries for Prefix::Any.
	if prefix == Prefix::Servers || (prefix == Prefix::Any && !words.is_empty()) {
		let current_guild = state
			.selected
			.and_then(|id| state.channel(id))
			.and_then(|channel| channel.guild);
		let mut guild_unread: BTreeMap<Id, (bool, u32)> = BTreeMap::new();
		for channel in &state.channels {
			let Some(guild_id) = channel.guild else {
				continue;
			};
			if !state.can_view(channel.id) {
				continue;
			}
			let mentions = mention_counts.get(&channel.id).copied().unwrap_or(0);
			let unread =
				!state.muted_for_guild_rail(channel) && state.channel_unread(channel) == Some(true);
			if unread || mentions > 0 {
				let entry = guild_unread.entry(guild_id).or_default();
				entry.0 |= unread || mentions > 0;
				entry.1 = entry.1.saturating_add(mentions);
			}
		}
		let mut matched_guilds = Vec::new();
		for guild in &state.guilds {
			let score = if words.is_empty() {
				1
			} else {
				let word_score = labels_match_score(
					std::iter::once(guild.name.as_str()),
					&words,
					&mut label,
					&mut word_scores,
				);
				if word_score == 0 {
					continue;
				}
				primary_relevance(
					trimmed_query,
					std::iter::once(guild.name.as_str()),
					&mut label,
					word_score,
				)
			};
			let (unread, mentions) = guild_unread.get(&guild.id).copied().unwrap_or((false, 0));
			matched_guilds.push((guild, score, unread, mentions));
		}
		recent_first(
			&mut matched_guilds,
			RESULTS,
			|(guild, relevance, unread, mentions)| {
				(
					if words.is_empty() { 0 } else { *relevance },
					*mentions > 0,
					*mentions,
					*unread,
					Some(guild.id) == current_guild,
					guild.id,
				)
			},
		);
		for (guild, relevance, unread, mentions) in matched_guilds {
			choices.push(Candidate {
				target: Target::Guild(guild.id),
				kind: Kind::Server,
				name: bounded(&guild.name),
				scope: crate::i18n::translate("switcher-kind-server"),
				current: Some(guild.id) == current_guild,
				user: None,
				guild: Some(guild.clone()),
				unread,
				mentions,
				frecency: 0,
				relevance: if words.is_empty() { 0 } else { relevance },
				activity: Id(0),
			});
		}
	}

	let include_friends = matches!(prefix, Prefix::Any | Prefix::Users)
		&& !(prefix == Prefix::Any && words.is_empty() && choices.len() == RESULTS);
	if include_friends {
		// Only one-to-one DMs suppress friend rows; at most the retained 4,000 friend IDs.
		let direct_friends: HashSet<_> = state
			.channels
			.iter()
			.filter(|channel| {
				channel.guild.is_none() && channel.kind == 1 && state.can_view(channel.id)
			})
			.flat_map(|channel| channel.recipients.iter().take(64))
			.filter(|user| state.friend(user.id).is_some())
			.map(|user| user.id)
			.collect();
		let mut friends = Vec::new();
		for user in state.friends() {
			if direct_friends.contains(&user.id) {
				continue;
			}
			let labels = [
				Some(user.name.as_str()),
				user.username.as_deref(),
				state.friend_nickname(user.id),
				state.friend_username(user.id),
			]
			.into_iter()
			.flatten();
			let score = if words.is_empty() {
				0
			} else {
				let word_score =
					labels_match_score(labels.clone(), &words, &mut label, &mut word_scores);
				if word_score == 0 {
					continue;
				}
				primary_relevance(trimmed_query, labels, &mut label, word_score)
			};
			friends.push((user, score));
		}
		recent_first(&mut friends, RESULTS, |(user, relevance)| {
			(*relevance, user.id)
		});
		for (user, relevance) in friends {
			choices.push(Candidate {
				target: Target::Friend(user.id),
				kind: Kind::Direct,
				name: bounded(state.user_display_name(user)),
				scope: bounded(state.friend_username(user.id).unwrap_or("Friend")),
				current: false,
				user: Some(user.clone()),
				guild: None,
				unread: false,
				mentions: 0,
				frecency: 0,
				relevance,
				activity: Id(0),
			});
		}
	}

	recent_first(&mut choices, RESULTS, |choice| {
		if words.is_empty() {
			(
				0u16,
				false,
				choice.mentions > 0,
				choice.mentions,
				choice.unread,
				choice.current,
				choice.frecency,
				choice.activity,
			)
		} else {
			(
				choice.relevance,
				matches!(choice.target, Target::Friend(_)),
				choice.mentions > 0,
				choice.mentions,
				choice.unread,
				choice.current,
				choice.frecency,
				choice.activity,
			)
		}
	});
	choices
}

/// Snowflake of the latest known activity; a channel's own ID when it has no messages yet.
pub(super) fn activity(channel: &Channel) -> Id {
	channel.last_message.unwrap_or(channel.id).max(channel.id)
}

/// Keeps the `limit` highest-ranked items, highest first.
pub(super) fn recent_first<T, K: Ord>(items: &mut Vec<T>, limit: usize, rank: impl Fn(&T) -> K) {
	if items.len() > limit {
		items.select_nth_unstable_by(limit, |a, b| rank(b).cmp(&rank(a)));
		items.truncate(limit);
	}
	items.sort_by_key(|item| std::cmp::Reverse(rank(item)));
}

/// Small rounded chip that names a key in the footer legend.
fn key_hint(ui: &mut egui::Ui, keys: &str, colors: design::Palette) {
	egui::Frame::new()
		.fill(colors.raised)
		.stroke(egui::Stroke::new(1.0, colors.border))
		.corner_radius(4)
		.inner_margin(egui::Margin::symmetric(5, 1))
		.show(ui, |ui| {
			ui.label(
				egui::RichText::new(keys)
					.size(11.0)
					.color(colors.text)
					.family(design::medium_family(ui.ctx())),
			);
		});
}

/// One result: kind glyph or avatar, name, scope line, unread/mention badges, and "Current" tag.
fn result_row(
	ui: &mut egui::Ui,
	choice: &Candidate,
	selected: bool,
	enabled: bool,
	avatars: &mut Avatars,
	demo: bool,
) -> egui::Response {
	let colors = design::palette(ui);
	let height = 46.0;
	let width = ui.available_width();
	let (rect, response) = ui.allocate_exact_size(
		egui::vec2(width, height),
		if enabled {
			egui::Sense::click()
		} else {
			egui::Sense::hover()
		},
	);
	response.widget_info(|| {
		egui::WidgetInfo::selected(egui::Role::Button, enabled, selected, choice.label())
	});
	if !ui.is_rect_visible(rect) {
		return response;
	}
	{
		let painter = ui.painter();
		let hovered = enabled && (response.hovered() || response.has_focus());
		if selected {
			design::selection_surface(ui, rect);
		} else if hovered {
			painter.rect_filled(rect, design::RADIUS_CONTROL, colors.hover);
		}
		if choice.unread && !choice.current {
			painter.circle_filled(
				egui::pos2(rect.left() + 4.5, rect.center().y),
				3.0,
				colors.text_strong,
			);
		}
		design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	}
	let text = if enabled {
		colors.text_strong
	} else {
		colors.muted
	};
	let dim = if enabled {
		colors.muted
	} else {
		colors.muted.gamma_multiply(0.7)
	};
	let icon_size = 32.0;
	let icon_rect = egui::Rect::from_center_size(
		egui::pos2(rect.left() + 12.0 + icon_size / 2.0, rect.center().y),
		egui::Vec2::splat(icon_size),
	);
	match choice.kind {
		Kind::Direct => {
			if let Some(user) = &choice.user {
				avatars.paint_user(ui, user, icon_size, icon_rect, demo);
			} else {
				design::paint_avatar(ui, &choice.name, icon_size, icon_rect);
			}
		}
		Kind::Group => {
			let painter = ui.painter();
			painter.circle_filled(icon_rect.center(), icon_size / 2.0, colors.accent);
			icons::paint(
				painter,
				icons::Icon::People,
				icon_rect.shrink(8.0),
				colors.accent_text,
			);
		}
		Kind::Server => {
			if let Some(guild) = &choice.guild {
				avatars.paint_guild(ui, guild, icon_rect, demo, design::RADIUS_CONTROL);
			} else {
				design::paint_avatar(ui, &choice.name, icon_size, icon_rect);
			}
		}
		Kind::Text | Kind::Voice | Kind::Forum => {
			let painter = ui.painter();
			painter.rect_filled(icon_rect, design::RADIUS_CONTROL, colors.raised);
			let icon = match choice.kind {
				Kind::Voice => icons::Icon::Speaker,
				Kind::Forum => icons::Icon::Forum,
				_ => icons::Icon::Hash,
			};
			icons::paint(
				painter,
				icon,
				icon_rect.shrink(7.0),
				if selected || choice.unread { text } else { dim },
			);
		}
	}
	let painter = ui.painter();
	let mut right = rect.right() - 10.0;
	if choice.current {
		let font = egui::FontId::new(10.0, design::semibold_family(ui.ctx()));
		let galley = painter.layout_no_wrap("CURRENT".to_owned(), font, colors.accent_text);
		let size = galley.size();
		let tag = egui::Rect::from_center_size(
			egui::pos2(right - size.x / 2.0 - 6.0, rect.center().y),
			size + egui::vec2(12.0, 6.0),
		);
		painter.rect_filled(tag, design::RADIUS_MICRO, colors.accent);
		painter.galley(tag.min + egui::vec2(6.0, 3.0), galley, colors.accent_text);
		right = tag.left() - 8.0;
	}
	if choice.mentions > 0 {
		let badge_text = if choice.mentions > 99 {
			"99+".to_owned()
		} else {
			choice.mentions.to_string()
		};
		let font = egui::FontId::new(11.0, design::semibold_family(ui.ctx()));
		let galley = painter.layout_no_wrap(badge_text, font, egui::Color32::WHITE);
		let badge_width = (galley.size().x + 12.0).max(20.0);
		let badge_height = 18.0;
		let badge = egui::Rect::from_center_size(
			egui::pos2(right - badge_width / 2.0, rect.center().y),
			egui::vec2(badge_width, badge_height),
		);
		painter.rect_filled(badge, 9, colors.danger);
		painter.galley(
			badge.center() - galley.size() * 0.5,
			galley,
			egui::Color32::WHITE,
		);
		right = badge.left() - 8.0;
	} else if choice.unread && !choice.current {
		let dot_center = egui::pos2(right - 5.0, rect.center().y);
		painter.circle_filled(dot_center, 4.0, colors.accent);
		right = dot_center.x - 10.0;
	}
	let text_left = icon_rect.right() + 10.0;
	let text_width = (right - text_left).max(1.0);
	let mut name_job = egui::text::LayoutJob::simple_singleline(
		choice.name.clone(),
		egui::FontId::new(15.0, design::semibold_family(ui.ctx())),
		text,
	);
	name_job.wrap = egui::text::TextWrapping::truncate_at_width(text_width);
	let name = painter.layout_job(name_job);
	let scope_text = match choice.kind {
		Kind::Voice => format!("{} · Voice", choice.scope),
		_ => choice.scope.clone(),
	};
	let mut scope_job = egui::text::LayoutJob::simple_singleline(
		scope_text.clone(),
		egui::FontId::proportional(12.0),
		dim,
	);
	scope_job.wrap = egui::text::TextWrapping::truncate_at_width(text_width);
	let scope = painter.layout_job(scope_job);
	let elided = name.elided || scope.elided;
	let name_height = name.size().y;
	let total = name_height + scope.size().y + 1.0;
	let top = rect.center().y - total / 2.0;
	painter.galley(egui::pos2(text_left, top), name, text);
	painter.galley(egui::pos2(text_left, top + name_height + 1.0), scope, dim);
	if elided {
		let title = choice.name.clone();
		response.on_hover_ui(move |ui| {
			icons::wrapped_tooltip(ui, &title);
			icons::wrapped_tooltip(ui, &scope_text);
		})
	} else {
		response
	}
}

impl Switcher {
	pub(super) fn is_open(&self) -> bool {
		self.open
	}

	/// Records a visited channel into the bounded session-scoped frecency list.
	pub(super) fn record_visit(&mut self, generation: u64, channel: Id) {
		if channel.0 == 0 {
			return;
		}
		if self.visited_generation != generation {
			self.visited_generation = generation;
			self.visited.clear();
		}
		let count = if let Some(index) = self.visited.iter().position(|(id, _)| *id == channel) {
			let (_, prev) = self.visited.remove(index);
			prev.saturating_add(1)
		} else {
			1
		};
		if self.visited.len() >= MAX_VISITED_HISTORY {
			self.visited.remove(0);
		}
		self.visited.push((channel, count));
	}

	pub(super) fn open(&mut self, ctx: &egui::Context) {
		if self.open {
			return;
		}
		self.open = true;
		self.query.clear();
		self.selected = 0;
		self.focus = true;
		self.composing = false;
		self.searched = None;
		self.previous_focus = ctx.memory(|memory| memory.focused());
	}

	fn close(&mut self, ctx: &egui::Context, restore: bool) {
		self.open = false;
		self.query.clear();
		self.composing = false;
		self.choices = Vec::new();
		self.searched = None;
		if !restore {
			self.previous_focus = None;
		}
		ctx.request_repaint();
	}

	pub(super) fn show(
		&mut self,
		ctx: &egui::Context,
		state: &State,
		avatars: &mut Avatars,
	) -> Option<Target> {
		if self.visited_generation != state.generation {
			self.visited_generation = state.generation;
			self.visited.clear();
		}
		if !self.open {
			let modal = ctx.memory(|memory| memory.top_modal_layer());
			if modal.is_none() {
				if let Some(id) = self.previous_focus.take() {
					ctx.memory_mut(|memory| memory.request_focus(id));
				}
			} else if modal
				== Some(egui::LayerId::new(
					egui::Order::Foreground,
					egui::Id::unique("conversation-switcher"),
				)) {
				// Finish the modal's closing pass before restoring or changing focus.
				ctx.request_repaint();
			}
			return None;
		}
		let ime_frame = ctx.input(|input| {
			input
				.events
				.iter()
				.any(|event| matches!(event, egui::Event::Ime(_)))
		});
		ctx.input(|input| {
			for event in &input.events {
				match event {
					egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
						self.composing = !text.is_empty()
					}
					egui::Event::Ime(egui::ImeEvent::Commit(_)) => self.composing = false,
					_ => {}
				}
			}
		});
		let blocked = self.composing || ime_frame;
		let query_focused = ctx.memory(|memory| memory.focused())
			== Some(egui::Id::unique("conversation-switcher-query"));
		let (up, down, enter, escape) = ctx.input_mut(|input| {
			if blocked {
				input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
				return (false, false, false, false);
			}
			(
				query_focused && input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
				query_focused && input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
				query_focused && input.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
				input.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
			)
		});
		// egui schedules directional focus before widgets consume this frame's keys.
		// Cancel that first-frame movement too, before the field's focus filter is installed.
		if up || down {
			ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
		}
		let mut target = None;
		let mut cancel = escape;
		let colors = design::palette_for(ctx);
		let narrow = ctx.content_rect().width() < 420.0;
		let margin: i8 = if narrow { 12 } else { 16 };
		let modal = egui::Modal::new(egui::Id::unique(SWITCHER_MODAL_ID))
			.backdrop_color(crate::dialog::backdrop(ctx))
			.frame(crate::dialog::frame(ctx).inner_margin(margin));
		let response = modal.show(ctx, |ui| {
			ui.set_width(
				(ctx.content_rect().width() - f32::from(margin) * 2.0 - 32.0).clamp(1.0, 560.0),
			);
			ui.spacing_mut().item_spacing.y = 8.0;
			ui.label(
				design::semibold(ui, crate::i18n::translate("find-conversation"), 16.0)
					.color(colors.text_strong),
			);
			// Search field: inset pill with a leading glyph and an accent focus ring.
			let mut changed = false;
			egui::Frame::new()
				.fill(colors.base)
				.stroke(if query_focused {
					egui::Stroke::new(2.0, colors.accent)
				} else {
					egui::Stroke::new(1.0, colors.border)
				})
				.corner_radius(design::RADIUS_CONTROL)
				.inner_margin(egui::Margin::symmetric(10, 0))
				.show(ui, |ui| {
					ui.set_height(44.0);
					ui.horizontal_centered(|ui| {
						ui.spacing_mut().item_spacing.x = 8.0;
						icons::inline(
							ui,
							icons::Icon::Search,
							18.0,
							if query_focused {
								colors.text
							} else {
								colors.muted
							},
						);
						let input = ui.add(
							egui::TextEdit::singleline(&mut self.query)
								.align(egui::Align2::LEFT_CENTER)
								.id(egui::Id::unique("conversation-switcher-query"))
								.event_filter(egui::EventFilter {
									horizontal_arrows: true,
									vertical_arrows: true,
									escape: true,
									..Default::default()
								})
								.frame(egui::Frame::NONE)
								.font(egui::FontId::proportional(16.0))
								.hint_text(crate::i18n::translate("switcher-search-placeholder"))
								.char_limit(QUERY_CHARS)
								.desired_width(ui.available_width().max(60.0)),
						);
						let input =
							input.accessible_name(crate::i18n::translate("find-conversation"));
						if self.focus {
							input.request_focus();
							self.focus = false;
						}
						changed = input.changed();
					});
				});
			if !narrow {
				ui.horizontal_wrapped(|ui| {
					ui.spacing_mut().item_spacing.x = 4.0;
					for (glyph, label_key) in [
						("@", "switcher-prefix-users"),
						("#", "switcher-prefix-text"),
						("!", "switcher-prefix-voice"),
						("*", "switcher-prefix-servers"),
					] {
						key_hint(ui, glyph, colors);
						ui.label(
							egui::RichText::new(crate::i18n::translate(label_key))
								.size(11.0)
								.color(colors.muted),
						);
						ui.add_space(6.0);
					}
				});
			}
			if self.query.chars().count() > QUERY_CHARS {
				self.query = bounded(&self.query);
			}
			if self.query.capacity() > QUERY_BYTES {
				self.query = std::mem::take(&mut self.query)
					.into_boxed_str()
					.into_string();
			}
			if changed {
				self.selected = 0;
			}
			if blocked {
				ui.label(
					egui::RichText::new(crate::i18n::translate(
						"switcher-show-finish-composing-text-before-opening-or-closing",
					))
					.size(12.0)
					.color(colors.warning),
				);
			}
			let now = ui.input(|input| input.time);
			let revision = FinderRevision::capture(state, &self.visited);
			if self.searched.as_ref().is_none_or(|(query, at, previous)| {
				*query != self.query || *previous != revision || !(0.0..1.0).contains(&(now - at))
			}) {
				let selected = (!changed)
					.then(|| self.choices.get(self.selected).map(|choice| choice.target))
					.flatten();
				self.choices = candidates_with_history(state, &self.query, &self.visited);
				self.selected = selected
					.and_then(|target| {
						self.choices
							.iter()
							.position(|choice| choice.target == target)
					})
					.unwrap_or(0);
				self.searched = Some((self.query.clone(), now, revision));
			}
			let choices = &self.choices;
			self.selected = self.selected.min(choices.len().saturating_sub(1));
			if !choices.is_empty() {
				if down {
					self.selected = (self.selected + 1) % choices.len();
				}
				if up {
					self.selected = (self.selected + choices.len() - 1) % choices.len();
				}
				if enter {
					target = Some(choices[self.selected].target);
				}
			}
			ui.add_space(2.0);
			let (active_prefix, _) = parse_prefix(&self.query);
			let section_heading = match active_prefix {
				Prefix::Users => "switcher-prefix-users",
				Prefix::TextChannels => "switcher-prefix-text",
				Prefix::VoiceChannels => "switcher-prefix-voice",
				Prefix::Servers => "switcher-prefix-servers",
				Prefix::Any if self.query.trim().is_empty() => {
					"switcher-show-conversations-and-friends"
				}
				Prefix::Any => "switcher-show-results",
			};
			ui.label(design::eyebrow(
				ui,
				crate::i18n::translate_if_key(section_heading),
				colors.muted,
			));
			ui.spacing_mut().item_spacing.y = 2.0;
			if choices.is_empty() {
				design::empty_state(
					ui,
					icons::Icon::Search,
					"switcher-show-no-conversations-or-friends-match",
					"switcher-show-try-a-channel-server-or-person-name",
				);
			}
			egui::ScrollArea::vertical()
				.max_height((ctx.content_rect().height() - 260.0).clamp(88.0, 400.0))
				.show(ui, |ui| {
					ui.set_width(ui.available_width());
					for (index, choice) in choices.iter().enumerate() {
						let selected = self.selected == index;
						let row = ui
							.push_id(choice.target, |ui| {
								result_row(ui, choice, selected, !blocked, avatars, state.demo)
							})
							.inner;
						if selected && (up || down || changed) {
							row.scroll_to_me(Some(egui::Align::Center));
						}
						if row.has_focus() {
							self.selected = index;
							if row.gained_focus() {
								row.scroll_to_me(Some(egui::Align::Center));
							}
						}
						if row.clicked() {
							target = Some(choice.target);
						}
					}
				});
			ui.add_space(6.0);
			ui.spacing_mut().item_spacing.y = 8.0;
			// Footer: key hints on the left, close on the right.
			ui.horizontal(|ui| {
				ui.spacing_mut().item_spacing.x = 4.0;
				if !narrow {
					for (keys, action) in [
						("↑↓", "switcher-footer-choose"),
						("↵", "switcher-footer-open"),
						("Esc", "switcher-show-close"),
					] {
						key_hint(ui, keys, colors);
						ui.label(
							egui::RichText::new(crate::i18n::translate(action))
								.size(12.0)
								.color(colors.muted),
						);
						ui.add_space(6.0);
					}
				}
				ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
					ui.add_enabled_ui(!blocked, |ui| {
						if design::button(
							ui,
							&crate::i18n::translate("switcher-show-close"),
							design::ButtonKind::Outline,
						)
						.clicked()
						{
							cancel = true;
						}
					});
				});
			});
		});
		if !blocked && response.backdrop_response.clicked() {
			cancel = true;
		}
		if cancel || target.is_some() {
			self.close(ctx, cancel);
		}
		if cancel { None } else { target }
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn state() -> State {
		let mut state = test_support::demo_state();
		state.channels = (1..=30)
			.map(|id| Channel {
				nsfw: false,
				last_pin_timestamp: None,
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				id: Id(id),
				guild: None,
				parent_id: None,
				position: 0,
				name: format!("Room {id}"),
				kind: 1,
				recipients: vec![model::User {
					member_avatar: None,
					username: None,
					id: Id(90),
					name: "Žofie Example".into(),
					avatar: None,
					webhook: false,
					kind: Default::default(),
					discriminator: 0,
					primary_guild: None,
					cosmetics: None,
				}],
				member_list_id: None,
				tags: None,
				message_count: None,
				icon: None,
				last_message: None,
			})
			.collect();
		state.selected = Some(Id(25));
		state
	}

	#[test]
	fn searches_the_actual_username_of_non_friend_dm_recipients() {
		let mut state = state();
		state.channels[16].recipients[0].username = Some("uniqueaccountname".into());
		let found = candidates(&state, "uniqueaccountname");
		assert!(
			found
				.iter()
				.any(|choice| choice.target == Target::Channel(Id(17)))
		);
	}

	#[test]
	fn accessible_forums_and_stage_channels_are_searchable() {
		let mut state = state();
		let guild = state.guilds[0].id;
		state.channels[16].guild = Some(guild);
		state.channels[16].kind = 15;
		state.channels[17].guild = Some(guild);
		state.channels[17].kind = 13;
		state.invalidate_navigation();
		state
			.permissions
			.replace(test_support::permission_snapshot(&state))
			.unwrap();
		assert_eq!(
			candidates(&state, "room 17")[0].target,
			Target::Channel(Id(17))
		);
		assert_eq!(
			candidates(&state, "room 18")[0].target,
			Target::Channel(Id(18))
		);
	}

	#[test]
	fn exact_friend_matches_are_not_hidden_behind_twenty_partial_channel_matches() {
		let mut state = state();
		for channel in &mut state.channels {
			channel.name = format!("alex-room-{}", channel.id);
		}
		state.invalidate_navigation();
		let found = candidates(&state, "alex");
		assert!(
			found
				.iter()
				.any(|choice| choice.target == Target::Friend(Id(1004)))
		);
		assert_eq!(found[0].target, Target::Friend(Id(1004)));
	}

	#[test]
	fn removed_conversations_disappear_without_waiting_for_a_timer() {
		let ctx = egui::Context::default();
		let mut state = state();
		let mut switcher = Switcher::default();
		let mut avatars = Avatars::default();
		switcher.open(&ctx);
		switcher.query = "Room 17".into();
		let mut frame = |state: &State, switcher: &mut Switcher| {
			ctx.run_ui(
				egui::RawInput {
					time: Some(1.0),
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(640.0, 700.0),
					)),
					..Default::default()
				},
				|_| {
					switcher.show(&ctx, state, &mut avatars);
				},
			)
			.drop_without_applying_deltas();
		};
		frame(&state, &mut switcher);
		assert_eq!(switcher.choices[0].target, Target::Channel(Id(17)));
		state.channels.retain(|channel| channel.id != Id(17));
		state.invalidate_navigation();
		frame(&state, &mut switcher);
		assert!(switcher.choices.is_empty());
	}

	#[test]
	fn refreshing_reordered_choices_keeps_the_selected_conversation() {
		let ctx = egui::Context::default();
		let mut state = state();
		let mut switcher = Switcher::default();
		let mut avatars = Avatars::default();
		switcher.open(&ctx);
		switcher.query = "room".into();
		let mut frame = |state: &State, switcher: &mut Switcher| {
			ctx.run_ui(
				egui::RawInput {
					time: Some(1.0),
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(640.0, 700.0),
					)),
					..Default::default()
				},
				|_| {
					switcher.show(&ctx, state, &mut avatars);
				},
			)
			.drop_without_applying_deltas();
		};
		frame(&state, &mut switcher);
		switcher.selected = 2;
		let selected = switcher.choices[switcher.selected].target;
		state.channels[0].last_message = Some(Id(5000));
		state.invalidate_navigation();
		frame(&state, &mut switcher);
		assert_eq!(switcher.choices[switcher.selected].target, selected);
	}

	#[test]
	fn search_is_bounded_scoped_and_matches_words_across_labels() {
		let mut state = state();
		assert_eq!(candidates(&state, "").len(), RESULTS);
		assert_eq!(candidates(&state, "")[0].target, Target::Channel(Id(25)));
		assert_eq!(
			candidates(&state, "ROOM 17 ŽOFIE")[0].target,
			Target::Channel(Id(17))
		);
		state.channels[16].kind = 4;
		assert!(candidates(&state, "room 17").is_empty());
		state.channels[16].kind = 0;
		state.channels[16].guild = Some(Id(999));
		assert!(candidates(&state, "room 17").is_empty());
		let guild = state.guilds[0].id;
		state.guilds[0].name = "Synthetic Server".into();
		state.channels[16].guild = Some(guild);
		state.channels[16].kind = 2;
		state
			.permissions
			.replace(test_support::permission_snapshot(&state))
			.unwrap();
		let voice = candidates(&state, "SERVER ROOM 17");
		assert_eq!(voice.len(), 1);
		assert_eq!(voice[0].target, Target::Channel(Id(17)));
		assert!(voice[0].label().contains("Voice · roster"));
		state.channels[0].name = "🦀".repeat(1000);
		assert!(bounded(&state.channels[0].name).len() <= 512);
		assert!(
			candidates(&state, "")
				.iter()
				.all(|c| c.label().len() <= 1100)
		);
	}

	fn key(key: egui::Key) -> egui::Event {
		egui::Event::Key {
			key,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: egui::Modifiers::NONE,
		}
	}

	#[test]
	fn keyboard_selection_composition_and_cancel_restore_focus() {
		for dark in [false, true] {
			let ctx = egui::Context::default();
			ctx.set_visuals(if dark {
				egui::Visuals::dark()
			} else {
				egui::Visuals::light()
			});
			let state = state();
			let mut switcher = Switcher::default();
			let mut avatars = Avatars::default();
			let prior = egui::Id::unique("previous-input");
			ctx.memory_mut(|memory| memory.request_focus(prior));
			switcher.open(&ctx);
			let mut previous_text = String::from("Unsent draft");
			let mut frame = |switcher: &mut Switcher, events| {
				let mut result = None;
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(340.0, 480.0),
						)),
						events,
						..Default::default()
					},
					|ui| {
						result = switcher.show(&ctx, &state, &mut avatars);
						ui.add(egui::TextEdit::singleline(&mut previous_text).id(prior));
					},
				);
				output.drop_without_applying_deltas();
				result
			};
			assert_eq!(frame(&mut switcher, vec![]), None);
			assert_eq!(frame(&mut switcher, vec![key(egui::Key::ArrowDown)]), None);
			assert_eq!(
				ctx.memory(|m| m.focused()),
				Some(egui::Id::unique("conversation-switcher-query"))
			);
			assert_eq!(
				frame(&mut switcher, vec![key(egui::Key::Enter)]),
				Some(Target::Channel(Id(30)))
			);
			assert!(!switcher.is_open());
			ctx.memory_mut(|memory| memory.request_focus(prior));
			switcher.open(&ctx);
			frame(&mut switcher, vec![]);
			assert_eq!(
				frame(
					&mut switcher,
					vec![
						egui::Event::Ime(egui::ImeEvent::Preedit {
							text: "Ž".into(),
							active_range_chars: None
						}),
						key(egui::Key::Enter)
					]
				),
				None
			);
			assert!(switcher.is_open());
			assert_eq!(frame(&mut switcher, vec![key(egui::Key::Enter)]), None);
			assert!(switcher.is_open());
			let outside = egui::pos2(2.0, 2.0);
			frame(
				&mut switcher,
				vec![
					egui::Event::PointerMoved(outside),
					egui::Event::PointerButton {
						pos: outside,
						button: egui::PointerButton::Primary,
						pressed: true,
						modifiers: egui::Modifiers::NONE,
					},
					egui::Event::PointerButton {
						pos: outside,
						button: egui::PointerButton::Primary,
						pressed: false,
						modifiers: egui::Modifiers::NONE,
					},
				],
			);
			assert!(
				switcher.is_open(),
				"Backdrop must not send a later IME commit to the composer"
			);
			assert_eq!(
				frame(
					&mut switcher,
					vec![
						egui::Event::Ime(egui::ImeEvent::Commit("Ž".into())),
						key(egui::Key::Enter)
					]
				),
				None
			);
			assert!(switcher.is_open());
			assert!(!candidates(&state, &switcher.query).is_empty());
			frame(&mut switcher, vec![key(egui::Key::Escape)]);
			assert!(!switcher.is_open());
			for _ in 0..3 {
				if switcher.previous_focus.is_none() {
					break;
				}
				frame(&mut switcher, vec![]);
			}
			assert!(
				switcher.previous_focus.is_none(),
				"Closed modal must release pending focus restoration"
			);
			assert_eq!(ctx.memory(|m| m.focused()), Some(prior));
			switcher.open(&ctx);
			frame(&mut switcher, vec![]);
			frame(&mut switcher, vec![key(egui::Key::Tab)]);
			frame(&mut switcher, vec![key(egui::Key::Tab)]);
			assert_eq!(
				frame(&mut switcher, vec![key(egui::Key::Enter)]),
				Some(Target::Channel(Id(30))),
				"Enter must activate the focused result"
			);
			switcher.open(&ctx);
			switcher.query = "Room 17".into();
			frame(&mut switcher, vec![]);
			frame(&mut switcher, vec![key(egui::Key::Tab)]);
			frame(&mut switcher, vec![key(egui::Key::Tab)]);
			assert_eq!(
				frame(&mut switcher, vec![key(egui::Key::Enter)]),
				None,
				"Focused Close must never open a result"
			);
			assert!(!switcher.is_open());
			switcher.open(&ctx);
			frame(&mut switcher, vec![]);
			frame(&mut switcher, vec![egui::Event::Paste("🦀".repeat(10_000))]);
			assert_eq!(switcher.query.chars().count(), QUERY_CHARS);
			assert!(switcher.query.len() <= QUERY_BYTES);
			assert!(switcher.query.capacity() <= QUERY_BYTES);
			frame(
				&mut switcher,
				vec![egui::Event::Ime(egui::ImeEvent::Preedit {
					text: "Ž".into(),
					active_range_chars: None,
				})],
			);
			assert!(switcher.composing);
			let dismissed = egui::Event::Ime(egui::ImeEvent::Preedit {
				text: String::new(),
				active_range_chars: None,
			});
			assert_eq!(
				frame(&mut switcher, vec![dismissed, key(egui::Key::Enter)]),
				None
			);
			assert!(!switcher.composing);
			assert!(switcher.is_open());
			frame(&mut switcher, vec![key(egui::Key::Escape)]);
			assert!(!switcher.is_open());
		}
	}

	#[test]
	fn switcher_requests_real_direct_user_avatars() {
		let ctx = egui::Context::default();
		let mut state = state();
		state.demo = false;
		let user = &mut state.channels[24].recipients[0];
		user.avatar = Some("a".repeat(32));
		let expected = user.avatar_key();
		let choices = candidates(&state, "");
		let mut avatars = Avatars::default();
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(640.0, 760.0),
				)),
				..Default::default()
			},
			|ui| {
				ui.set_width(560.0);
				result_row(ui, &choices[0], true, true, &mut avatars, false);
			},
		);
		output.drop_without_applying_deltas();
		assert_eq!(avatars.take_requests(), vec![expected]);
	}

	#[test]
	fn prefix_filters_guild_targets_fuzzy_matching_and_bounded_frecency_rank_results() {
		let mut state = test_support::demo_state();
		// Prefix `@` returns only users/DMs; `#` text channels; `!` voice/stage; `*` servers.
		let users = candidates(&state, "@");
		assert!(!users.is_empty());
		assert!(users.iter().all(|c| {
			matches!(c.target, Target::Friend(_) | Target::Channel(_))
				&& !matches!(c.target, Target::Guild(_))
		}));
		let text = candidates(&state, "#");
		assert!(!text.is_empty());
		assert!(text.iter().all(|c| {
			matches!(c.target, Target::Channel(id) if state.channel(id).is_some_and(|ch| matches!(ch.kind, 0 | 5 | 10..=12 | 15 | 16)))
		}));
		let voice = candidates(&state, "!");
		assert!(!voice.is_empty());
		assert!(voice.iter().all(|c| {
			matches!(c.target, Target::Channel(id) if state.channel(id).is_some_and(|ch| matches!(ch.kind, 2 | 13)))
		}));
		let servers = candidates(&state, "*");
		assert!(!servers.is_empty());
		assert!(servers.iter().all(|c| matches!(c.target, Target::Guild(_))));

		// Subsequence fuzzy scoring matches non-contiguous letters and ranks closer matches higher.
		let exact = fuzzy_score("general", "general");
		let prefix = fuzzy_score("gen", "general");
		let subseq = fuzzy_score("gnrl", "general");
		assert!(exact > prefix && prefix > subseq && subseq > 0);
		assert_eq!(fuzzy_score("xyz", "general"), 0);

		// Visited-channel frecency history is strictly bounded by MAX_VISITED_HISTORY.
		let mut switcher = Switcher::default();
		for i in 1..=(MAX_VISITED_HISTORY as u64 + 20) {
			switcher.record_visit(state.generation, Id(i));
		}
		assert!(switcher.visited.len() <= MAX_VISITED_HISTORY);
		// Re-visiting an existing channel bumps its count and moves it to most recent.
		let target_ch = text.last().unwrap().target;
		if let Target::Channel(ch_id) = target_ch {
			switcher.record_visit(state.generation, ch_id);
			switcher.record_visit(state.generation, ch_id);
			let ranked = candidates_with_history(&state, "#", &switcher.visited);
			assert!(ranked.iter().any(|c| c.target == target_ch));
		}
		// Unread mention channel carries unread + mention count metadata.
		if let Some(ch) = state
			.channels
			.iter_mut()
			.find(|c| c.kind == 0 && Some(c.id) != state.selected)
		{
			ch.last_message = Some(Id(999_999));
			let ch_id = ch.id;
			state.apply(client_core::Envelope {
				generation: state.generation,
				event: client_core::Event::ReadState(client_core::read_state::Event::Snapshot {
					partial: false,
					entries: Some(vec![(ch_id, Some(Id(1)), 3)]),
					version: Some(9),
				}),
			});
			let ranked = candidates(&state, "");
			let mention_row = ranked
				.iter()
				.find(|c| c.target == Target::Channel(ch_id))
				.unwrap();
			assert!(mention_row.unread);
			assert_eq!(mention_row.mentions, 3);
		}
	}
}
