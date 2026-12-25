//! Native embed cards. External links share the timeline's explicit confirmation.
use crate::{
	attachments::{DownloadUi, embed_context_menu},
	avatars::{Avatars, Surface},
	design::LazyHover,
	markdown::{FormatCache, external_url},
};
use egui::RichText;
use model::{Embed, Gif, Message};
use std::hash::{DefaultHasher, Hash, Hasher};

/// Actions emitted by rendered embed cards on a frame.
#[derive(Default)]
pub struct EmbedActions {
	pub gif_favorite: Option<Gif>,
	pub suppress_embeds: bool,
}

fn normalized_link_key(raw: &str) -> Option<String> {
	let url = crate::markdown::external_target(raw)?;
	let host = url.host_str()?.to_ascii_lowercase();
	let path = url.path().trim_end_matches('/');
	Some(format!("{}://{host}{path}", url.scheme()))
}

fn text_has_real_spoilers(text: &str) -> bool {
	text.contains("||") && crate::markdown::Formatted::parse(text).spoilers
}

pub fn has_spoilers(message: &Message) -> bool {
	has_media_spoilers(message) || text_has_real_spoilers(&message.content)
}

fn embed_text_has_spoilers(e: &Embed) -> bool {
	[&e.title, &e.description]
		.into_iter()
		.flatten()
		.any(|s| text_has_real_spoilers(s))
		|| e.fields
			.iter()
			.any(|f| text_has_real_spoilers(&f.name) || text_has_real_spoilers(&f.value))
		|| [&e.author, &e.provider]
			.into_iter()
			.flatten()
			.any(|a| text_has_real_spoilers(&a.name))
		|| e.footer
			.as_ref()
			.is_some_and(|f| text_has_real_spoilers(&f.text))
}

struct MessageSpoilerLinks {
	all_spoilered: bool,
	hidden_keys: Vec<String>,
}

impl MessageSpoilerLinks {
	fn from_formatted(parsed: &crate::markdown::Formatted) -> Self {
		let spoilered_links = parsed.spoilered_links();
		if spoilered_links.is_empty() {
			return Self {
				all_spoilered: false,
				hidden_keys: Vec::new(),
			};
		}
		let all_spoilered = !parsed.links.is_empty() && spoilered_links.len() >= parsed.links.len();
		let hidden_keys = spoilered_links
			.iter()
			.filter_map(|url| normalized_link_key(url))
			.collect();
		Self {
			all_spoilered,
			hidden_keys,
		}
	}

	fn from_message(message: &Message) -> Self {
		if !message.content.contains("||") {
			return Self {
				all_spoilered: false,
				hidden_keys: Vec::new(),
			};
		}
		let parsed = crate::markdown::Formatted::parse(&message.content);
		Self::from_formatted(&parsed)
	}

	fn from_message_cached(message: &Message, cache: &mut FormatCache) -> Self {
		if !message.content.contains("||") {
			return Self {
				all_spoilered: false,
				hidden_keys: Vec::new(),
			};
		}
		let parsed = cache.get(message.id, &message.content);
		Self::from_formatted(parsed)
	}

	fn matches_embed(&self, embed: &Embed) -> bool {
		if self.all_spoilered {
			return true;
		}
		if self.hidden_keys.is_empty() {
			return false;
		}
		[
			embed.url.as_deref(),
			embed.image.as_ref().and_then(|m| m.url.as_deref()),
			embed.image.as_ref().and_then(|m| m.proxy_url.as_deref()),
			embed.thumbnail.as_ref().and_then(|m| m.url.as_deref()),
			embed
				.thumbnail
				.as_ref()
				.and_then(|m| m.proxy_url.as_deref()),
			embed.video.as_ref().and_then(|m| m.url.as_deref()),
			embed.video.as_ref().and_then(|m| m.proxy_url.as_deref()),
		]
		.into_iter()
		.flatten()
		.filter_map(normalized_link_key)
		.any(|key| self.hidden_keys.iter().any(|hidden| hidden == &key))
	}
}

pub(crate) fn embed_group_index(embeds: &[Embed], target: usize) -> usize {
	let mut index = 0;
	while index < embeds.len() {
		let count = gallery_len(&embeds[index..]).max(1);
		if target < index + count {
			return index;
		}
		index += count;
	}
	target
}

pub(crate) fn embed_is_spoiler_at(message: &Message, target: usize) -> bool {
	if message.embeds_suppressed || target >= message.embeds.len() {
		return false;
	}
	let start = embed_group_index(&message.embeds, target);
	let count = gallery_len(&message.embeds[start..]).max(1);
	let links = MessageSpoilerLinks::from_message(message);
	message.embeds[start..start + count]
		.iter()
		.any(|embed| links.matches_embed(embed) || embed_text_has_spoilers(embed))
}

pub fn has_media_spoilers(message: &Message) -> bool {
	let attachment_spoiler = message.attachments.iter().any(|a| {
		a.spoiler
			|| a.filename.starts_with("SPOILER_")
			|| a.description.as_deref().is_some_and(text_has_real_spoilers)
	});
	if attachment_spoiler {
		return true;
	}
	if message.embeds_suppressed || message.embeds.is_empty() {
		return false;
	}
	let links = MessageSpoilerLinks::from_message(message);
	message
		.embeds
		.iter()
		.any(|e| links.matches_embed(e) || embed_text_has_spoilers(e))
}

fn link(
	ui: &mut egui::Ui,
	label: &str,
	url: Option<&str>,
	opening: &mut Option<String>,
	strong: bool,
) {
	let target = url.and_then(external_url);
	let mut text = if strong {
		crate::design::semibold(ui, label, 14.0)
	} else {
		RichText::new(label)
	};
	if target.is_some() {
		text = text.color(ui.visuals().hyperlink_color);
	}
	let response = ui.add(egui::Label::new(text).wrap().sense(if target.is_some() {
		egui::Sense::click()
	} else {
		egui::Sense::hover()
	}));
	if let Some(target) = target {
		crate::message_menu::register_hit(
			&response,
			crate::message_menu::Target::Link(target.clone()),
		);
		if response.has_focus() {
			crate::design::focus_outline(ui, &response, 3);
		}
		response
			.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, ui.is_enabled(), label));
		if response
			.on_hover_cursor(egui::CursorIcon::PointingHand)
			.on_hover_text(&target)
			.clicked()
		{
			*opening = Some(target);
		}
	}
}

/// A source action is needed only when the card and message have no existing source link.
fn source_fallback(
	message: &Message,
	embed: &Embed,
	cache: &mut FormatCache,
	message_links_shown: bool,
) -> Option<String> {
	let inline = inline_image(embed).is_some();
	if (inline && !message_links_shown)
		|| (!inline
			&& embed
				.title
				.as_deref()
				.is_some_and(|title| !title.trim().is_empty()))
		|| web_video(embed)
		|| embed.kind == "gifv"
	{
		return None;
	}
	let url = embed.url.as_deref().and_then(external_url)?;
	let url_key = normalized_link_key(&url);
	if (message_links_shown
		&& cache
			.get(message.id, &message.content)
			.links
			.iter()
			.any(|link| {
				link == &url || (url_key.is_some() && normalized_link_key(link) == url_key)
			})) || (!inline
		&& [&embed.author, &embed.provider]
			.into_iter()
			.flatten()
			.any(|author| {
				!author.name.trim().is_empty()
					&& author.url.as_deref().and_then(external_url).as_ref() == Some(&url)
			})) {
		return None;
	}
	Some(url)
}

#[allow(clippy::too_many_arguments)]
fn text(
	ui: &mut egui::Ui,
	message: &Message,
	part: (u16, &str),
	cache: &mut FormatCache,
	opening: &mut Option<String>,
	channel_reference: &mut Option<model::Id>,
	profile: &mut crate::profiles::ProfileSession,
	card_surface: crate::design::MessageCardSurface,
	media: (
		&mut Avatars,
		&client_core::State,
		&crate::mentions::MentionSource<'_>,
	),
) {
	let (images, state, source) = media;
	let formatted = cache.get_part(message.id, part.0, part.1);
	// Callers gate spoiler-bearing embeds behind "Reveal spoiler media"; once the card is
	// rendered, its inline spoilers are already revealed rather than requiring a second click.
	let mut revealed = u32::MAX;
	let mut surface = crate::select::Surface::new(ui, ("embed-text", message.id, part.0));
	formatted.show_references(
		ui,
		opening,
		&message.mentions,
		Some(source),
		profile,
		(
			&state.channels,
			channel_reference,
			&state.guilds,
			crate::mentions::known_roles(state, message.channel),
		),
		(images, state.demo, &mut revealed),
		&mut surface,
		card_surface,
	);
	surface.finish(ui);
	if formatted.limited {
		ui.small(crate::i18n::translate("embeds-text-text-display-limited"));
	}
}

#[allow(clippy::too_many_arguments)]
fn heading(
	ui: &mut egui::Ui,
	message: &Message,
	part: (u16, &str),
	url: Option<&str>,
	cache: &mut FormatCache,
	opening: &mut Option<String>,
	channel_reference: &mut Option<model::Id>,
	profile: &mut crate::profiles::ProfileSession,
	card_surface: crate::design::MessageCardSurface,
	media: (
		&mut Avatars,
		&client_core::State,
		&crate::mentions::MentionSource<'_>,
	),
) {
	let (images, state, source) = media;
	let target = url.and_then(external_url);
	let formatted = cache.get_part(message.id, part.0, part.1);
	let mut revealed = u32::MAX;
	let mut surface = crate::select::Surface::new(ui, ("embed-heading", message.id, part.0));
	formatted.show_inline_heading(
		ui,
		opening,
		&message.mentions,
		Some(source),
		profile,
		(
			&state.channels,
			channel_reference,
			&state.guilds,
			crate::mentions::known_roles(state, message.channel),
		),
		(images, state.demo, &mut revealed),
		&mut surface,
		card_surface,
		target.as_deref(),
	);
	surface.finish(ui);
}

pub fn standalone_media_links(message: &Message) -> bool {
	!message.embeds_suppressed
		&& !has_spoilers(message)
		&& !message.content.trim().is_empty()
		&& message.content.split_whitespace().all(|raw| {
			let link_key = normalized_link_key(raw);
			message.embeds.iter().any(|embed| {
				inline_image(embed).is_some()
					&& [
						embed.url.as_deref(),
						embed.image.as_ref().and_then(|m| m.url.as_deref()),
						embed.thumbnail.as_ref().and_then(|m| m.url.as_deref()),
						embed.video.as_ref().and_then(|m| m.url.as_deref()),
					]
					.into_iter()
					.flatten()
					.any(|candidate| {
						candidate == raw
							|| (link_key.is_some() && normalized_link_key(candidate) == link_key)
					})
			})
		})
}

/// A media proxy or known public provider's video file for the native player.
/// The desktop validates the URL again; HTML players must not reach a file decoder.
enum PlaybackTarget {
	Native(Box<model::Attachment>),
	YouTube(model::YouTubeVideo),
	External,
}
fn playback_target(embed: &Embed, index: usize) -> PlaybackTarget {
	let direct_native = embed
		.video
		.as_ref()
		.and_then(|video| {
			video.url.as_deref().and_then(|raw| {
				crate::video::embedded_video_candidate_for_media(raw, video.content_type.as_deref())
			})
		})
		.is_some();
	if !direct_native && let Some(target) = youtube_video(embed) {
		PlaybackTarget::YouTube(target)
	} else if let Some(clip) = native_media(embed, index) {
		PlaybackTarget::Native(Box::new(clip))
	} else {
		PlaybackTarget::External
	}
}
pub(crate) fn native_video(embed: &Embed) -> Option<model::Attachment> {
	native_video_at(embed, 0)
}
pub(crate) fn native_video_at(embed: &Embed, index: usize) -> Option<model::Attachment> {
	match playback_target(embed, index) {
		PlaybackTarget::Native(clip) => Some(*clip),
		_ => None,
	}
}
fn native_media(embed: &Embed, index: usize) -> Option<model::Attachment> {
	if embed.kind == "gifv" {
		return None;
	}
	let video = embed.video.as_ref();
	let content_type = video.and_then(|video| video.content_type.as_deref());
	let original = video.and_then(|video| video.url.as_deref());
	if original.and_then(youtube_target).is_some() {
		return None;
	}
	let url = original
		.and_then(|raw| crate::video::embedded_video_candidate_for_media(raw, content_type))
		.or_else(|| {
			embed
				.url
				.as_deref()
				.and_then(crate::video::embedded_video_candidate)
		})
		.or_else(|| {
			// Only offer page resolution for video cards or an unambiguous Reel/media URL.
			web_video(embed)
				.then(|| {
					[original, embed.url.as_deref()]
						.into_iter()
						.flatten()
						.find_map(crate::video::social_video_page)
				})
				.flatten()
		})
		.map(String::from);
	let proxy_url = video
		.and_then(|video| video.proxy_url.as_deref())
		.and_then(|raw| crate::video::embedded_video_candidate_for_media(raw, content_type))
		.map(String::from);
	if url.is_none() && proxy_url.is_none() {
		return None;
	}
	let poster = embed.image.as_ref().or(embed.thumbnail.as_ref());
	let (width, height) = view_dimensions(video, poster);
	Some(model::Attachment {
		id: model::Id(index as u64 + 1),
		filename: embed
			.provider
			.as_ref()
			.map(|provider| provider.name.clone())
			.filter(|name| !name.is_empty())
			.unwrap_or_else(|| "Video".into()),
		description: None,
		content_type: Some(
			content_type
				.filter(|ct| crate::video::media_is_playable_video_mime(Some(ct)))
				.unwrap_or("video/mp4")
				.into(),
		),
		// Unknown size marks an embed; the desktop probes it with a range request.
		size: 0,
		media: model::EmbedMedia {
			url,
			proxy_url,
			width,
			height,
			placeholder: Vec::new(),
			content_type: video.and_then(|video| video.content_type.clone()),
			..Default::default()
		},
		spoiler: false,
		duration_ms: None,
		waveform: Vec::new(),
	})
}

fn view_dimensions(
	video: Option<&model::EmbedMedia>,
	poster: Option<&model::EmbedMedia>,
) -> (u32, u32) {
	video
		.into_iter()
		.chain(poster)
		.find(|media| media.width > 0 && media.height > 0)
		.map_or((0, 0), |media| (media.width, media.height))
}

fn inline_image(embed: &Embed) -> Option<&model::EmbedMedia> {
	(embed.kind == "gifv" || (embed.kind == "image" && !web_video(embed)))
		.then(|| {
			embed
				.image
				.as_ref()
				.or(embed.thumbnail.as_ref())
				.or_else(|| {
					(embed.kind == "gifv")
						.then_some(embed.video.as_ref())
						.flatten()
				})
		})
		.flatten()
}

