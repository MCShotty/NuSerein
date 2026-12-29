//! Phosphor Icons (MIT), Simple Icons brand marks (CC0) and the NuSerein mark rasterized once
//! into one bundled atlas and tinted at draw time.
//!
//! `assets/icons/atlas.png` holds white glyphs on transparency in fixed 64px cells;
//! `index.tsv` maps upstream icon names to cells. See `assets/icons/README.md` for provenance.
use crate::design;
use egui::emath::GuiRounding;
use egui::{Color32, Rect, Response, Sense, TextureHandle, Vec2};
use std::sync::OnceLock;

const ATLAS: &[u8] = include_bytes!("../../../assets/icons/atlas.png");
const BRAND: &[u8] = include_bytes!("../../../packaging/linux/hicolor/64x64/apps/serein.png");
const INDEX: &str = include_str!("../../../assets/icons/index.tsv");
const COLUMNS: usize = 8;
const CELL: f32 = 64.0;
const TEXTURE_KEY: &str = "phosphor-icons";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
	ChevronDown,
	ChevronRight,
	Gear,
	Microphone,
	MicrophoneSlash,
	Headphones,
	HeadphonesSlash,
	Pin,
	People,
	AddPeople,
	Profile,
	Search,
	Plus,
	Smile,
	Bell,
	Phone,
	InCall,
	HangUp,
	Video,
	VideoSlash,
	ScreenShare,
	Activities,
	Soundboard,
	Reply,
	Pencil,
	More,
	Inbox,
	Help,
	Reload,
	Threads,
	Speaker,
	Hash,
	Forum,
	Send,
	Attach,
	Close,
	External,
	GitHub,
	Twitch,
	Steam,
	Spotify,
	YouTube,
	XLogo,
	Reddit,
	Facebook,
	Instagram,
	TikTok,
	PayPal,
	Amazon,
	Bluesky,
	Mastodon,
	Skype,
	GameController,
	Television,
	Globe,
	Link,
	Copy,
	Verified,
	Calendar,
	Serein,
	File,
	FileImage,
	FilePdf,
	FileZip,
	FileText,
	FileCode,
	FileAudio,
	FileVideo,
	Trash,
	ArrowDown,
	ArrowUp,
	Check,
	Gif,
	Star,
	StarFill,
	Fire,
	ArrowLeft,
	PlayStation,
	BattleNet,
	EpicGames,
	LeagueOfLegends,
	RiotGames,
	Bungie,
	Roblox,
	Crunchyroll,
	Ebay,
	Folder,
	FolderOpen,
	CaretLeft,
	Download,
	ArrowRight,
	Image,
	Compass,
	Megaphone,
	ShieldWarning,
	Crown,
	ChartBar,
	ShoppingCart,
	Lock,
	EyeSlash,
	Sliders,
	SortArrows,
	Thread,
	DeviceMobile,
	/// Stacked servers, for mutual-server counts.
	Servers,
	Fullscreen,
	/// Saved messages (Discord's Bookmarks), appended after the brand marks.
	Bookmark,
	/// Muted stream / audio output glyph.
	SpeakerSlash,
	/// Pause stream glyph.
	Pause,
	/// Resume/play stream glyph.
	Play,
	/// Exit fullscreen glyph.
	ExitFullscreen,
	/// Horizontally mirrored reply glyph from the shared atlas.
	Forward,
	/// Vector-painted info circle matching Phosphor regular weight.
	Info,
	/// Vector-painted warning circle for errors, distinct from ShieldWarning.
	ErrorCircle,
	/// Vector-painted geometric gem/diamond for Server Boosts (replaces Sparkle).
	Boost,
	/// Vector-painted exit door and outward arrow for leave/sign-out actions.
	SignOut,
}

