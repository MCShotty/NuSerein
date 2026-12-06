//! Static role gradients painted on shaped glyphs, without animation or extra textures.
use egui::{Color32, FontId, Galley, Ui, text::LayoutJob};
use model::server_roles::Colors;
use std::{
	cell::RefCell,
	collections::{HashMap, hash_map::DefaultHasher},
	hash::{Hash, Hasher},
	sync::Arc,
};

const MAX_GRADIENT_GALLEYS: usize = 256;

#[derive(Clone, PartialEq, Eq, Hash)]
struct GradientKey {
	text_hash: u64,
	text_len: usize,
	font_size_bits: u32,
	font_family: egui::FontFamily,
	primary: Option<u32>,
	stops: [u32; 4],
	stops_len: u8,
	background: Color32,
	fallback: Color32,
	width_bits: u32,
	pixels_per_point_bits: u32,
	font_revision: (usize, usize, u32),
}

thread_local! {
	static GRADIENT_CACHE: RefCell<HashMap<GradientKey, Arc<Galley>>> =
		RefCell::new(HashMap::new());
}

pub(crate) fn galley(
	ui: &Ui,
	text: &str,
	font: FontId,
	colors: Option<Colors>,
	background: Color32,
	fallback: Color32,
	width: f32,
) -> Arc<Galley> {
	let (mut stops, mut len) = ([0; 3], 0);
	if let Some(colors) = colors.filter(|colors| colors.secondary.is_some() && colors.valid()) {
		for stop in [Some(colors.primary), colors.secondary, colors.tertiary]
			.into_iter()
			.flatten()
		{
			stops[len] = stop;
			len += 1;
		}
	}
	let primary = colors.map(|colors| colors.primary);
	let stops = (len >= 2).then_some(&stops[..len]);
	gradient(ui, text, font, primary, stops, background, fallback, width)
}

/// A name filled with `primary`, or with a left-to-right gradient through two or more `stops`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn gradient(
	ui: &Ui,
	text: &str,
	font: FontId,
	primary: Option<u32>,
	stops: Option<&[u32]>,
	background: Color32,
	fallback: Color32,
	width: f32,
) -> Arc<Galley> {
	let stops = stops.filter(|stops| stops.len() >= 2);
	let clamped_width = width.max(0.0);
	let cache_key = stops.filter(|stops| stops.len() <= 4).map(|stops| {
		let mut hasher = DefaultHasher::new();
		text.hash(&mut hasher);
		let mut fixed_stops = [0u32; 4];
		for (dst, &src) in fixed_stops.iter_mut().zip(stops.iter()) {
			*dst = src;
		}
		GradientKey {
			text_hash: hasher.finish(),
			text_len: text.len(),
			font_size_bits: font.size.to_bits(),
			font_family: font.family.clone(),
			primary,
			stops: fixed_stops,
			stops_len: stops.len() as u8,
			background,
			fallback,
			width_bits: clamped_width.to_bits(),
			pixels_per_point_bits: ui.ctx().pixels_per_point().to_bits(),
			font_revision: crate::fonts::revision(ui.ctx()),
		}
	});
	if let Some(key) = &cache_key
		&& let Some(cached) = GRADIENT_CACHE.with(|cache| {
			cache
				.borrow()
				.get(key)
				.filter(|galley| galley.job.text == text)
				.cloned()
		}) {
		return cached;
	}
	let primary_color = primary.map_or(fallback, |primary| {
		crate::design::role_name_color(primary, background, fallback)
	});
	let mut job = LayoutJob::simple(text.to_owned(), font, primary_color, clamped_width);
	job.wrap = egui::text::TextWrapping::truncate_at_width(clamped_width);
	let mut galley = ui.painter().layout_job(job);
	let Some(stops) = stops else {
		return galley;
	};
	// Leave the font cache untouched; shaping, elision and accessibility retain the original text.
	let galley_mut = Arc::make_mut(&mut galley);
	let bounds = galley_mut.mesh_bounds;
	for placed in &mut galley_mut.rows {
		let row = Arc::make_mut(&mut placed.row);
		for glyph in &row.glyphs {
			if glyph.is_color || glyph.uv_rect.is_nothing() {
				continue;
			}
			let start = glyph.first_vertex as usize;
			let vertices = &mut row.visuals.mesh.vertices[start..start + 4];
			for index in 0..vertices.len() {
				let x = vertices[index].pos.x;
				// A glyph's top/bottom vertices share x; reuse their exact adjusted color.
				let color = vertices[..index]
					.iter()
					.find(|vertex| vertex.pos.x == x)
					.map(|vertex| vertex.color)
					.unwrap_or_else(|| {
						let at = ((placed.pos.x + x - bounds.left()) / bounds.width().max(1.0))
							.clamp(0.0, 1.0);
						crate::design::role_name_color(interpolate(stops, at), background, fallback)
					});
				vertices[index].color = color;
			}
		}
	}
	if let Some(key) = cache_key {
		GRADIENT_CACHE.with(|cache| {
			let mut cache = cache.borrow_mut();
			if cache.len() >= MAX_GRADIENT_GALLEYS {
				cache.clear();
			}
			cache.insert(key, Arc::clone(&galley));
		});
	}
	galley
}