// Discord link previews carry additional images as same-URL embed entries.
// Only consume continuations without independent content (or with repeated metadata).
fn gallery_len(embeds: &[Embed]) -> usize {
	let Some(first) = embeds.first() else {
		return 0;
	};
	let eligible = |e: &Embed| {
		(e.image.is_some() || large_thumbnail(e).is_some())
			&& !web_video(e)
			&& matches!(e.kind.as_str(), "rich" | "article" | "link" | "image")
	};
	if !eligible(first) || first.url.as_deref().is_none_or(str::is_empty) {
		return 1;
	}
	1 + embeds[1..]
		.iter()
		.take_while(|e| {
			eligible(e)
				&& e.url == first.url
				&& (e.title.is_none() || e.title == first.title)
				&& (e.description.is_none() || e.description == first.description)
				&& (e.author.is_none() || e.author == first.author)
				&& (e.provider.is_none() || e.provider == first.provider)
				&& (e.footer.is_none() || e.footer == first.footer)
				&& (e.timestamp.is_none() || e.timestamp == first.timestamp)
				&& (e.thumbnail.is_none()
					|| e.thumbnail == first.thumbnail
					|| large_thumbnail(e).is_some())
				&& (e.fields.is_empty() || e.fields == first.fields)
		})
		.count()
}

pub(crate) fn gallery_rect(count: usize, index: usize, width: f32) -> egui::Rect {
	let gap = 4.0_f32.min(width / 4.0);
	if count >= 5 && width >= 300.0 {
		let side = (width - 2.0 * gap) / 3.0;
		return egui::Rect::from_min_size(
			egui::pos2(
				(index % 3) as f32 * (side + gap),
				(index / 3) as f32 * (side + gap),
			),
			egui::Vec2::splat(side),
		);
	}
	let half = (width - gap) / 2.0;
	let (x, y, height) = if count == 3 {
		if index == 0 {
			(0.0, 0.0, width)
		} else {
			(half + gap, (index - 1) as f32 * (half + gap), half)
		}
	} else {
		(
			(index % 2) as f32 * (half + gap),
			(index / 2) as f32 * (half + gap),
			half,
		)
	};
	egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(half, height))
}

fn gallery(
	ui: &mut egui::Ui,
	embeds: &[Embed],
	images: &mut Avatars,
	message: model::Id,
	download: &mut DownloadUi,
	demo: bool,
) {
	let width = ui
		.available_width()
		.clamp(1.0, crate::avatars::media::MEDIA_MAX_WIDTH);
	let height = gallery_rect(embeds.len(), embeds.len() - 1, width).bottom();
	let (area, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
	for (index, embed) in embeds.iter().enumerate() {
		let rect = gallery_rect(embeds.len(), index, width).translate(area.min.to_vec2());
		ui.scope_builder(
			egui::UiBuilder::new()
				.id_salt(("gallery", index))
				.max_rect(rect),
			|ui| {
				let media = embed
					.image
					.as_ref()
					.or_else(|| large_thumbnail(embed))
					.expect("gallery has images");
				let target = media
					.url
					.as_deref()
					.or(media.proxy_url.as_deref())
					.and_then(external_url);
				let image = images
					.show_media(ui, media, rect.size(), demo, Surface::Banner)
					.response;
				let response =
					ui.interact(image.rect, image.id.with("media"), egui::Sense::click());
				embed_context_menu(&response, media, download, demo);
				let cur_media = media.url.as_deref().or(media.proxy_url.as_deref());
				let distinct_gif_in_gallery = embeds.iter().any(|other| {
					let Some(other_media) = other.image.as_ref().or_else(|| large_thumbnail(other))
					else {
						return false;
					};
					gif_for_media(other_media, None, other.kind == "gifv").is_some()
						&& other_media
							.url
							.as_deref()
							.or(other_media.proxy_url.as_deref())
							.zip(cur_media)
							.is_some_and(|(a, b)| !client_core::gifs::same_gif_url(a, b))
				});
				let page = (!distinct_gif_in_gallery)
					.then_some(embed.url.as_deref())
					.flatten();
				let star = gif_for_media(media, page, embed.kind == "gifv").map(|gif| {
					let favorite = download.is_gif_favorite(&gif.url);
					let star =
						favorite_star(ui, &response, favorite, images.gifs_playing(ui.ctx()));
					if star.clicked() {
						download.gif_favorite_request = Some(gif);
					}
					star
				});
				response.widget_info(|| {
					egui::WidgetInfo::labeled(
						if target.is_some() {
							egui::Role::Button
						} else {
							egui::Role::Image
						},
						ui.is_enabled(),
						format!(
							"{} {} {} {}",
							crate::i18n::translate("embeds-gallery-open-embed-image"),
							index + 1,
							crate::i18n::translate("embeds-gallery-of"),
							embeds.len()
						),
					)
				});
				if response.has_focus() {
					ui.painter().rect_stroke(
						rect,
						5,
						ui.visuals().selection.stroke,
						egui::StrokeKind::Inside,
					);
				}
				if target.is_some()
					&& !star
						.as_ref()
						.is_some_and(|star| star.hovered() || star.clicked())
					&& response
						.on_hover_text(crate::i18n::translate("embeds-gallery-open-image"))
						.clicked()
				{
					let items: Vec<model::EmbedMedia> = embeds
						.iter()
						.filter_map(|e| e.image.as_ref().or_else(|| large_thumbnail(e)).cloned())
						.collect();
					download.view_embed_gallery(message, items, index);
				}
			},
		);
	}
}

fn gif_for_embed(embed: &Embed, gifs: &client_core::gifs::Gifs) -> Option<Gif> {
	let media = [
		embed.video.as_ref().filter(|_| embed.kind == "gifv"),
		embed.image.as_ref(),
		embed.thumbnail.as_ref(),
	];
	let matches = |gif: &&Gif| {
		embed
			.url
			.as_deref()
			.is_some_and(|url| client_core::gifs::same_gif_url(url, &gif.url))
			|| media.iter().flatten().any(|image| {
				image.url.as_deref().is_some_and(|url| {
					client_core::gifs::same_gif_url(url, &gif.url)
						|| client_core::gifs::same_gif_url(url, &gif.preview)
				})
			})
	};
	if let Some(gif) = gifs
		.favorites
		.iter()
		.find(matches)
		.or_else(|| gifs.view.as_ref()?.page.as_ref()?.gifs.iter().find(matches))
	{
		return Some(gif.clone());
	}
	media
		.iter()
		.flatten()
		.find_map(|media| gif_for_media(media, embed.url.as_deref(), embed.kind == "gifv"))
}

pub(crate) fn gif_for_media(
	media: &model::EmbedMedia,
	page: Option<&str>,
	animated: bool,
) -> Option<Gif> {
	let is_gif = |url: &str| {
		url.split('?')
			.next()
			.unwrap_or(url)
			.to_ascii_lowercase()
			.ends_with(".gif")
	};
	if !animated
		&& !media.url.as_deref().is_some_and(is_gif)
		&& !media.proxy_url.as_deref().is_some_and(is_gif)
	{
		return None;
	}
	let preview = [media.url.as_deref(), media.proxy_url.as_deref()]
		.into_iter()
		.flatten()
		.find(|url| model::valid_gif_favorite_source(url))?;
	let url = page
		.filter(|url| model::valid_gif_favorite_url(url))
		.or(media
			.url
			.as_deref()
			.filter(|url| model::valid_gif_favorite_url(url)))
		.unwrap_or(preview);
	let mut hash = DefaultHasher::new();
	url.hash(&mut hash);
	let gif = Gif {
		id: format!("chat-{:016x}", hash.finish()),
		title: String::new(),
		url: url.to_owned(),
		preview: preview.to_owned(),
		width: media.width.clamp(1, 4096),
		height: media.height.clamp(1, 4096),
	};
	gif.valid().then_some(gif)
}

/// Discord shows a sizable landscape link preview thumbnail as the card's large image.
/// Bot (`rich`) embeds keep their explicit side thumbnail.
fn large_thumbnail(embed: &Embed) -> Option<&model::EmbedMedia> {
	embed.thumbnail.as_ref().filter(|thumbnail| {
		embed.image.is_none()
			&& (social_post(embed)
				|| (matches!(embed.kind.as_str(), "article" | "link" | "video")
					&& thumbnail.width >= 300
					&& thumbnail.width as f32 >= thumbnail.height as f32 * 1.2))
	})
}

fn social_post(embed: &Embed) -> bool {
	embed
		.url
		.as_deref()
		.and_then(|raw| url::Url::parse(raw).ok())
		.is_some_and(|url| {
			url.host_str().is_some_and(|host| {
				crate::video::is_instagram_page_host(host)
					|| matches!(
						host,
						"x.com"
							| "www.x.com" | "twitter.com"
							| "www.twitter.com" | "fxtwitter.com"
							| "fixupx.com" | "vxtwitter.com"
							| "fixvx.com" | "bsky.app"
							| "fxbsky.app" | "bskx.app"
							| "vxbsky.app" | "reddit.com"
							| "www.reddit.com" | "old.reddit.com"
							| "m.reddit.com" | "sh.reddit.com"
							| "new.reddit.com" | "redd.it"
							| "rxddit.com" | "vxreddit.com"
							| "redditez.com" | "tnktok.com"
							| "vxtiktok.com" | "tiktxk.com"
							| "tfxktok.com"
					)
			})
		})
}

pub(crate) fn youtube_video(embed: &Embed) -> Option<model::YouTubeVideo> {
	// Bot rich/link/article cards linking to YouTube without a video payload should keep
	// their normal image preview instead of being hijacked into a YouTube video poster.
	if embed.video.is_none()
		&& matches!(
			embed.kind.as_str(),
			"rich" | "article" | "link" | "image" | "gifv"
		) {
		return None;
	}
	[
		embed.url.as_deref(),
		embed.video.as_ref().and_then(|video| video.url.as_deref()),
	]
	.into_iter()
	.flatten()
	.find_map(youtube_target)
}
fn youtube_target(raw: &str) -> Option<model::YouTubeVideo> {
	if raw.len() > 2048 || raw.contains('\\') {
		return None;
	}
	let url = url::Url::parse(raw).ok()?;
	if url.scheme() != "https"
		|| url.port_or_known_default() != Some(443)
		|| !url.username().is_empty()
		|| url.password().is_some()
	{
		return None;
	}
	let query_id = url
		.query_pairs()
		.find(|(key, _)| key == "v")
		.map(|(_, value)| value.into_owned());
	let id = match url.host_str()? {
		"youtu.be" => url.path().strip_prefix('/')?.trim_end_matches('/'),
		"youtube.com"
		| "www.youtube.com"
		| "m.youtube.com"
		| "music.youtube.com"
		| "youtube-nocookie.com"
		| "www.youtube-nocookie.com" => {
			if url.path().trim_end_matches('/') == "/watch" {
				query_id.as_deref()?
			} else {
				["/embed/", "/shorts/", "/live/", "/v/"]
					.into_iter()
					.find_map(|prefix| url.path().strip_prefix(prefix))?
					.trim_end_matches('/')
			}
		}
		_ => return None,
	};
	let start = url
		.query_pairs()
		.find(|(key, _)| key == "start")
		.or_else(|| url.query_pairs().find(|(key, _)| key == "t"))
		.and_then(|(_, value)| youtube_start(&value))
		.unwrap_or(0);
	model::YouTubeVideo::new(id, start)
}
pub(crate) fn provider_source(embed: &Embed) -> Option<String> {
	[
		embed.url.as_deref(),
		embed.video.as_ref().and_then(|video| video.url.as_deref()),
	]
	.into_iter()
	.flatten()
	.find_map(external_url)
}

fn web_video(embed: &Embed) -> bool {
	if embed.video.is_some() || embed.kind == "video" {
		return true;
	}
	// These providers sometimes supply a link card with only a still preview.
	let Some(url) = embed
		.url
		.as_deref()
		.and_then(crate::markdown::external_target)
		.filter(|url| url.scheme() == "https" && url.port_or_known_default() == Some(443))
	else {
		return false;
	};
	let id = |id: &str| {
		let id = id.trim_end_matches('/');
		!id.is_empty()
			&& id.len() <= 128
			&& id
				.bytes()
				.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
	};
	let user = |s: &str| {
		!s.is_empty()
			&& s.len() <= 64
			&& s.bytes()
				.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
	};
	let parts: Vec<_> = url
		.path()
		.trim_end_matches('/')
		.strip_prefix('/')
		.map(|rest| rest.split('/').collect())
		.unwrap_or_default();
	match (url.host_str(), parts.as_slice()) {
		(Some(host), ["reel" | "reels" | "tv", code])
			if crate::video::is_instagram_page_host(host) =>
		{
			id(code)
		}
		(Some(host), [account, "reel" | "reels" | "tv", code])
			if crate::video::is_instagram_page_host(host) =>
		{
			user(account) && id(code)
		}
		(
			Some(
				"reddit.com" | "www.reddit.com" | "old.reddit.com" | "m.reddit.com"
				| "sh.reddit.com" | "new.reddit.com",
			),
			["mediaembed" | "video", code],
		) => id(code),
		(
			Some(
				"reddit.com" | "www.reddit.com" | "old.reddit.com" | "m.reddit.com"
				| "sh.reddit.com" | "new.reddit.com",
			),
			["r", sub, "s", code],
		) => id(sub) && id(code),
		(Some("v.redd.it"), [code]) => id(code),
		_ => false,
	}
}
fn youtube_start(raw: &str) -> Option<u32> {
	if raw.is_empty() || raw.len() > 32 {
		return None;
	}
	let (mut total, mut value, mut digits) = (0_u32, 0_u32, false);
	for byte in raw.bytes() {
		if byte.is_ascii_digit() {
			value = value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))?;
			digits = true;
		} else {
			if !digits {
				return None;
			}
			let factor = match byte {
				b'h' | b'H' => 3600,
				b'm' | b'M' => 60,
				b's' | b'S' => 1,
				_ => return None,
			};
			total = total.checked_add(value.checked_mul(factor)?)?;
			value = 0;
			digits = false;
		}
	}
	total.checked_add(value)
}

