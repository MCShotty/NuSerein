use super::*;

fn attachment(video: bool) -> Attachment {
	Attachment {
		id: Id(42),
		filename: if video { "clip.mp4" } else { "picture.png" }.into(),
		content_type: Some(if video { "video/mp4" } else { "image/png" }.into()),
		description: None,
		size: 512,
		spoiler: false,
		duration_ms: None,
		waveform: Vec::new(),
		media: model::EmbedMedia {
			width: 640,
			height: 360,
			..Default::default()
		},
	}
}

fn select_media_menu(
	attachment: &Attachment,
	in_viewer: bool,
	demo: bool,
	mut download: DownloadUi,
	label: &str,
	control: Option<(crate::video::VideoState, egui::Pos2)>,
	keyboard: bool,
) -> DownloadUi {
	let ctx = egui::Context::default();
	let mut message = test_support::message(1, Id(2));
	message.attachments.push(attachment.clone());
	let mut images = Avatars::default();
	let mut viewing = None;
	let mut opening = None;
	let mut video = crate::video::VideoUi::default();
	if let Some((state, _)) = control {
		video.active = Some((message.channel, message.id, attachment.clone()));
		video.state = state;
		video.duration = 12.0;
	}
	let mut audio = crate::audio::AudioUi::default();
	let mut frame = |events| {
		ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(1000.0, 700.0),
				)),
				events,
				..Default::default()
			},
			|ui| {
				crate::message_menu::set_owner(
					ui.ctx(),
					crate::message_menu::Owner {
						generation: 0,
						channel: message.channel,
						message: message.id,
					},
				);
				if in_viewer {
					assert_eq!(
						viewer(
							ui,
							&message.attachments,
							attachment.id,
							&mut images,
							&mut download,
							&mut opening,
							demo
						),
						Some(attachment.id)
					);
				} else {
					show(
						ui,
						&message,
						&mut images,
						&mut viewing,
						&mut opening,
						&mut download,
						&mut audio,
						&mut video,
						demo,
						&mut crate::select::Surface::new(ui, "attachment-test"),
						crate::design::MessageCardSurface::Conversation,
					);
				}
			},
		)
	};
	frame(vec![]).drop_without_applying_deltas();
	frame(vec![]).drop_without_applying_deltas();
	let pos = if let Some((_, pos)) = control {
		pos
	} else if in_viewer {
		egui::pos2(500.0, 350.0)
	} else {
		egui::pos2(80.0, 80.0)
	};
	frame(vec![egui::Event::PointerMoved(pos)]).drop_without_applying_deltas();
	if keyboard {
		for (key, modifiers) in [
			(egui::Key::Tab, egui::Modifiers::NONE),
			(egui::Key::F10, egui::Modifiers::SHIFT),
		] {
			frame(vec![egui::Event::Key {
				key,
				physical_key: None,
				pressed: true,
				repeat: false,
				modifiers,
			}])
			.drop_without_applying_deltas();
		}
	} else {
		for pressed in [true, false] {
			frame(vec![
				egui::Event::PointerMoved(pos),
				egui::Event::PointerButton {
					pos,
					button: egui::PointerButton::Secondary,
					pressed,
					modifiers: egui::Modifiers::NONE,
				},
			])
			.drop_without_applying_deltas();
		}
	}
	let output = frame(vec![]);
	let target = output.shapes.iter().find_map(|shape| match &shape.shape {
		egui::Shape::Text(text) if text.galley.job.text == label => {
			Some(text.pos + text.galley.rect.center().to_vec2())
		}
		_ => None,
	});
	output.drop_without_applying_deltas();
	let target = target.unwrap_or_else(|| panic!("right-click menu is missing {label}"));
	let mut copied_owner = false;
	for pressed in [true, false] {
		let output = frame(vec![
			egui::Event::PointerMoved(target),
			egui::Event::PointerButton {
				pos: target,
				button: egui::PointerButton::Primary,
				pressed,
				modifiers: egui::Modifiers::NONE,
			},
		]);
		copied_owner |=
			output.platform_output.commands.iter().any(
				|command| matches!(command, egui::OutputCommand::CopyText(text) if text == "1"),
			);
		output.drop_without_applying_deltas();
	}
	if label == "Copy Message ID" {
		assert!(
			copied_owner,
			"media must copy its message ID, not attachment 42"
		);
	}
	assert!(viewing.is_none() && opening.is_none());
	assert!(
		video.command.is_none(),
		"context click triggered {} at {control:?}",
		match &video.command {
			Some(crate::video::VideoCommand::Seek(_)) => "seek",
			Some(crate::video::VideoCommand::Volume(_)) => "volume",
			Some(crate::video::VideoCommand::Speed(_)) => "speed",
			Some(crate::video::VideoCommand::Loop(_)) => "loop",
			Some(crate::video::VideoCommand::Pause(_)) => "pause",
			Some(crate::video::VideoCommand::Play(..)) => "play",
			Some(crate::video::VideoCommand::Stop) => "stop",
			None => "no command",
		}
	);
	assert!(audio.command.is_none());
	assert!(images.take_requests().is_empty());
	download
}