impl Icon {
	/// Canonical atlas cells; Forward reuses the mirrored Reply cell, and
	/// Info/ErrorCircle/Boost/SignOut are vector-painted. The retired `sparkle` atlas slot stays
	/// unused until the next asset regen.
	pub const ALL: [Icon; 111] = [
		Icon::ChevronDown,
		Icon::ChevronRight,
		Icon::Gear,
		Icon::Microphone,
		Icon::MicrophoneSlash,
		Icon::Headphones,
		Icon::HeadphonesSlash,
		Icon::Pin,
		Icon::People,
		Icon::AddPeople,
		Icon::Profile,
		Icon::Search,
		Icon::Plus,
		Icon::Smile,
		Icon::Bell,
		Icon::Phone,
		Icon::InCall,
		Icon::HangUp,
		Icon::Video,
		Icon::VideoSlash,
		Icon::ScreenShare,
		Icon::Activities,
		Icon::Soundboard,
		Icon::Reply,
		Icon::Pencil,
		Icon::More,
		Icon::Inbox,
		Icon::Help,
		Icon::Reload,
		Icon::Threads,
		Icon::Speaker,
		Icon::Hash,
		Icon::Forum,
		Icon::Send,
		Icon::Attach,
		Icon::Close,
		Icon::External,
		Icon::GitHub,
		Icon::Twitch,
		Icon::Steam,
		Icon::Spotify,
		Icon::YouTube,
		Icon::XLogo,
		Icon::Reddit,
		Icon::Facebook,
		Icon::Instagram,
		Icon::TikTok,
		Icon::PayPal,
		Icon::Amazon,
		Icon::Bluesky,
		Icon::Mastodon,
		Icon::Skype,
		Icon::GameController,
		Icon::Television,
		Icon::Globe,
		Icon::Link,
		Icon::Copy,
		Icon::Verified,
		Icon::Calendar,
		Icon::Serein,
		Icon::File,
		Icon::FileImage,
		Icon::FilePdf,
		Icon::FileZip,
		Icon::FileText,
		Icon::FileCode,
		Icon::FileAudio,
		Icon::FileVideo,
		Icon::Trash,
		Icon::ArrowDown,
		Icon::ArrowUp,
		Icon::Check,
		Icon::Gif,
		Icon::Star,
		Icon::StarFill,
		Icon::Fire,
		Icon::ArrowLeft,
		Icon::PlayStation,
		Icon::BattleNet,
		Icon::EpicGames,
		Icon::LeagueOfLegends,
		Icon::RiotGames,
		Icon::Bungie,
		Icon::Roblox,
		Icon::Crunchyroll,
		Icon::Ebay,
		Icon::Folder,
		Icon::FolderOpen,
		Icon::CaretLeft,
		Icon::Download,
		Icon::ArrowRight,
		Icon::Image,
		Icon::Compass,
		Icon::Megaphone,
		Icon::ShieldWarning,
		Icon::Crown,
		Icon::ChartBar,
		Icon::ShoppingCart,
		Icon::Lock,
		Icon::EyeSlash,
		Icon::Sliders,
		Icon::SortArrows,
		Icon::Thread,
		Icon::DeviceMobile,
		Icon::Servers,
		Icon::Fullscreen,
		Icon::Bookmark,
		Icon::SpeakerSlash,
		Icon::Pause,
		Icon::Play,
		Icon::ExitFullscreen,
	];
	/// Upstream icon name recorded in `index.tsv`.
	fn asset(self) -> &'static str {
		match self {
			Icon::Folder => "folder",
			Icon::FolderOpen => "folder-open",
			Icon::ChevronDown => "caret-down",
			Icon::ChevronRight => "caret-right",
			Icon::Gear => "gear",
			Icon::Microphone => "microphone",
			Icon::MicrophoneSlash => "microphone-slash",
			Icon::Headphones => "headphones",
			Icon::HeadphonesSlash => "headphones-slash",
			Icon::Pin => "push-pin",
			Icon::People => "users",
			Icon::AddPeople => "user-plus",
			Icon::Profile => "user-circle",
			Icon::Search => "magnifying-glass",
			Icon::Plus => "plus",
			Icon::Smile => "smiley",
			Icon::Bell => "bell",
			Icon::Phone => "phone",
			Icon::InCall => "phone-call",
			Icon::HangUp => "phone-disconnect",
			Icon::Video => "video-camera",
			Icon::VideoSlash => "video-camera-slash",
			Icon::ScreenShare => "monitor-arrow-up",
			Icon::Activities => "rocket-launch",
			Icon::Soundboard => "waveform",
			Icon::Reply | Icon::Forward => "arrow-bend-up-left",
			Icon::Pencil => "pencil-simple",
			Icon::More => "dots-three",
			Icon::Inbox => "tray",
			Icon::Help => "question",
			Icon::Reload => "arrow-clockwise",
			Icon::Threads => "chats",
			Icon::Thread => "thread",
			Icon::Speaker => "speaker-high",
			Icon::Hash => "hash",
			Icon::Forum => "chat-centered-text",
			Icon::Send => "paper-plane-right",
			Icon::Attach => "plus-circle",
			Icon::Close => "x",
			Icon::External => "arrow-square-out",
			Icon::GitHub => "github-logo",
			Icon::Twitch => "twitch-logo",
			Icon::Steam => "steam-logo",
			Icon::Spotify => "spotify-logo",
			Icon::YouTube => "youtube-logo",
			Icon::XLogo => "x-logo",
			Icon::Reddit => "reddit-logo",
			Icon::Facebook => "facebook-logo",
			Icon::Instagram => "instagram-logo",
			Icon::TikTok => "tiktok-logo",
			Icon::PayPal => "paypal-logo",
			Icon::Amazon => "amazon-logo",
			Icon::Bluesky => "bluesky",
			Icon::Mastodon => "mastodon-logo",
			Icon::Skype => "skype-logo",
			Icon::GameController => "game-controller",
			Icon::Television => "television",
			Icon::Globe => "globe",
			Icon::Link => "link",
			Icon::Copy => "copy",
			Icon::Verified => "seal-check",
			Icon::Calendar => "calendar-blank",
			Icon::Serein => "serein-mark",
			Icon::File => "file",
			Icon::FileImage => "file-image",
			Icon::FilePdf => "file-pdf",
			Icon::FileZip => "file-zip",
			Icon::FileText => "file-text",
			Icon::FileCode => "file-code",
			Icon::FileAudio => "file-audio",
			Icon::FileVideo => "file-video",
			Icon::Trash => "trash",
			Icon::ArrowDown => "arrow-down",
			Icon::ArrowUp => "arrow-up",
			Icon::Check => "check",
			Icon::Gif => "gif",
			Icon::Star => "star",
			Icon::StarFill => "star-fill",
			Icon::Fire => "fire",
			Icon::ArrowLeft => "arrow-left",
			Icon::PlayStation => "playstation",
			Icon::BattleNet => "battle-net",
			Icon::EpicGames => "epic-games",
			Icon::LeagueOfLegends => "league-of-legends",
			Icon::RiotGames => "riot-games",
			Icon::Bungie => "bungie",
			Icon::Roblox => "roblox",
			Icon::Crunchyroll => "crunchyroll",
			Icon::Ebay => "ebay",
			Icon::CaretLeft => "caret-left",
			Icon::Download => "download-simple",
			Icon::ArrowRight => "arrow-right",
			Icon::Image => "image",
			Icon::Compass => "compass",
			Icon::Megaphone => "megaphone-simple",
			Icon::ShieldWarning => "shield-warning",
			Icon::Crown => "crown",
			Icon::ChartBar => "chart-bar",
			Icon::ShoppingCart => "shopping-cart-simple",
			Icon::Lock => "lock-simple",
			Icon::EyeSlash => "eye-slash",
			Icon::Sliders => "sliders-horizontal",
			Icon::SortArrows => "arrows-down-up",
			Icon::DeviceMobile => "device-mobile",
			Icon::Servers => "hard-drives",
			Icon::Fullscreen => "corners-out",
			Icon::Bookmark => "bookmark-simple",
			Icon::SpeakerSlash => "speaker-slash",
			Icon::Pause => "pause",
			Icon::Play => "play",
			Icon::ExitFullscreen => "corners-in",
			Icon::Info | Icon::ErrorCircle | Icon::Boost | Icon::SignOut => "",
		}
	}
	fn cell(self) -> usize {
		if self == Self::Forward {
			return Self::Reply.cell();
		}
		debug_assert!(!matches!(
			self,
			Self::Info | Self::ErrorCircle | Self::Boost | Self::SignOut
		));
		// Resolved once from the bundled index, then a plain array lookup per paint.
		static CELLS: OnceLock<[usize; Icon::ALL.len()]> = OnceLock::new();
		CELLS.get_or_init(|| {
			let mut cells = [0; Icon::ALL.len()];
			for icon in Icon::ALL {
				let asset = icon.asset();
				cells[icon as usize] = INDEX
					.lines()
					.find_map(|line| {
						let (name, cell) = line.split_once('\t').expect("bundled icon index");
						(name == asset).then(|| cell.parse().expect("bundled icon cell"))
					})
					.expect("every icon is in the bundled atlas");
			}
			cells
		})[self as usize]
	}
}