/// Discord's closed-poll card: the winning answer and a jump back to the poll.
/// Returns whether "View Poll" was clicked; `can_open` reflects whether the poll is reachable.
pub fn poll_result(ui: &mut egui::Ui, message: &Message, can_open: bool) -> bool {
	let Some(embed) = message.embeds.iter().find(|e| e.kind == "poll_result") else {
		return false;
	};
	let number = |name| {
		embed
			.field(name)
			.and_then(|value| value.trim().parse::<u64>().ok())
	};
	let total = number("total_votes").unwrap_or(0);
	let winner = embed
		.field("victor_answer_text")
		.map(str::trim)
		.filter(|text| !text.is_empty());
	let (title, detail) = match winner {
		Some(text) => {
			let votes = number("victor_answer_votes").unwrap_or(0).min(total);
			let total = u128::from(total);
			let percent = (u128::from(votes) * 100 + total / 2)
				.checked_div(total)
				.unwrap_or(0);
			// Custom emoji images are not resolved here; Unicode emoji carry no id.
			let emoji = embed
				.field("victor_answer_emoji_name")
				.filter(|_| embed.field("victor_answer_emoji_id").is_none());
			(
				emoji.map_or_else(|| text.to_owned(), |emoji| format!("{emoji} {text}")),
				Some(format!(
					"{} • {percent}%",
					crate::i18n::translate("embeds-poll-result-winning-answer")
				)),
			)
		}
		None if total > 0 => (crate::i18n::translate("embeds-poll-result-tie"), None),
		None => (crate::i18n::translate("embeds-poll-result-no-votes"), None),
	};
	let colors = crate::design::palette(ui);
	let width = ui.available_width().min(440.0);
	let mut clicked = false;
	egui::Frame::new()
		.fill(crate::design::message_card_fill(ui, colors.raised))
		.stroke(crate::design::message_card_stroke(ui))
		.corner_radius(8)
		.inner_margin(egui::Margin::symmetric(16, 10))
		.show(ui, |ui| {
			ui.set_width((width - 34.0).max(1.0));
			ui.allocate_ui_with_layout(
				egui::vec2(ui.available_width(), crate::design::BUTTON_HEIGHT + 4.0),
				egui::Layout::right_to_left(egui::Align::Center),
				|ui| {
					clicked = ui
						.add_enabled_ui(can_open, |ui| {
							crate::design::button(
								ui,
								"embeds-poll-result-view-poll",
								crate::design::ButtonKind::Outline,
							)
						})
						.inner
						.clicked();
					ui.add_space(8.0);
					ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
						ui.spacing_mut().item_spacing.y = 2.0;
						if detail.is_none() {
							ui.add_space(10.0);
						}
						ui.horizontal(|ui| {
							ui.spacing_mut().item_spacing.x = 6.0;
							let badge = if winner.is_some() { 24.0 } else { 0.0 };
							ui.scope(|ui| {
								ui.set_max_width((ui.available_width() - badge).max(1.0));
								ui.add(
									egui::Label::new(
										crate::design::medium(ui, &title, 15.0)
											.color(colors.text_strong),
									)
									.truncate(),
								);
							});
							if winner.is_some() {
								let (rect, _) = ui.allocate_exact_size(
									egui::Vec2::splat(18.0),
									egui::Sense::hover(),
								);
								ui.painter().circle_filled(
									rect.center(),
									9.0,
									colors.positive_fill(),
								);
								crate::icons::paint(
									ui.painter(),
									crate::icons::Icon::Check,
									rect.shrink(4.0),
									egui::Color32::WHITE,
								);
							}
						});
						if let Some(detail) = &detail {
							ui.label(RichText::new(detail).size(13.0).color(colors.muted));
						}
					});
				},
			);
		});
	ui.add_space(6.0);
	clicked && can_open
}

#[allow(clippy::too_many_arguments)]
fn image_preview(
	ui: &mut egui::Ui,
	message: model::Id,
	image: &model::EmbedMedia,
	page_url: Option<&str>,
	size: egui::Vec2,
	images: &mut Avatars,
	download: &mut DownloadUi,
	demo: bool,
) -> Option<Gif> {
	let painted = images
		.show_media(ui, image, size, demo, Surface::Inline)
		.response;
	let response = ui.interact(painted.rect, painted.id.with("media"), egui::Sense::click());
	response.widget_info(|| {
		egui::WidgetInfo::labeled(
			egui::Role::Button,
			ui.is_enabled(),
			crate::i18n::translate("embeds-image-preview-image-actions"),
		)
	});
	embed_context_menu(&response, image, download, demo);
	let mut favorite_action = None;
	let star = gif_for_media(image, page_url, false).map(|gif| {
		let favorite = download.is_gif_favorite(&gif.url);
		let star = favorite_star(ui, &response, favorite, images.gifs_playing(ui.ctx()));
		if star.clicked() {
			favorite_action = Some(gif);
		}
		star
	});
	if !star
		.as_ref()
		.is_some_and(|star| star.hovered() || star.clicked())
		&& response.clicked()
	{
		download.view_embed(message, image);
	}
	favorite_action
}

fn dismiss_embed_button(
	ui: &mut egui::Ui,
	container: egui::Rect,
	id: egui::Id,
) -> Option<egui::Response> {
	let size = 22.0;
	let rect = egui::Rect::from_min_size(
		egui::pos2(container.right() - size - 6.0, container.top() + 6.0),
		egui::Vec2::splat(size),
	);
	let focused = ui.memory(|m| m.has_focus(id));
	let visible = ui.rect_contains_pointer(container.expand(2.0)) || focused;
	let sense = if visible {
		egui::Sense::click()
	} else {
		egui::Sense::focusable_noninteractive()
	};
	let response = ui.interact(rect, id, sense);
	let label = crate::i18n::translate("embeds-dismiss-remove-embeds");
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
	if !visible {
		return None;
	}
	let hot = response.hovered() || focused;
	ui.painter().circle_filled(
		rect.center(),
		size * 0.5,
		egui::Color32::from_black_alpha(if hot { 205 } else { 150 }),
	);
	crate::icons::paint(
		ui.painter(),
		crate::icons::Icon::Close,
		rect.shrink(5.0),
		egui::Color32::WHITE,
	);
	if focused {
		crate::design::focus_outline(ui, &response, 11);
	}
	Some(
		response
			.on_hover_cursor(egui::CursorIcon::PointingHand)
			.on_hover_text(label),
	)
}

/// Choose the animating media representation for a `gifv` lightbox or copy/save action.
fn gifv_active_media(embed: &Embed, gif: Option<&Gif>) -> Option<model::EmbedMedia> {
	if embed.kind != "gifv" {
		return None;
	}
	let poster = embed.image.as_ref().or(embed.thumbnail.as_ref());
	if let Some(video) = embed.video.as_ref()
		&& (video.url.is_some() || video.proxy_url.is_some())
	{
		let (width, height) = if video.width > 1 || video.height > 1 {
			(video.width, video.height)
		} else {
			poster.map_or((0, 0), |p| (p.width, p.height))
		};
		return Some(model::EmbedMedia {
			url: video.url.clone(),
			proxy_url: video.proxy_url.clone(),
			width,
			height,
			placeholder: if video.placeholder.is_empty() {
				poster.map(|p| p.placeholder.clone()).unwrap_or_default()
			} else {
				video.placeholder.clone()
			},
			content_type: video.content_type.clone(),
			flags: video.flags,
		});
	}
	let gif = gif.filter(|gif| model::valid_gif_preview(&gif.url))?;
	Some(model::EmbedMedia {
		url: Some(gif.url.clone()),
		proxy_url: None,
		width: if gif.width > 1 || gif.height > 1 {
			gif.width
		} else {
			poster.map_or(0, |p| p.width)
		},
		height: if gif.width > 1 || gif.height > 1 {
			gif.height
		} else {
			poster.map_or(0, |p| p.height)
		},
		placeholder: poster.map(|p| p.placeholder.clone()).unwrap_or_default(),
		..Default::default()
	})
}

fn non_empty_trimmed(text: Option<&str>) -> Option<&str> {
	text.filter(|s| !s.trim().is_empty())
}

fn is_blank_embed(
	embed: &Embed,
	group: &[Embed],
	playable: bool,
	web_video: bool,
	source_url: Option<&str>,
) -> bool {
	let supported_kind = matches!(
		embed.kind.as_str(),
		"rich" | "article" | "link" | "image" | "video" | "gifv"
	);
	!playable
		&& !web_video
		&& group.len() == 1
		&& source_url.is_none()
		&& supported_kind
		&& !group.iter().any(|e| e.limited)
		&& embed
			.provider
			.as_ref()
			.and_then(|p| non_empty_trimmed(Some(&p.name)))
			.is_none()
		&& embed
			.author
			.as_ref()
			.and_then(|a| non_empty_trimmed(Some(&a.name)))
			.is_none()
		&& non_empty_trimmed(embed.title.as_deref()).is_none()
		&& non_empty_trimmed(embed.description.as_deref()).is_none()
		&& embed.fields.is_empty()
		&& embed.image.is_none()
		&& embed.thumbnail.is_none()
		&& embed.video.is_none()
		&& embed
			.footer
			.as_ref()
			.and_then(|f| non_empty_trimmed(Some(&f.text)))
			.is_none()
		&& embed.timestamp.is_none()
}

#[allow(clippy::too_many_arguments)]
fn browser_video_preview(
	ui: &mut egui::Ui,
	message: &Message,
	embed: &Embed,
	poster: &model::EmbedMedia,
	images: &mut Avatars,
	download: &mut DownloadUi,
	opening: &mut Option<String>,
	video: &mut crate::video::VideoUi,
	state: &client_core::State,
) {
	let demo = state.demo;
	let target = provider_source(embed);
	let painted = images
		.show_media(
			ui,
			poster,
			egui::vec2(
				ui.available_width(),
				crate::avatars::media::MEDIA_MAX_HEIGHT,
			),
			demo,
			Surface::Inline,
		)
		.response;
	let response = ui.interact(
		painted.rect,
		painted.id.with("open-video"),
		if target.is_some() {
			egui::Sense::click()
		} else {
			egui::Sense::hover()
		},
	);
	embed_context_menu(&response, poster, download, demo);
	let Some(target) = target else { return };
	let provider = youtube_video(embed);
	response.widget_info(|| {
		egui::WidgetInfo::labeled(
			if provider.is_some() {
				egui::Role::Button
			} else {
				egui::Role::Link
			},
			ui.is_enabled(),
			crate::i18n::translate(if provider.is_some() {
				if cfg!(target_os = "linux") {
					"video-provider-open-window"
				} else {
					"video-provider-play"
				}
			} else {
				"embeds-show-video-preview-playback-opens-in-your-browser"
			}),
		)
	});
	let painter = ui.painter().with_clip_rect(response.rect);
	if response.has_focus() {
		painter.rect_stroke(
			response.rect,
			5,
			egui::Stroke::new(2.0, crate::design::palette(ui).accent),
			egui::StrokeKind::Inside,
		);
	}
	let center = response.rect.center();
	if provider.is_none() {
		let badge_center = response.rect.right_top() + egui::vec2(-20.0, 20.0);
		painter.circle_filled(
			badge_center,
			15.0,
			egui::Color32::from_black_alpha(if response.hovered() { 215 } else { 180 }),
		);
		crate::icons::paint(
			&painter,
			crate::icons::Icon::External,
			egui::Rect::from_center_size(badge_center, egui::vec2(16.0, 16.0)),
			egui::Color32::WHITE,
		);
	} else {
		painter.circle_filled(
			center,
			28.0,
			egui::Color32::from_black_alpha(if response.hovered() { 210 } else { 170 }),
		);
		painter.add(egui::Shape::convex_polygon(
			vec![
				center + egui::vec2(-7.0, -11.0),
				center + egui::vec2(12.0, 0.0),
				center + egui::vec2(-7.0, 11.0),
			],
			egui::Color32::WHITE,
			egui::Stroke::NONE,
		));
	}
	if response
		.on_hover_cursor(egui::CursorIcon::PointingHand)
		.on_hover_text(crate::i18n::translate(if provider.is_some() {
			if cfg!(target_os = "linux") {
				"video-provider-open-window"
			} else {
				"video-provider-play"
			}
		} else {
			"embeds-show-video-preview-playback-opens-in-your-browser"
		}))
		.clicked()
	{
		if let Some(provider) = provider {
			video.open_provider(message, provider, target, state.generation);
			video.set_provider_dimensions(view_dimensions(embed.video.as_ref(), Some(poster)));
			ui.ctx().request_repaint();
		} else {
			*opening = Some(target);
		}
	}
}

const SHOW_LINKED_IMAGES_KEY: &str = "embeds-show-linked-images";

pub(crate) fn set_show_linked_images(ctx: &egui::Context, show: bool) {
	ctx.data_mut(|data| data.insert_temp(egui::Id::unique(SHOW_LINKED_IMAGES_KEY), show));
}

fn showing_linked_images(ctx: &egui::Context) -> bool {
	ctx.data(|data| data.get_temp::<bool>(egui::Id::unique(SHOW_LINKED_IMAGES_KEY)))
		.unwrap_or(true)
}