#[test]
fn image_menus_copy_the_owning_message_id_in_the_card_and_viewer() {
	for viewer in [false, true] {
		select_media_menu(
			&attachment(false),
			viewer,
			false,
			DownloadUi::default(),
			"Copy Message ID",
			None,
			false,
		);
	}
}

#[test]
fn image_video_and_viewer_context_menus_copy_or_save_the_attachment() {
	for (video, in_viewer) in [(false, false), (true, false), (false, true)] {
		let attachment = attachment(video);
		for copy in [true, false] {
			let label = if copy {
				if video {
					"Copy video".to_owned()
				} else {
					"Copy Image".to_owned()
				}
			} else {
				if video {
					"Save video as…".to_owned()
				} else {
					"Save Image".to_owned()
				}
			};
			let download = select_media_menu(
				&attachment,
				in_viewer,
				false,
				DownloadUi::default(),
				&label,
				None,
				false,
			);
			assert_eq!(download.copy_request.as_ref(), copy.then_some(&attachment));
			assert_eq!(download.request.as_ref(), (!copy).then_some(&attachment));
		}
	}
}

#[test]
fn media_context_menus_disable_transfers_in_demo_and_while_busy() {
	for (video, in_viewer) in [(false, false), (true, false), (false, true)] {
		let attachment = attachment(video);
		let mut previous = attachment.clone();
		previous.id = Id(99);
		for mode in 0..5 {
			for label in [
				if video {
					"Copy video".to_owned()
				} else {
					"Copy Image".to_owned()
				},
				if video {
					"Save video as…".to_owned()
				} else {
					"Save Image".to_owned()
				},
			] {
				let request = (mode == 2).then(|| previous.clone());
				let copy_request = (mode == 3).then(|| previous.clone());
				let embed_request = (mode == 4).then(|| (previous.media.clone(), true));
				let download = select_media_menu(
					&attachment,
					in_viewer,
					mode == 0,
					DownloadUi {
						active: mode == 1,
						request: request.clone(),
						copy_request: copy_request.clone(),
						embed_request: embed_request.clone(),
						..Default::default()
					},
					&label,
					None,
					false,
				);
				assert_eq!(download.request, request);
				assert_eq!(download.copy_request, copy_request);
				assert_eq!(download.embed_request, embed_request);
			}
		}
	}
}

#[test]
fn media_menus_open_from_keyboard() {
	for video in [false, true] {
		let attachment = attachment(video);
		let label = if video { "Copy video" } else { "Copy Image" };
		let download = select_media_menu(
			&attachment,
			false,
			false,
			DownloadUi::default(),
			label,
			None,
			true,
		);
		assert_eq!(download.copy_request, Some(attachment));
	}
}

#[test]
fn media_menus_open_from_active_video_controls() {
	let attachment = attachment(true);
	for state in [
		crate::video::VideoState::Playing,
		crate::video::VideoState::Paused,
	] {
		for pos in [
			egui::pos2(200.0, 193.0),
			egui::pos2(21.0, 213.0),
			egui::pos2(375.0, 213.0),
		] {
			let download = select_media_menu(
				&attachment,
				false,
				false,
				DownloadUi::default(),
				"Copy video",
				Some((state, pos)),
				false,
			);
			assert_eq!(download.copy_request.as_ref(), Some(&attachment));
		}
	}
}