/// Decoded per upload rather than cached: the texture owns the pixels afterwards, and a
/// retained copy would keep 1.7 MB alive for the whole session.
fn decoded() -> egui::ColorImage {
	let image = image::load_from_memory_with_format(ATLAS, image::ImageFormat::Png)
		.expect("bundled icon atlas")
		.into_rgba8();
	let size = [image.width() as usize, image.height() as usize];
	egui::ColorImage::from_rgba_unmultiplied(size, &image)
}

fn decoded_brand() -> egui::ColorImage {
	let image = image::load_from_memory_with_format(BRAND, image::ImageFormat::Png)
		.expect("bundled NuSerein logo")
		.into_rgba8();
	let size = [image.width() as usize, image.height() as usize];
	egui::ColorImage::from_rgba_unmultiplied(size, &image)
}

/// Bundled icon images decoded on a startup worker and consumed once on upload.
pub struct Predecoded {
	atlas: egui::ColorImage,
	brand: egui::ColorImage,
}

/// Decode the bundled icon atlas and brand mark off the UI thread during startup.
pub fn predecode() -> Predecoded {
	Predecoded {
		atlas: decoded(),
		brand: decoded_brand(),
	}
}

/// Upload the atlas and small full-color brand for `ctx` during application creation.
pub fn install(ctx: &egui::Context) {
	let _ = texture(ctx);
	let _ = brand_texture(ctx);
}