/// Evenly spaced `stops`; `at` runs from 0 at the first to 1 at the last.
fn interpolate(stops: &[u32], at: f32) -> u32 {
	let span = at.clamp(0.0, 1.0) * (stops.len() - 1) as f32;
	let segment = (span as usize).min(stops.len() - 2);
	let (from, to, at) = (stops[segment], stops[segment + 1], span - segment as f32);
	let channel = |shift: u32| {
		let a = ((from >> shift) & 255) as f32;
		let b = ((to >> shift) & 255) as f32;
		(a + (b - a) * at).round() as u32
	};
	(channel(16) << 16) | (channel(8) << 8) | channel(0)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn gradient_stops_and_holographic_midpoint() {
		let two = [0xff0000, 0x0000ff];
		assert_eq!(interpolate(&two, 0.0), 0xff0000);
		assert_eq!(interpolate(&two, 0.5), 0x800080);
		assert_eq!(interpolate(&two, 1.0), 0x0000ff);
		let three = [0xff0000, 0x0000ff, 0x00ff00];
		assert_eq!(interpolate(&three, 0.5), 0x0000ff);
		assert_eq!(interpolate(&three, 1.0), 0x00ff00);
		let four = [0xff0000, 0x0000ff, 0x00ff00, 0xffffff];
		assert_eq!(interpolate(&four, 2.0 / 3.0), 0x00ff00);
		assert_eq!(interpolate(&four, 1.0), 0xffffff);
	}

	#[test]
	fn gradient_preserves_layout_and_cached_solid_galley() {
		let ctx = egui::Context::default();
		ctx.run_ui(Default::default(), |ui| {
			for text in ["W", "", "Long synthetic username e\u{301} مرحبا", "👨‍👩‍👧"]
			{
				let colors = Colors {
					primary: 0xe78284,
					secondary: Some(0x89b4fa),
					tertiary: None,
				};
				let make = |colors| {
					galley(
						ui,
						text,
						FontId::proportional(15.0),
						colors,
						Color32::BLACK,
						Color32::WHITE,
						100.0,
					)
				};
				let solid = make(Some(Colors {
					primary: colors.primary,
					..Default::default()
				}));
				let gradient = make(Some(colors));
				assert_eq!(solid.rect, gradient.rect);
				assert_eq!(solid.elided, gradient.elided);
				assert_eq!(solid.job.text, gradient.job.text);
				assert_eq!(
					solid,
					make(Some(Colors {
						primary: colors.primary,
						..Default::default()
					}))
				);
				if text == "W" {
					let vertices = &gradient.rows[0].visuals.mesh.vertices;
					assert!(
						vertices
							.windows(2)
							.any(|pair| pair[0].color != pair[1].color)
					);
				}
			}
		})
		.drop_without_applying_deltas();
	}

	#[test]
	fn gradient_vertices_keep_contrast_in_light_and_dark_modes() {
		let ctx = egui::Context::default();
		for (background, fallback) in [
			(Color32::WHITE, Color32::BLACK),
			(Color32::BLACK, Color32::WHITE),
		] {
			ctx.run_ui(Default::default(), |ui| {
				let text = galley(
					ui,
					"Synthetic gradient role",
					FontId::proportional(15.0),
					Some(Colors {
						primary: 0xff0000,
						secondary: Some(0x00ff00),
						tertiary: Some(0x0000ff),
					}),
					background,
					fallback,
					240.0,
				);
				for row in &text.rows {
					for vertex in &row.visuals.mesh.vertices {
						let a = crate::design::luminance(vertex.color) + 0.05;
						let b = crate::design::luminance(background) + 0.05;
						assert!(a.max(b) / a.min(b) >= 4.5);
					}
				}
			})
			.drop_without_applying_deltas();
		}
	}

	#[test]
	fn gradient_reuses_cached_galley_across_frames() {
		let ctx = egui::Context::default();
		let colors = Colors {
			primary: 0xe78284,
			secondary: Some(0x89b4fa),
			tertiary: None,
		};
		ctx.run_ui(Default::default(), |ui| {
			let first = galley(
				ui,
				"Cached Gradient Name",
				FontId::proportional(14.0),
				Some(colors),
				Color32::BLACK,
				Color32::WHITE,
				180.0,
			);
			let second = galley(
				ui,
				"Cached Gradient Name",
				FontId::proportional(14.0),
				Some(colors),
				Color32::BLACK,
				Color32::WHITE,
				180.0,
			);
			assert!(
				Arc::ptr_eq(&first, &second),
				"repeated gradient calls with identical inputs must reuse the cached Arc<Galley>"
			);
		})
		.drop_without_applying_deltas();
	}
}