#[test]
fn video_controls_still_handle_primary_clicks() {
	use crate::video::{VideoCommand, VideoState, VideoUi};
	let attachment = attachment(true);
	let message = test_support::message(1, Id(2));
	for state in [VideoState::Playing, VideoState::Paused] {
		for (control, pos) in [
			egui::pos2(200.0, 264.0),
			egui::pos2(21.0, 286.0),
			egui::pos2(480.0, 286.0),
		]
		.into_iter()
		.enumerate()
		{
			let ctx = egui::Context::default();
			let mut video = VideoUi::default();
			video.active = Some((message.channel, message.id, attachment.clone()));
			video.state = state;
			video.duration = 12.0;
			let mut download = DownloadUi::default();
			let mut opening = None;
			let mut frame = |events| {
				ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(1000.0, 700.0),
						)),
						events,
						..Default::default()
					},
					|ui| {
						let response = video.show(
							ui,
							&message,
							&attachment,
							&mut download,
							&mut opening,
							false,
						);
						media_context_menu(
							&response,
							&attachment,
							&mut download,
							&mut opening,
							false,
						);
					},
				)
				.drop_without_applying_deltas();
			};
			frame(vec![]);
			frame(vec![egui::Event::PointerMoved(pos)]);
			frame(vec![]);
			for pressed in [true, false] {
				frame(vec![egui::Event::PointerButton {
					pos,
					button: egui::PointerButton::Primary,
					pressed,
					modifiers: egui::Modifiers::NONE,
				}]);
			}
			match (control, video.command.take()) {
				(0, Some(VideoCommand::Seek(position))) => assert!(position > 0.0),
				(1, Some(VideoCommand::Pause(pause))) => {
					assert_eq!(pause, state == VideoState::Playing)
				}
				(2, Some(VideoCommand::Volume(volume))) => assert!(volume < 1.0),
				_ => panic!("primary click did not operate video control {control}"),
			}
			assert!(download.request.is_none() && download.copy_request.is_none());
			assert!(!egui::Popup::is_any_open(&ctx));
		}
	}
}

#[test]
fn composer_upload_cards_keep_their_surface_at_every_chat_transparency() {
	let original = design::default_window_effects();
	for light in [false, true] {
		for transparency in [0, 15, 50, 100] {
			design::set_window_effects(true, transparency, 0);
			let ctx = egui::Context::default();
			ctx.set_visuals(if light {
				egui::Visuals::light()
			} else {
				egui::Visuals::dark()
			});
			let texture = ctx.load_texture(
				"synthetic-upload",
				egui::ColorImage::filled([2, 2], Color32::WHITE),
				egui::TextureOptions::default(),
			);
			for preview in [None, Some(&texture)] {
				let mut expected = None;
				let output = ctx.run_ui(Default::default(), |ui| {
					expected = Some(design::palette(ui));
					assert_eq!(
						pending_card(ui, "sample.png", 512, preview, true, None, false),
						PendingAction::None
					);
				});
				let colors = expected.unwrap();
				for (size, fill) in [
					(egui::vec2(176.0, 168.0), colors.sidebar),
					(egui::vec2(160.0, 108.0), colors.base),
				] {
					assert!(
						output.shapes.iter().any(|shape| matches!(
							&shape.shape,
							egui::Shape::Rect(rect) if rect.rect.size() == size && rect.fill == fill
						)),
						"upload surface changed with chat transparency {transparency}"
					);
				}
				output.drop_without_applying_deltas();
			}
		}
	}
	design::set_window_effects(original.0, original.1, original.2);
}

#[test]
fn staged_thumbnail_is_keyboard_activatable_but_spoilers_are_not() {
	for spoiler in [false, true] {
		let ctx = egui::Context::default();
		let texture = ctx.load_texture(
			"synthetic-staged-image",
			egui::ColorImage::filled([16, 12], Color32::WHITE),
			egui::TextureOptions::default(),
		);
		let render = |events, focus| {
			let mut result = None;
			ctx.run_ui(
				egui::RawInput {
					events,
					..Default::default()
				},
				|ui| {
					let id = ui.scope_id().with("staged-image");
					if focus {
						ui.memory_mut(|memory| memory.request_focus(id));
					}
					let action = pending_card(
						ui,
						"synthetic.png",
						512,
						Some(&texture),
						true,
						Some(spoiler),
						true,
					);
					result = Some((id, action));
				},
			)
			.drop_without_applying_deltas();
			result.unwrap()
		};
		let _ = render(vec![], false);
		let (id, action) = render(
			vec![egui::Event::Key {
				key: egui::Key::Enter,
				physical_key: None,
				pressed: true,
				repeat: false,
				modifiers: egui::Modifiers::NONE,
			}],
			true,
		);
		assert_eq!(
			action,
			if spoiler {
				PendingAction::None
			} else {
				PendingAction::OpenPreview(id)
			}
		);
	}
}