/// Upload previously decoded atlas and brand images without re-decoding PNGs on the UI thread.
pub fn install_predecoded(ctx: &egui::Context, predecoded: Predecoded) {
	let atlas_id = egui::Id::unique(TEXTURE_KEY);
	if ctx.data(|data| data.get_temp::<TextureHandle>(atlas_id).is_none()) {
		let texture = ctx.load_texture(
			"Phosphor Icons 2.1.1",
			predecoded.atlas,
			egui::TextureOptions {
				mipmap_mode: Some(egui::TextureFilter::Linear),
				..egui::TextureOptions::LINEAR
			},
		);
		ctx.data_mut(|data| data.insert_temp(atlas_id, texture));
	}
	let brand_id = egui::Id::unique("nuserein-brand");
	if ctx.data(|data| data.get_temp::<TextureHandle>(brand_id).is_none()) {
		let texture = ctx.load_texture(
			"NuSerein logo",
			predecoded.brand,
			egui::TextureOptions {
				mipmap_mode: Some(egui::TextureFilter::Linear),
				..egui::TextureOptions::LINEAR
			},
		);
		ctx.data_mut(|data| data.insert_temp(brand_id, texture));
	}
}

fn brand_texture(ctx: &egui::Context) -> TextureHandle {
	let id = egui::Id::unique("nuserein-brand");
	if let Some(texture) = ctx.data(|data| data.get_temp::<TextureHandle>(id)) {
		return texture;
	}
	let texture = ctx.load_texture(
		"NuSerein logo",
		decoded_brand(),
		egui::TextureOptions {
			mipmap_mode: Some(egui::TextureFilter::Linear),
			..egui::TextureOptions::LINEAR
		},
	);
	ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
	texture
}

/// Paint the full-color app icon without changing the surrounding widget's interaction.
pub fn paint_brand(painter: &egui::Painter, rect: Rect) {
	let size = rect.width().min(rect.height());
	let rect = Rect::from_center_size(rect.center(), Vec2::splat(size))
		.round_to_pixels(painter.pixels_per_point());
	painter.image(
		brand_texture(painter.ctx()).id(),
		rect,
		Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
		Color32::WHITE,
	);
}

fn texture(ctx: &egui::Context) -> TextureHandle {
	let id = egui::Id::unique(TEXTURE_KEY);
	if let Some(texture) = ctx.data(|data| data.get_temp::<TextureHandle>(id)) {
		return texture;
	}
	let texture = ctx.load_texture(
		"Phosphor Icons 2.1.1",
		decoded(),
		egui::TextureOptions {
			mipmap_mode: Some(egui::TextureFilter::Linear),
			..egui::TextureOptions::LINEAR
		},
	);
	ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
	texture
}

