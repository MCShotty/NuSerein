//! Transient notices: one outcome, stated once, that then leaves on its own.
//!
//! A status line has no natural end, so a failed action strands its text in the chrome
//! until something unrelated overwrites it. Every toast here carries a deadline instead,
//! which is the whole point of the type: nothing pushed can outlive it. Hovering holds
//! the deadline open so a notice cannot expire out from under someone reading it.
//!
//! Colours, icons and severities come from [`crate::design`], so a toast and an inline
//! [`crate::design::notice`] read as the same message in two places.
use crate::{design, icons};
use egui::{Align2, RichText, Stroke};

/// How long a toast rests on screen once drawn. Problems outlast pleasantries.
fn lifetime(level: design::Level) -> f64 {
	match level {
		design::Level::Info | design::Level::Success => 4.0,
		design::Level::Warning => 6.0,
		design::Level::Error => 7.5,
	}
}
/// Trailing fade, counted inside the lifetime.
const FADE: f64 = 0.45;
/// Older notices are dropped past this. A stack of toasts is just a status line again.
const MAX: usize = 3;
const MAX_TEXT_BYTES: usize = 2048;
const WIDTH: f32 = 360.0;
const GAP: f32 = 8.0;

struct Toast {
	id: u64,
	level: design::Level,
	text: String,
	/// Deadline, set on the first frame this toast is actually drawn so one pushed while
	/// another view is up does not expire unseen.
	deadline: Option<f64>,
}

#[derive(Default)]
pub struct Toasts {
	items: Vec<Toast>,
	next_id: u64,
}

