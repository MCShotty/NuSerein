//! Offline component timings; no window, GPU, network or account access.
//! Build with `cargo test --release --locked -p ui --test startup_memory --no-run`,
//! then run each ignored test in the produced executable with `--nocapture`.
use std::time::Instant;

fn measure(install: impl Fn(&egui::Context)) {
	for run in 0..6 {
		let ctx = egui::Context::default();
		let start = Instant::now();
		install(&ctx);
		let elapsed = start.elapsed();
		if run > 0 {
			println!("sample {run}: {:.3} ms", elapsed.as_secs_f64() * 1000.0);
		}
	}
}

#[test]
#[ignore = "release component benchmark; one warmup and five measured installations"]
fn font_install() {
	measure(ui::fonts::install);
}

#[test]
#[ignore = "release component benchmark; one warmup and five measured installations"]
fn emoji_install() {
	measure(|ctx| ui::emoji::install(ctx).unwrap());
}

#[test]
#[ignore = "release component benchmark; one warmup and five measured frame batches"]
fn settled_font_frames() {
	let ctx = egui::Context::default();
	ui::fonts::install(&ctx);
	let mut galleys = Vec::new();
	ctx.run_ui(Default::default(), |ui| {
		for row in 0..200 {
			galleys.push(ui.painter().layout_no_wrap(
				format!(
					"Synthetic row {row}: {}",
					"Text with punctuation — café. ".repeat(16)
				),
				egui::FontId::proportional(14.0),
				egui::Color32::WHITE,
			));
		}
	})
	.drop_without_applying_deltas();
	for run in 0..6 {
		let start = Instant::now();
		for _ in 0..2_000 {
			ctx.run_ui(Default::default(), |ui| {
				for (row, galley) in galleys.iter().enumerate() {
					ui.painter().galley(
						egui::pos2(0.0, row as f32),
						galley.clone(),
						egui::Color32::WHITE,
					);
				}
			})
			.drop_without_applying_deltas();
		}
		if run > 0 {
			println!(
				"settled_font_frames sample {run}: {:.3} ms",
				start.elapsed().as_secs_f64() * 1000.0
			);
		}
	}
}

#[test]
#[ignore = "release component benchmark; one warmup and five measured icon atlas installs"]
fn icons_install() {
	measure(ui::icons::install);
}

#[test]
#[ignore = "release component benchmark; one warmup and five measured first-frame font layouts"]
fn first_frame_fonts() {
	for run in 0..6 {
		let ctx = egui::Context::default();
		let start = Instant::now();
		ui::fonts::install(&ctx);
		ui::design::apply(&ctx);
		ctx.run_ui(Default::default(), |ui| {
			ui.heading("Welcome back to NuSerein");
			ui.label("Connecting to Discord…");
			ui.monospace("12:34:56");
		})
		.drop_without_applying_deltas();
		let elapsed = start.elapsed();
		if run > 0 {
			println!(
				"first_frame_fonts sample {run}: {:.3} ms",
				elapsed.as_secs_f64() * 1000.0
			);
		}
	}
}

#[test]
#[ignore = "release component benchmark; one warmup and five cold thread Fluent catalog parses"]
fn i18n_cold_load() {
	for run in 0..6 {
		let elapsed = std::thread::spawn(|| {
			let start = Instant::now();
			let text = ui::i18n::Language::English.text("app-menu-quit");
			assert!(!text.is_empty());
			start.elapsed()
		})
		.join()
		.unwrap();
		if run > 0 {
			println!(
				"i18n_cold_load sample {run}: {:.3} ms",
				elapsed.as_secs_f64() * 1000.0
			);
		}
	}
}

#[test]
#[ignore = "release component benchmark; one warmup and five UI-thread installs after background predecode"]
fn icons_install_predecoded() {
	for run in 0..6 {
		let predecoded = ui::icons::predecode();
		let ctx = egui::Context::default();
		let start = Instant::now();
		ui::icons::install_predecoded(&ctx, predecoded);
		let elapsed = start.elapsed();
		if run > 0 {
			println!(
				"icons_install_predecoded sample {run}: {:.3} ms",
				elapsed.as_secs_f64() * 1000.0
			);
		}
	}
}

#[test]
#[ignore = "release component benchmark; one warmup and five UI-thread first lookups after background preload"]
fn i18n_preloaded_load() {
	for run in 0..6 {
		ui::i18n::preload(ui::i18n::Language::English);
		let elapsed = std::thread::spawn(|| {
			let start = Instant::now();
			let text = ui::i18n::Language::English.text("app-menu-quit");
			assert!(!text.is_empty());
			start.elapsed()
		})
		.join()
		.unwrap();
		if run > 0 {
			println!(
				"i18n_preloaded_load sample {run}: {:.3} ms",
				elapsed.as_secs_f64() * 1000.0
			);
		}
	}
}