/// Paint `icon` centred in `rect` with `color`.
pub fn paint(painter: &egui::Painter, icon: Icon, rect: Rect, color: Color32) {
	let size = rect.width().min(rect.height());
	let rect = Rect::from_center_size(rect.center(), Vec2::splat(size))
		.round_to_pixels(painter.pixels_per_point());
	match icon {
		Icon::Info => {
			paint_info(painter, rect, color);
			return;
		}
		Icon::ErrorCircle => {
			paint_error_circle(painter, rect, color);
			return;
		}
		Icon::Boost => {
			paint_boost(painter, rect, color);
			return;
		}
		Icon::SignOut => {
			paint_sign_out(painter, rect, color);
			return;
		}
		_ => {}
	}
	let texture = texture(painter.ctx());
	let [width, height] = texture.size();
	let cell = icon.cell();
	let x = (cell % COLUMNS) as f32 * CELL;
	let y = (cell / COLUMNS) as f32 * CELL;
	let mut uv = Rect::from_min_max(
		egui::pos2(x / width as f32, y / height as f32),
		egui::pos2((x + CELL) / width as f32, (y + CELL) / height as f32),
	);
	if icon == Icon::Forward {
		std::mem::swap(&mut uv.min.x, &mut uv.max.x);
	}
	// Glyphs occupy 56 of every 64 cell pixels; draw the cell slightly larger so the visible
	// glyph fills `rect` like the previous painted icons did.
	painter.image(texture.id(), rect.expand(size * 4.0 / 56.0), uv, color);
}

fn vector_stroke(size: f32, color: Color32) -> egui::Stroke {
	egui::Stroke::new((size * 0.068).max(1.25), color)
}

fn paint_info(painter: &egui::Painter, rect: Rect, color: Color32) {
	let size = rect.width();
	let stroke = vector_stroke(size, color);
	let radius = (size * 0.42).max(1.0);
	let center = rect.center();
	painter.circle_stroke(center, radius, stroke);
	// Dot above short vertical stem matching Phosphor's regular `info` glyph.
	painter.circle_filled(
		center - Vec2::new(0.0, size * 0.19),
		(size * 0.055).max(1.0),
		color,
	);
	painter.line_segment(
		[
			center - Vec2::new(0.0, size * 0.03),
			center + Vec2::new(0.0, size * 0.22),
		],
		stroke,
	);
}

fn paint_error_circle(painter: &egui::Painter, rect: Rect, color: Color32) {
	let size = rect.width();
	let stroke = vector_stroke(size, color);
	let radius = (size * 0.42).max(1.0);
	let center = rect.center();
	painter.circle_stroke(center, radius, stroke);
	// Exclamation stem above bottom dot matching Phosphor's regular `warning-circle`.
	painter.line_segment(
		[
			center - Vec2::new(0.0, size * 0.22),
			center + Vec2::new(0.0, size * 0.05),
		],
		stroke,
	);
	painter.circle_filled(
		center + Vec2::new(0.0, size * 0.20),
		(size * 0.055).max(1.0),
		color,
	);
}

fn paint_boost(painter: &egui::Painter, rect: Rect, color: Color32) {
	let size = rect.width();
	let stroke = vector_stroke(size, color);
	let c = rect.center();
	// Clean faceted gem/diamond outline (no sparkles).
	let top = egui::pos2(c.x, c.y - size * 0.42);
	let upper_r = egui::pos2(c.x + size * 0.34, c.y - size * 0.12);
	let lower_r = egui::pos2(c.x + size * 0.34, c.y + size * 0.12);
	let bottom = egui::pos2(c.x, c.y + size * 0.42);
	let lower_l = egui::pos2(c.x - size * 0.34, c.y + size * 0.12);
	let upper_l = egui::pos2(c.x - size * 0.34, c.y - size * 0.12);
	let outer = vec![top, upper_r, lower_r, bottom, lower_l, upper_l, top];
	painter.add(egui::Shape::line(outer, stroke));
	let inner_r = egui::pos2(c.x + size * 0.16, c.y);
	let inner_l = egui::pos2(c.x - size * 0.16, c.y);
	let inner_t = egui::pos2(c.x, c.y - size * 0.20);
	let inner_b = egui::pos2(c.x, c.y + size * 0.20);
	painter.add(egui::Shape::line(
		vec![inner_t, inner_r, inner_b, inner_l, inner_t],
		stroke,
	));
}