#[test]
fn unavailable_file_card_names_the_file_without_offering_a_download() {
	let ctx = egui::Context::default();
	ctx.enable_accesskit();
	let file = Attachment {
		filename: "synthetic-report.pdf".into(),
		content_type: Some("application/pdf".into()),
		..attachment(false)
	};
	let output = ctx.run_ui(Default::default(), |ui| {
		let mut select = crate::select::Surface::new(ui, "unavailable-file-test");
		let mut opening = None;
		file_card(
			ui,
			&file,
			&mut DownloadUi::default(),
			&mut opening,
			false,
			&mut select,
			design::MessageCardSurface::Opaque,
		);
	});
	let unavailable = crate::i18n::translate("attachments-media-unavailable");
	let nodes = &output
		.platform_output
		.accesskit_update
		.as_ref()
		.unwrap()
		.nodes;
	let has_text = |s: &str| {
		nodes
			.iter()
			.any(|(_, n)| n.value() == Some(s) || n.label() == Some(s))
	};
	let (named, explained, button) = (
		has_text(&file.filename),
		has_text(&unavailable),
		nodes.iter().any(|(_, n)| n.role() == egui::Role::Button),
	);
	output.drop_without_applying_deltas();
	assert!(named && explained && !button);
}

#[test]
fn search_preview_cards_keep_their_surface_while_chat_cards_use_tint() {
	let original = design::default_window_effects();
	let mut message = test_support::message(1, Id(2));
	message.attachments = vec![Attachment {
		filename: "synthetic-report.pdf".into(),
		content_type: Some("application/pdf".into()),
		..attachment(false)
	}];
	message.embeds = vec![model::Embed {
		description: Some("Synthetic preview".into()),
		..Default::default()
	}];
	for light in [false, true] {
		for transparency in [0, 15, 100] {
			design::set_window_effects(true, transparency, 0);
			let ctx = egui::Context::default();
			ctx.set_visuals(if light {
				egui::Visuals::light()
			} else {
				egui::Visuals::dark()
			});
			for card_surface in [
				design::MessageCardSurface::Opaque,
				design::MessageCardSurface::Conversation,
			] {
				for embed in [false, true] {
					let mut expected = Color32::TRANSPARENT;
					let output = ctx.run_ui(Default::default(), |ui| {
						expected = card_surface.fill(ui, design::palette(ui).raised);
						if embed {
							crate::embeds::show(
								ui,
								&message,
								&mut crate::markdown::FormatCache::default(),
								&mut Avatars::default(),
								&mut None,
								&mut None,
								&mut DownloadUi::default(),
								&mut crate::profiles::ProfileSession::default(),
								&mut crate::video::VideoUi::default(),
								&client_core::State::default(),
								card_surface,
								false,
							);
						} else {
							show(
								ui,
								&message,
								&mut Avatars::default(),
								&mut None,
								&mut None,
								&mut DownloadUi::default(),
								&mut crate::audio::AudioUi::default(),
								&mut crate::video::VideoUi::default(),
								true,
								&mut crate::select::Surface::new(ui, "preview-card-test"),
								card_surface,
							);
						}
					});
					assert!(
						output.shapes.iter().any(|shape| matches!(
							&shape.shape,
							egui::Shape::Rect(rect) if rect.corner_radius == egui::CornerRadius::same(if embed { 5 } else { 8 })
								&& rect.fill == expected
						)),
						"missing preview card surface at transparency {transparency}"
					);
					output.drop_without_applying_deltas();
				}
			}
		}
	}
	design::set_window_effects(original.0, original.1, original.2);
}