#[allow(clippy::too_many_arguments)]
pub fn show(
	ui: &mut egui::Ui,
	message: &Message,
	cache: &mut FormatCache,
	images: &mut Avatars,
	opening: &mut Option<String>,
	channel_reference: &mut Option<model::Id>,
	download: &mut DownloadUi,
	profile: &mut crate::profiles::ProfileSession,
	video: &mut crate::video::VideoUi,
	state: &client_core::State,
	card_surface: crate::design::MessageCardSurface,
	hide_media_links: bool,
) -> EmbedActions {
	crate::message_menu::set_owner(
		ui.ctx(),
		crate::message_menu::Owner {
			generation: state.generation,
			channel: message.channel,
			message: message.id,
		},
	);
	let mut actions = EmbedActions::default();
	if message.embeds_suppressed {
		return actions;
	}
	let show_linked_images = showing_linked_images(ui.ctx());
	let can_dismiss = state.can_suppress_embeds(message.channel, message.id);
	let source = crate::mentions::MentionSource {
		state,
		channel: message.channel,
	};
	let demo = state.demo;
	let fingerprint = crate::attachments::message_media_fingerprint(message);
	let spoiler_links = MessageSpoilerLinks::from_message_cached(message, cache);
	let mut index = 0;
	while index < message.embeds.len() {
		let count = gallery_len(&message.embeds[index..]);
		let group = &message.embeds[index..index + count];
		let embed = &group[0];
		// Poll results render as a dedicated card next to their system row.
		if embed.kind == "poll_result" {
			index += count;
			continue;
		}
		if !show_linked_images && inline_image(embed).is_some() {
			index += count;
			continue;
		}
		let group_spoiler = group
			.iter()
			.any(|e| spoiler_links.matches_embed(e) || embed_text_has_spoilers(e));
		if group_spoiler
			&& !download
				.spoilers
				.is_revealed(message.id, 1, index as u64, fingerprint)
		{
			ui.push_id(("embed", index), |ui| {
				let tile_size = if inline_image(embed).is_some() || embed.image.is_some() {
					egui::vec2(ui.available_width().min(320.0), 160.0)
				} else {
					egui::vec2(ui.available_width().min(360.0), 72.0)
				};
				let reveal = crate::attachments::spoiler_media_tile(
					ui,
					tile_size,
					ui.scope_id().with("spoiler-embed"),
				);
				if reveal.clicked() {
					download
						.spoilers
						.reveal(message.id, 1, index as u64, fingerprint);
					ui.ctx().request_repaint();
				}
				ui.add_space(6.0);
			});
			index += count;
			continue;
		}
		let source_url = source_fallback(
			message,
			embed,
			cache,
			!hide_media_links || !standalone_media_links(message),
		);
		ui.push_id(("embed", index), |ui| {
			if count > 1 && inline_image(embed).is_some() {
				let start_y = ui.cursor().top();
				gallery(ui, group, images, message.id, download, demo);
				let gallery_rect = egui::Rect::from_min_max(
					egui::pos2(ui.min_rect().left(), start_y),
					egui::pos2(
						(ui.min_rect().left()
							+ ui.available_width()
								.min(crate::avatars::media::MEDIA_MAX_WIDTH))
						.min(ui.max_rect().right()),
						ui.min_rect().bottom(),
					),
				);
				if can_dismiss
					&& dismiss_embed_button(ui, gallery_rect, ui.scope_id().with("dismiss"))
						.is_some_and(|r| r.clicked())
				{
					actions.suppress_embeds = true;
				}
				if let Some(url) = &source_url {
					link(
						ui,
						&crate::i18n::translate("embeds-link-open-link"),
						Some(url),
						opening,
						false,
					);
				}
				if group.iter().any(|e| e.limited) {
					ui.small(crate::i18n::translate("embeds-show-embed-display-limited"));
				}
				ui.add_space(6.0);
				return;
			}
			if let Some(image) = inline_image(embed) {
				let gif = gif_for_embed(embed, &state.gifs);
				let active_media =
					gifv_active_media(embed, gif.as_ref()).unwrap_or_else(|| image.clone());
				let painted = images.show_gif_embed(
					ui,
					embed,
					gif.as_ref(),
					egui::vec2(
						ui.available_width()
							.min(crate::avatars::media::MEDIA_MAX_WIDTH),
						crate::avatars::media::MEDIA_MAX_HEIGHT,
					),
					demo,
				);
				let response =
					ui.interact(painted.rect, painted.id.with("media"), egui::Sense::click());
				response.widget_info(|| {
					egui::WidgetInfo::labeled(
						egui::Role::Button,
						ui.is_enabled(),
						crate::i18n::translate("embeds-show-open-image"),
					)
				});
				embed_context_menu(&response, &active_media, download, demo);
				let star = gif.map(|gif| {
					let favorite = state.is_gif_favorite(&gif);
					let star =
						favorite_star(ui, &response, favorite, images.gifs_playing(ui.ctx()));
					if star.clicked() {
						actions.gif_favorite = Some(gif);
					}
					star
				});
				let dismiss = can_dismiss.then(|| {
					dismiss_embed_button(ui, response.rect, ui.scope_id().with("dismiss"))
				});
				let dismiss_hit = dismiss
					.as_ref()
					.and_then(Option::as_ref)
					.is_some_and(|r| r.hovered() || r.clicked());
				if dismiss
					.as_ref()
					.and_then(Option::as_ref)
					.is_some_and(egui::Response::clicked)
				{
					actions.suppress_embeds = true;
				}
				if !dismiss_hit
					&& !star
						.as_ref()
						.is_some_and(|star| star.hovered() || star.clicked())
					&& response
						.on_hover_text(crate::i18n::translate("embeds-show-open-image-2"))
						.clicked()
				{
					download.view_embed(message.id, &active_media);
				}
				if let Some(url) = &source_url {
					link(
						ui,
						&crate::i18n::translate("embeds-link-open-link"),
						Some(url),
						opening,
						false,
					);
				}
				ui.add_space(6.0);
				return;
			}
			let (native, provider) = match playback_target(embed, index) {
				PlaybackTarget::Native(clip) => (Some(clip), None),
				PlaybackTarget::YouTube(target) => (None, Some(target)),
				PlaybackTarget::External => (None, None),
			};
			let playable = native.is_some();
			let web_video = provider.is_some() || web_video(embed);
			if is_blank_embed(embed, group, playable, web_video, source_url.as_deref()) {
				return;
			}
			let colors = crate::design::palette(ui);
			let default_bar = colors.border.lerp_to_gamma(colors.muted, 0.35);
			let color = embed.color.map_or(default_bar, |c| {
				egui::Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
			});
			let width = ui.available_width().min(480.0);
			let frame = egui::Frame::new()
				.fill(card_surface.fill(ui, colors.raised))
				.stroke(crate::design::message_card_stroke(ui))
				.corner_radius(crate::design::RADIUS_CONTROL)
				.inner_margin(egui::Margin {
					left: 15,
					right: 12,
					top: 10,
					bottom: 10,
				})
				.show(ui, |ui| {
					ui.set_width((width - 27.0).max(1.0));
					ui.spacing_mut().item_spacing.x = 8.0;
					let part = 1 + index as u16 * 64;
					let gallery_uses_thumbnail =
						count > 1 && embed.image.is_none() && large_thumbnail(embed).is_some();
					let large = large_thumbnail(embed).filter(|_| count == 1);
					let thumbnail = embed.thumbnail.as_ref().filter(|_| {
						!playable
							&& !web_video && large.is_none()
							&& !gallery_uses_thumbnail
							&& ui.available_width() >= 300.0
					});
					let body_width = (ui.available_width()
						- if thumbnail.is_some() { 96.0 } else { 0.0 })
					.max(1.0);
					let render_fields =
						|ui: &mut egui::Ui,
						 opening: &mut Option<String>,
						 channel_reference: &mut Option<model::Id>,
						 cache: &mut FormatCache,
						 images: &mut Avatars,
						 profile: &mut crate::profiles::ProfileSession| {
							let mut field = 0;
							while field < embed.fields.len() {
								let columns = if ui.available_width() >= 360.0 {
									3
								} else if ui.available_width() >= 240.0 {
									2
								} else {
									1
								};
								let count = if embed.fields[field].inline {
									embed.fields[field..]
										.iter()
										.take_while(|f| f.inline)
										.take(columns)
										.count()
								} else {
									1
								};
								ui.columns(count, |columns| {
									for (offset, column) in columns.iter_mut().enumerate() {
										let f = &embed.fields[field + offset];
										let field_idx = (field + offset) as u16;
										// Each field gets its own id namespace so adjacent fields
										// never collide on egui's auto-assigned widget IDs.
										column.push_id(field + offset, |column| {
											column.spacing_mut().item_spacing.x = 8.0;
											if !f.name.trim().is_empty() {
												heading(
													column,
													message,
													(part + 2 + field_idx * 2, &f.name),
													None,
													cache,
													opening,
													channel_reference,
													profile,
													card_surface,
													(images, state, &source),
												);
											}
											if !f.value.trim().is_empty() {
												text(
													column,
													message,
													(part + 3 + field_idx * 2, &f.value),
													cache,
													opening,
													channel_reference,
													profile,
													card_surface,
													(images, state, &source),
												);
											}
										});
									}
								});
								field += count;
							}
						};
					ui.horizontal_top(|ui| {
						ui.vertical(|ui| {
							ui.set_width(body_width);
							if let Some(provider) = &embed.provider
								&& let Some(name) = non_empty_trimmed(Some(&provider.name))
							{
								ui.scope(|ui| {
									ui.style_mut().text_styles.insert(
										egui::TextStyle::Body,
										egui::FontId::proportional(12.0),
									);
									ui.visuals_mut().hyperlink_color = colors.muted;
									link(ui, name, provider.url.as_deref(), opening, false);
								});
							}
							if let Some(author) = &embed.author
								&& let Some(name) = non_empty_trimmed(Some(&author.name))
							{
								// Discord: a 24 px circular icon vertically centered with strong name.
								ui.horizontal(|ui| {
									ui.spacing_mut().item_spacing.x = 8.0;
									if let Some(icon) = &author.icon {
										images.show_embed_icon(ui, icon, 24.0, demo);
									}
									author_name(
										ui,
										name,
										author.url.as_deref(),
										opening,
										colors.text_strong,
									);
								});
								ui.add_space(2.0);
							}
							if let Some(title) = non_empty_trimmed(embed.title.as_deref()) {
								heading(
									ui,
									message,
									(part, title),
									embed.url.as_deref(),
									cache,
									opening,
									channel_reference,
									profile,
									card_surface,
									(images, state, &source),
								);
							}
							if let Some(description) =
								non_empty_trimmed(embed.description.as_deref())
							{
								text(
									ui,
									message,
									(part + 1, description),
									cache,
									opening,
									channel_reference,
									profile,
									card_surface,
									(images, state, &source),
								);
							}
							if thumbnail.is_some() && !embed.fields.is_empty() {
								ui.add_space(4.0);
								render_fields(
									ui,
									opening,
									channel_reference,
									cache,
									images,
									profile,
								);
							}
						});
						if let Some(image) = thumbnail
							&& let Some(gif) = image_preview(
								ui,
								message.id,
								image,
								embed.url.as_deref(),
								egui::vec2(84.0, 84.0),
								images,
								download,
								demo,
							) {
							actions.gif_favorite = Some(gif);
						}
					});
					if thumbnail.is_none() && !embed.fields.is_empty() {
						ui.add_space(4.0);
						render_fields(ui, opening, channel_reference, cache, images, profile);
					}
					let poster = embed.image.as_ref().or(embed.thumbnail.as_ref());
					let provider_active = provider
						.as_ref()
						.is_some_and(|target| video.provider_matches(message, target));
					let has_media_stage = provider_active
						|| native.is_some()
						|| count > 1 || (web_video && poster.is_some())
						|| embed.image.is_some()
						|| large.is_some();
					if has_media_stage {
						ui.add_space(4.0);
					}
					if provider_active {
						let dimensions = view_dimensions(embed.video.as_ref(), poster);
						video.show_provider_card(ui, dimensions, opening);
					} else if let Some(attachment) = &native {
						let size = crate::video::stage_size(attachment, ui.available_width());
						let stage = egui::Rect::from_min_size(ui.cursor().min, size);
						if let Some(poster) = poster {
							ui.scope_builder(egui::UiBuilder::new().max_rect(stage), |ui| {
								images.show_media(ui, poster, size, demo, Surface::Inline);
							});
						}
						ui.scope_builder(egui::UiBuilder::new().max_rect(stage), |ui| {
							video.show_embedded(
								ui,
								message,
								attachment,
								embed.url.as_deref(),
								poster.is_some(),
								download,
								opening,
								demo,
							);
						});
					} else if count > 1 {
						gallery(ui, group, images, message.id, download, demo);
					} else if let Some(poster) = poster.filter(|_| web_video) {
						browser_video_preview(
							ui, message, embed, poster, images, download, opening, video, state,
						);
					} else if let Some(image) = embed.image.as_ref().or(large)
						&& let Some(gif) = image_preview(
							ui,
							message.id,
							image,
							embed.url.as_deref(),
							egui::vec2(
								ui.available_width(),
								crate::avatars::media::MEDIA_MAX_HEIGHT,
							),
							images,
							download,
							demo,
						) {
						actions.gif_favorite = Some(gif);
					}
					if thumbnail.is_none()
						&& !playable && large.is_none()
						&& !gallery_uses_thumbnail
						&& !web_video && let Some(image) = &embed.thumbnail
						&& let Some(gif) = image_preview(
							ui,
							message.id,
							image,
							embed.url.as_deref(),
							egui::vec2(84.0, 84.0),
							images,
							download,
							demo,
						) {
						actions.gif_favorite = Some(gif);
					}
					if !playable
						&& !provider_active
						&& poster.is_none()
						&& let Some(target) = &provider
						&& crate::design::button(
							ui,
							"video-provider-play",
							crate::design::ButtonKind::Outline,
						)
						.clicked() && let Some(source) = provider_source(embed)
					{
						video.open_provider(message, target.clone(), source, state.generation);
						video.set_provider_dimensions(view_dimensions(embed.video.as_ref(), None));
						ui.ctx().request_repaint();
					}
					if !playable
						&& provider.is_none()
						&& web_video && let Some(original) = provider_source(embed)
					{
						ui.small(crate::i18n::translate(
							"embeds-show-video-preview-playback-opens-in-your-browser",
						));
						link(
							ui,
							&crate::i18n::translate("video-provider-open-original"),
							Some(&original),
							opening,
							false,
						);
					}
					// One footer line, as on Discord: circular icon, text, then " • " and the
					// embed time in the chosen locale date + clock style.
					let parsed_time = embed.timestamp.as_deref().and_then(|raw| {
						time::OffsetDateTime::parse(
							raw,
							&time::format_description::well_known::Rfc3339,
						)
						.ok()
					});
					let when = parsed_time.map(crate::local_time::calendar).or_else(|| {
						non_empty_trimmed(embed.timestamp.as_deref()).map(str::to_owned)
					});
					let footer_text = embed
						.footer
						.as_ref()
						.and_then(|footer| non_empty_trimmed(Some(&footer.text)));
					if footer_text.is_some() || when.is_some() {
						ui.add_space(4.0);
						ui.horizontal(|ui| {
							ui.spacing_mut().item_spacing.x = 6.0;
							if let Some(icon) = embed.footer.as_ref().and_then(|f| f.icon.as_ref())
							{
								images.show_embed_icon(ui, icon, 20.0, demo);
							}
							let line = match (footer_text, when.as_deref()) {
								(Some(text), Some(when)) => format!("{text} • {when}"),
								(Some(text), None) => text.to_owned(),
								(None, Some(when)) => when.to_owned(),
								(None, None) => String::new(),
							};
							let mut text = RichText::new(line).size(12.0).color(colors.muted);
							if source_url.is_some() && crate::design::always_underline_links() {
								text = text.underline();
							}
							let response = ui.add(
								egui::Label::new(text)
									.wrap()
									.selectable(source_url.is_none())
									.sense(if source_url.is_some() {
										egui::Sense::click()
									} else {
										egui::Sense::hover()
									}),
							);
							if let Some(url) = &source_url {
								crate::message_menu::register_hit(
									&response,
									crate::message_menu::Target::Link(url.clone()),
								);
								if response.has_focus() {
									crate::design::focus_outline(ui, &response, 3);
								}
								response.widget_info(|| {
									egui::WidgetInfo::labeled(
										egui::Role::Link,
										ui.is_enabled(),
										url,
									)
								});
								let hover = parsed_time.map_or_else(
									|| url.clone(),
									|utc| format!("{url}\n{}", crate::local_time::full(utc)),
								);
								if response
									.on_hover_text(hover)
									.on_hover_cursor(egui::CursorIcon::PointingHand)
									.clicked()
								{
									*opening = Some(url.clone());
								}
							} else if let Some(utc) = parsed_time {
								response.on_hover_text_with(|| crate::local_time::full(utc));
							}
						});
					} else if let Some(url) = &source_url {
						link(
							ui,
							&crate::i18n::translate("embeds-link-open-link"),
							Some(url),
							opening,
							false,
						);
					}
					if group.iter().any(|e| e.limited) {
						ui.small(crate::i18n::translate("embeds-show-embed-display-limited"));
					}
					if !playable
						&& provider.is_none()
						&& !matches!(
							embed.kind.as_str(),
							"rich" | "article" | "link" | "image" | "video" | "gifv"
						) {
						ui.small(crate::i18n::translate(
							"embeds-show-additional-embed-content-is-not-supported",
						));
					}
				});
			let accent = egui::Rect::from_min_max(
				frame.response.rect.left_top(),
				egui::pos2(
					frame.response.rect.left() + 4.0,
					frame.response.rect.bottom(),
				),
			);
			ui.painter().rect_filled(
				accent,
				egui::CornerRadius {
					nw: crate::design::RADIUS_CONTROL,
					sw: crate::design::RADIUS_CONTROL,
					ne: 0,
					se: 0,
				},
				color,
			);
			if can_dismiss
				&& dismiss_embed_button(ui, frame.response.rect, ui.scope_id().with("dismiss"))
					.is_some_and(|r| r.clicked())
			{
				actions.suppress_embeds = true;
			}
			ui.add_space(6.0);
		});
		index += count;
	}
	actions
}