fn paint_sign_out(painter: &egui::Painter, rect: Rect, color: Color32) {
	let size = rect.width();
	let stroke = vector_stroke(size, color);
	let c = rect.center();
	// Open door frame on the left matching Phosphor's regular `sign-out` glyph.
	let door_top_r = egui::pos2(c.x - size * 0.02, c.y - size * 0.36);
	let door_top_l = egui::pos2(c.x - size * 0.36, c.y - size * 0.36);
	let door_bot_l = egui::pos2(c.x - size * 0.36, c.y + size * 0.36);
	let door_bot_r = egui::pos2(c.x - size * 0.02, c.y + size * 0.36);
	painter.add(egui::Shape::line(
		vec![door_top_r, door_top_l, door_bot_l, door_bot_r],
		stroke,
	));
	// Outward horizontal arrow extending to the right.
	let shaft_l = egui::pos2(c.x - size * 0.10, c.y);
	let tip = egui::pos2(c.x + size * 0.38, c.y);
	painter.line_segment([shaft_l, tip], stroke);
	let head_t = egui::pos2(c.x + size * 0.20, c.y - size * 0.18);
	let head_b = egui::pos2(c.x + size * 0.20, c.y + size * 0.18);
	painter.add(egui::Shape::line(vec![head_t, tip, head_b], stroke));
}

/// `icon` as an atom, so widgets built from atoms (buttons, combo boxes) can show it beside text.
pub fn atom(icon: Icon, size: f32, color: Color32) -> egui::Atom<'static> {
	egui::Atom::paint(Vec2::splat(size), move |ui, args| {
		paint(ui.painter(), icon, args.rect, color);
	})
}

/// Glyph for a channel row: threads, forums, voice, announcements and direct messages.
pub fn channel(kind: u8) -> Icon {
	match kind {
		1 => Icon::Profile,
		3 => Icon::People,
		2 | 13 => Icon::Speaker,
		5 => Icon::Megaphone,
		10..=12 => Icon::Threads,
		15 | 16 => Icon::Forum,
		_ => Icon::Hash,
	}
}

/// Square icon button that highlights on hover and exposes `label` to accessibility.
pub fn button(ui: &mut egui::Ui, icon: Icon, size: f32, label: &str) -> Response {
	button_with_tooltip(ui, icon, size, design::RADIUS_CONTROL, label, false)
}

/// Square icon button with an explicit corner radius for concentric compact controls.
pub(crate) fn button_with_radius(
	ui: &mut egui::Ui,
	icon: Icon,
	size: f32,
	radius: u8,
	label: &str,
) -> Response {
	button_with_tooltip(ui, icon, size, radius, label, false)
}

/// Message toolbar labels appear as soon as the pointer reaches the action.
pub(crate) fn button_immediate(ui: &mut egui::Ui, icon: Icon, size: f32, label: &str) -> Response {
	button_with_tooltip(ui, icon, size, design::RADIUS_CONTROL, label, true)
}

pub(crate) fn immediate_tooltip(response: Response, label: &str) -> Response {
	if (response.hovered() || response.has_focus())
		&& !response.ctx.input(|input| input.pointer.any_down())
		&& !egui::Popup::is_any_open(&response.ctx)
	{
		egui::Tooltip::for_widget(&response).show(|ui| wrapped_tooltip(ui, label));
	}
	response
}

fn button_with_tooltip(
	ui: &mut egui::Ui,
	icon: Icon,
	size: f32,
	radius: u8,
	label: &str,
	immediate: bool,
) -> Response {
	let label = crate::i18n::translate_if_key(label);
	let colors = design::palette(ui);
	let enabled = ui.is_enabled();
	let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
	if enabled && response.is_pointer_button_down_on() {
		ui.painter().rect_filled(rect, radius, colors.selected);
	} else if enabled && (response.hovered() || response.has_focus()) {
		ui.painter().rect_filled(rect, radius, colors.hover);
	}
	let color = if !enabled {
		colors.muted.gamma_multiply(0.5)
	} else if response.hovered() || response.has_focus() || response.is_pointer_button_down_on() {
		colors.text_strong
	} else {
		colors.muted
	};
	design::focus_outline(ui, &response, radius);
	paint(ui.painter(), icon, rect.shrink(size * 0.2), color);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &label));
	if immediate {
		immediate_tooltip(response, &label)
	} else {
		response.on_hover_ui(|ui| wrapped_tooltip(ui, &label))
	}
}