#[test]
fn text_preview_cache_enforces_entry_and_byte_limits_and_parses_markdown_and_code() {
	let mut cache = TextPreviewCache::default();
	// Truncates single entry to MAX_TEXT_PREVIEW_BYTES (64 KiB) cleanly on UTF-8 boundaries.
	let oversized = "a".repeat(MAX_TEXT_PREVIEW_BYTES + 1024);
	cache.set_ready(Id(1), "main.rs".into(), oversized, true);
	assert_eq!(cache.len(), 1);
	let entry = cache.get(Id(1)).expect("cached entry");
	match &entry.state {
		TextPreviewState::Ready {
			text,
			truncated,
			language,
			tokens,
			markdown,
		} => {
			assert_eq!(text.len(), MAX_TEXT_PREVIEW_BYTES);
			assert!(*truncated);
			assert_eq!(*language, Some(crate::highlight::Language::Rust));
			assert!(!tokens.is_empty());
			assert!(markdown.is_none());
		}
		_ => panic!("expected Ready state"),
	}
	// Markdown files parse rendered Formatted content and default to rendered mode.
	cache.set_ready(
		Id(2),
		"README.md".into(),
		"# Heading\n\n- **Bold** item\n".into(),
		false,
	);
	let md = cache.get(Id(2)).expect("markdown entry");
	assert!(md.render_markdown);
	assert!(matches!(
		&md.state,
		TextPreviewState::Ready {
			markdown: Some(_),
			..
		}
	));
	// LRU eviction keeps entry count <= MAX_TEXT_PREVIEW_ENTRIES (16) and total bytes <= 1 MiB.
	for i in 10..40_u64 {
		cache.set_ready(Id(i), format!("file_{i}.txt"), "x".repeat(48 * 1024), false);
		assert!(cache.len() <= MAX_TEXT_PREVIEW_ENTRIES);
		assert!(cache.total_bytes() <= MAX_TEXT_PREVIEW_CACHE_BYTES);
	}
	// Oldest entry evicted; newest retained.
	assert!(cache.get(Id(1)).is_none());
	assert!(cache.get(Id(39)).is_some());

	// Binary/non-text attachments are excluded from inline text previews.
	let pdf = Attachment {
		filename: "report.pdf".into(),
		content_type: Some("application/pdf".into()),
		..attachment(false)
	};
	assert!(!is_previewable_text(&pdf));
	let rs = Attachment {
		filename: "lib.rs".into(),
		content_type: Some("text/x-rust".into()),
		..attachment(false)
	};
	assert!(is_previewable_text(&rs));
}

#[test]
fn media_spoilers_stay_independent_and_bounded_at_512_entries() {
	let mut spoilers = MediaSpoilers::default();
	spoilers.reveal(Id(10), 0, 100, 42);
	assert!(spoilers.is_revealed(Id(10), 0, 100, 42));
	assert!(!spoilers.is_revealed(Id(10), 0, 101, 42));
	assert!(!spoilers.is_revealed(Id(10), 1, 0, 42));
	assert!(!spoilers.is_revealed(Id(10), 0, 100, 99));
	for i in 0..(MAX_MEDIA_SPOILERS as u64 + 64) {
		spoilers.reveal(Id(20), 0, i, 7);
	}
	assert!(!spoilers.is_revealed(Id(20), 0, 0, 7));
	assert!(spoilers.is_revealed(Id(20), 0, MAX_MEDIA_SPOILERS as u64 + 63, 7));
}

#[test]
fn received_image_renders_alt_badge_and_lightbox_shows_alt_caption() {
	let ctx = egui::Context::default();
	let mut file = attachment(false);
	file.description = Some("Synthetic lighthouse at dusk".into());
	let mut message = test_support::message(55, Id(1));
	message.attachments = vec![file.clone()];
	let mut avatars = Avatars::default();
	let mut viewing = None;
	let mut opening = None;
	let mut download = DownloadUi::default();
	let mut audio = crate::audio::AudioUi::default();
	let mut video = crate::video::VideoUi::default();
	let output = ctx.run_ui(
		egui::RawInput {
			screen_rect: Some(egui::Rect::from_min_size(
				egui::Pos2::ZERO,
				egui::vec2(600.0, 500.0),
			)),
			..Default::default()
		},
		|ui| {
			let mut select = crate::select::Surface::new(ui, "alt-badge-test");
			show(
				ui,
				&message,
				&mut avatars,
				&mut viewing,
				&mut opening,
				&mut download,
				&mut audio,
				&mut video,
				true,
				&mut select,
				design::MessageCardSurface::Conversation,
			);
		},
	);
	let mut texts = Vec::new();
	for shape in &output.shapes {
		crate::test_ui::visual_text(&shape.shape, &mut texts);
	}
	output.drop_without_applying_deltas();
	assert!(
		texts.iter().any(|(t, _)| t == "ALT"),
		"expected ALT pill on image with description: {texts:?}"
	);

	// Lightbox displays alt-text caption (run 2 passes so egui::Modal finishes sizing).
	let mut lb_texts = Vec::new();
	for _ in 0..2 {
		lb_texts.clear();
		let lightbox_out = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(900.0, 700.0),
				)),
				..Default::default()
			},
			|ui| {
				let _ = viewer(
					ui,
					std::slice::from_ref(&file),
					file.id,
					&mut avatars,
					&mut download,
					&mut opening,
					true,
				);
			},
		);
		for shape in &lightbox_out.shapes {
			crate::test_ui::visual_text(&shape.shape, &mut lb_texts);
		}
		lightbox_out.drop_without_applying_deltas();
	}
	assert!(
		lb_texts
			.iter()
			.any(|(t, _)| t.contains("Synthetic lighthouse at dusk")),
		"expected alt-text caption in lightbox: {lb_texts:?}"
	);
}