fn estimated_media_height(media: &model::EmbedMedia, max_width: f32) -> f32 {
	if media.width > 0 && media.height > 0 {
		let (w, h) = (media.width as f32, media.height as f32);
		let scale = (max_width / w)
			.min(crate::avatars::media::MEDIA_MAX_HEIGHT / h)
			.min(1.0);
		(h * scale).max(24.0)
	} else {
		200.0
	}
}

pub fn estimated_height(embeds: &[Embed], available_width: f32, text_size: f32) -> f32 {
	let line_height = (text_size * 1.35).max(16.0);
	let card_width = available_width.clamp(120.0, 480.0);
	let inner_width = (card_width - 27.0).max(80.0);
	let media_width = available_width.clamp(120.0, crate::avatars::media::MEDIA_MAX_WIDTH);
	let mut height = 0.0;
	let mut index = 0;
	while index < embeds.len() {
		let count = gallery_len(&embeds[index..]);
		let e = &embeds[index];
		let stage = native_video(e).map(|a| (a.media.width, a.media.height));
		let yt = youtube_video(e).is_some();
		let web_video = yt || web_video(e);
		let gallery_uses_thumbnail = count > 1 && e.image.is_none() && large_thumbnail(e).is_some();
		let large = large_thumbnail(e).filter(|_| count == 1);
		let image_height = if let Some((width, height)) = stage {
			crate::video::embed_stage_height(width, height, inner_width) + 10.0
		} else if count > 1 {
			gallery_rect(count, count - 1, inner_width).bottom() + 4.0
		} else if let Some(img) = e.image.as_ref().or(large) {
			estimated_media_height(img, inner_width) + 4.0
		} else if web_video && let Some(poster) = e.thumbnail.as_ref() {
			estimated_media_height(poster, inner_width) + 4.0
		} else {
			0.0
		};
		height +=
			if e.kind == "poll_result" {
				72.0
			} else if let Some(inline) = inline_image(e) {
				let source = if e.kind == "image" && e.url.is_some() {
					line_height
				} else {
					0.0
				};
				let media_h = if count > 1 {
					gallery_rect(count, count - 1, media_width).bottom() + 6.0
				} else {
					estimated_media_height(inline, media_width) + 6.0
				};
				media_h + source
			} else {
				let has_side_thumb = e.thumbnail.is_some()
					&& stage.is_none()
					&& !web_video && large.is_none()
					&& !gallery_uses_thumbnail
					&& inner_width >= 300.0;
				let body_width = if has_side_thumb {
					(inner_width - 96.0).max(80.0)
				} else {
					inner_width
				};
				let chars_per_line = (body_width / (text_size * 0.55).max(6.0)).max(12.0);
				let mut lines = 0.0;
				if e.provider
					.as_ref()
					.is_some_and(|provider| !provider.name.trim().is_empty())
				{
					lines += 0.9;
				}
				if e.author
					.as_ref()
					.is_some_and(|author| !author.name.trim().is_empty())
				{
					lines += 1.25;
				}
				if let Some(title) = non_empty_trimmed(e.title.as_deref()) {
					lines += (title.chars().count() as f32 / chars_per_line)
						.ceil()
						.max(1.0);
				}
				if let Some(description) = non_empty_trimmed(e.description.as_deref()) {
					lines += description
						.lines()
						.map(|line| {
							(line.chars().count() as f32 / chars_per_line)
								.ceil()
								.max(1.0)
						})
						.sum::<f32>();
				}
				let mut field_height = 0.0;
				let field_area_width = if has_side_thumb {
					body_width
				} else {
					inner_width
				};
				let max_cols = if field_area_width >= 360.0 {
					3
				} else if field_area_width >= 240.0 {
					2
				} else {
					1
				};
				let mut f_idx = 0;
				while f_idx < e.fields.len() {
					let cols = if e.fields[f_idx].inline {
						e.fields[f_idx..]
							.iter()
							.take_while(|f| f.inline)
							.take(max_cols)
							.count()
					} else {
						1
					};
					let col_chars =
						((field_area_width / cols as f32) / (text_size * 0.55).max(6.0)).max(8.0);
					let row_lines = e.fields[f_idx..f_idx + cols]
						.iter()
						.map(|f| {
							let name_lines =
								(f.name.chars().count() as f32 / col_chars).ceil().max(1.0);
							let val_lines: f32 = f
								.value
								.lines()
								.map(|l| (l.chars().count() as f32 / col_chars).ceil().max(1.0))
								.sum::<f32>()
								.max(1.0);
							name_lines + val_lines
						})
						.fold(0.0_f32, f32::max);
					field_height += row_lines * line_height + 4.0;
					f_idx += cols;
				}
				let mut footer_lines = 0.0;
				if e.footer
					.as_ref()
					.is_some_and(|footer| !footer.text.trim().is_empty())
					|| e.timestamp.is_some()
					|| (!web_video
						&& e.url.is_some() && non_empty_trimmed(e.title.as_deref()).is_none()
						&& e.kind != "gifv")
				{
					footer_lines += 1.1;
				}
				if web_video && stage.is_none() && !yt && provider_source(e).is_some() {
					footer_lines += 2.0;
				}
				let top_body =
					lines * line_height + if has_side_thumb { field_height } else { 0.0 };
				let top_height = if has_side_thumb {
					top_body.max(88.0)
				} else {
					top_body + field_height
				};
				let bottom_thumb = if !has_side_thumb
					&& e.thumbnail.is_some()
					&& stage.is_none()
					&& !web_video && large.is_none()
					&& !gallery_uses_thumbnail
				{
					88.0
				} else {
					0.0
				};
				20.0 + top_height + image_height + bottom_thumb + footer_lines * line_height + 6.0
			};
		index += count;
	}
	height
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn poll_result_renders_extreme_vote_counts_without_overflow() {
		for (votes, total, expected) in [
			(u64::MAX, u64::MAX, "100%"),
			(10, 20, "50%"),
			(21, 20, "100%"),
			(0, 0, "0%"),
		] {
			let mut message = test_support::message(1, model::Id(2));
			message.embeds.push(Embed {
				kind: "poll_result".into(),
				fields: [
					("victor_answer_text", "Synthetic".into()),
					("victor_answer_votes", votes.to_string()),
					("total_votes", total.to_string()),
				]
				.into_iter()
				.map(|(name, value)| model::EmbedField {
					name: name.into(),
					value,
					..Default::default()
				})
				.collect(),
				..Default::default()
			});
			let ctx = egui::Context::default();
			let mut badge_fill = None;
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(640.0, 200.0),
					)),
					..Default::default()
				},
				|ui| {
					badge_fill = Some(crate::design::palette(ui).positive_fill());
					assert!(!poll_result(ui, &message, false));
				},
			);
			assert!(
				output.shapes.iter().any(|shape| {
					matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text.contains(expected))
				}),
				"expected {expected} for {votes}/{total}"
			);
			assert!(output.shapes.iter().any(|shape| {
				matches!(
					&shape.shape,
					egui::Shape::Circle(circle) if Some(circle.fill) == badge_fill
				)
			}));
			output.drop_without_applying_deltas();
		}
	}

	#[test]
	fn youtube_links_resolve_only_bounded_public_video_ids_and_start_times() {
		for (url, start) in [
			("https://youtu.be/fT6TIXnmv-s", 0),
			("https://youtu.be/fT6TIXnmv-s?t=1m2s", 62),
			("https://www.youtube.com/watch?v=fT6TIXnmv-s&start=12", 12),
			("https://www.youtube.com/shorts/fT6TIXnmv-s", 0),
			("https://www.youtube.com/live/fT6TIXnmv-s", 0),
			("https://www.youtube.com/v/fT6TIXnmv-s", 0),
			("https://www.youtube-nocookie.com/embed/fT6TIXnmv-s", 0),
		] {
			let embed = Embed {
				url: Some(url.into()),
				..Default::default()
			};
			assert_eq!(
				youtube_video(&embed),
				model::YouTubeVideo::new("fT6TIXnmv-s", start)
			);
		}
		// Extensionless proxied embed video with video/* content_type preserves content_type on
		// the synthetic Attachment so the desktop worker's candidate re-validation agrees.
		let proxy = "https://images-ext-1.discordapp.net/external/hash/https/example.org/stream";
		let extless = native_video(&Embed {
			kind: "video".into(),
			video: Some(model::EmbedMedia {
				proxy_url: Some(proxy.into()),
				content_type: Some("video/mp4".into()),
				width: 1280,
				height: 720,
				..Default::default()
			}),
			..Default::default()
		})
		.expect("video/* content_type admits extensionless Discord proxy");
		assert_eq!(extless.media.content_type.as_deref(), Some("video/mp4"));
		assert_eq!(
			crate::video::embedded_video_url(&extless.media)
				.unwrap()
				.as_str(),
			proxy
		);
		// Instagram fixer Reel links qualify for explicit social video page resolution.
		let fixer_reel = native_video(&Embed {
			kind: "link".into(),
			url: Some("https://kkinstagram.com/reel/synthetic123/".into()),
			..Default::default()
		})
		.expect("Instagram fixer reel resolves via social video page");
		assert_eq!(
			fixer_reel.media.url.as_deref(),
			Some("https://kkinstagram.com/reel/synthetic123/")
		);
		for raw in [
			"https://youtu.be/short",
			"https://youtu.be/fT6TIXnmv-s/extra",
			"https://www.youtube.com/playlist?list=synthetic",
			"https://youtube.com.evil.test/watch?v=fT6TIXnmv-s",
			"https://user@youtu.be/fT6TIXnmv-s",
			"https://youtu.be:444/fT6TIXnmv-s",
			"javascript:alert(1)",
		] {
			assert!(
				youtube_video(&Embed {
					url: Some(raw.into()),
					..Default::default()
				})
				.is_none(),
				"{raw}"
			);
		}
		assert_eq!(youtube_start("9999999999999999999999999999h"), None);
		assert_eq!(youtube_start("1m2s"), Some(62));
		assert!(model::YouTubeVideo::new("<script>", 0).is_none());
	}

	#[test]
	fn social_thumbnails_use_full_media_and_group_without_changing_bot_cards() {
		let mut embeds = gallery_embeds(3);
		for (index, embed) in embeds.iter_mut().enumerate() {
			embed.url = Some("https://vxtwitter.com/synthetic/status/1".into());
			embed.thumbnail = embed.image.take();
			if index == 0 {
				embed.description = Some("A synthetic post".into());
			}
			assert!(large_thumbnail(embed).is_some());
		}
		assert_eq!(gallery_len(&embeds), 3);
		for url in [
			"https://x.com/synthetic/status/1",
			"https://www.instagram.com/reel/synthetic",
			"https://www.oginstagram.com/reel/synthetic",
		] {
			embeds[0].url = Some(url.into());
			embeds[0].thumbnail.as_mut().unwrap().width = 720;
			embeds[0].thumbnail.as_mut().unwrap().height = 1280;
			assert!(
				large_thumbnail(&embeds[0]).is_some(),
				"portrait photos belong below the text"
			);
		}
		embeds[0].url = Some("https://example.org/bot".into());
		assert!(large_thumbnail(&embeds[0]).is_none());
	}

	#[test]
	fn provider_poster_keyboard_play_never_opens_the_image_viewer() {
		for (source, youtube, poster, has_video) in [
			("https://youtu.be/fT6TIXnmv-s", true, true, true),
			("https://youtu.be/fT6TIXnmv-s", true, false, true),
			("https://example.org/synthetic/player", false, true, true),
			(
				"https://www.instagram.com/reel/fixture/?igsh=fixture",
				false,
				true,
				false,
			),
			(
				"https://www.oginstagram.com/reel/fixture",
				false,
				true,
				false,
			),
			(
				"https://www.reddit.com/mediaembed/fixture",
				false,
				true,
				false,
			),
			("https://v.redd.it/fixture", false, false, false),
			("https://www.instagram.com/p/fixture/", false, true, true),
			("https://redd.it/abc123", false, true, true),
		] {
			let mut message = test_support::message(1, model::Id(2));
			message.embeds = vec![Embed {
				kind: if has_video { "video" } else { "link" }.into(),
				url: Some(source.into()),
				video: has_video.then(|| model::EmbedMedia {
					url: Some(
						if youtube {
							"https://www.youtube.com/embed/fT6TIXnmv-s"
						} else {
							"https://example.org/synthetic/embed"
						}
						.into(),
					),
					..Default::default()
				}),
				thumbnail: poster.then(|| model::EmbedMedia {
					width: 960,
					height: 540,
					..Default::default()
				}),
				..Default::default()
			}];
			let ctx = egui::Context::default();
			let mut video = crate::video::VideoUi::default();
			let mut opening = None;
			let mut download = DownloadUi::default();
			let mut frame = |events| {
				ctx.run_ui(
					egui::RawInput {
						events,
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(480.0, 800.0),
						)),
						..Default::default()
					},
					|ui| {
						show(
							ui,
							&message,
							&mut FormatCache::default(),
							&mut Avatars::default(),
							&mut opening,
							&mut None,
							&mut download,
							&mut crate::profiles::ProfileSession::default(),
							&mut video,
							&client_core::State::default(),
							crate::design::MessageCardSurface::Conversation,
							false,
						);
					},
				)
				.drop_without_applying_deltas();
			};
			frame(vec![]);
			for key in [egui::Key::Tab, egui::Key::Enter] {
				frame(vec![egui::Event::Key {
					key,
					physical_key: None,
					pressed: true,
					repeat: false,
					modifiers: egui::Modifiers::NONE,
				}]);
			}
			assert!(download.embed_view_request.is_none());
			if youtube {
				assert!(opening.is_none());
				assert_eq!(
					video.provider.as_ref().unwrap().target,
					model::YouTubeVideo::new("fT6TIXnmv-s", 0).unwrap()
				);
				assert!(video.provider.as_ref().unwrap().start_requested);
				assert!(video.active.is_none());
			} else if crate::video::social_video_page(source).is_some() {
				assert!(opening.is_none());
				assert!(matches!(video.command, Some(crate::VideoCommand::Play(..))));
			} else {
				assert_eq!(opening.as_deref(), Some(source));
				assert!(video.provider.is_none());
			}
		}
	}

	#[test]
	fn playable_reddit_and_instagram_sources_survive_partial_video_metadata() {
		let proxy =
			"https://media.discordapp.net/external/hash/https/v.redd.it/fixture/DASH_720.mp4";
		for (original, size) in [
			(
				"https://v.redd.it/fixture/DASH_720.mp4?source=fallback",
				(960, 540),
			),
			(
				"https://www.oginstagram.com/offload/fixture/1?v=3&sig=a%2Fb",
				(720, 1280),
			),
		] {
			let embed = Embed {
				kind: "link".into(),
				url: Some(original.into()),
				video: Some(model::EmbedMedia {
					url: Some("https://www.reddit.com/mediaembed/fixture".into()),
					proxy_url: Some(proxy.into()),
					..Default::default()
				}),
				thumbnail: Some(model::EmbedMedia {
					width: size.0,
					height: size.1,
					..Default::default()
				}),
				..Default::default()
			};
			let clip = native_video(&embed).unwrap();
			assert_eq!((clip.media.width, clip.media.height), size);
			let sources = crate::video::embedded_video_candidates(&clip.media);
			assert_eq!(
				sources.iter().map(url::Url::as_str).collect::<Vec<_>>(),
				[proxy, original]
			);
			let mut no_proxy = embed;
			no_proxy.video.as_mut().unwrap().proxy_url = None;
			assert_eq!(
				native_video(&no_proxy).unwrap().media.url.as_deref(),
				Some(original)
			);
		}
		for raw in [
			"https://www.instagram.com/p/fixture",
			"https://redd.it/abc123",
			"https://www.reddit.com/r/synthetic/comments/fixture/album/",
			"https://oginstagram.com.example/reel/fixture",
			"https://www.oginstagram.com:444/reel/fixture",
		] {
			assert!(!web_video(&Embed {
				url: Some(raw.into()),
				..Default::default()
			}));
		}
	}

	#[test]
	fn source_fallback_requires_a_safe_url_without_an_existing_source_action() {
		let mut message = test_support::message(1, model::Id(2));
		let mut embed = Embed {
			kind: "rich".into(),
			url: Some("https://example.org/post/1".into()),
			..Default::default()
		};
		let mut cache = FormatCache::default();
		assert_eq!(
			source_fallback(&message, &embed, &mut cache, true),
			embed.url
		);
		for content in [
			"https://example.org/post/1",
			"[Read the post](https://example.org/post/1)",
		] {
			message.content = content.into();
			assert_eq!(source_fallback(&message, &embed, &mut cache, true), None);
		}
		for content in [
			"https://example.org/post/12",
			"`https://example.org/post/1`",
		] {
			message.content = content.into();
			assert_eq!(
				source_fallback(&message, &embed, &mut cache, true),
				embed.url
			);
		}
		embed.title = Some("A linked title".into());
		assert_eq!(source_fallback(&message, &embed, &mut cache, true), None);
		embed.title = Some(String::new());
		embed.author = Some(model::EmbedAuthor {
			name: "Author".into(),
			url: embed.url.clone(),
			..Default::default()
		});
		assert_eq!(source_fallback(&message, &embed, &mut cache, true), None);
		embed.provider = embed.author.take();
		assert_eq!(source_fallback(&message, &embed, &mut cache, true), None);
		embed.provider = None;
		embed.kind = "video".into();
		assert_eq!(source_fallback(&message, &embed, &mut cache, true), None);
		embed.kind = "rich".into();
		embed.video = Some(model::EmbedMedia::default());
		assert_eq!(source_fallback(&message, &embed, &mut cache, true), None);
		embed.video = None;
		for url in [
			None,
			Some("javascript:alert(1)"),
			Some("https://user:password@example.org/post/1"),
		] {
			embed.url = url.map(str::to_owned);
			assert_eq!(source_fallback(&message, &embed, &mut cache, true), None);
		}
	}

	#[test]
	fn untitled_card_source_author_and_provider_dispatch_their_own_urls() {
		fn text_center(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
			match shape {
				egui::Shape::Text(text) if text.galley.job.text == label => {
					Some(text.pos + text.galley.rect.center().to_vec2())
				}
				egui::Shape::Vec(shapes) => {
					shapes.iter().find_map(|shape| text_center(shape, label))
				}
				_ => None,
			}
		}
		for footer in [true, false] {
			let source_label = crate::i18n::translate("embeds-link-open-link");
			for (label, url) in [
				(
					if footer { "X" } else { &source_label },
					"https://example.org/post/1",
				),
				("Author", "https://example.org/author"),
				("Provider", "https://example.org/provider"),
			] {
				let mut message = test_support::message(1, model::Id(2));
				message.content = "A post without its URL in the message".into();
				message.embeds = vec![Embed {
					kind: "rich".into(),
					url: Some("https://example.org/post/1".into()),
					author: Some(model::EmbedAuthor {
						name: "Author".into(),
						url: Some("https://example.org/author".into()),
						..Default::default()
					}),
					provider: Some(model::EmbedAuthor {
						name: "Provider".into(),
						url: Some("https://example.org/provider".into()),
						..Default::default()
					}),
					footer: footer.then(|| model::EmbedFooter {
						text: "X".into(),
						..Default::default()
					}),
					..Default::default()
				}];
				let ctx = egui::Context::default();
				let mut opening = None;
				let mut cache = FormatCache::default();
				let mut images = Avatars::default();
				let mut frame = |events| {
					ctx.run_ui(
						egui::RawInput {
							screen_rect: Some(egui::Rect::from_min_size(
								egui::Pos2::ZERO,
								egui::vec2(640.0, 700.0),
							)),
							events,
							..Default::default()
						},
						|ui| {
							show(
								ui,
								&message,
								&mut cache,
								&mut images,
								&mut opening,
								&mut None,
								&mut DownloadUi::default(),
								&mut crate::profiles::ProfileSession::default(),
								&mut crate::video::VideoUi::default(),
								&client_core::State::default(),
								crate::design::MessageCardSurface::Conversation,
								false,
							);
						},
					)
				};
				frame(vec![]).drop_without_applying_deltas();
				let output = frame(vec![]);
				let pos = output
					.shapes
					.iter()
					.find_map(|shape| text_center(&shape.shape, label))
					.expect(label);
				output.drop_without_applying_deltas();
				for pressed in [true, false] {
					frame(vec![
						egui::Event::PointerMoved(pos),
						egui::Event::PointerButton {
							pos,
							button: egui::PointerButton::Primary,
							pressed,
							modifiers: egui::Modifiers::NONE,
						},
					])
					.drop_without_applying_deltas();
				}
				assert_eq!(opening.as_deref(), Some(url), "{label}, footer={footer}");
			}
		}
	}

	#[test]
	fn image_previews_dispatch_copy_and_save_without_opening_links() {
		for variant in 0..6 {
			for (copy, hide_media_links) in
				[(true, false), (false, false), (true, true), (false, true)]
			{
				let mut message = test_support::message(1, model::Id(2));
				let media = model::EmbedMedia {
					url: Some("https://cdn.discordapp.com/attachments/2/42/preview.png".into()),
					width: if variant == 5 { 640 } else { 160 },
					height: if variant == 5 { 360 } else { 90 },
					..Default::default()
				};
				message.embeds = vec![Embed {
					kind: match variant {
						0 | 4 => "image",
						1 => "gifv",
						5 => "article",
						_ => "rich",
					}
					.into(),
					url: Some("https://example.org/post".into()),
					image: (!matches!(variant, 3 | 5)).then(|| media.clone()),
					thumbnail: matches!(variant, 3 | 5).then(|| media.clone()),
					..Default::default()
				}];
				if hide_media_links {
					message.content = message.embeds[0].url.clone().unwrap();
				}
				if variant == 4 {
					message.embeds.push(message.embeds[0].clone());
					message.embeds[0].image.as_mut().unwrap().url =
						Some("https://cdn.discordapp.com/attachments/2/43/other.png".into());
				}
				let ctx = egui::Context::default();
				let mut images = Avatars::default();
				let mut cache = FormatCache::default();
				let mut opening = None;
				let mut download = DownloadUi::default();
				let mut frame = |events| {
					ctx.run_ui(
						egui::RawInput {
							screen_rect: Some(egui::Rect::from_min_size(
								egui::Pos2::ZERO,
								egui::vec2(640.0, 700.0),
							)),
							events,
							..Default::default()
						},
						|ui| {
							let mut profile = crate::profiles::ProfileSession::default();
							assert!(
								show(
									ui,
									&message,
									&mut cache,
									&mut images,
									&mut opening,
									&mut None,
									&mut download,
									&mut profile,
									&mut crate::video::VideoUi::default(),
									&client_core::State::default(),
									crate::design::MessageCardSurface::Conversation,
									hide_media_links,
								)
								.gif_favorite
								.is_none()
							);
						},
					)
				};
				frame(vec![]).drop_without_applying_deltas();
				let output = frame(vec![]);
				let expected_radius = egui::CornerRadius::same(if variant == 4 { 8 } else { 5 });
				let pos = output
					.shapes
					.iter()
					.filter_map(|shape| match &shape.shape {
						egui::Shape::Rect(shape)
							if shape.corner_radius == expected_radius
								&& shape.rect.width() > 40.0
								&& shape.rect.height() > 30.0 =>
						{
							Some(shape.rect)
						}
						_ => None,
					})
					.next_back()
					.expect("rendered image");
				assert_eq!(
					output.shapes.iter().any(|shape| matches!(&shape.shape,
						egui::Shape::Text(text) if text.galley.job.text == crate::i18n::translate("embeds-link-open-link")
					)),
					variant != 1 && !hide_media_links,
					"source action for media variant {variant}"
				);
				if variant == 5 {
					assert!(pos.width() > 300.0 && pos.height() > 150.0);
				}
				let pos = pos.center();
				output.drop_without_applying_deltas();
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
				let output = frame(vec![]);
				let label = if copy { "Copy Image" } else { "Save Image" };
				let target = output
					.shapes
					.iter()
					.find_map(|shape| match &shape.shape {
						egui::Shape::Text(text) if text.galley.job.text == label => {
							Some(text.pos + text.galley.rect.center().to_vec2())
						}
						_ => None,
					})
					.unwrap_or_else(|| panic!("missing {label} for embed variant {variant}"));
				output.drop_without_applying_deltas();
				for pressed in [true, false] {
					frame(vec![
						egui::Event::PointerMoved(target),
						egui::Event::PointerButton {
							pos: target,
							button: egui::PointerButton::Primary,
							pressed,
							modifiers: egui::Modifiers::NONE,
						},
					])
					.drop_without_applying_deltas();
				}
				assert_eq!(download.embed_request, Some((media, copy)));
				assert!(
					download.request.is_none()
						&& download.copy_request.is_none()
						&& opening.is_none()
				);
			}
		}
	}

	#[test]
	fn proxied_videos_play_in_app_without_provider_webviews() {
		let youtube = Embed {
			kind: "video".into(),
			title: Some("Synthetic clip".into()),
			url: Some("https://www.youtube.com/watch?v=KwRSAfoW5uo".into()),
			thumbnail: Some(model::EmbedMedia {
				url: Some("https://i.ytimg.com/vi/KwRSAfoW5uo/hqdefault.jpg".into()),
				width: 160,
				height: 160,
				..Default::default()
			}),
			video: Some(model::EmbedMedia {
				url: Some("https://www.youtube.com/embed/KwRSAfoW5uo?start=5".into()),
				width: 1280,
				height: 720,
				..Default::default()
			}),
			..Default::default()
		};
		assert!(native_video(&youtube).is_none());
		let mut proxied_html = youtube.clone();
		proxied_html.video.as_mut().unwrap().proxy_url = Some(
			"https://media.discordapp.net/external/hash/https/www.youtube.com/embed/KwRSAfoW5uo"
				.into(),
		);
		assert!(native_video(&proxied_html).is_none());
		assert!(youtube_video(&proxied_html).is_some());
		let mut x = youtube.clone();
		x.thumbnail.as_mut().unwrap().width = 480;
		x.thumbnail.as_mut().unwrap().height = 360;
		x.video = Some(model::EmbedMedia {
			url: Some("https://video.twimg.com/ext_tw_video/1/pu/vid/1280x720/a.mp4?tag=12".into()),
			proxy_url: Some(
				"https://media.discordapp.net/external/h/https/video.twimg.com/a.mp4".into(),
			),
			width: 1280,
			height: 720,
			..Default::default()
		});
		let clip = native_video(&x).unwrap();
		assert!(clip.is_video() && crate::video::is_embedded(&clip));
		for embed in [x] {
			let mut without_poster = embed.clone();
			without_poster.thumbnail = None;
			assert_eq!(
				estimated_height(std::slice::from_ref(&embed), 480.0, 14.0),
				estimated_height(std::slice::from_ref(&without_poster), 480.0, 14.0),
				"a player poster must not reserve another thumbnail row"
			);
			let mut message = test_support::message(1, model::Id(2));
			message.embeds = vec![embed];
			let ctx = egui::Context::default();
			let mut video = crate::video::VideoUi::default();
			let mut frame = |events| {
				ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(640.0, 800.0),
						)),
						events,
						..Default::default()
					},
					|ui| {
						show(
							ui,
							&message,
							&mut FormatCache::default(),
							&mut Avatars::default(),
							&mut None,
							&mut None,
							&mut DownloadUi::default(),
							&mut crate::profiles::ProfileSession::default(),
							&mut video,
							&client_core::State::default(),
							crate::design::MessageCardSurface::Conversation,
							false,
						);
					},
				)
				.drop_without_applying_deltas();
			};
			frame(vec![]);
			// Title link, then the player.
			for key in [egui::Key::Tab, egui::Key::Tab, egui::Key::Enter] {
				frame(vec![egui::Event::Key {
					key,
					physical_key: None,
					pressed: true,
					repeat: false,
					modifiers: egui::Modifiers::NONE,
				}]);
			}
			assert!(
				matches!(video.command, Some(crate::video::VideoCommand::Play(ref a, _)) if **a == clip)
			);
		}
	}

	fn gallery_embeds(count: usize) -> Vec<Embed> {
		(0..count)
			.map(|index| Embed {
				kind: "rich".into(),
				url: Some("https://example.com/gallery".into()),
				image: Some(model::EmbedMedia {
					url: Some(format!(
						"https://cdn.discordapp.com/attachments/1/2/{index}.png"
					)),
					width: 640,
					height: 360,
					..Default::default()
				}),
				..Default::default()
			})
			.collect()
	}

	#[test]
	fn gallery_groups_only_related_images_and_preserves_independent_content() {
		let mut embeds = gallery_embeds(3);
		embeds[0].title = Some("Gallery title".into());
		assert_eq!(gallery_len(&embeds), 3);
		assert!(estimated_height(&embeds, 480.0, 14.0) < 3.0 * 300.0);
		embeds[1].title = embeds[0].title.clone();
		assert_eq!(gallery_len(&embeds), 3);
		for variant in 0..7 {
			let mut separate = embeds.clone();
			match variant {
				0 => separate[1].url = Some("https://example.com/other".into()),
				1 => separate.iter_mut().for_each(|e| e.url = None),
				2 => separate
					.iter_mut()
					.for_each(|e| e.url = Some(String::new())),
				3 => separate[1].title = Some("Independent title".into()),
				4 => separate[1].image = None,
				5 => separate[1].video = Some(Default::default()),
				_ => separate[1].kind = "gifv".into(),
			}
			assert_eq!(gallery_len(&separate), 1, "variant {variant}");
		}
		assert_eq!(gallery_len(&[]), 0);
		assert_eq!(
			gallery_len(&gallery_embeds(model::MAX_EMBEDS)),
			model::MAX_EMBEDS
		);
	}

	#[test]
	fn gallery_tiles_fit_without_overlap_and_request_each_image_viewer() {
		for theme in [egui::Theme::Dark, egui::Theme::Light] {
			for width in [96.0, 240.0, 456.0] {
				for count in [2, 3, 4, 10] {
					let rects: Vec<_> = (0..count).map(|i| gallery_rect(count, i, width)).collect();
					for (i, rect) in rects.iter().enumerate() {
						assert!(rect.width() > 0.0 && rect.right() <= width);
						assert!(rects[..i].iter().all(|other| !rect.intersects(*other)));
					}
					if count == 3 {
						assert_eq!(rects[0].height(), width);
						assert_eq!(rects[0].bottom(), rects[2].bottom());
						assert_eq!(rects[1].left(), rects[2].left());
					}
					let ctx = egui::Context::default();
					ctx.set_theme(theme);
					let embeds = gallery_embeds(count);
					let expected_items: Vec<_> = embeds
						.iter()
						.map(|e| e.image.as_ref().unwrap().clone())
						.collect();
					let mut images = Avatars::default();
					let mut download = DownloadUi::default();
					let mut origin = egui::Pos2::ZERO;
					let mut frame = |events| {
						ctx.run_ui(
							egui::RawInput {
								screen_rect: Some(egui::Rect::from_min_size(
									egui::Pos2::ZERO,
									egui::vec2(width + 16.0, 1400.0),
								)),
								events,
								..Default::default()
							},
							|ui| {
								ui.set_width(width);
								origin = ui.cursor().min;
								gallery(
									ui,
									&embeds,
									&mut images,
									model::Id(42),
									&mut download,
									false,
								);
							},
						)
						.drop_without_applying_deltas();
						(origin, download.embed_view_request.take())
					};
					frame(vec![]);
					let (origin, _) = frame(vec![]);
					for (i, rect) in rects.iter().enumerate() {
						let pos = rect.center() + origin.to_vec2();
						frame(vec![
							egui::Event::PointerMoved(pos),
							egui::Event::PointerButton {
								pos,
								button: egui::PointerButton::Primary,
								pressed: true,
								modifiers: Default::default(),
							},
						]);
						let (_, opened) = frame(vec![egui::Event::PointerButton {
							pos,
							button: egui::PointerButton::Primary,
							pressed: false,
							modifiers: Default::default(),
						}]);
						assert_eq!(opened, Some((model::Id(42), expected_items.clone(), i)));
					}
					assert_eq!(images.take_requests().len(), count);
				}
			}
		}
	}

	#[test]
	fn hide_media_links_requires_matching_visible_media_without_caption_or_spoiler() {
		let mut message = test_support::message(1, model::Id(1));
		message.content = "https://klipy.com/gifs/waving-lizard".into();
		message.embeds = vec![Embed {
			kind: "gifv".into(),
			url: Some(message.content.clone()),
			thumbnail: Some(model::EmbedMedia::default()),
			..Default::default()
		}];
		assert!(standalone_media_links(&message));
		message.embeds_suppressed = true;
		assert!(!standalone_media_links(&message));
		message.embeds_suppressed = false;
		message.content.insert_str(0, "Hello! ");
		assert!(!standalone_media_links(&message));
		message.content = "https://example.com/other.gif".into();
		assert!(!standalone_media_links(&message));
		message.content = message.embeds[0].url.clone().unwrap();
		message.embeds[0].kind = "rich".into();
		assert!(!standalone_media_links(&message));
	}

	#[test]
	fn text_spoilers_do_not_hide_ordinary_media_but_keep_reply_previews_conservative() {
		let mut message = test_support::message(1, model::Id(1));
		message.embeds = vec![Embed::default()];
		message.attachments = vec![model::Attachment {
			duration_ms: None,
			waveform: Vec::new(),
			id: model::Id(2),
			filename: "photo.png".into(),
			description: None,
			content_type: Some("image/png".into()),
			size: 1,
			media: Default::default(),
			spoiler: false,
		}];
		message.content = "Ordinary text".into();
		assert!(!has_spoilers(&message));
		message.content = "Ordinary text ||hidden text||".into();
		assert!(!has_media_spoilers(&message));
		assert!(has_spoilers(&message));
		message.content.clear();
		for field in 0..10 {
			let mut guarded = message.clone();
			let embed = &mut guarded.embeds[0];
			match field {
				0 => guarded.attachments[0].spoiler = true,
				1 => guarded.attachments[0].filename = "SPOILER_photo.png".into(),
				2 => guarded.attachments[0].description = Some("||hidden||".into()),
				3 => embed.title = Some("||hidden||".into()),
				4 => embed.description = Some("||hidden||".into()),
				5 => embed.fields.push(model::EmbedField {
					name: "||hidden||".into(),
					..Default::default()
				}),
				6 => embed.fields.push(model::EmbedField {
					value: "||hidden||".into(),
					..Default::default()
				}),
				7 => {
					embed.author = Some(model::EmbedAuthor {
						name: "||hidden||".into(),
						..Default::default()
					})
				}
				8 => {
					embed.provider = Some(model::EmbedAuthor {
						name: "||hidden||".into(),
						..Default::default()
					})
				}
				_ => {
					embed.footer = Some(model::EmbedFooter {
						text: "||hidden||".into(),
						..Default::default()
					})
				}
			}
			assert!(has_media_spoilers(&guarded), "media safety field {field}");
			assert!(has_spoilers(&guarded), "reply safety field {field}");
		}
	}

	/// Adjacent fields render through the same field-column code path with no explicit
	/// id_salt of their own, so egui's auto-assigned widget ids can land on the same value
	/// for two different fields (data-dependent on their wrapped line counts) unless each
	/// field is given its own id namespace. Regression for that: egui paints a "used the
	/// same ID" debug warning (gated on `debug_assertions`, which test builds have on) when
	/// two same-frame widgets collide, so its absence here confirms the fields stay isolated.
	#[test]
	fn adjacent_fields_do_not_share_widget_ids() {
		let mut message = test_support::message(1, model::Id(2));
		message.embeds = vec![Embed {
			kind: "rich".into(),
			description: Some(
				"For tutorials & guides, please check out our [Help Center](https://example.org/help)"
					.into(),
			),
			fields: vec![
				model::EmbedField {
					name: "No Staff Applications".into(),
					value: "We are currently **not looking** for staff, please do not open tickets asking to join the team.".into(),
					inline: false,
				},
				model::EmbedField {
					name: "Second field".into(),
					value: "Some other body text that also wraps to more than one line at this width.".into(),
					inline: false,
				},
			],
			..Default::default()
		}];
		let ctx = egui::Context::default();
		let mut images = Avatars::default();
		let mut cache = FormatCache::default();
		let mut opening = None;
		let mut download = DownloadUi::default();
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(640.0, 700.0),
				)),
				..Default::default()
			},
			|ui| {
				let mut profile = crate::profiles::ProfileSession::default();
				show(
					ui,
					&message,
					&mut cache,
					&mut images,
					&mut opening,
					&mut None,
					&mut download,
					&mut profile,
					&mut crate::video::VideoUi::default(),
					&client_core::State::default(),
					crate::design::MessageCardSurface::Conversation,
					false,
				);
			},
		);
		for shape in &output.shapes {
			if let egui::epaint::Shape::Text(text) = &shape.shape {
				assert!(
					!text.galley.job.text.contains("widget ID"),
					"egui reported a widget id clash: {:?}",
					text.galley.job.text
				);
			}
		}
		output.drop_without_applying_deltas();
	}

	/// Paused GIFs wear a "GIF" label; the favorite star appears only while hovered.
	#[test]
	fn gif_overlay_labels_paused_gifs_and_drops_the_star_in_on_hover() {
		let ctx = egui::Context::default();
		let media = egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(200.0, 120.0));
		let star_size = egui::Vec2::splat(30.0);
		let gif = egui::Id::unique("gif");
		let mut tick = 0;
		// One stable GIF id and 60 Hz frames, so the star's animation is followed frame by frame.
		let mut frame = |pointer: Option<egui::Pos2>, playing: bool| {
			tick += 1;
			let mut sense = egui::Sense::hover();
			let output = ctx.run_ui(
				egui::RawInput {
					time: Some(f64::from(tick) / 60.0),
					predicted_dt: 1.0 / 60.0,
					events: pointer
						.map(|pos| vec![egui::Event::PointerMoved(pos)])
						.unwrap_or_default(),
					..Default::default()
				},
				|ui| {
					let response = ui.interact(media, gif, egui::Sense::click());
					sense = favorite_star(ui, &response, false, playing).sense;
				},
			);
			let mut texts = Vec::new();
			let mut star_top = None;
			for shape in &output.shapes {
				match &shape.shape {
					egui::Shape::Text(text) => texts.push(text.galley.job.text.clone()),
					egui::Shape::Rect(rect) if rect.rect.size() == star_size => {
						star_top = Some(rect.rect.top());
					}
					_ => {}
				}
			}
			output.drop_without_applying_deltas();
			(texts, star_top, sense)
		};
		let (texts, star, sense) = frame(None, false);
		assert!(texts.iter().any(|text| text == "GIF"));
		assert_eq!(star, None, "no star until the GIF is hovered");
		assert!(
			sense.is_focusable(),
			"the hidden star stays reachable with Tab"
		);
		assert!(!sense.senses_click(), "the hidden star takes no clicks");
		let (texts, _, _) = frame(None, true);
		assert!(texts.is_empty(), "playing GIFs carry no label");

		let rest = media.top() + 6.0;
		let mut steps = Vec::new();
		for _ in 0..20 {
			let (texts, star, sense) = frame(Some(media.center()), true);
			assert!(texts.is_empty());
			steps.push((
				star.expect("hovering paints the star"),
				sense.senses_click(),
			));
		}
		let (top, clickable) = *steps.last().unwrap();
		assert_eq!(top, rest, "the star settles in the corner");
		assert!(clickable);
		for &(top, clickable) in &steps {
			let shown = 1.0 - (rest - top) / 8.0;
			assert!(
				(0.0..=1.0).contains(&shown),
				"the star drops from above: {top}"
			);
			// Clicks are only taken once the star is mostly shown.
			assert_eq!(clickable, shown > 0.5, "click threshold at shown = {shown}");
		}
		assert!(
			steps
				.iter()
				.any(|&(top, clickable)| top < rest - 1.0 && !clickable),
			"the drop-in passes through a partly shown, unclickable star"
		);
		assert!(
			steps
				.iter()
				.any(|&(top, clickable)| top < rest && clickable),
			"the star turns clickable before it settles"
		);
	}

	/// An X/Twitter link card, shaped like the service's: author, text, footer and time.
	#[test]
	fn tweet_card_puts_footer_and_time_on_one_line_without_a_source_link() {
		let _clock = crate::local_time::pin_now(
			time::OffsetDateTime::parse(
				"2026-10-14T12:00:00Z",
				&time::format_description::well_known::Rfc3339,
			)
			.unwrap(),
		);
		let mut message = test_support::message(1, model::Id(2));
		message.content = "https://x.com/synthetic/status/1".into();
		message.embeds = vec![Embed {
			kind: "rich".into(),
			url: Some(message.content.clone()),
			description: Some("A synthetic post".into()),
			author: Some(model::EmbedAuthor {
				name: "Synthetic (@synthetic)".into(),
				url: Some("https://x.com/synthetic".into()),
				..Default::default()
			}),
			footer: Some(model::EmbedFooter {
				text: "X".into(),
				..Default::default()
			}),
			timestamp: Some("2026-10-12T17:37:03.721000+00:00".into()),
			..Default::default()
		}];
		let ctx = egui::Context::default();
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(640.0, 700.0),
				)),
				..Default::default()
			},
			|ui| {
				show(
					ui,
					&message,
					&mut FormatCache::default(),
					&mut Avatars::default(),
					&mut None,
					&mut None,
					&mut DownloadUi::default(),
					&mut crate::profiles::ProfileSession::default(),
					&mut crate::video::VideoUi::default(),
					&client_core::State::default(),
					crate::design::MessageCardSurface::Conversation,
					false,
				);
			},
		);
		let mut painted = Vec::new();
		fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
			match shape {
				egui::Shape::Text(text) => out.push(text.galley.job.text.clone()),
				egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, out)),
				_ => {}
			}
		}
		output
			.shapes
			.iter()
			.for_each(|shape| walk(&shape.shape, &mut painted));
		output.drop_without_applying_deltas();
		let footer = painted
			.iter()
			.find(|text| text.starts_with("X • "))
			.unwrap_or_else(|| panic!("{painted:?}"));
		// Tests pin UTC; the clock style is whatever the process last set.
		assert!(
			footer.contains("2026")
				&& (footer.ends_with(", 17:37") || footer.ends_with(", 5:37 PM")),
			"{footer}"
		);
		assert!(painted.iter().any(|text| text == "Synthetic (@synthetic)"));
		assert!(!painted.iter().any(|text| text.contains("Open source")));
		assert!(!painted.iter().any(|text| text.contains("2026-10-12T")));
	}

	#[test]
	fn embed_mentions_inline_headings_and_channel_clicks_work() {
		let mut state = test_support::chat_demo_state();
		state
			.permissions
			.replace(test_support::permission_snapshot(&state))
			.unwrap();
		let channel = state.selected.unwrap();
		let guild = state.channel(channel).unwrap().guild.unwrap();
		let target_channel = state
			.channels
			.iter()
			.find(|c| c.guild == Some(guild) && c.id != channel && c.kind == 0)
			.unwrap()
			.clone();
		let target_role = model::permissions::Role {
			icon: None,
			unicode_emoji: None,
			id: model::Id(777_001),
			name: "ReleaseTeam".into(),
			bits: 0,
			color: 0xe67e22,
			secondary_color: None,
			tertiary_color: None,
			position: 1,
			hoist: false,
		};
		state
			.permissions
			.guilds
			.get_mut(&guild)
			.unwrap()
			.roles
			.get_or_insert_with(Vec::new)
			.push(target_role.clone());
		let mut message = test_support::message(50, channel);
		message.embeds = vec![Embed {
			kind: "rich".into(),
			url: Some("https://example.org/formatted-title".into()),
			title: Some("Release **v2** <t:1700000000:d>".into()),
			description: Some(format!(
				"See <#{}> and ping <@&{}>",
				target_channel.id.0, target_role.id.0
			)),
			fields: vec![model::EmbedField {
				name: "**Status** <t:1700000000:d>".into(),
				value: format!("Jump to <#{}>", target_channel.id.0),
				inline: false,
			}],
			..Default::default()
		}];
		let ctx = egui::Context::default();
		let mut opening = None;
		let mut channel_ref = None;
		let mut cache = FormatCache::default();
		let mut images = Avatars::default();
		let mut download = DownloadUi::default();
		let mut profile = crate::profiles::ProfileSession::default();
		let mut video = crate::video::VideoUi::default();
		let mut frame = |events| {
			ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(640.0, 700.0),
					)),
					events,
					..Default::default()
				},
				|ui| {
					show(
						ui,
						&message,
						&mut cache,
						&mut images,
						&mut opening,
						&mut channel_ref,
						&mut download,
						&mut profile,
						&mut video,
						&state,
						crate::design::MessageCardSurface::Conversation,
						false,
					);
				},
			)
		};
		frame(vec![]).drop_without_applying_deltas();
		let output = frame(vec![]);
		let mut texts = Vec::new();
		for shape in &output.shapes {
			crate::test_ui::visual_text(&shape.shape, &mut texts);
		}
		output.drop_without_applying_deltas();
		let joined: String = texts.iter().map(|(t, _)| t.as_str()).collect();
		assert!(
			joined.contains("Release v2") && !joined.contains("**v2**"),
			"inline markdown must format embed title: {joined}"
		);
		assert!(
			!joined.contains("<t:1700000000:d>"),
			"timestamps must format in embed titles and field names: {joined}"
		);
		assert!(
			joined.contains(&target_channel.name),
			"channel mention must resolve inside embed: {joined}"
		);
		assert!(
			joined.contains(&format!("@{}", target_role.name)),
			"role mention must resolve inside embed: {joined}"
		);
		let title_pos = texts
			.iter()
			.find(|(t, _)| t.contains("Release v2"))
			.unwrap()
			.1
			.center();
		for pressed in [true, false] {
			frame(vec![
				egui::Event::PointerMoved(title_pos),
				egui::Event::PointerButton {
					pos: title_pos,
					button: egui::PointerButton::Primary,
					pressed,
					modifiers: egui::Modifiers::NONE,
				},
			])
			.drop_without_applying_deltas();
		}
		let chan_pos = texts
			.iter()
			.find(|(t, _)| t.contains(&target_channel.name))
			.unwrap()
			.1
			.center();
		for pressed in [true, false] {
			frame(vec![
				egui::Event::PointerMoved(chan_pos),
				egui::Event::PointerButton {
					pos: chan_pos,
					button: egui::PointerButton::Primary,
					pressed,
					modifiers: egui::Modifiers::NONE,
				},
			])
			.drop_without_applying_deltas();
		}
		assert_eq!(
			opening.as_deref(),
			Some("https://example.org/formatted-title")
		);
		assert_eq!(channel_ref, Some(target_channel.id));
	}

	#[test]
	fn spoilered_url_hides_embed_while_code_logical_or_and_suppressed_embeds_do_not() {
		let mut message = test_support::message(60, model::Id(2));
		message.content = "Check ||https://example.org/pic.png?width=100||".into();
		message.embeds = vec![Embed {
			kind: "image".into(),
			url: Some("https://example.org/pic.png/".into()),
			image: Some(model::EmbedMedia {
				url: Some("https://example.org/pic.png".into()),
				width: 320,
				height: 200,
				..Default::default()
			}),
			..Default::default()
		}];
		assert!(has_media_spoilers(&message));
		assert!(has_spoilers(&message));

		message.content = "Normal text".into();
		message.embeds = vec![Embed {
			kind: "rich".into(),
			description: Some(
				"Use `if (a || b)` or:\n```rust\nlet ok = x || y;\n```\nand unpaired || bars"
					.into(),
			),
			..Default::default()
		}];
		assert!(!has_media_spoilers(&message));
		assert!(!has_spoilers(&message));

		message.embeds[0].title = Some("||real secret||".into());
		assert!(has_media_spoilers(&message));
		message.embeds_suppressed = true;
		assert!(!has_media_spoilers(&message));
	}

	#[test]
	fn thumbnail_gallery_does_not_double_render_and_gifv_lightbox_uses_video_media() {
		let mut message = test_support::message(70, model::Id(2));
		let mut embeds = gallery_embeds(2);
		for embed in &mut embeds {
			embed.url = Some("https://vxtwitter.com/synthetic/status/99".into());
			embed.thumbnail = embed.image.take();
		}
		embeds[0].description = Some("Multi-image social post".into());
		message.embeds = embeds.clone();
		let ctx = egui::Context::default();
		let mut images = Avatars::default();
		let mut download = DownloadUi::default();
		ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(640.0, 800.0),
				)),
				..Default::default()
			},
			|ui| {
				show(
					ui,
					&message,
					&mut FormatCache::default(),
					&mut images,
					&mut None,
					&mut None,
					&mut download,
					&mut crate::profiles::ProfileSession::default(),
					&mut crate::video::VideoUi::default(),
					&client_core::State::default(),
					crate::design::MessageCardSurface::Conversation,
					false,
				);
			},
		)
		.drop_without_applying_deltas();
		assert_eq!(
			images.take_requests().len(),
			2,
			"thumbnail gallery must request each tile once without duplicating tile 1 as side/bottom thumbnail"
		);

		let video_media = model::EmbedMedia {
			url: Some("https://media.tenor.com/abc/clip.mp4".into()),
			proxy_url: Some("https://images-ext-1.discordapp.net/external/abc/https/media.tenor.com/abc/clip.mp4".into()),
			width: 480,
			height: 270,
			..Default::default()
		};
		let gifv = Embed {
			kind: "gifv".into(),
			url: Some("https://tenor.com/view/synthetic-123".into()),
			thumbnail: Some(model::EmbedMedia {
				url: Some("https://media.tenor.com/abc/still.png".into()),
				width: 480,
				height: 270,
				..Default::default()
			}),
			video: Some(video_media.clone()),
			..Default::default()
		};
		assert_eq!(gifv_active_media(&gifv, None), Some(video_media.clone()));
		let att = crate::attachments::embed_attachment(model::Id(7), video_media);
		assert_eq!(att.filename, "clip.mp4");
		assert_eq!(att.size, 0);

		let blank = Embed {
			kind: "rich".into(),
			title: Some("   ".into()),
			description: Some("\n\t".into()),
			..Default::default()
		};
		assert!(is_blank_embed(
			&blank,
			std::slice::from_ref(&blank),
			false,
			false,
			None
		));
	}

	#[test]
	fn youtube_trailing_slashes_uppercase_start_rich_cards_and_unique_video_ids() {
		for (url, start) in [
			("https://youtu.be/fT6TIXnmv-s/", 0),
			("https://www.youtube.com/shorts/fT6TIXnmv-s/", 0),
			("https://www.youtube.com/live/fT6TIXnmv-s/", 0),
			("https://www.youtube-nocookie.com/embed/fT6TIXnmv-s/", 0),
			("https://youtu.be/fT6TIXnmv-s/?t=1H2M3S", 3723),
		] {
			assert_eq!(
				youtube_video(&Embed {
					kind: "video".into(),
					url: Some(url.into()),
					..Default::default()
				}),
				model::YouTubeVideo::new("fT6TIXnmv-s", start),
				"{url}"
			);
		}
		// Bot rich cards linking to YouTube without a video payload keep their image preview.
		let bot_card = Embed {
			kind: "rich".into(),
			url: Some("https://youtu.be/fT6TIXnmv-s".into()),
			image: Some(model::EmbedMedia {
				url: Some("https://cdn.discordapp.com/attachments/1/2/banner.png".into()),
				width: 640,
				height: 360,
				..Default::default()
			}),
			..Default::default()
		};
		assert!(youtube_video(&bot_card).is_none());
		assert!(matches!(
			playback_target(&bot_card, 0),
			PlaybackTarget::External
		));

		// YouTube embed with a proxy URL on video.proxy_url stays YouTube instead of FFmpeg.
		let proxied_yt = Embed {
			kind: "video".into(),
			url: Some("https://www.youtube.com/watch?v=fT6TIXnmv-s".into()),
			video: Some(model::EmbedMedia {
				url: None,
				proxy_url: Some(
					"https://media.discordapp.net/external/h/https/example.org/clip.mp4".into(),
				),
				..Default::default()
			}),
			..Default::default()
		};
		assert!(matches!(
			playback_target(&proxied_yt, 0),
			PlaybackTarget::YouTube(_)
		));

		// Multiple video embeds in one message get distinct synthetic attachment IDs.
		let clip_embed = Embed {
			kind: "video".into(),
			video: Some(model::EmbedMedia {
				url: Some("https://video.twimg.com/ext_tw_video/1/vid/clip.mp4".into()),
				..Default::default()
			}),
			..Default::default()
		};
		let first = native_video_at(&clip_embed, 0).unwrap();
		let second = native_video_at(&clip_embed, 1).unwrap();
		assert_ne!(first.id, second.id);

		// Mobile/new Reddit share links and Instagram user-prefixed reels classify as web video.
		for url in [
			"https://sh.reddit.com/r/rust/s/AbCdEf123",
			"https://m.reddit.com/video/abc123",
			"https://www.instagram.com/some.user/reel/Fixture/",
		] {
			assert!(
				web_video(&Embed {
					kind: "link".into(),
					url: Some(url.into()),
					..Default::default()
				}),
				"{url}"
			);
		}
	}
}