/// Icon labels can include a full participant or channel name. Keep the full
/// text accessible; wrap the visible hint inside the viewport's padded width.
pub(crate) fn wrapped_tooltip(ui: &mut egui::Ui, label: &str) {
	let width = (ui.ctx().content_rect().width() - 32.0).max(1.0);
	ui.set_max_width(width.min(ui.spacing().tooltip_width));
	ui.add(egui::Label::new(label).wrap());
}

/// Toggleable variant: `active` keeps the icon in the strong text colour.
pub fn toggle(ui: &mut egui::Ui, icon: Icon, size: f32, active: bool, label: &str) -> Response {
	let label = crate::i18n::translate_if_key(label);
	let colors = design::palette(ui);
	let enabled = ui.is_enabled();
	let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
	if active {
		design::selection_surface(ui, rect);
	} else if enabled && response.is_pointer_button_down_on() {
		ui.painter()
			.rect_filled(rect, design::RADIUS_CONTROL, colors.selected);
	} else if enabled && (response.hovered() || response.has_focus()) {
		ui.painter()
			.rect_filled(rect, design::RADIUS_CONTROL, colors.hover);
	}
	let color = if !enabled {
		colors.muted.gamma_multiply(0.5)
	} else if active || response.hovered() || response.has_focus() {
		colors.text_strong
	} else {
		colors.muted
	};
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	paint(ui.painter(), icon, rect.shrink(size * 0.2), color);
	response
		.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, active, &label));
	response.on_hover_ui(|ui| wrapped_tooltip(ui, &label))
}

/// Composer tray: a 20-point glyph in a 32-point target, with legible idle contrast.
pub(crate) fn composer(ui: &mut egui::Ui, icon: Icon, active: bool, label: &str) -> Response {
	let label = crate::i18n::translate_if_key(label);
	let colors = design::palette(ui);
	let enabled = ui.is_enabled();
	let (rect, response) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
	if active {
		design::selection_surface(ui, rect);
	} else if enabled && response.is_pointer_button_down_on() {
		ui.painter()
			.rect_filled(rect, design::RADIUS_CONTROL, colors.selected);
	} else if enabled && (response.hovered() || response.has_focus()) {
		ui.painter()
			.rect_filled(rect, design::RADIUS_CONTROL, colors.hover);
	}
	let color = if !enabled {
		colors.muted.gamma_multiply(0.55)
	} else if active || response.hovered() || response.has_focus() {
		colors.text_strong
	} else {
		colors.text
	};
	let glyph = Rect::from_center_size(rect.center(), Vec2::splat(20.0))
		.round_to_pixels(ui.ctx().pixels_per_point());
	paint(ui.painter(), icon, glyph, color);
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	response
		.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, active, &label));
	immediate_tooltip(response, &label)
}