impl Toasts {
	/// States `text` briefly. Repeating a notice that is still on screen restarts its
	/// deadline rather than stacking a copy, so a repeated failure reads as one event.
	pub fn push(&mut self, level: design::Level, text: impl Into<String>) {
		let mut text = text.into();
		if text.len() > MAX_TEXT_BYTES {
			text.truncate(text.floor_char_boundary(MAX_TEXT_BYTES - '…'.len_utf8()));
			text.push('…');
		}
		if text.capacity() > MAX_TEXT_BYTES {
			text = text.into_boxed_str().into_string();
		}
		if let Some(shown) = self
			.items
			.iter_mut()
			.find(|toast| toast.level == level && toast.text == text)
		{
			shown.deadline = None;
			return;
		}
		self.items.push(Toast {
			id: self.next_id,
			level,
			text,
			deadline: None,
		});
		self.next_id += 1;
		if self.items.len() > MAX {
			self.items.remove(0);
		}
	}
	/// Subtle confirmation for silent clipboard copy actions (e.g. context-menu link/ID copies).
	pub fn push_copied(&mut self, label: impl Into<String>) {
		let label = label.into();
		self.push(
			design::Level::Info,
			if label.is_empty() {
				"Copied".to_owned()
			} else {
				label
			},
		);
	}
	/// Draws the live toasts stacked under the window chrome. `top` is the inset that
	/// clears whatever the caller draws above them.
	pub fn show(&mut self, ctx: &egui::Context, top: f32) {
		if self.items.is_empty() {
			return;
		}
		let now = ctx.input(|input| input.time);
		let colors = design::palette_for(ctx);
		let shadow = ctx.style_of(ctx.theme()).visuals.window_shadow;
		let mut offset = top;
		let width = WIDTH.min((ctx.content_rect().width() - 44.0).max(1.0));
		let fade = if ctx.style_of(ctx.theme()).animation_time > 0.0 {
			FADE
		} else {
			0.0
		};
		for toast in &mut self.items {
			let deadline = *toast.deadline.get_or_insert(now + lifetime(toast.level));
			let remaining = deadline - now;
			if remaining <= 0.0 {
				continue;
			}
			let (tint, icon) = match toast.level {
				design::Level::Info => (colors.accent, icons::Icon::Info),
				design::Level::Success => (colors.positive, icons::Icon::Check),
				design::Level::Warning => (colors.warning, icons::Icon::ShieldWarning),
				design::Level::Error => (colors.danger, icons::Icon::ErrorCircle),
			};
			let mut dismissed = false;
			let response = egui::Area::new(egui::Id::unique(("toast", toast.id)))
				.anchor(Align2::CENTER_TOP, egui::vec2(0.0, offset))
				.order(egui::Order::Foreground)
				.show(ctx, |ui| {
					if fade > 0.0 {
						ui.set_opacity((remaining / fade).clamp(0.0, 1.0) as f32);
					}
					egui::Frame::new()
						.fill(colors.raised.to_opaque())
						.stroke(Stroke::new(1.0, colors.border))
						.corner_radius(design::RADIUS_OVERLAY)
						.shadow(shadow)
						.inner_margin(egui::Margin::symmetric(12, 8))
						.show(ui, |ui| {
							ui.set_width(width);
							ui.horizontal_top(|ui| {
								ui.spacing_mut().item_spacing.x = 9.0;
								let (rect, _) = ui.allocate_exact_size(
									egui::Vec2::splat(16.0),
									egui::Sense::hover(),
								);
								icons::paint(ui.painter(), icon, rect, tint);
								let text_width = (ui.available_width() - 22.0 - 9.0).max(1.0);
								ui.allocate_ui_with_layout(
									egui::vec2(text_width, 0.0),
									egui::Layout::top_down(egui::Align::Min),
									|ui| {
										ui.set_width(text_width);
										ui.add(
											egui::Label::new(
												RichText::new(&toast.text)
													.size(design::FONT_BODY)
													.color(colors.text),
											)
											.wrap(),
										);
									},
								);
								dismissed |= icons::button_with_radius(
									ui,
									icons::Icon::Close,
									22.0,
									design::RADIUS_MICRO,
									&crate::i18n::translate("toasts-show-dismiss"),
								)
								.clicked();
							});
						});
				})
				.response;
			offset += response.rect.height() + GAP;
			// Reading is not a race: rest the pointer on a toast and it waits.
			if dismissed {
				toast.deadline = Some(now);
			} else if response.contains_pointer() {
				toast.deadline = Some(now + lifetime(toast.level));
			}
		}
		self.items
			.retain(|toast| toast.deadline.is_none_or(|deadline| deadline > now));
		// A resting toast is a still image, so sleep until the soonest fade begins and
		// only then drive frames; repainting for the whole lifetime burns a CPU core to
		// redraw the same pixels. Hovering pushes its deadline out and reschedules here.
		let fade_in = self
			.items
			.iter()
			.filter_map(|toast| toast.deadline)
			.map(|deadline| deadline - fade - now)
			.fold(f64::INFINITY, f64::min);
		if fade_in <= 0.0 {
			ctx.request_repaint();
		} else if fade_in.is_finite() {
			ctx.request_repaint_after(std::time::Duration::from_secs_f64(fade_in));
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn long_notices_stay_valid_utf8_and_repeats_reuse_a_slot() {
		let mut notices = Toasts::default();
		let text = "界".repeat(MAX_TEXT_BYTES);
		notices.push(design::Level::Warning, &text);
		notices.push(design::Level::Warning, &text);
		assert_eq!(notices.items.len(), 1);
		let retained = &notices.items[0].text;
		assert!(retained.ends_with('…') && retained.len() <= MAX_TEXT_BYTES);
		assert!(retained.capacity() <= MAX_TEXT_BYTES);
	}

	#[test]
	fn multiline_toast_top_aligns_and_shrinks_back_to_single_line() {
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0));
		let mut toasts = Toasts::default();
		toasts.push(
			design::Level::Error,
			"A long failure message that wraps across multiple lines inside the notification toast surface to confirm layout bounds.",
		);
		let multi_id = egui::Id::unique(("toast", 0u64));
		for _ in 0..3 {
			ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(screen),
					time: Some(0.0),
					..Default::default()
				},
				|ui| toasts.show(ui.ctx(), 24.0),
			)
			.drop_without_applying_deltas();
		}
		let multi_rect = ctx.memory(|m| m.area_rect(multi_id)).unwrap();
		assert!(multi_rect.height() > 50.0 && multi_rect.height() < 160.0);

		let mut short = Toasts::default();
		short.push_copied("Copied link");
		let short_id = egui::Id::unique(("toast", 0u64));
		for _ in 0..3 {
			ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(screen),
					time: Some(1.0),
					..Default::default()
				},
				|ui| short.show(ui.ctx(), 24.0),
			)
			.drop_without_applying_deltas();
		}
		let short_rect = ctx.memory(|m| m.area_rect(short_id)).unwrap();
		assert!(
			short_rect.height() < multi_rect.height() - 12.0,
			"short={short_rect:?} multi={multi_rect:?}"
		);
	}
}