/// A message GIF's overlay, Discord style. While GIFs are paused (the window is unfocused or
/// animation is off) a "GIF" label sits in the top-left corner; hovering the GIF drops a
/// favorite star into that corner instead, yellow under the pointer until it is a favorite.
pub(crate) fn favorite_star(
	ui: &mut egui::Ui,
	response: &egui::Response,
	favorite: bool,
	playing: bool,
) -> egui::Response {
	let palette = crate::design::palette(ui);
	let id = response.id.with("favorite");
	let star_rect = egui::Rect::from_min_size(
		response.rect.left_top() + egui::vec2(6.0, 6.0),
		egui::Vec2::splat(30.0),
	);
	let focused = ui.memory(|memory| memory.has_focus(id));
	let over = ui.rect_contains_pointer(response.rect.expand(2.0));
	// Drops in from above while the GIF is hovered; it only takes clicks once mostly shown.
	let shown = ui.ctx().animate_bool_with_time(
		id.with("shown"),
		over || focused,
		crate::design::motion_duration(ui, 0.14),
	);
	let star = ui.interact(
		star_rect,
		id,
		if shown > 0.5 {
			egui::Sense::click()
		} else {
			// Hidden, it still takes Tab focus, which reveals it for keyboard users.
			egui::Sense::focusable_noninteractive()
		},
	);
	if !playing && shown < 1.0 {
		let label = ui.painter().layout_no_wrap(
			"GIF".into(),
			egui::FontId::new(12.0, crate::design::semibold_family(ui.ctx())),
			egui::Color32::WHITE.gamma_multiply(1.0 - shown),
		);
		let badge = egui::Rect::from_min_size(
			response.rect.left_top() + egui::vec2(6.0, 6.0),
			label.size() + egui::vec2(12.0, 6.0),
		);
		ui.painter().rect_filled(
			badge,
			5,
			egui::Color32::from_black_alpha((170.0 * (1.0 - shown)) as u8),
		);
		ui.painter().galley(
			badge.min + egui::vec2(6.0, 3.0),
			label,
			egui::Color32::WHITE,
		);
	}
	if shown > 0.0 {
		let rect = star_rect.translate(egui::vec2(0.0, -8.0 * (1.0 - shown)));
		let hot = star.hovered() || star.has_focus();
		ui.painter().rect_filled(
			rect,
			6,
			egui::Color32::from_black_alpha((if hot { 215.0 } else { 175.0 } * shown) as u8),
		);
		let color = if favorite || hot {
			palette.warning
		} else {
			egui::Color32::WHITE
		};
		crate::icons::paint(
			ui.painter(),
			if favorite {
				crate::icons::Icon::StarFill
			} else {
				crate::icons::Icon::Star
			},
			rect.shrink(5.0),
			color.gamma_multiply(shown),
		);
		if star.has_focus() {
			ui.painter().rect_stroke(
				rect,
				6,
				ui.visuals().selection.stroke,
				egui::StrokeKind::Inside,
			);
		}
	}
	star.widget_info(|| {
		egui::WidgetInfo::selected(
			egui::Role::CheckBox,
			ui.is_enabled(),
			favorite,
			crate::i18n::translate("embeds-show-favorite-gif"),
		)
	});
	if shown < 0.5 {
		return star;
	}
	star.on_hover_text(crate::i18n::translate_if_key(
		&(if favorite {
			crate::i18n::translate("embeds-show-remove-from-gif-favorites")
		} else {
			crate::i18n::translate("embeds-show-save-to-gif-favorites")
		}),
	))
}

/// An embed author name: strong text that underlines on hover and opens its page if it has one.
fn author_name(
	ui: &mut egui::Ui,
	name: &str,
	url: Option<&str>,
	opening: &mut Option<String>,
	color: egui::Color32,
) {
	let url = url.and_then(external_url);
	let response = ui.add(
		egui::Label::new(crate::design::semibold(ui, name, 14.0).color(color))
			.wrap()
			.sense(if url.is_some() {
				egui::Sense::click()
			} else {
				egui::Sense::hover()
			}),
	);
	if let Some(url) = url {
		crate::message_menu::register_hit(
			&response,
			crate::message_menu::Target::Link(url.clone()),
		);
		if response.has_focus() {
			crate::design::focus_outline(ui, &response, 3);
		}
		response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, ui.is_enabled(), name));
		if response.hovered() {
			ui.painter().hline(
				response.rect.x_range(),
				response.rect.bottom(),
				egui::Stroke::new(1.0, color),
			);
		}
		if response
			.on_hover_cursor(egui::CursorIcon::PointingHand)
			.on_hover_text(&url)
			.clicked()
		{
			*opening = Some(url);
		}
	}
}