/// Inline glyph used beside labels (channel kinds, section headers).
pub fn inline(ui: &mut egui::Ui, icon: Icon, size: f32, color: Color32) -> Rect {
	let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
	paint(ui.painter(), icon, rect, color);
	rect
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn full_color_brand_is_bounded_and_reuses_its_texture() {
		let image = image::load_from_memory_with_format(BRAND, image::ImageFormat::Png)
			.unwrap()
			.into_rgba8();
		assert_eq!(image.dimensions(), (64, 64));
		assert!(image.pixels().any(|pixel| pixel[3] == 0));
		assert!(
			image
				.pixels()
				.any(|pixel| pixel[2] > pixel[0].saturating_add(60))
		);
		let ctx = egui::Context::default();
		let first = brand_texture(&ctx);
		let second = brand_texture(&ctx);
		assert_eq!(first.id(), second.id());
		assert_eq!(first.size(), [64, 64]);
	}

	#[test]
	fn atlas_covers_every_icon_once_and_paints_inside_its_rect() {
		let image = decoded();
		let rows = Icon::ALL.len().div_ceil(COLUMNS);
		assert_eq!(image.size, [COLUMNS * CELL as usize, rows * CELL as usize]);
		assert!(
			ATLAS.len() < 256 * 1024,
			"atlas stays a small bundled asset"
		);
		let mut cells: Vec<usize> = Icon::ALL.iter().map(|icon| icon.cell()).collect();
		cells.sort_unstable();
		cells.dedup();
		assert_eq!(cells.len(), Icon::ALL.len(), "icons map to distinct cells");
		const RETIRED_ATLAS_CELLS: [&str; 1] = ["sparkle"];
		let active_index_lines = INDEX
			.lines()
			.filter(|line| {
				line.split_once('\t')
					.is_some_and(|(name, _)| !RETIRED_ATLAS_CELLS.contains(&name))
			})
			.count();
		assert_eq!(
			active_index_lines,
			Icon::ALL.len(),
			"index has no unexpected unused cells"
		);
		for icon in Icon::ALL {
			// Every cell holds visible glyph pixels.
			let cell = icon.cell();
			let (x0, y0) = (
				(cell % COLUMNS) * CELL as usize,
				(cell / COLUMNS) * CELL as usize,
			);
			let opaque = (0..CELL as usize)
				.flat_map(|dy| (0..CELL as usize).map(move |dx| (dx, dy)))
				.filter(|(dx, dy)| image[(x0 + dx, y0 + dy)].a() > 128)
				.count();
			assert!(opaque > 40, "{icon:?} cell is blank");
		}
		let ctx = egui::Context::default();
		let output = ctx.run_ui(Default::default(), |ui| {
			for icon in Icon::ALL {
				let rect = Rect::from_min_size(egui::pos2(10.0, 10.0), Vec2::splat(24.0));
				paint(ui.painter(), icon, rect, Color32::WHITE);
				assert!(button(ui, icon, 32.0, "icon").rect.width() == 32.0);
			}
		});
		assert!(
			output.textures_delta.set.len() <= 2,
			"fonts plus one atlas upload"
		);
		for shape in &output.shapes {
			let bounds = shape.shape.visual_bounding_rect();
			assert!(bounds.is_negative() || bounds.min.x >= -1.0, "{:?}", bounds);
		}
		output.drop_without_applying_deltas();
	}

	#[test]
	fn predecode_installs_atlas_and_brand_textures() {
		let predecoded = predecode();
		let ctx = egui::Context::default();
		install_predecoded(&ctx, predecoded);
		let first_atlas = texture(&ctx);
		let first_brand = brand_texture(&ctx);
		assert_eq!(first_atlas.id(), texture(&ctx).id());
		assert_eq!(first_brand.id(), brand_texture(&ctx).id());
		assert_eq!(first_brand.size(), [64, 64]);
	}

	#[test]
	fn vector_icons_paint_within_their_bounds() {
		let ctx = egui::Context::default();
		let rect = Rect::from_min_size(egui::pos2(12.0, 12.0), Vec2::splat(24.0));
		let mut output = ctx.run_ui(Default::default(), |ui| {
			for icon in [Icon::Info, Icon::ErrorCircle, Icon::Boost, Icon::SignOut] {
				paint(ui.painter(), icon, rect, Color32::WHITE);
			}
		});
		let shapes = std::mem::take(&mut output.shapes);
		output.drop_without_applying_deltas();
		assert!(!shapes.is_empty());
		for shape in &shapes {
			let bounds = shape.shape.visual_bounding_rect();
			assert!(
				rect.expand(1.5).contains_rect(bounds),
				"vector icon painted outside {rect:?}: {bounds:?}"
			);
		}
		let output = ctx.run_ui(Default::default(), |ui| {
			for icon in [Icon::Info, Icon::ErrorCircle, Icon::Boost, Icon::SignOut] {
				assert_eq!(
					button_with_radius(ui, icon, 22.0, design::RADIUS_MICRO, "action")
						.rect
						.size(),
					Vec2::splat(22.0)
				);
			}
		});
		let has_shapes = !output.shapes.is_empty();
		output.drop_without_applying_deltas();
		assert!(has_shapes);
	}
}
