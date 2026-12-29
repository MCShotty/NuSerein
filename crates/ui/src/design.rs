//! Serein theme tokens, presets and typography shared by every native view.
//!
//! The palette is resolved from egui's light/dark mode plus a process-wide [`Variant`]
//! (the cool Serein neutrals, deep black, blue-grey, or a gradient recolour). Gradient
//! variants paint a backdrop under translucent surfaces; see [`paint_backdrop`].
mod busy;
pub use busy::Busy;

use egui::{Color32, FontFamily, FontId, RichText, Stroke, epaint::FontColorTransferFunction};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

/// Tooltip text that is only formatted while the tooltip is actually shown.
///
/// `Response::on_hover_text(format!(..))` evaluates its argument every frame for every widget;
/// lists of messages, reactions and channels otherwise allocate a string per row per frame.
pub trait LazyHover {
	fn on_hover_text_with(self, text: impl FnOnce() -> String) -> Self;
}
impl LazyHover for egui::Response {
	fn on_hover_text_with(self, text: impl FnOnce() -> String) -> Self {
		self.on_hover_ui(|ui| {
			// Same layout as `on_hover_text`: keep dynamic tooltips from shrinking (egui #5167).
			ui.set_max_width(ui.spacing().tooltip_width);
			ui.label(text());
		})
	}
}

pub fn rail_name(response: &egui::Response, name: impl AsRef<str>) {
	let name = name.as_ref();
	if name.is_empty() {
		return;
	}
	let dragging = response
		.ctx
		.input(|input| input.pointer.is_decidedly_dragging());
	// The right-click menu replaces the name card; both would cover the same spot.
	if dragging || response.context_menu_opened() {
		return;
	}
	if !response.contains_pointer() && !response.hovered() && !response.has_focus() {
		return;
	}
	let ctx = &response.ctx;
	let style = ctx.style_of(ctx.theme());
	let painter = ctx.layer_painter(egui::LayerId::new(
		egui::Order::Tooltip,
		response.id.with("rail-name"),
	));
	let font_id = FontId::new(14.0, medium_family(ctx));
	let p = palette_for(ctx);
	let text_color = p.text_strong;
	let galley = painter.layout(
		name.to_owned(),
		font_id,
		text_color,
		style.spacing.tooltip_width,
	);
	let margin = egui::Margin::symmetric(10, 6);
	let size = galley.size() + margin.sum();
	let screen = ctx.content_rect();
	let mut min = egui::pos2(
		response.rect.right() + 8.0,
		response.rect.center().y - size.y * 0.5,
	);
	if min.x + size.x > screen.right() {
		min.x = (response.rect.left() - 8.0 - size.x).max(screen.left());
	}
	min.y = min
		.y
		.clamp(screen.top(), (screen.bottom() - size.y).max(screen.top()));
	let rect = egui::Rect::from_min_size(min, size);
	painter.add(style.visuals.popup_shadow.as_shape(rect, RADIUS_CONTROL));
	painter.rect(
		rect,
		RADIUS_CONTROL,
		style.visuals.window_fill(),
		style.visuals.window_stroke(),
		egui::StrokeKind::Inside,
	);
	painter.galley(rect.min + margin.left_top(), galley, text_color);
}

/// Recolour preset layered over the light/dark preference.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(u8)]
pub enum Variant {
	/// The house palette: neutral grey surfaces, following the light/dark preference.
	#[default]
	Standard = 0,
	/// Deep black surfaces for OLED displays.
	Eclipse = 1,
	/// Lighter blue-grey surfaces.
	Slate = 2,
	Nightfall = 3,
	Ember = 4,
	Verdant = 5,
	Afterglow = 6,
}
impl Variant {
	pub const ALL: [Variant; 7] = [
		Variant::Standard,
		Variant::Eclipse,
		Variant::Slate,
		Variant::Nightfall,
		Variant::Ember,
		Variant::Verdant,
		Variant::Afterglow,
	];
	pub fn label(self) -> &'static str {
		match self {
			Variant::Standard => model::APP_NAME,
			Variant::Eclipse => "Eclipse",
			Variant::Slate => "Slate",
			Variant::Nightfall => "Nightfall",
			Variant::Ember => "Ember",
			Variant::Verdant => "Verdant",
			Variant::Afterglow => "Afterglow",
		}
	}
	/// Stable identifier for persistence.
	pub fn key(self) -> &'static str {
		match self {
			Variant::Standard => "standard",
			Variant::Eclipse => "eclipse",
			Variant::Slate => "slate",
			Variant::Nightfall => "nightfall",
			Variant::Ember => "ember",
			Variant::Verdant => "verdant",
			Variant::Afterglow => "afterglow",
		}
	}
	/// Keys written by builds that shipped the previous theme names.
	fn legacy_key(self) -> &'static str {
		match self {
			Variant::Standard => "standard",
			Variant::Eclipse => "onyx",
			Variant::Slate => "ash",
			Variant::Nightfall => "midnight-blurple",
			Variant::Ember => "crimson-moon",
			Variant::Verdant => "forest",
			Variant::Afterglow => "sunset",
		}
	}
	pub fn from_key(key: &str) -> Option<Variant> {
		Variant::ALL
			.into_iter()
			.find(|v| v.key() == key || v.legacy_key() == key)
	}
	/// Gradient variants ignore the light/dark preference and always use light text on dark translucent surfaces.
	pub fn is_gradient(self) -> bool {
		matches!(
			self,
			Variant::Nightfall | Variant::Ember | Variant::Verdant | Variant::Afterglow
		)
	}
	fn from_u8(value: u8) -> Variant {
		Variant::ALL
			.into_iter()
			.find(|v| *v as u8 == value)
			.unwrap_or_default()
	}
}
static VARIANT: AtomicU8 = AtomicU8::new(0);
static PRIMARY_COLOR: AtomicU32 = AtomicU32::new(0);
static COLOR_SATURATION: AtomicU8 = AtomicU8::new(100);
static ROLE_COLOR_MODE: AtomicU8 = AtomicU8::new(0);
static ALWAYS_UNDERLINE_LINKS: AtomicBool = AtomicBool::new(false);
static UI_DENSITY: AtomicU8 = AtomicU8::new(1);

pub fn color_saturation() -> u8 {
	COLOR_SATURATION.load(Ordering::Relaxed).min(100)
}
pub fn set_color_saturation(percent: u8) {
	COLOR_SATURATION.store(percent.min(100), Ordering::Relaxed);
}
pub fn desaturate(color: Color32, percent: u8) -> Color32 {
	if percent >= 100 {
		return color;
	}
	let [r, g, b, a] = color.to_srgba_unmultiplied();
	let factor = f32::from(percent) / 100.0;
	let luma = 0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b);
	let mix = |channel: u8| {
		(luma + (f32::from(channel) - luma) * factor)
			.round()
			.clamp(0.0, 255.0) as u8
	};
	Color32::from_rgba_unmultiplied(mix(r), mix(g), mix(b), a)
}
pub fn role_color_mode() -> model::RoleColorMode {
	match ROLE_COLOR_MODE.load(Ordering::Relaxed) {
		1 => model::RoleColorMode::NextToNames,
		2 => model::RoleColorMode::Hidden,
		_ => model::RoleColorMode::InNames,
	}
}
pub fn set_role_color_mode(mode: model::RoleColorMode) {
	let value = match mode {
		model::RoleColorMode::InNames => 0,
		model::RoleColorMode::NextToNames => 1,
		model::RoleColorMode::Hidden => 2,
	};
	ROLE_COLOR_MODE.store(value, Ordering::Relaxed);
}
pub fn always_underline_links() -> bool {
	ALWAYS_UNDERLINE_LINKS.load(Ordering::Relaxed)
}
pub fn set_always_underline_links(always: bool) {
	ALWAYS_UNDERLINE_LINKS.store(always, Ordering::Relaxed);
}
pub fn ui_density() -> model::UiDensity {
	match UI_DENSITY.load(Ordering::Relaxed) {
		0 => model::UiDensity::Compact,
		2 => model::UiDensity::Spacious,
		_ => model::UiDensity::Default,
	}
}
pub fn set_ui_density(density: model::UiDensity) {
	let value = match density {
		model::UiDensity::Compact => 0,
		model::UiDensity::Default => 1,
		model::UiDensity::Spacious => 2,
	};
	UI_DENSITY.store(value, Ordering::Relaxed);
}
/// Extra vertical padding per list/message row based on UI Density preference.
pub fn density_row_delta() -> f32 {
	match ui_density() {
		model::UiDensity::Compact => -2.0,
		model::UiDensity::Default => 0.0,
		model::UiDensity::Spacious => 3.0,
	}
}
pub fn apply_appearance(appearance: &model::AppearancePreferences) {
	set_color_saturation(appearance.color_saturation);
	set_role_color_mode(appearance.role_color_mode);
	set_always_underline_links(appearance.always_underline_links);
	set_ui_density(appearance.ui_density);
}

pub fn primary_color() -> Option<[u8; 3]> {
	let value = PRIMARY_COLOR.load(Ordering::Relaxed);
	(value != 0).then_some([(value >> 16) as u8, (value >> 8) as u8, value as u8])
}
pub fn set_primary_color(primary: Option<[u8; 3]>) {
	// The high byte distinguishes custom black from the default accent.
	PRIMARY_COLOR.store(
		primary.map_or(0, |[r, g, b]| u32::from_be_bytes([1, r, g, b])),
		Ordering::Relaxed,
	);
}
/// Shared swatch and direct #RRGGBB input for app, profile and folder colors.
pub fn color_edit(ui: &mut egui::Ui, color: &mut [u8; 3]) -> egui::Response {
	let swatch = ui.color_edit_button_srgb(color);
	let mut value = u32::from_be_bytes([0, color[0], color[1], color[2]]);
	let hex = ui
		.add(
			egui::DragValue::new(&mut value)
				.clip_text(true)
				.range(0..=0xFFFFFF)
				.hexadecimal(6, false, true)
				.prefix("#")
				.custom_parser(|text| parse_hex_color(text).map(f64::from))
				.update_while_editing(false),
		)
		.on_hover_text(crate::i18n::translate(
			"design-color-edit-hex-color-rrggbb-click-to-type-or-paste",
		));
	if hex.changed() {
		let [_, r, g, b] = value.to_be_bytes();
		*color = [r, g, b];
	}
	swatch | hex
}
fn parse_hex_color(text: &str) -> Option<u32> {
	let text = text.trim();
	let text = text.strip_prefix('#').unwrap_or(text);
	if text.len() != 6 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
		return None;
	}
	u32::from_str_radix(text, 16).ok()
}
pub fn variant() -> Variant {
	Variant::from_u8(VARIANT.load(Ordering::Relaxed))
}
/// Select a variant; call [`apply`] afterwards so egui's own widgets follow it.
pub fn set_variant(variant: Variant) {
	VARIANT.store(variant as u8, Ordering::Relaxed);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Palette {
	/// Window frame: title bar and server rail.
	pub base: Color32,
	/// Channel and member lists.
	pub sidebar: Color32,
	/// Conversation area.
	pub chat: Color32,
	/// Composer, cards, inputs and popovers.
	pub raised: Color32,
	pub hover: Color32,
	pub selected: Color32,
	pub border: Color32,
	/// Headings and author names.
	pub text_strong: Color32,
	pub text: Color32,
	pub muted: Color32,
	pub link: Color32,
	pub accent: Color32,
	pub accent_text: Color32,
	pub positive: Color32,
	pub warning: Color32,
	pub danger: Color32,
	pub mention_bg: Color32,
	pub mention_text: Color32,
	/// Two-stop backdrop gradient (top-left to bottom-right) under translucent surfaces.
	pub backdrop: Option<[Color32; 2]>,
	/// Alias of `chat`, kept for older call sites.
	pub canvas: Color32,
	/// Alias of `sidebar`, kept for older call sites.
	pub surface: Color32,
}
/// Shared Signal Desk corner radii across controls, cards, overlays, and modals.
pub const RADIUS_MICRO: u8 = 4;
pub const RADIUS_CONTROL: u8 = 8;
pub const RADIUS_OVERLAY: u8 = 12;
pub const RADIUS_MODAL: u8 = 16;

/// Concentric corner radius for content nested inside a container with `outer` radius and `pad` inset.
pub const fn inner_radius(outer: u8, pad: u8) -> u8 {
	let r = outer.saturating_sub(pad);
	if r < RADIUS_MICRO { RADIUS_MICRO } else { r }
}

impl Palette {
	/// Whether this palette renders dark surfaces, independent of egui's light/dark toggle
	/// (for example when a dark-only preset like Eclipse, Slate, or Nightfall is active).
	pub fn is_dark(self) -> bool {
		if let Some([a, b]) = self.backdrop {
			let mid = mix(a, b, 0.5).to_opaque();
			luminance(mid.blend(self.chat)) < 0.2
		} else {
			luminance(self.chat.to_opaque()) < 0.2
		}
	}
	/// Deep positive surface fill guaranteed to keep white labels at >= 4.5:1 contrast.
	/// Preserves custom extension colors that already meet WCAG AA against white.
	pub fn positive_fill(self) -> Color32 {
		accessible_white_fill(self.positive)
	}
	/// Deep destructive surface fill guaranteed to keep white labels at >= 4.5:1 contrast.
	/// Preserves custom extension colors that already meet WCAG AA against white.
	pub fn danger_fill(self) -> Color32 {
		accessible_white_fill(self.danger)
	}
}
const fn rgb(value: u32) -> Color32 {
	Color32::from_rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}
const fn rgba(value: u32, alpha: u8) -> Color32 {
	Color32::from_rgba_premultiplied(
		((value >> 16) as u8 as u32 * alpha as u32 / 255) as u8,
		((value >> 8) as u8 as u32 * alpha as u32 / 255) as u8,
		(value as u8 as u32 * alpha as u32 / 255) as u8,
		alpha,
	)
}
/// Serein azure: the house accent, packed for call sites that speak in integer colours.
pub const DEFAULT_PRIMARY_RGB: u32 = 0x1a72e8;
pub const DEFAULT_PRIMARY_COLOR: [u8; 3] = [
	(DEFAULT_PRIMARY_RGB >> 16) as u8,
	(DEFAULT_PRIMARY_RGB >> 8) as u8,
	DEFAULT_PRIMARY_RGB as u8,
];
const PRIMARY: Color32 = Color32::from_rgb(
	DEFAULT_PRIMARY_COLOR[0],
	DEFAULT_PRIMARY_COLOR[1],
	DEFAULT_PRIMARY_COLOR[2],
);
const MENTION_BG: Color32 = rgba(DEFAULT_PRIMARY_RGB, 76);
fn dark_common(
	base: Color32,
	sidebar: Color32,
	chat: Color32,
	raised: Color32,
	hover: Color32,
	selected: Color32,
	border: Color32,
) -> Palette {
	Palette {
		base,
		sidebar,
		chat,
		raised,
		hover,
		selected,
		border,
		text_strong: rgb(0xeef0f4),
		text: rgb(0xd8dce4),
		muted: rgb(0xacb2bd),
		link: rgb(0x6cb8ff),
		accent: PRIMARY,
		accent_text: Color32::WHITE,
		positive: rgb(0x40ca8b),
		warning: rgb(0xeca843),
		danger: rgb(0xff848e),
		mention_bg: MENTION_BG,
		mention_text: rgb(0xbcd9ff),
		backdrop: None,
		canvas: chat,
		surface: sidebar,
	}
}
fn gradient(stops: [u32; 2]) -> Palette {
	let mut p = dark_common(
		Color32::from_black_alpha(166),
		Color32::from_black_alpha(134),
		Color32::from_black_alpha(134),
		Color32::from_black_alpha(154),
		Color32::from_white_alpha(16),
		Color32::from_white_alpha(26),
		Color32::from_white_alpha(32),
	);
	p.text = rgb(0xe8ecf5);
	p.muted = rgb(0xb8c0cf);
	p.link = rgb(0x7ac1ff);
	p.danger = rgb(0xff8c95);
	p.backdrop = Some([rgb(stops[0]), rgb(stops[1])]);
	p
}
pub fn builtin_colors(dark: bool, variant: Variant) -> Palette {
	let palette = match variant {
		Variant::Standard if dark => dark_common(
			rgb(0x0c111a),
			rgb(0x121a27),
			rgb(0x171f2c),
			rgb(0x202c3d),
			rgb(0x27354a),
			rgb(0x2b3f59),
			rgb(0x334257),
		),
		Variant::Standard => Palette {
			base: rgb(0xe4ebf6),
			sidebar: rgb(0xeef2f8),
			chat: Color32::WHITE,
			raised: rgb(0xf6f8fc),
			hover: rgb(0xe8eff8),
			selected: rgb(0xdbe7f8),
			border: rgb(0xc8d5e7),
			text_strong: rgb(0x0f0f11),
			text: rgb(0x2f2f34),
			muted: rgb(0x5a616d),
			link: rgb(0x095cc7),
			accent: PRIMARY,
			accent_text: Color32::WHITE,
			positive: rgb(0x106f44),
			warning: rgb(0x824f00),
			danger: rgb(0xb5212c),
			mention_bg: MENTION_BG,
			mention_text: rgb(0x14508f),
			backdrop: None,
			canvas: Color32::WHITE,
			surface: rgb(0xeef2f8),
		},
		Variant::Eclipse => dark_common(
			Color32::BLACK,
			rgb(0x070708),
			rgb(0x0b0b0d),
			rgb(0x141418),
			rgb(0x1d1d22),
			rgb(0x25252c),
			rgb(0x26262e),
		),
		Variant::Slate => dark_common(
			rgb(0x1b1f2a),
			rgb(0x232835),
			rgb(0x292e3c),
			rgb(0x303647),
			rgb(0x343b4d),
			rgb(0x373e50),
			rgb(0x434b5f),
		),
		Variant::Nightfall => gradient([0x35519f, 0x1b1440]),
		Variant::Ember => gradient([0x8c2340, 0x140609]),
		Variant::Verdant => gradient([0x2b6350, 0x081a15]),
		Variant::Afterglow => gradient([0x9e3f22, 0x35205e]),
	};
	customize(palette, primary_color())
}
#[derive(Clone, Copy)]
struct ExtensionPalette {
	colors: [Option<Color32>; 18],
	backdrop: Option<[Color32; 2]>,
	background: Option<extensions::Background>,
}
thread_local! {
	static EXTENSION_THEME: std::cell::Cell<Option<[ExtensionPalette; 2]>> = const { std::cell::Cell::new(None) };
	static EXTENSION_STYLE: std::cell::Cell<extensions::ThemeStyle> = std::cell::Cell::new(extensions::ThemeStyle::default());
	static WINDOW_EFFECTS: std::cell::Cell<(bool, u8, u8)> = const { std::cell::Cell::new((false, 15, 50)) };
	static BACKGROUND_IMAGE: std::cell::RefCell<Option<(u64, egui::TextureHandle)>> = const { std::cell::RefCell::new(None) };
	static PREVIEW_BACKGROUND_IMAGE: std::cell::RefCell<Option<(u64, egui::TextureHandle)>> = const { std::cell::RefCell::new(None) };
}

/// Transparency always covers every surface: rail, sidebars, headers, chat and composer.
pub fn set_window_effects(enabled: bool, transparency: u8, blur: u8) {
	WINDOW_EFFECTS.set((enabled, transparency.min(100), blur.min(100)));
}

pub fn default_window_effects() -> (bool, u8, u8) {
	WINDOW_EFFECTS.get()
}

pub fn window_effects() -> (bool, u8, u8) {
	let defaults = default_window_effects();
	if !defaults.0 {
		return defaults;
	}
	let style = EXTENSION_STYLE.get();
	(
		defaults.0 && style.transparency_blur.unwrap_or(true),
		style.transparency.unwrap_or(defaults.1),
		style.blur.unwrap_or(defaults.2),
	)
}
const THEME_FIELDS: [&str; 18] = [
	"base",
	"sidebar",
	"chat",
	"raised",
	"hover",
	"selected",
	"border",
	"text_strong",
	"text",
	"muted",
	"link",
	"accent",
	"accent_text",
	"positive",
	"warning",
	"danger",
	"mention_bg",
	"mention_text",
];
fn extension_palette(theme: &extensions::ThemePalette) -> Option<ExtensionPalette> {
	let color = |text: &str| {
		extensions::parse_color(text)
			.ok()
			.map(|[r, g, b, a]| Color32::from_rgba_unmultiplied(r, g, b, a))
	};
	let mut colors = [None; 18];
	for (name, value) in &theme.colors {
		let index = THEME_FIELDS.iter().position(|field| *field == name)?;
		colors[index] = Some(color(value)?);
	}
	let backdrop = match &theme.backdrop {
		Some([a, b]) => Some([color(a)?, color(b)?]),
		None => None,
	};
	Some(ExtensionPalette {
		colors,
		backdrop,
		background: theme.background,
	})
}
/// Install color and native control overrides; malformed themes reset to built-in appearance.
/// Call [`apply`] after changing this value. No parsing or allocation runs while drawing.
pub fn set_extension_theme(theme: Option<&extensions::Theme>) {
	let theme = theme.filter(|theme| theme.validate().is_ok());
	let palettes = theme.and_then(|theme| {
		Some([
			extension_palette(&theme.light)?,
			extension_palette(&theme.dark)?,
		])
	});
	EXTENSION_THEME.set(palettes);
	EXTENSION_STYLE.set(theme.map_or_else(extensions::ThemeStyle::default, |theme| theme.style));
	if theme.is_none() {
		BACKGROUND_IMAGE.with(|image| *image.borrow_mut() = None);
		PREVIEW_BACKGROUND_IMAGE.with(|image| *image.borrow_mut() = None);
	}
}

fn upload_background_slot(
	slot: &std::cell::RefCell<Option<(u64, egui::TextureHandle)>>,
	ctx: &egui::Context,
	name: &str,
	entry: Option<(u64, Option<std::sync::Arc<egui::ColorImage>>)>,
) {
	let mut current = slot.borrow_mut();
	let Some((token, image)) = entry else {
		*current = None;
		return;
	};
	if current.as_ref().is_some_and(|(old, _)| *old == token) {
		return;
	}
	let Some(image) = image else {
		*current = None;
		return;
	};
	if image
		.size
		.iter()
		.any(|side| *side > ctx.input(|input| input.max_texture_side))
	{
		*current = None;
		return;
	}
	let texture = ctx.load_texture(name, image, egui::TextureOptions::LINEAR);
	*current = Some((token, texture));
}

/// Upload only a changed worker-decoded image; drops the CPU pixel buffer immediately after
/// GPU upload and reuses the texture across slider changes.
pub fn set_background_image(ctx: &egui::Context, image: Option<std::sync::Arc<egui::ColorImage>>) {
	PREVIEW_BACKGROUND_IMAGE.with(|slot| *slot.borrow_mut() = None);
	let entry = image.map(|image| (std::sync::Arc::as_ptr(&image) as u64, Some(image)));
	BACKGROUND_IMAGE.with(|slot| upload_background_slot(slot, ctx, "theme-background", entry));
}

/// Upload a keyed installed-theme background without retaining the CPU `ColorImage` after GPU upload.
pub fn set_background_image_keyed(
	ctx: &egui::Context,
	entry: Option<(u64, Option<std::sync::Arc<egui::ColorImage>>)>,
) {
	PREVIEW_BACKGROUND_IMAGE.with(|slot| *slot.borrow_mut() = None);
	BACKGROUND_IMAGE.with(|slot| upload_background_slot(slot, ctx, "theme-background", entry));
}

/// Override the drawn background while previewing a draft theme without evicting the installed GPU texture.
pub fn set_preview_background_image(
	ctx: &egui::Context,
	image: Option<std::sync::Arc<egui::ColorImage>>,
) {
	let entry = image.map(|image| (std::sync::Arc::as_ptr(&image) as u64, Some(image)));
	PREVIEW_BACKGROUND_IMAGE
		.with(|slot| upload_background_slot(slot, ctx, "theme-background-preview", entry));
}

pub fn has_window_background(ui: &egui::Ui) -> bool {
	(PREVIEW_BACKGROUND_IMAGE.with(|image| image.borrow().is_some())
		|| BACKGROUND_IMAGE.with(|image| image.borrow().is_some()))
		&& EXTENSION_THEME.get().is_some_and(|palettes| {
			palettes[usize::from(ui.visuals().dark_mode)]
				.background
				.unwrap_or_default()
				.target == extensions::BackgroundTarget::Window
		})
}

#[derive(Clone, Copy)]
pub enum ImageSection {
	TopBar,
	ServerList,
	ChannelList,
	MessageList,
	MemberList,
	Composer,
}

/// Cover one window image with a section surface. Only the surface changes opacity.
pub fn section_surface(ui: &egui::Ui, color: Color32, section: ImageSection) -> Color32 {
	let (enabled, transparency, _) = window_effects();
	if !has_window_background(ui) {
		return color;
	}
	let Some(sections) = EXTENSION_THEME.get().and_then(|palettes| {
		palettes[usize::from(ui.visuals().dark_mode)]
			.background?
			.sections
	}) else {
		return color;
	};
	let mut opacity = match section {
		ImageSection::TopBar => sections.top_bar,
		ImageSection::ServerList => sections.server_list,
		ImageSection::ChannelList => sections.channel_list,
		ImageSection::MessageList => sections.message_list,
		ImageSection::MemberList => sections.member_list,
		ImageSection::Composer => sections.composer,
	};
	if enabled {
		opacity = (u16::from(opacity) * u16::from(100 - transparency) / 100) as u8;
	}
	let [r, g, b, _] = color.to_srgba_unmultiplied();
	Color32::from_rgba_unmultiplied(r, g, b, (u16::from(opacity) * 255 / 100) as u8)
}

/// Opacity of the conversation surface; below 255 the desktop or an image shows through.
pub fn chat_alpha(ui: &egui::Ui) -> u8 {
	section_surface(ui, window_palette(ui).chat, ImageSection::MessageList).a()
}

/// Message cards sit on an already-painted chat surface. Opaque chat lifts the card a step
/// away from the conversation. Translucent chat gets a thin frosted coat instead, so nested
/// cards and answer rows stay distinguishable without covering the background again.
pub fn message_card_fill(ui: &egui::Ui, color: Color32) -> Color32 {
	let alpha = chat_alpha(ui);
	let dark = palette(ui).is_dark();
	if alpha == 255 {
		return card_lift(dark, color);
	}
	let [r, g, b, _] = color.to_srgba_unmultiplied();
	let tone = if dark {
		mix(Color32::from_rgb(r, g, b), Color32::WHITE, 0.55)
	} else {
		Color32::from_rgb(r, g, b)
	};
	tone.gamma_multiply(f32::from(16 + u16::from(alpha) * 8 / 255) / 255.0)
}

/// Moves an opaque card fill slightly away from the conversation colour.
fn card_lift(dark: bool, color: Color32) -> Color32 {
	if dark {
		mix(color, Color32::WHITE, 0.03)
	} else {
		mix(color, Color32::BLACK, 0.015)
	}
}

/// Opaque card fill for containers that must not let translucent chat show through.
pub fn opaque_card_fill(ui: &egui::Ui, color: Color32) -> Color32 {
	card_lift(palette(ui).is_dark(), color)
}

/// Edge for message cards: the palette border on opaque chat, a hairline on glass.
pub fn message_card_stroke(ui: &egui::Ui) -> Stroke {
	if chat_alpha(ui) == 255 {
		Stroke::new(1.0, palette(ui).border)
	} else {
		hairline(ui)
	}
}

/// Surface underneath a message card or fenced code block.
#[derive(Clone, Copy)]
pub(crate) enum MessageCardSurface {
	Opaque,
	Conversation,
}

impl MessageCardSurface {
	pub(crate) fn fill(self, ui: &egui::Ui, color: Color32) -> Color32 {
		match self {
			Self::Opaque => color,
			Self::Conversation => message_card_fill(ui, color),
		}
	}
}

/// Controls floating on a see-through conversation become frosted glass with a hairline
/// edge: always denser than the surface behind them, so text stays legible at any setting.
pub fn glass(ui: &egui::Ui, color: Color32) -> (Color32, Stroke) {
	let behind = u16::from(chat_alpha(ui));
	if behind == 255 {
		return (color, Stroke::NONE);
	}
	let alpha = behind + (255 - behind) * 9 / 20;
	let [r, g, b, _] = color.to_srgba_unmultiplied();
	(
		Color32::from_rgba_unmultiplied(r, g, b, alpha as u8),
		hairline(ui),
	)
}

/// The faint edge that outlines glass and see-through cards.
fn hairline(ui: &egui::Ui) -> Stroke {
	Stroke::new(
		1.0,
		if palette(ui).is_dark() {
			Color32::from_white_alpha(22)
		} else {
			Color32::from_black_alpha(20)
		},
	)
}

/// A [`glass`] frame whose hairline sits inside `margin`, so see-through and opaque surfaces
/// keep the same size and the composer stays level with the account card.
pub fn glass_frame(ui: &egui::Ui, color: Color32, margin: egui::Margin) -> egui::Frame {
	let (fill, edge) = glass(ui, color);
	let inset = edge.width as i8;
	egui::Frame::new()
		.fill(fill)
		.stroke(edge)
		.inner_margin(egui::Margin {
			left: margin.left - inset,
			right: margin.right - inset,
			top: margin.top - inset,
			bottom: margin.bottom - inset,
		})
}

/// Whether every chrome section must paint only its own surface. Translucent coats stack, so
/// under a window image or desktop transparency no shared column fill may sit beneath them;
/// otherwise the title bar, rail and account strip would each show a different opacity.
pub fn layered_sections(ui: &egui::Ui) -> bool {
	let (enabled, transparency, _) = window_effects();
	has_window_background(ui) || (enabled && transparency > 0)
}

/// Fill the notches outside a rounded corner at `corner`, for surfaces that cannot paint a
/// shared coat underneath. `inward` points from the corner into the rounded rect.
pub fn paint_corner_notch(
	painter: &egui::Painter,
	corner: egui::Pos2,
	inward: egui::Vec2,
	radius: f32,
	color: Color32,
) {
	const STEPS: usize = 8;
	let center = corner + inward * radius;
	// A fan from the square corner covers the concave notch without overlapping the arc.
	let mut points = vec![corner];
	points.extend((0..=STEPS).map(|step| {
		let angle = std::f32::consts::FRAC_PI_2 * step as f32 / STEPS as f32;
		center - egui::vec2(inward.x * angle.cos(), inward.y * angle.sin()) * radius
	}));
	painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
}

/// Fill and edge of the account card. With layered sections a second coat would make the card
/// denser than the rail beside it, so it adds none and is outlined by a hairline instead;
/// opaque chrome keeps the raised card with a crisp border so it separates cleanly in light mode.
pub fn account_card_surface(ui: &egui::Ui) -> (Color32, Stroke) {
	if layered_sections(ui) {
		(Color32::TRANSPARENT, hairline(ui))
	} else {
		let p = palette(ui);
		(p.raised, Stroke::new(1.0, p.border))
	}
}

pub fn has_section_background(ui: &egui::Ui) -> bool {
	has_window_background(ui)
		&& EXTENSION_THEME.get().is_some_and(|palettes| {
			palettes[usize::from(ui.visuals().dark_mode)]
				.background
				.is_some_and(|background| background.sections.is_some())
		})
}

/// Keep large hover rows translucent over a shared background image.
pub fn row_highlight(ui: &egui::Ui, color: Color32, strength: f32) -> Color32 {
	if has_section_background(ui) {
		let [r, g, b, _] = color.to_srgba_unmultiplied();
		Color32::from_rgba_unmultiplied(r, g, b, 48)
	} else {
		color.gamma_multiply(strength)
	}
}

fn with_background_texture<R>(draw: impl FnOnce(&egui::TextureHandle) -> R) -> Option<R> {
	if PREVIEW_BACKGROUND_IMAGE.with(|image| image.borrow().is_some()) {
		PREVIEW_BACKGROUND_IMAGE
			.with(|image| image.borrow().as_ref().map(|(_, texture)| draw(texture)))
	} else {
		BACKGROUND_IMAGE.with(|image| image.borrow().as_ref().map(|(_, texture)| draw(texture)))
	}
}

fn has_any_background_texture() -> bool {
	PREVIEW_BACKGROUND_IMAGE.with(|image| image.borrow().is_some())
		|| BACKGROUND_IMAGE.with(|image| image.borrow().is_some())
}

/// A message-area image sits above the chat surface and below message content.
pub fn paint_chat_background(ui: &egui::Ui, rect: egui::Rect) {
	let background = EXTENSION_THEME
		.get()
		.and_then(|palettes| palettes[usize::from(ui.visuals().dark_mode)].background)
		.unwrap_or_default();
	if background.target != extensions::BackgroundTarget::Chat {
		return;
	}
	with_background_texture(|texture| {
		paint_background_image(
			ui.painter(),
			rect,
			texture,
			translucent_background(background),
		);
	});
}

// Only app backgrounds follow desktop transparency; editor thumbnails stay unchanged.
fn translucent_background(mut background: extensions::Background) -> extensions::Background {
	let (enabled, transparency, _) = window_effects();
	if enabled {
		background.opacity =
			(u16::from(background.opacity) * u16::from(100 - transparency) / 100) as u8;
	}
	background
}

/// Draw a centered static image without changing its aspect ratio.
pub fn paint_background_image(
	painter: &egui::Painter,
	rect: egui::Rect,
	texture: &egui::TextureHandle,
	background: extensions::Background,
) {
	if rect.width() <= 0.0 || rect.height() <= 0.0 || background.opacity == 0 {
		return;
	}
	let size = texture.size_vec2();
	let ratio = rect.size() / size;
	let scale = match background.fit {
		extensions::BackgroundFit::Cover => ratio.x.max(ratio.y),
		extensions::BackgroundFit::Contain => ratio.x.min(ratio.y),
	};
	let image_rect = egui::Rect::from_center_size(rect.center(), size * scale);
	painter
		.with_clip_rect(rect.intersect(painter.clip_rect()))
		.image(
			texture.id(),
			image_rect,
			egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
			Color32::from_white_alpha((u16::from(background.opacity) * 255 / 100) as u8),
		);
}
fn recolor(mut palette: Palette, theme: ExtensionPalette) -> Palette {
	for (destination, color) in [
		&mut palette.base,
		&mut palette.sidebar,
		&mut palette.chat,
		&mut palette.raised,
		&mut palette.hover,
		&mut palette.selected,
		&mut palette.border,
		&mut palette.text_strong,
		&mut palette.text,
		&mut palette.muted,
		&mut palette.link,
		&mut palette.accent,
		&mut palette.accent_text,
		&mut palette.positive,
		&mut palette.warning,
		&mut palette.danger,
		&mut palette.mention_bg,
		&mut palette.mention_text,
	]
	.into_iter()
	.zip(theme.colors)
	{
		if let Some(color) = color {
			*destination = color;
		}
	}
	palette.backdrop = theme.backdrop;
	palette.canvas = palette.chat;
	palette.surface = palette.sidebar;
	palette
}
/// Index of `accent` in [`THEME_FIELDS`].
const ACCENT_FIELD: usize = 11;
/// Whether the active community theme brings its own accent for this mode. Such a theme
/// replaces the user's primary colour instead of being tinted by it.
pub fn theme_sets_accent(dark: bool) -> bool {
	EXTENSION_THEME
		.get()
		.is_some_and(|palettes| palettes[usize::from(dark)].colors[ACCENT_FIELD].is_some())
}
/// Resolve theme and accent colors before applying desktop opacity.
fn resolved_colors(dark: bool, variant: Variant) -> Palette {
	let mut palette = builtin_colors(dark, variant);
	let mut themed_accent = false;
	if let Some(palettes) = EXTENSION_THEME.get() {
		let theme = palettes[usize::from(dark)];
		themed_accent = theme.colors[ACCENT_FIELD].is_some();
		palette = recolor(palette, theme);
	}
	let palette = if themed_accent {
		palette
	} else {
		customize(palette, primary_color())
	};
	let saturation = color_saturation();
	if saturation >= 100 {
		palette
	} else {
		Palette {
			base: desaturate(palette.base, saturation),
			sidebar: desaturate(palette.sidebar, saturation),
			chat: desaturate(palette.chat, saturation),
			raised: desaturate(palette.raised, saturation),
			hover: desaturate(palette.hover, saturation),
			selected: desaturate(palette.selected, saturation),
			border: desaturate(palette.border, saturation),
			text_strong: desaturate(palette.text_strong, saturation),
			text: desaturate(palette.text, saturation),
			muted: desaturate(palette.muted, saturation),
			link: desaturate(palette.link, saturation),
			accent: desaturate(palette.accent, saturation),
			accent_text: desaturate(palette.accent_text, saturation),
			positive: desaturate(palette.positive, saturation),
			warning: desaturate(palette.warning, saturation),
			danger: desaturate(palette.danger, saturation),
			mention_bg: desaturate(palette.mention_bg, saturation),
			mention_text: desaturate(palette.mention_text, saturation),
			backdrop: palette
				.backdrop
				.map(|stops| stops.map(|c| desaturate(c, saturation))),
			canvas: desaturate(palette.canvas, saturation),
			surface: desaturate(palette.surface, saturation),
		}
	}
}
pub fn colors(dark: bool, variant: Variant) -> Palette {
	let mut palette = resolved_colors(dark, variant);
	let (enabled, transparency, _) = window_effects();
	if enabled && transparency > 0 {
		let alpha = 100 - u16::from(transparency);
		for surface in [
			&mut palette.base,
			&mut palette.sidebar,
			&mut palette.chat,
			&mut palette.raised,
			&mut palette.canvas,
			&mut palette.surface,
		] {
			let [r, g, b, a] = surface.to_srgba_unmultiplied();
			*surface = Color32::from_rgba_unmultiplied(r, g, b, (u16::from(a) * alpha / 100) as u8);
		}
		palette.backdrop = palette.backdrop.map(|stops| {
			stops.map(|color| {
				let [r, g, b, a] = color.to_srgba_unmultiplied();
				Color32::from_rgba_unmultiplied(r, g, b, (u16::from(a) * alpha / 100) as u8)
			})
		});
	}
	palette
}

fn customize(mut palette: Palette, primary: Option<[u8; 3]>) -> Palette {
	if let Some([r, g, b]) = primary {
		palette.accent = Color32::from_rgb(r, g, b);
		palette.accent_text = if contrast(Color32::WHITE, palette.accent) >= 4.5 {
			Color32::WHITE
		} else {
			Color32::BLACK
		};
		// Mention pills tint with the user's accent too, not just the default house colour.
		palette.mention_bg = palette.accent.gamma_multiply(76.0 / 255.0);
		palette.mention_text = readable_tint(palette.accent, palette.chat);
	}
	palette
}
/// Whichever of a light or dark tint of `base` reads better against `background`.
pub(crate) fn readable_tint(base: Color32, background: Color32) -> Color32 {
	let light = base.lerp_to_gamma(Color32::WHITE, 0.55);
	let dark = base.lerp_to_gamma(Color32::BLACK, 0.45);
	if contrast(light, background) >= contrast(dark, background) {
		light
	} else {
		dark
	}
}
pub(crate) fn theme_preview_palette(ui: &egui::Ui, theme: &extensions::Theme) -> Palette {
	let base = builtin_colors(ui.visuals().dark_mode, variant());
	let theme = if ui.visuals().dark_mode {
		&theme.dark
	} else {
		&theme.light
	};
	match extension_palette(theme) {
		Some(overrides) if overrides.colors[ACCENT_FIELD].is_some() => {
			opaque_surfaces(recolor(base, overrides))
		}
		Some(overrides) => opaque_surfaces(customize(recolor(base, overrides), primary_color())),
		None => opaque_surfaces(customize(base, primary_color())),
	}
}
pub fn palette(ui: &egui::Ui) -> Palette {
	control_colors(ui.visuals().dark_mode, variant())
}
pub fn palette_for(ctx: &egui::Context) -> Palette {
	control_colors(ctx.theme() == egui::Theme::Dark, variant())
}
/// Controls and popouts retain the theme's composited colors at every window opacity.
/// Resolve them before desktop transparency: fully transparent premultiplied colors
/// have already lost their RGB, so restoring their alpha would create black controls.
pub(crate) fn control_colors(dark: bool, variant: Variant) -> Palette {
	opaque_surfaces(resolved_colors(dark, variant))
}
/// Main surfaces preserve gradient presets; widgets and popouts use opaque surfaces.
pub fn window_palette(ui: &egui::Ui) -> Palette {
	colors(ui.visuals().dark_mode, variant())
}
fn opaque_surfaces(mut palette: Palette) -> Palette {
	let backdrop = palette
		.backdrop
		.map_or(palette.chat.to_opaque(), |[top, bottom]| {
			mix(top, bottom, 0.5).to_opaque()
		});
	for surface in [
		&mut palette.base,
		&mut palette.sidebar,
		&mut palette.chat,
		&mut palette.raised,
		&mut palette.canvas,
		&mut palette.surface,
	] {
		*surface = backdrop.blend(*surface);
	}
	let control_base = palette.raised.to_opaque();
	for surface in [
		&mut palette.hover,
		&mut palette.selected,
		&mut palette.border,
	] {
		if surface.a() < 255 {
			*surface = control_base.blend(*surface);
		}
	}
	palette
}
/// Paint the gradient backdrop behind every panel; a no-op for opaque variants.
pub fn paint_backdrop(ctx: &egui::Context) {
	let dark = ctx.theme() == egui::Theme::Dark;
	let palette = colors(dark, variant());
	let has_image = has_any_background_texture();
	if palette.backdrop.is_none() && !has_image {
		return;
	}
	let [top, bottom] = palette.backdrop.unwrap_or_else(|| {
		let (enabled, transparency, _) = window_effects();
		let mut base = resolved_colors(dark, variant()).base.to_opaque();
		if enabled {
			base = base.gamma_multiply(f32::from(100 - transparency) / 100.0);
		}
		[base; 2]
	});
	let rect = ctx.content_rect();
	let mut mesh = egui::Mesh::default();
	let mid = Color32::from_rgba_premultiplied(
		((top.r() as u16 + bottom.r() as u16) / 2) as u8,
		((top.g() as u16 + bottom.g() as u16) / 2) as u8,
		((top.b() as u16 + bottom.b() as u16) / 2) as u8,
		((top.a() as u16 + bottom.a() as u16) / 2) as u8,
	);
	mesh.colored_vertex(rect.left_top(), top);
	mesh.colored_vertex(rect.right_top(), mid);
	mesh.colored_vertex(rect.right_bottom(), bottom);
	mesh.colored_vertex(rect.left_bottom(), mid);
	mesh.add_triangle(0, 1, 2);
	mesh.add_triangle(0, 2, 3);
	ctx.layer_painter(egui::LayerId::background())
		.add(egui::Shape::mesh(mesh));
	with_background_texture(|texture| {
		let background = EXTENSION_THEME
			.get()
			.and_then(|palettes| palettes[usize::from(dark)].background)
			.unwrap_or_default();
		if background.target != extensions::BackgroundTarget::Window {
			return;
		}
		paint_background_image(
			&ctx.layer_painter(egui::LayerId::background()),
			rect,
			texture,
			translucent_background(background),
		);
	});
}

pub const SEMIBOLD: &str = "semibold";
pub const MEDIUM: &str = "medium";
const WEIGHTS_KEY: &str = "serein-font-weights";
// Called by `fonts::install` for one context; until then the weight families resolve to
// the default face so headless contexts (tests) never reference an unknown family.
thread_local! {
	// One context per UI thread, compared by egui's Arc identity; headless contexts stay isolated.
	static WEIGHT_CONTEXT: std::cell::RefCell<Option<(egui::Context, bool)>> = const { std::cell::RefCell::new(None) };
}
pub fn weights_installed(ctx: &egui::Context) {
	ctx.data_mut(|d| d.insert_temp(egui::Id::unique(WEIGHTS_KEY), true));
	WEIGHT_CONTEXT.with(|cache| *cache.borrow_mut() = Some((ctx.clone(), true)));
}
fn weight(ctx: &egui::Context, name: &str) -> FontFamily {
	let installed = WEIGHT_CONTEXT.with(|cache| {
		let mut cache = cache.borrow_mut();
		if let Some((cached, installed)) = &*cache
			&& cached == ctx
		{
			return *installed;
		}
		let installed =
			ctx.data(|d| d.get_temp::<bool>(egui::Id::unique(WEIGHTS_KEY))) == Some(true);
		*cache = Some((ctx.clone(), installed));
		installed
	});
	if installed {
		{
			static MEDIUM_NAME: std::sync::OnceLock<std::sync::Arc<str>> =
				std::sync::OnceLock::new();
			static SEMIBOLD_NAME: std::sync::OnceLock<std::sync::Arc<str>> =
				std::sync::OnceLock::new();
			let cached = if name == MEDIUM {
				&MEDIUM_NAME
			} else {
				&SEMIBOLD_NAME
			};
			FontFamily::Name(cached.get_or_init(|| name.into()).clone())
		}
	} else {
		FontFamily::Proportional
	}
}
pub fn semibold_family(ctx: &egui::Context) -> FontFamily {
	weight(ctx, SEMIBOLD)
}
pub fn medium_family(ctx: &egui::Context) -> FontFamily {
	weight(ctx, MEDIUM)
}
pub fn semibold(ui: &egui::Ui, text: impl Into<String>, size: f32) -> RichText {
	RichText::new(text).font(FontId::new(size, semibold_family(ui.ctx())))
}
pub fn medium(ui: &egui::Ui, text: impl Into<String>, size: f32) -> RichText {
	RichText::new(text).font(FontId::new(size, medium_family(ui.ctx())))
}
/// Disciplined typography scale shared across chrome, settings, and chat.
pub const FONT_CAPTION: f32 = 12.0;
pub const FONT_BODY: f32 = 14.0;
pub const FONT_CHAT: f32 = 15.0;
pub const FONT_TITLE: f32 = 18.0;
pub const FONT_PAGE_COMPACT: f32 = 20.0;
pub const FONT_PAGE: f32 = 24.0;
/// Regular detail and metadata stay quieter than the destination title or body.
pub(crate) const METADATA_SIZE: f32 = FONT_CAPTION;
pub(crate) const WORKSPACE_TITLE_SIZE: f32 = FONT_TITLE;
pub(crate) const WORKSPACE_INSET: i8 = 16;
/// Unified content width across User, Server, and Channel Settings pages.
pub const SETTINGS_CONTENT_WIDTH: f32 = 740.0;
/// Unified right-aligned dropdown/combo width inside settings rows.
pub const CONTROL_DROPDOWN_WIDTH: f32 = 220.0;
/// Unified single-line control and navigation row baseline height.
pub const ROW_HEIGHT: f32 = 34.0;
pub(crate) const HEADING_GAP: f32 = 4.0;

/// Primary titles in fixed-height navigation and call chrome.
pub(crate) fn workspace_title(ui: &egui::Ui, text: impl Into<String>) -> RichText {
	semibold(ui, text, WORKSPACE_TITLE_SIZE).color(palette(ui).text_strong)
}

/// Headings for pages, dialogs and the sign-in surface. The compact role leaves
/// space for the close control and long localized text without shrinking body copy.
pub fn page_heading(ui: &egui::Ui, text: impl Into<String>, compact: bool) -> RichText {
	semibold(
		ui,
		text,
		if compact {
			FONT_PAGE_COMPACT
		} else {
			FONT_PAGE
		},
	)
	.color(palette(ui).text_strong)
}

pub fn supporting_text(ui: &egui::Ui, text: impl Into<String>) -> RichText {
	supporting(ui, text)
}

/// Muted caption/metadata text (`12pt` regular).
pub fn caption(ui: &egui::Ui, text: impl Into<String>) -> RichText {
	RichText::new(text)
		.size(FONT_CAPTION)
		.color(palette(ui).muted)
}

/// Muted supporting body text (`14pt` regular).
pub fn supporting(ui: &egui::Ui, text: impl Into<String>) -> RichText {
	RichText::new(text).size(FONT_BODY).color(palette(ui).muted)
}

/// Primary row/control title (`15pt` medium strong).
pub fn row_title(ui: &egui::Ui, text: impl Into<String>) -> RichText {
	medium(ui, text, FONT_CHAT).color(palette(ui).text_strong)
}

/// Section heading (`18pt` semibold strong).
pub fn section_title(ui: &egui::Ui, text: impl Into<String>) -> RichText {
	semibold(ui, text, FONT_TITLE).color(palette(ui).text_strong)
}

/// Monospace font for aligned numeric readouts and metric columns.
pub fn numeric_font(size: f32) -> FontId {
	FontId::monospace(size)
}

/// Right-aligned fixed-width numeric cell so counts, sizes, and latencies line up.
pub fn numeric_cell(
	ui: &mut egui::Ui,
	width: f32,
	text: impl Into<String>,
	color: Color32,
) -> egui::Response {
	let width = width.max(0.0);
	let height = ROW_HEIGHT.min(ui.spacing().interact_size.y.max(20.0));
	let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
	if width < 1.0 || !ui.is_rect_visible(rect) {
		return response;
	}
	let text = text.into();
	let mut job = egui::text::LayoutJob::simple_singleline(text, numeric_font(FONT_BODY), color);
	job.wrap = egui::text::TextWrapping::truncate_at_width(width);
	let galley = ui.painter().layout_job(job);
	let pos = egui::pos2(
		(rect.right() - galley.size().x).max(rect.left()),
		rect.center().y - galley.size().y * 0.5,
	);
	ui.painter().galley(pos, galley, color);
	response
}

/// Emoji-only messages: Discord paints their artwork at about three times the body size.
/// Scaling the body style grows every inline emoji slot with it, text included.
pub(crate) fn jumbo_emoji(ui: &mut egui::Ui) {
	if let Some(font) = ui.style_mut().text_styles.get_mut(&egui::TextStyle::Body) {
		font.size *= 1.875;
	}
}
/// Sentence-case section or field label (`12pt` medium).
pub fn eyebrow(ui: &egui::Ui, text: impl Into<String>, color: Color32) -> RichText {
	let text = text.into();
	medium(ui, crate::i18n::translate_if_key(&text), FONT_CAPTION).color(color)
}

fn is_activate_target(sense: egui::Sense) -> bool {
	sense.senses_click() && (!sense.senses_drag() || sense.is_focusable())
}

pub(crate) fn menu_anchor_sense() -> egui::Sense {
	egui::Sense::focusable_noninteractive()
}

// Registered once per context, including when appearance settings reapply the theme.
struct ClickableCursor;
impl egui::Plugin for ClickableCursor {
	fn debug_name(&self) -> &'static str {
		"Clickable cursor"
	}
	fn on_end_pass(&mut self, ui: &mut egui::Ui) {
		let ctx = ui.ctx();
		if ctx.output(|output| output.cursor_icon) != egui::CursorIcon::Default {
			return;
		}
		let hovered = ctx.interaction_snapshot(|snapshot| snapshot.hovered.clone());
		if hovered.into_iter().any(|id| {
			ctx.read_response(id).is_some_and(|response| {
				response.enabled() && response.hovered() && is_activate_target(response.sense)
			})
		}) {
			ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
		}
	}
}

/// Apply the device's chrome motion preference to both appearance variants.
/// GIF playback and scroll physics have their own independent controls.
pub fn set_reduced_motion(ctx: &egui::Context, reduce: bool) {
	let duration = if reduce {
		0.0
	} else {
		egui::Style::default().animation_time
	};
	for theme in [egui::Theme::Dark, egui::Theme::Light] {
		let style = ctx.style_of(theme);
		if style.animation_time != duration {
			let mut style = (*style).clone();
			style.animation_time = duration;
			ctx.set_style_of(theme, style);
		}
	}
}

/// Fixed-geometry selection shared by the desktop's navigation surfaces.
pub(crate) fn selection_surface(ui: &egui::Ui, rect: egui::Rect) {
	let p = palette(ui);
	ui.painter().rect(
		rect,
		8,
		p.selected,
		Stroke::new(1.0, mix(p.border, p.accent, 0.65)),
		egui::StrokeKind::Inside,
	);
}

/// A keyboard-focus outline that fits inside the existing hit target.
pub(crate) fn focus_outline(ui: &egui::Ui, response: &egui::Response, radius: u8) {
	if response.enabled() && response.has_focus() {
		let p = palette(ui);
		ui.painter().rect_stroke(
			response.rect,
			radius,
			Stroke::new(2.0, p.link),
			egui::StrokeKind::Inside,
		);
	}
}

/// Existing fades with a fixed duration still honor the chrome motion preference.
pub(crate) fn motion_duration(ui: &egui::Ui, seconds: f32) -> f32 {
	if ui.style().animation_time > 0.0 {
		seconds
	} else {
		0.0
	}
}

/// Exponential ease-out (`1 - 2^(-10t)`), the curve Signal Desk uses for state handoffs.
pub(crate) fn ease_out_expo(t: f32) -> f32 {
	if t >= 1.0 {
		1.0
	} else {
		1.0 - 2.0_f32.powf(-10.0 * t.max(0.0))
	}
}

/// A painted coordinate that glides to `target` with exponential ease-out. Only the latest
/// segment is stored per `id`; it repaints while moving and snaps under Reduce interface
/// motion, on the first frame and when the window is unfocused.
pub(crate) fn glide(ui: &egui::Ui, id: egui::Id, target: f32, seconds: f32) -> f32 {
	let duration = f64::from(motion_duration(ui, seconds));
	let (now, focused) = ui.input(|input| (input.time, input.focused));
	let frame = ui.ctx().cumulative_frame_nr();
	let value = ui.ctx().data_mut(|data| {
		// (from, to, start, last painted frame)
		let entry = data.get_temp_mut_or_insert_with(id.with("glide"), || {
			(target, target, f64::NEG_INFINITY, frame)
		});
		let sample = |entry: &(f32, f32, f64, u64)| {
			if duration <= 0.0 {
				return entry.1;
			}
			let t = ((now - entry.2) / duration).clamp(0.0, 1.0) as f32;
			entry.0 + (entry.1 - entry.0) * ease_out_expo(t)
		};
		// A surface that was hidden for a frame or more resumes at rest, never mid-flight.
		if duration <= 0.0 || !focused || frame.saturating_sub(entry.3) > 1 {
			*entry = (target, target, f64::NEG_INFINITY, frame);
		} else if (entry.1 - target).abs() > 0.25 {
			let current = sample(entry);
			*entry = (current, target, now, frame);
		}
		entry.3 = frame;
		sample(entry)
	});
	if (value - target).abs() > 0.05 {
		ui.ctx().request_repaint();
		value
	} else {
		target
	}
}

/// Glides the shared selection surface from the previously selected item in `lane` to `item`.
/// Only starts a transition when `item` changes, so scrolling a list while keeping the same
/// selection never lags. Snaps immediately under Reduce interface motion and never repaints idle.
pub(crate) fn gliding_selection(ui: &egui::Ui, lane: egui::Id, item: egui::Id, rect: egui::Rect) {
	let duration = f64::from(motion_duration(ui, 0.18));
	let (now, focused) = ui.input(|input| (input.time, input.focused));
	let frame = ui.ctx().cumulative_frame_nr();
	let painted = ui.ctx().data_mut(|data| {
		// (item, from_top, from_bottom, to_top, to_bottom, start_time, last_frame)
		let entry = data.get_temp_mut_or_insert_with(lane.with("gliding-selection"), || {
			(
				item,
				rect.top(),
				rect.bottom(),
				rect.top(),
				rect.bottom(),
				f64::NEG_INFINITY,
				frame,
			)
		});
		let sample = |e: &(egui::Id, f32, f32, f32, f32, f64, u64)| {
			if duration <= 0.0 {
				return (e.3, e.4, 1.0_f32);
			}
			let raw = ((now - e.5) / duration).clamp(0.0, 1.0) as f32;
			let t = ease_out_expo(raw);
			(e.1 + (e.3 - e.1) * t, e.2 + (e.4 - e.2) * t, raw)
		};
		if duration <= 0.0 || !focused || frame.saturating_sub(entry.6) > 1 {
			*entry = (
				item,
				rect.top(),
				rect.bottom(),
				rect.top(),
				rect.bottom(),
				f64::NEG_INFINITY,
				frame,
			);
		} else if entry.0 != item {
			let (cur_top, cur_bottom, _) = sample(entry);
			// Clamp extreme off-screen jumps (e.g. virtualized list jumps) to keep travel tight.
			let max_travel = 240.0;
			let start_top = cur_top.clamp(rect.top() - max_travel, rect.top() + max_travel);
			let start_bottom = start_top + (cur_bottom - cur_top).max(1.0);
			*entry = (
				item,
				start_top,
				start_bottom,
				rect.top(),
				rect.bottom(),
				now,
				frame,
			);
		} else {
			// Same item: follow scroll immediately while preserving any in-flight handoff.
			let dy = rect.top() - entry.3;
			entry.1 += dy;
			entry.2 += dy;
			entry.3 = rect.top();
			entry.4 = rect.bottom();
		}
		entry.6 = frame;
		sample(entry)
	});
	let (top, bottom, raw) = painted;
	let active_rect = if raw < 1.0
		&& ((top - rect.top()).abs() > 0.25 || (bottom - rect.bottom()).abs() > 0.25)
	{
		ui.ctx().request_repaint();
		egui::Rect::from_x_y_ranges(rect.x_range(), top..=bottom.max(top + 1.0))
	} else {
		rect
	};
	selection_surface(ui, active_rect);
}

/// Brief scale pulse (`1.0 -> 1.18 -> 1.0`) when an unread/mention badge count increases.
/// Snaps to `1.0` under Reduce interface motion and never repaints at rest.
pub(crate) fn badge_pop(ui: &egui::Ui, id: egui::Id, count: u32) -> f32 {
	let duration = f64::from(motion_duration(ui, 0.2));
	let (now, focused) = ui.input(|input| (input.time, input.focused));
	let frame = ui.ctx().cumulative_frame_nr();
	let raw = ui.ctx().data_mut(|data| {
		let entry = data.get_temp_mut_or_insert_with(id.with("badge-pop"), || {
			(count, frame, f64::NEG_INFINITY)
		});
		if !focused || duration <= 0.0 || frame.saturating_sub(entry.1) > 1 {
			entry.2 = f64::NEG_INFINITY;
		} else if count > entry.0 {
			entry.2 = now;
		}
		entry.0 = count;
		entry.1 = frame;
		if duration > 0.0 {
			((now - entry.2) / duration).clamp(0.0, 1.0) as f32
		} else {
			1.0
		}
	});
	if raw < 1.0 {
		ui.ctx().request_repaint();
		let envelope = if raw < 0.28 {
			ease_out_expo(raw / 0.28)
		} else {
			1.0 - ease_out_expo((raw - 0.28) / 0.72)
		};
		1.0 + 0.18 * envelope
	} else {
		1.0
	}
}

/// Discord-style header tabs: text labels on the bar, the selected one in a filled pill that
/// glides between tabs. `badges` pairs a count with a label index (for example Pending).
/// Returns the index clicked this frame.
pub fn tab_bar(
	ui: &mut egui::Ui,
	id_salt: impl std::hash::Hash + std::fmt::Debug,
	labels: &[&str],
	badges: &[(usize, u32)],
	selected: usize,
) -> Option<usize> {
	if labels.is_empty() {
		return None;
	}
	let p = palette(ui);
	let id = ui.make_persistent_id(id_salt);
	let font = FontId::new(FONT_BODY, medium_family(ui.ctx()));
	let badge_font = FontId::new(FONT_CAPTION, semibold_family(ui.ctx()));
	let enabled = ui.is_enabled();
	let height = COMPACT_BUTTON_HEIGHT;
	let mut tabs = Vec::with_capacity(labels.len());
	ui.horizontal(|ui| {
		ui.spacing_mut().item_spacing.x = 4.0;
		for (index, label) in labels.iter().enumerate() {
			let label = crate::i18n::translate_if_key(label);
			let galley = ui
				.painter()
				.layout_no_wrap(label.clone(), font.clone(), p.text);
			let badge = badges
				.iter()
				.find(|(at, count)| *at == index && *count > 0)
				.map(|(_, count)| {
					ui.painter().layout_no_wrap(
						if *count > 99 {
							"99+".to_owned()
						} else {
							count.to_string()
						},
						badge_font.clone(),
						egui::Color32::WHITE,
					)
				});
			let badge_width = badge
				.as_ref()
				.map_or(0.0, |badge| (badge.size().x + 10.0).max(16.0) + 6.0);
			let width = galley.size().x + 20.0 + badge_width;
			let (rect, response) =
				ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
			tabs.push((label, galley, badge, rect, response));
		}
	});
	let painter = ui.painter();
	// An out-of-range `selected` means no tab is selected (for example a separate action view).
	if let Some(target) = tabs.get(selected).map(|tab| tab.3) {
		let left = glide(ui, id.with("left"), target.left(), 0.18);
		let right = glide(ui, id.with("right"), target.right(), 0.18);
		let pill = egui::Rect::from_x_y_ranges(left..=right.max(left), target.y_range());
		painter.rect_filled(
			pill,
			RADIUS_CONTROL,
			if enabled { p.selected } else { p.raised },
		);
	}
	let mut clicked = None;
	for (index, (label, galley, badge, rect, response)) in tabs.into_iter().enumerate() {
		let active = index == selected;
		let hot = enabled && (response.hovered() || response.has_focus());
		if hot && !active {
			painter.rect_filled(rect, RADIUS_CONTROL, row_highlight(ui, p.hover, 1.0));
		}
		let color = if !enabled {
			p.muted.gamma_multiply(0.7)
		} else if active || hot {
			p.text_strong
		} else {
			p.muted
		};
		let text_pos = egui::pos2(rect.left() + 10.0, rect.center().y - galley.size().y * 0.5);
		let text_width = galley.size().x;
		painter.galley(text_pos, galley, color);
		if let Some(badge) = badge {
			let count = badges
				.iter()
				.find(|(at, _)| *at == index)
				.map_or(0, |(_, count)| *count);
			let pop = badge_pop(ui, id.with(("badge", index)), count);
			let base_size = egui::vec2((badge.size().x + 10.0).max(16.0), 16.0);
			let center = egui::pos2(
				text_pos.x + text_width + 6.0 + base_size.x * 0.5,
				rect.center().y,
			);
			let badge_rect = egui::Rect::from_center_size(center, base_size * pop);
			painter.rect_filled(badge_rect, (8.0 * pop).round() as u8, p.danger_fill());
			painter.galley(
				badge_rect.center() - badge.size() * 0.5,
				badge,
				egui::Color32::WHITE,
			);
		}
		focus_outline(ui, &response, RADIUS_CONTROL);
		if hot {
			ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
		}
		response
			.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, enabled, active, &label));
		if response.clicked() && !active {
			clicked = Some(index);
		}
	}
	clicked
}

/// One short, paint-only handoff when the active destination changes. Remember
/// only the most recent destination, not an animation for every channel ID.
pub(crate) fn destination_signal(
	ui: &egui::Ui,
	lane: egui::Id,
	destination: egui::Id,
	rect: egui::Rect,
) {
	let ctx = ui.ctx();
	let (now, focused) = ui.input(|input| (input.time, input.focused));
	let frame = ctx.cumulative_frame_nr();
	let duration = f64::from(motion_duration(ui, 0.16));
	let t = ctx.data_mut(|data| {
		let last = data.get_temp_mut_or_insert_with(lane.with("destination-signal"), || {
			(destination, frame, f64::NEG_INFINITY)
		});
		if !focused || duration <= 0.0 || frame.saturating_sub(last.1) > 1 {
			last.2 = f64::NEG_INFINITY;
		} else if last.0 != destination {
			last.2 = now;
		}
		last.0 = destination;
		last.1 = frame;
		if duration > 0.0 {
			((now - last.2) / duration).clamp(0.0, 1.0) as f32
		} else {
			1.0
		}
	});
	let t = egui::emath::easing::cubic_out(t);
	let accent = palette(ui).accent;
	ui.painter().line_segment(
		[
			rect.left_bottom(),
			rect.left_bottom() + egui::vec2(rect.width().min(24.0 + (1.0 - t) * 104.0), 0.0),
		],
		Stroke::new(2.0, accent),
	);
	if t < 1.0 {
		ctx.request_repaint();
	}
}

pub fn apply(ctx: &egui::Context) {
	ctx.options_mut(|options| {
		let settle = std::num::NonZeroUsize::new(3).unwrap();
		if options.max_passes < settle {
			options.max_passes = settle;
		}
	});
	ctx.add_plugin(ClickableCursor);
	crate::select::install(ctx);
	let variant = variant();
	let metrics = EXTENSION_STYLE.get();
	let item_spacing = metrics.item_spacing.unwrap_or([8, 8]);
	let button_padding = metrics.button_padding.unwrap_or([12, 6]);
	for theme in [egui::Theme::Dark, egui::Theme::Light] {
		let p = control_colors(theme == egui::Theme::Dark, variant);
		let dark = p.is_dark();
		let mut style = (*ctx.style_of(theme)).clone();
		style.text_styles.insert(
			egui::TextStyle::Heading,
			FontId::new(
				f32::from(metrics.heading_size.unwrap_or(20)),
				semibold_family(ctx),
			),
		);
		style.text_styles.insert(
			egui::TextStyle::Body,
			FontId::proportional(f32::from(metrics.body_size.unwrap_or(15))),
		);
		style.text_styles.insert(
			egui::TextStyle::Button,
			FontId::new(
				f32::from(metrics.button_size.unwrap_or(14)),
				medium_family(ctx),
			),
		);
		style.text_styles.insert(
			egui::TextStyle::Small,
			FontId::proportional(f32::from(metrics.small_size.unwrap_or(12))),
		);
		style.text_styles.insert(
			egui::TextStyle::Monospace,
			FontId::monospace(f32::from(metrics.monospace_size.unwrap_or(14))),
		);
		style.spacing.item_spacing =
			egui::vec2(f32::from(item_spacing[0]), f32::from(item_spacing[1]));
		style.spacing.button_padding =
			egui::vec2(f32::from(button_padding[0]), f32::from(button_padding[1]));
		style.spacing.interact_size.y = f32::from(metrics.control_height.unwrap_or(32));
		style.spacing.menu_margin = egui::Margin::same(4);
		style.spacing.scroll = egui::style::ScrollStyle {
			floating: true,
			bar_width: 6.0,
			floating_width: 4.0,
			handle_min_length: 32.0,
			bar_inner_margin: 2.0,
			bar_outer_margin: 2.0,
			foreground_color: true,
			dormant_background_opacity: 0.0,
			active_background_opacity: 0.0,
			interact_background_opacity: 0.08,
			dormant_handle_opacity: 0.0,
			active_handle_opacity: 0.48,
			interact_handle_opacity: 0.65,
			..egui::style::ScrollStyle::floating()
		};
		style.visuals.panel_fill = p.chat;
		style.visuals.text_options.font_hinting = false;
		style.visuals.text_options.subpixel_binning = true;
		style.visuals.text_options.color_transfer_function = if dark {
			// Keep some dark-background compensation without making regular text look bold.
			FontColorTransferFunction::Gamma(0.8)
		} else {
			FontColorTransferFunction::Off
		};
		style.visuals.interact_cursor = Some(egui::CursorIcon::PointingHand);
		style.visuals.window_fill = p.raised.to_opaque();
		style.visuals.window_corner_radius = metrics.window_radius.unwrap_or(RADIUS_OVERLAY).into();
		style.visuals.menu_corner_radius = metrics.menu_radius.unwrap_or(RADIUS_OVERLAY).into();
		style.visuals.window_stroke = Stroke::new(1.0, p.border);
		style.visuals.window_shadow = egui::epaint::Shadow {
			offset: [0, 8],
			blur: 24,
			spread: 0,
			color: Color32::from_black_alpha(if p.backdrop.is_some() || dark {
				120
			} else {
				40
			}),
		};
		style.visuals.popup_shadow = style.visuals.window_shadow;
		style.visuals.override_text_color = Some(p.text);
		style.visuals.weak_text_color = Some(p.muted);
		style.visuals.disabled_alpha = if dark { 0.65 } else { 0.72 };
		style.visuals.hyperlink_color = p.link;
		style.visuals.extreme_bg_color = p.raised;
		style.visuals.text_edit_bg_color = Some(p.raised);
		style.visuals.code_bg_color = p.raised;
		style.visuals.faint_bg_color = p.hover;
		style.visuals.selection.bg_fill = p.accent.gamma_multiply(0.32);
		style.visuals.selection.stroke = Stroke::new(1.0, p.text_strong);
		style.visuals.text_cursor.stroke = Stroke::new(2.0, p.text);
		for widget in [
			&mut style.visuals.widgets.noninteractive,
			&mut style.visuals.widgets.inactive,
			&mut style.visuals.widgets.hovered,
			&mut style.visuals.widgets.active,
			&mut style.visuals.widgets.open,
		] {
			widget.corner_radius = metrics.widget_radius.unwrap_or(RADIUS_CONTROL).into();
			widget.fg_stroke = Stroke::new(1.0, p.text);
			widget.bg_stroke = Stroke::NONE;
			widget.expansion = 0.0;
		}
		style.visuals.widgets.noninteractive.bg_fill = p.sidebar;
		style.visuals.widgets.inactive.bg_fill = p.raised;
		style.visuals.widgets.inactive.weak_bg_fill = p.raised;
		style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
		style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
		style.visuals.widgets.hovered.bg_fill = p.selected;
		style.visuals.widgets.hovered.weak_bg_fill = p.hover;
		style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border);
		style.visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text_strong);
		style.visuals.widgets.active.bg_fill = p.selected;
		style.visuals.widgets.active.weak_bg_fill = p.selected;
		style.visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
		style.visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.text_strong);
		style.visuals.widgets.open.bg_fill = p.selected;
		style.visuals.widgets.open.weak_bg_fill = p.selected;
		style.visuals.widgets.open.bg_stroke = Stroke::new(1.0, p.accent);
		style.visuals.widgets.open.fg_stroke = Stroke::new(1.0, p.text_strong);
		ctx.set_style_of(theme, style);
	}
	ctx.options_mut(|options| {
		options.input_options.line_scroll_speed = crate::scroll::DISCORD_LINE_SCROLL_SPEED;
		// egui times double clicks release to release with 0.3 s, shorter than the 0.5 s
		// macOS and Windows default, so ordinary double clicks fell back to caret placement
		// instead of selecting a word.
		options.input_options.max_double_click_delay = 0.5;
	});
}
/// Height of the messaging window's custom title strip, in egui points.
pub const TITLE_BAR_HEIGHT: f32 = 36.0;
/// Space reserved at the left of window strips for macOS traffic lights.
pub const TRAFFIC_LIGHT_INSET: f32 = if cfg!(target_os = "macos") { 72.0 } else { 0.0 };

/// Width of the Windows caption buttons drawn by [`window_controls`]; zero elsewhere.
pub const WINDOW_CONTROLS_WIDTH: f32 = if cfg!(target_os = "windows") {
	3.0 * 46.0
} else {
	0.0
};

/// Tallest Windows caption strip that draws [`window_controls`]: the login
/// header (56 pt) above the sign-in header (44 pt) and the title strip
/// ([`TITLE_BAR_HEIGHT`]). Resize handles start below it so corner clicks
/// reach Close on every screen, not just the title strip.
pub const WINDOW_CAPTION_HEIGHT: f32 = if cfg!(target_os = "windows") {
	56.0
} else {
	TITLE_BAR_HEIGHT
};

/// Make `rect` behave like a native title bar: drag moves the window and a double click
/// toggles maximize.
pub fn window_drag(ui: &mut egui::Ui, rect: egui::Rect) {
	// The OS owns dragging. Sensing only clicks lets child caption buttons win hit testing.
	let response = ui.interact(
		rect,
		ui.scope_id().with("window-drag"),
		egui::Sense::click(),
	);
	// StartDrag must reach the window backend on the press, before egui's drag threshold.
	if !response.is_pointer_button_down_on()
		|| !ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary))
	{
		return;
	}
	// The OS drag loop swallows the release on macOS and Linux, so egui never reports a
	// double click there; pair consecutive presses instead.
	let press_id = response.id.with("last-press");
	let (time, pos, maximized) = ui.input(|i| {
		(
			i.time,
			i.pointer.interact_pos(),
			i.viewport().maximized.unwrap_or(false),
		)
	});
	let (delay, distance) = ui.ctx().options(|options| {
		(
			options.input_options.max_double_click_delay,
			options.input_options.max_click_dist,
		)
	});
	let last = ui.data_mut(|data| data.remove_temp::<(f64, egui::Pos2)>(press_id));
	let double = last.zip(pos).is_some_and(|((last_time, last_pos), pos)| {
		time - last_time < delay && last_pos.distance(pos) <= distance
	});
	if double {
		ui.ctx()
			.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
		return;
	}
	if let Some(pos) = pos {
		ui.data_mut(|data| data.insert_temp(press_id, (time, pos)));
	}
	ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
}

/// Hit boxes for the native Windows resize handles within `rect`, each paired
/// with its resize direction and cursor. The top-right caption area is
/// excluded so corner clicks reach Close; the east handle starts below
/// [`WINDOW_CAPTION_HEIGHT`], covering the tallest caption strip.
pub(crate) fn resize_handles(
	rect: egui::Rect,
) -> [(egui::Rect, egui::ResizeDirection, egui::CursorIcon); 7] {
	use egui::{CursorIcon as C, ResizeDirection as D};
	let (l, r, t, b) = (rect.left(), rect.right(), rect.top(), rect.bottom());
	let edge = 5.0;
	let corner = 12.0;
	let rect_at = |min: [f32; 2], max: [f32; 2]| egui::Rect::from_min_max(min.into(), max.into());
	[
		(
			rect_at([l, t], [l + corner, t + corner]),
			D::NorthWest,
			C::ResizeNwSe,
		),
		(
			rect_at([l, b - corner], [l + corner, b]),
			D::SouthWest,
			C::ResizeNeSw,
		),
		(
			rect_at([r - corner, b - corner], [r, b]),
			D::SouthEast,
			C::ResizeNwSe,
		),
		(
			rect_at([l + corner, t], [r - WINDOW_CONTROLS_WIDTH, t + edge]),
			D::North,
			C::ResizeVertical,
		),
		(
			rect_at([l + corner, b - edge], [r - corner, b]),
			D::South,
			C::ResizeVertical,
		),
		(
			rect_at([l, t + corner], [l + edge, b - corner]),
			D::West,
			C::ResizeHorizontal,
		),
		(
			rect_at([r - edge, t + WINDOW_CAPTION_HEIGHT], [r, b - corner]),
			D::East,
			C::ResizeHorizontal,
		),
	]
}

/// Native resize handles for the undecorated Windows viewport, including sign-in.
/// The top-right caption area is excluded so clicking the corner always reaches Close.
pub fn window_resize(ctx: &egui::Context) {
	if !cfg!(target_os = "windows")
		|| ctx.input(|i| {
			i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false)
		}) {
		return;
	}
	let rect = ctx.viewport_rect();
	for (index, (handle, direction, cursor)) in resize_handles(rect).into_iter().enumerate() {
		egui::Area::new(egui::Id::unique(("window-resize", index)))
			.order(egui::Order::Foreground)
			.fixed_pos(handle.min)
			.constrain(false)
			.default_size(handle.size())
			.movable(false)
			.show(ctx, |ui| {
				let (_, response) = ui.allocate_exact_size(handle.size(), egui::Sense::click());
				let response = response.on_hover_cursor(cursor);
				if response.is_pointer_button_down_on()
					&& ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary))
				{
					ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
				}
			});
	}
}

/// Native-fidelity Windows caption buttons (minimize, maximize/restore, close) for the
/// undecorated Windows frame. Lay out in a right-to-left `ui`; a no-op on other platforms.
pub fn window_controls(ui: &mut egui::Ui) {
	if !cfg!(target_os = "windows") {
		return;
	}
	let p = palette(ui);
	let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
	let height = ui.available_height().max(TITLE_BAR_HEIGHT);
	let saved_spacing = ui.spacing().item_spacing.x;
	ui.spacing_mut().item_spacing.x = 0.0;
	let caption =
		|ui: &mut egui::Ui, label: &str, danger: bool| -> (egui::Response, egui::Rect, Color32) {
			let (rect, response) =
				ui.allocate_exact_size(egui::vec2(46.0, height), egui::Sense::click());
			response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
			let hovered = response.hovered() || response.has_focus();
			let active = response.is_pointer_button_down_on();
			if active && danger {
				ui.painter().rect_filled(rect, 0.0, rgb(0x8b0a14));
			} else if hovered && danger {
				ui.painter().rect_filled(rect, 0.0, rgb(0xc42b1c));
			} else if active {
				ui.painter().rect_filled(rect, 0.0, p.selected);
			} else if hovered {
				ui.painter().rect_filled(rect, 0.0, p.hover);
			}
			let color = if (hovered || active) && danger {
				Color32::WHITE
			} else if hovered || active {
				p.text_strong
			} else {
				p.text
			};
			(response, rect, color)
		};

	let (close, rect, color) = caption(ui, "Close", true);
	let c = rect.center();
	let stroke = Stroke::new(1.0, color);
	ui.painter().line_segment(
		[c + egui::vec2(-5.0, -5.0), c + egui::vec2(5.0, 5.0)],
		stroke,
	);
	ui.painter().line_segment(
		[c + egui::vec2(-5.0, 5.0), c + egui::vec2(5.0, -5.0)],
		stroke,
	);
	if close.clicked() {
		ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
	}

	let (toggle, rect, color) = caption(ui, if maximized { "Restore" } else { "Maximize" }, false);
	let c = rect.center();
	let stroke = Stroke::new(1.0, color);
	if maximized {
		// Native Windows 11 restore glyph: two overlapping squares with 1px stroke.
		let back_top_left = c + egui::vec2(-2.0, -5.0);
		let back_top_right = c + egui::vec2(5.0, -5.0);
		let back_bottom_right = c + egui::vec2(5.0, 2.0);
		ui.painter()
			.line_segment([back_top_left, back_top_right], stroke);
		ui.painter()
			.line_segment([back_top_right, back_bottom_right], stroke);
		ui.painter()
			.line_segment([c + egui::vec2(3.0, 2.0), back_bottom_right], stroke);
		ui.painter()
			.line_segment([back_top_left, c + egui::vec2(-2.0, -3.0)], stroke);

		let front = egui::Rect::from_min_max(c + egui::vec2(-5.0, -2.0), c + egui::vec2(3.0, 6.0));
		let front_fill = if toggle.is_pointer_button_down_on() {
			p.selected
		} else if toggle.hovered() || toggle.has_focus() {
			p.hover
		} else {
			window_palette(ui).base
		};
		ui.painter().rect_filled(front, 0.0, front_fill);
		ui.painter()
			.rect_stroke(front, 0.0, stroke, egui::StrokeKind::Middle);
	} else {
		let square = egui::Rect::from_center_size(c, egui::Vec2::splat(10.0));
		ui.painter()
			.rect_stroke(square, 0.0, stroke, egui::StrokeKind::Middle);
	}
	if toggle.clicked() {
		ui.ctx()
			.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
	}

	let (minimize, rect, color) = caption(ui, "Minimize", false);
	let c = rect.center();
	let stroke = Stroke::new(1.0, color);
	ui.painter().line_segment(
		[c + egui::vec2(-5.0, 0.0), c + egui::vec2(5.0, 0.0)],
		stroke,
	);
	if minimize.clicked() {
		ui.ctx()
			.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
	}
	ui.add_space(12.0);
	ui.spacing_mut().item_spacing.x = saved_spacing;
}

/// Full-width accent call to action with centred text and an optional leading icon.
pub fn primary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
	let p = palette(ui);
	wide_button(ui, label, None, p.accent, Stroke::NONE, p.accent_text)
}
pub fn primary_icon_button(
	ui: &mut egui::Ui,
	icon: crate::icons::Icon,
	label: &str,
) -> egui::Response {
	let p = palette(ui);
	wide_button(ui, label, Some(icon), p.accent, Stroke::NONE, p.accent_text)
}
pub fn positive_icon_button(
	ui: &mut egui::Ui,
	icon: crate::icons::Icon,
	label: &str,
) -> egui::Response {
	let p = palette(ui);
	wide_button(
		ui,
		label,
		Some(icon),
		p.positive_fill(),
		Stroke::NONE,
		Color32::WHITE,
	)
}
/// Full-width neutral companion to [`primary_button`].
/// Outlined companion to `primary_icon_button`, for the quieter of two full-width actions.
pub fn secondary_icon_button(
	ui: &mut egui::Ui,
	icon: crate::icons::Icon,
	label: &str,
) -> egui::Response {
	let p = palette(ui);
	wide_button(
		ui,
		label,
		Some(icon),
		Color32::TRANSPARENT,
		Stroke::new(1.0, p.border),
		p.text_strong,
	)
}
pub fn secondary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
	let p = palette(ui);
	wide_button(
		ui,
		label,
		None,
		p.raised,
		Stroke::new(1.0, p.border),
		p.text_strong,
	)
}
fn wide_button(
	ui: &mut egui::Ui,
	label: &str,
	icon: Option<crate::icons::Icon>,
	fill: Color32,
	stroke: Stroke,
	text: Color32,
) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let p = palette(ui);
	let width = ui.available_width();
	let icon_size = if icon.is_some() { 20.0 } else { 0.0 };
	let gap = if icon.is_some() { 10.0 } else { 0.0 };
	let galley = ui.painter().layout(
		label.to_owned(),
		FontId::new(15.0, medium_family(ui.ctx())),
		text,
		(width - icon_size - gap - 20.0).max(1.0),
	);
	let (rect, response) = ui.allocate_exact_size(
		egui::vec2(width, 44.0_f32.max(galley.size().y + 12.0)),
		egui::Sense::click(),
	);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
	let enabled = ui.is_enabled();
	let transparent = fill == Color32::TRANSPARENT;
	let (fill, stroke, text) = if !enabled {
		(p.raised, Stroke::new(1.0, p.border), p.muted)
	} else {
		let fill = if response.is_pointer_button_down_on() {
			if transparent {
				p.selected
			} else {
				fill.gamma_multiply(0.85)
			}
		} else if response.hovered() || response.has_focus() {
			if transparent || fill == p.raised {
				p.hover
			} else {
				fill.linear_multiply(1.12)
			}
		} else {
			fill
		};
		(fill, stroke, text)
	};
	let painter = ui.painter();
	painter.rect(rect, RADIUS_CONTROL, fill, stroke, egui::StrokeKind::Inside);
	if enabled && response.has_focus() {
		let ring = if stroke == Stroke::NONE { text } else { p.link };
		painter.rect_stroke(
			rect.shrink(1.0),
			RADIUS_CONTROL.saturating_sub(1),
			Stroke::new(2.0, ring),
			egui::StrokeKind::Inside,
		);
	}
	let total = icon_size + gap + galley.size().x;
	let mut x = rect.center().x - total * 0.5;
	if let Some(icon) = icon {
		let icon_rect = egui::Rect::from_center_size(
			egui::pos2(x + icon_size * 0.5, rect.center().y),
			egui::Vec2::splat(icon_size),
		);
		crate::icons::paint(painter, icon, icon_rect, text);
		x += icon_size + gap;
	}
	painter.galley_with_override_text_color(
		egui::pos2(x, rect.center().y - galley.size().y * 0.5),
		galley,
		text,
	);
	if enabled && response.hovered() {
		ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
	}
	response
}
/// Deterministic fallback avatar colours drawn from the Serein palette, keyed by the display name.
/// Darkened through `accessible_white_fill` so white initials stay at >= 4.5:1 contrast.
fn fallback_avatar_color(name: &str) -> Color32 {
	const COLORS: [u32; 5] = [DEFAULT_PRIMARY_RGB, 0x6b7a94, 0x2fb87a, 0x9e6110, 0xef5561];
	let hash = name
		.bytes()
		.fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
	accessible_white_fill(rgb(COLORS[(hash % COLORS.len() as u32) as usize]))
}
pub fn avatar(ui: &mut egui::Ui, name: &str, size: f32) -> egui::Response {
	let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::click());
	paint_avatar(ui, name, size, rect);
	response.on_hover_text(name)
}
pub(crate) fn paint_avatar(ui: &egui::Ui, name: &str, size: f32, rect: egui::Rect) {
	let initials: String = name
		.split_whitespace()
		.take(2)
		.filter_map(|part| part.chars().find(|c| c.is_alphanumeric()))
		.flat_map(char::to_uppercase)
		.take(2)
		.collect();
	ui.painter()
		.circle_filled(rect.center(), size * 0.5, fallback_avatar_color(name));
	ui.painter().text(
		rect.center(),
		egui::Align2::CENTER_CENTER,
		initials,
		FontId::new(size * 0.36, semibold_family(ui.ctx())),
		Color32::WHITE,
	);
}
/// One selectable identity: initials avatar, name, handle and a trailing chevron.
/// Painted from local data only, so the sign-in screen never fetches before a session exists.
pub fn account_row(ui: &mut egui::Ui, name: &str, handle: &str) -> egui::Response {
	account_row_with_remove(ui, name, handle, false).0
}

/// `account_row` with an optional trailing remove control in place of the chevron. The
/// second response is that control; it is registered after the row so it wins the click.
pub fn account_row_with_remove(
	ui: &mut egui::Ui,
	name: &str,
	handle: &str,
	removable: bool,
) -> (egui::Response, Option<egui::Response>) {
	let p = palette(ui);
	let (rect, response) =
		ui.allocate_exact_size(egui::vec2(ui.available_width(), 54.0), egui::Sense::click());
	let enabled = ui.is_enabled();
	let hot = enabled && (response.hovered() || response.has_focus());
	if ui.is_rect_visible(rect) {
		let fill = if hot {
			row_highlight(ui, p.hover, 1.0)
		} else {
			p.raised
		};
		ui.painter().rect_filled(
			rect,
			RADIUS_CONTROL,
			if enabled {
				fill
			} else {
				fill.gamma_multiply(0.6)
			},
		);
		let avatar = egui::Rect::from_center_size(
			egui::pos2(rect.left() + 30.0, rect.center().y),
			egui::Vec2::splat(34.0),
		);
		paint_avatar(ui, name, 34.0, avatar);
		let text = egui::Rect::from_min_max(
			egui::pos2(rect.left() + 58.0, rect.top() + 8.0),
			egui::pos2(rect.right() - 34.0, rect.bottom() - 8.0),
		);
		ui.scope_builder(egui::UiBuilder::new().max_rect(text), |ui| {
			ui.spacing_mut().item_spacing.y = 1.0;
			ui.add(
				egui::Label::new(medium(ui, name, FONT_CHAT).color(p.text_strong))
					.truncate()
					.selectable(false),
			);
			ui.add(
				egui::Label::new(RichText::new(handle).size(FONT_CAPTION).color(p.muted))
					.truncate()
					.selectable(false),
			);
		});
		if !removable {
			crate::icons::paint(
				ui.painter(),
				crate::icons::Icon::ChevronRight,
				egui::Rect::from_center_size(
					egui::pos2(rect.right() - 22.0, rect.center().y),
					egui::Vec2::splat(16.0),
				),
				if hot { p.text } else { p.muted },
			);
		}
		focus_outline(ui, &response, RADIUS_CONTROL);
	}
	response.widget_info(|| {
		egui::WidgetInfo::labeled(egui::Role::Button, enabled, format!("{name} {handle}"))
	});
	let remove = removable.then(|| {
		let bin = egui::Rect::from_center_size(
			egui::pos2(rect.right() - 22.0, rect.center().y),
			egui::Vec2::splat(28.0),
		);
		let remove = ui.interact(bin, response.id.with("remove"), egui::Sense::click());
		if ui.is_rect_visible(rect) {
			let over = enabled && (remove.hovered() || remove.has_focus());
			if over {
				ui.painter()
					.circle_filled(bin.center(), 14.0, p.danger.gamma_multiply(0.16));
			}
			crate::icons::paint(
				ui.painter(),
				crate::icons::Icon::Close,
				bin.shrink(8.0),
				if over { p.danger } else { p.muted },
			);
			if enabled && remove.has_focus() {
				ui.painter()
					.circle_stroke(bin.center(), 13.0, Stroke::new(2.0, p.link));
			}
		}
		remove.widget_info(|| {
			egui::WidgetInfo::labeled(
				egui::Role::Button,
				enabled,
				format!(
					"{} {name}",
					crate::i18n::translate("design-account-row-with-remove-forget")
				),
			)
		});
		remove.on_hover_text(crate::i18n::translate(
			"design-account-row-with-remove-forget-this-account-on-this-device",
		))
	});
	(response, remove)
}

/// Quiet expander row: a chevron and a label, for secondary panels that stay folded away.
pub fn disclosure(ui: &mut egui::Ui, label: &str, open: bool) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let p = palette(ui);
	let enabled = ui.is_enabled();
	let (rect, response) = ui.allocate_exact_size(
		egui::vec2(ui.available_width(), ROW_HEIGHT),
		egui::Sense::click(),
	);
	let mut elided = false;
	if ui.is_rect_visible(rect) {
		let hot = enabled && (response.hovered() || response.has_focus());
		if hot {
			ui.painter().rect_filled(rect, RADIUS_CONTROL, p.hover);
		}
		let icon = if open {
			crate::icons::Icon::ChevronDown
		} else {
			crate::icons::Icon::ChevronRight
		};
		let icon_color = if !enabled {
			p.muted.gamma_multiply(0.5)
		} else if hot {
			p.text_strong
		} else {
			p.muted
		};
		crate::icons::paint(
			ui.painter(),
			icon,
			egui::Rect::from_center_size(
				egui::pos2(rect.left() + 13.0, rect.center().y),
				egui::Vec2::splat(14.0),
			),
			icon_color,
		);
		let text_color = if !enabled {
			p.muted.gamma_multiply(0.55)
		} else if hot {
			p.text_strong
		} else {
			p.text
		};
		let mut job = egui::text::LayoutJob::simple_singleline(
			label.clone(),
			FontId::new(FONT_BODY, medium_family(ui.ctx())),
			text_color,
		);
		job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 38.0).max(0.0));
		let galley = ui.painter().layout_job(job);
		elided = galley.elided;
		ui.painter().galley(
			egui::pos2(rect.left() + 30.0, rect.center().y - galley.size().y * 0.5),
			galley,
			text_color,
		);
		focus_outline(ui, &response, RADIUS_CONTROL);
	}
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &label));
	if elided {
		response.on_hover_ui(|ui| crate::icons::wrapped_tooltip(ui, &label))
	} else {
		response
	}
}

/// Discord's status glyph with a surface-coloured ring, bottom-right of an avatar `rect`.
pub fn presence_dot(ui: &egui::Ui, rect: egui::Rect, status: &str, ring: Color32) {
	let radius = (rect.width() * 0.16).clamp(4.0, 8.0);
	let center = rect.right_bottom() - egui::vec2(radius + 0.5, radius + 0.5);
	crate::profiles::paint_status(ui.painter(), center, radius, status, false, (ring, 2.0));
}

/// Preserve role hue where readable, otherwise move toward the theme's text color.
pub fn role_name_color(rgb: u32, background: Color32, fallback: Color32) -> Color32 {
	let role = desaturate(
		Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8),
		color_saturation(),
	);
	for step in 0..=16 {
		let mix = |a: u8, b: u8| ((u32::from(a) * (16 - step) + u32::from(b) * step) / 16) as u8;
		let color = Color32::from_rgb(
			mix(role.r(), fallback.r()),
			mix(role.g(), fallback.g()),
			mix(role.b(), fallback.b()),
		);
		if contrast(color, background) >= 4.5 {
			return color;
		}
	}
	fallback
}
pub(crate) fn luminance(c: Color32) -> f32 {
	let channel = |v: u8| {
		let v = v as f32 / 255.0;
		if v <= 0.03928 {
			v / 12.92
		} else {
			((v + 0.055) / 1.055).powf(2.4)
		}
	};
	0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
}
fn contrast(a: Color32, b: Color32) -> f32 {
	let (l1, l2) = (luminance(a) + 0.05, luminance(b) + 0.05);
	l1.max(l2) / l1.min(l2)
}
/// Preserve colors already at >= 4.5:1 against white; otherwise darken with a chroma-preserving
/// curve until white text keeps >= 5.3:1 contrast (staying >= 4.5:1 even under hover lightening).
fn accessible_white_fill(color: Color32) -> Color32 {
	let [r, g, b, _] = color.to_srgba_unmultiplied();
	let opaque = Color32::from_rgb(r, g, b);
	if contrast(Color32::WHITE, opaque) >= 4.5 {
		return opaque;
	}
	let channels = [
		f32::from(r) / 255.0,
		f32::from(g) / 255.0,
		f32::from(b) / 255.0,
	];
	for step in 1..=100u8 {
		let t = f32::from(step) / 100.0;
		let scale = 1.0 - t;
		let power = 1.0 + 4.0 * t;
		let map = |v: f32| ((v * scale).powf(power) * 255.0).round().clamp(0.0, 255.0) as u8;
		let candidate = Color32::from_rgb(map(channels[0]), map(channels[1]), map(channels[2]));
		if contrast(Color32::WHITE, candidate) >= 5.3 {
			return candidate;
		}
	}
	Color32::BLACK
}

#[cfg(test)]
mod tests {

	#[test]
	fn connected_channel_text_is_readable_in_both_stock_selections() {
		for dark in [true, false] {
			let p = super::builtin_colors(dark, super::Variant::Standard);
			let text = super::readable_tint(p.accent, p.selected);
			assert!(super::contrast(text, p.selected) >= 4.5);
			assert!(super::contrast(text, p.sidebar) >= 4.5);
		}
	}
	#[test]
	fn compact_actions_keep_long_labels_inside_their_hit_targets() {
		let ctx = egui::Context::default();
		let label = "Eine sehr lange lokalisierte Beschriftung für diese Aktion";
		for wide in [false, true] {
			let mut hit = egui::Rect::NOTHING;
			let out = ctx.run_ui(egui::RawInput::default(), |ui| {
				ui.set_width(144.0);
				hit = if wide {
					primary_button(ui, label)
				} else {
					button(ui, label, ButtonKind::Outline)
				}
				.rect;
			});
			let mut labels = Vec::new();
			for shape in &out.shapes {
				crate::test_ui::logical_text(&shape.shape, &mut labels);
			}
			let (_, bounds) = labels
				.iter()
				.find(|(text, _)| text == label)
				.expect("full label");
			assert!(hit.width() <= 144.5 && hit.expand(1.0).contains_rect(*bounds));
			out.drop_without_applying_deltas();
		}
	}
	#[test]
	fn narrow_segmented_controls_keep_each_choice_clickable_inside_the_track() {
		for width in [120.0, 240.0] {
			for target in 0..3 {
				let ctx = egui::Context::default();
				let selected = (target + 1) % 3;
				let labels = ["A deliberately long localized choice"; 3];
				let mut track = egui::Rect::NOTHING;
				let mut frame = |events| {
					let mut clicked = None;
					ctx.run_ui(
						egui::RawInput {
							screen_rect: Some(egui::Rect::from_min_size(
								egui::Pos2::ZERO,
								egui::vec2(width + 32.0, 100.0),
							)),
							events,
							..Default::default()
						},
						|ui| {
							ui.set_width(width);
							track = egui::Rect::from_min_size(
								ui.available_rect_before_wrap().min,
								egui::vec2(width, 40.0),
							);
							clicked = segmented(ui, &labels, selected);
						},
					)
					.drop_without_applying_deltas();
					(clicked, track)
				};
				frame(vec![]);
				let (_, track) = frame(vec![]);
				let point = egui::pos2(
					track.left() + 4.0 + (width - 8.0) * (target as f32 + 0.5) / 3.0,
					track.center().y,
				);
				let pointer = |pressed| {
					vec![
						egui::Event::PointerMoved(point),
						egui::Event::PointerButton {
							pos: point,
							button: egui::PointerButton::Primary,
							pressed,
							modifiers: egui::Modifiers::NONE,
						},
					]
				};
				frame(pointer(true));
				assert_eq!(
					frame(pointer(false)).0,
					Some(target),
					"width={width} target={target}"
				);
			}
		}
	}

	#[test]
	fn clickable_cursor_preserves_disabled_text_and_specialized_controls() {
		use egui::{CursorIcon, Sense};
		for theme in [egui::ThemePreference::Dark, egui::ThemePreference::Light] {
			for (kind, expected) in [
				("button", CursorIcon::PointingHand),
				("checkbox", CursorIcon::PointingHand),
				("custom", CursorIcon::PointingHand),
				("click-drag", CursorIcon::PointingHand),
				("chrome", CursorIcon::Default),
				("menu-anchor", CursorIcon::Default),
				("disabled", CursorIcon::Default),
				("disabled-custom", CursorIcon::Default),
				("hover", CursorIcon::Default),
				("text", CursorIcon::Text),
				("resize", CursorIcon::ResizeHorizontal),
				("drag", CursorIcon::Grab),
			] {
				let ctx = egui::Context::default();
				ctx.set_theme(theme);
				super::apply(&ctx);
				super::apply(&ctx);
				let mut center = egui::Pos2::ZERO;
				let mut text = String::from("Editable text");
				let mut actual = CursorIcon::Default;
				for _ in 0..3 {
					let output = ctx.run_ui(
						egui::RawInput {
							events: vec![egui::Event::PointerMoved(center)],
							..Default::default()
						},
						|ui| {
							let response = match kind {
								"button" => ui.button("Action"),
								"checkbox" => ui.checkbox(&mut false, "Toggle"),
								"disabled" => ui.add_enabled(false, egui::Button::new("Disabled")),
								"text" => ui.text_edit_singleline(&mut text),
								_ => {
									ui.add_enabled_ui(kind != "disabled-custom", |ui| {
										ui.allocate_exact_size(
											egui::vec2(100.0, 32.0),
											match kind {
												"hover" => Sense::hover(),
												"click-drag" => Sense::click_and_drag(),
												"chrome" => Sense::CLICK | Sense::DRAG,
												"menu-anchor" => super::menu_anchor_sense(),
												_ => Sense::click(),
											},
										)
										.1
									})
									.inner
								}
							};
							center = response.rect.center();
							if matches!(kind, "resize" | "drag") {
								response.on_hover_cursor(expected);
							}
						},
					);
					actual = output.platform_output.cursor_icon;
					output.drop_without_applying_deltas();
				}
				assert_eq!(actual, expected, "{kind}");
			}
		}
	}
	use super::*;
	#[test]
	fn hex_colors_accept_pasted_values_without_applying_partial_or_invalid_input() {
		for text in ["#FF4000", "ff4000", " #Ff4000 "] {
			assert_eq!(parse_hex_color(text), Some(0xFF4000));
		}
		assert_eq!(parse_hex_color("#000000"), Some(0));
		assert_eq!(parse_hex_color("FFFFFF"), Some(0xFFFFFF));
		for text in [
			"",
			"#FF4",
			"#FF40000",
			"#FF4000FF",
			"#GG4000",
			"+FF400",
			"éFF400",
		] {
			assert_eq!(parse_hex_color(text), None);
		}
	}
	#[test]
	fn primary_color_preserves_readable_controls() {
		for dark in [false, true] {
			let base = colors(dark, Variant::Standard);
			for rgb in [[0, 0, 0], [255, 255, 255], [255, 220, 0], [90, 40, 200]] {
				let p = customize(base, Some(rgb));
				assert_eq!(p.accent.to_array()[..3], rgb);
				assert!(contrast(p.accent_text, p.accent) >= 4.5);
				assert_eq!((p.text, p.raised), (base.text, base.raised));
			}
			assert_eq!(customize(base, None), base);
			assert_eq!(base.accent, rgb(DEFAULT_PRIMARY_RGB));
		}

		{
			for variant in Variant::ALL {
				for dark in [false, true] {
					let p = colors(dark, variant);
					for rgb in [0, 0xffffff, 0xff0000, 0x00ff00, 0x0000ff, 0xe78284] {
						for background in [p.sidebar, p.hover] {
							assert!(
								contrast(role_name_color(rgb, background, p.text), background)
									>= 4.5
							);
						}
					}
				}
			}
		}
	}

	#[test]
	fn opaque_presets_keep_readable_text_and_keys_round_trip() {
		for variant in Variant::ALL {
			assert_eq!(Variant::from_key(variant.key()), Some(variant));
			for dark in [true, false] {
				let p = colors(dark, variant);
				assert_eq!(p.canvas, p.chat);
				assert_eq!(p.surface, p.sidebar);
				if p.backdrop.is_none() {
					assert!(contrast(p.text, p.chat) >= 7.0, "{variant:?} body text");
					assert!(
						contrast(p.muted, p.sidebar) >= 4.5,
						"{variant:?} muted text"
					);
					assert!(
						contrast(p.accent_text, p.accent) >= 4.5,
						"{variant:?} accent text"
					);
				} else {
					assert!(variant.is_gradient());
				}
			}
		}
		assert_eq!(Variant::from_key("nonsense"), None);
		assert_eq!(Variant::from_u8(200), Variant::Standard);

		{
			for variant in Variant::ALL {
				for dark in [false, true] {
					let base = colors(dark, variant);
					let popup = opaque_surfaces(base);
					for surface in [
						popup.base,
						popup.sidebar,
						popup.chat,
						popup.raised,
						popup.canvas,
						popup.surface,
					] {
						assert_eq!(surface.a(), 255);
					}
					assert_eq!(popup.text, base.text);
				}
			}
		}
	}

	#[test]
	fn all_presets_meet_wcag_aa_contrast_and_accessible_fills() {
		let assert_surface = |label: &str, p: Palette, surface_name: &str, surface: Color32| {
			for (token_name, fg) in [
				("text_strong", p.text_strong),
				("text", p.text),
				("muted", p.muted),
				("link", p.link),
				("positive", p.positive),
				("warning", p.warning),
				("danger", p.danger),
			] {
				let ratio = contrast(fg, surface);
				assert!(
					ratio >= 4.5,
					"{label}: {token_name} on {surface_name} contrast {ratio:.2} < 4.5"
				);
			}
		};

		for variant in Variant::ALL {
			for dark in [true, false] {
				let p = builtin_colors(dark, variant);
				let mode = if dark { "dark" } else { "light" };
				let label = format!("{variant:?}/{mode}");
				assert!(
					contrast(p.accent_text, p.accent) >= 4.5,
					"{label}: accent_text on accent"
				);
				assert!(
					contrast(Color32::WHITE, p.positive_fill()) >= 4.5,
					"{label}: white on positive_fill"
				);
				assert!(
					contrast(Color32::WHITE, p.danger_fill()) >= 4.5,
					"{label}: white on danger_fill"
				);
				if let Some([stop_a, stop_b]) = p.backdrop {
					assert!(variant.is_gradient());
					let mid = mix(stop_a, stop_b, 0.5);
					for (stop_name, stop) in
						[("stop[0]", stop_a), ("stop[1]", stop_b), ("mid", mid)]
					{
						let chat = stop.blend(p.chat);
						let sidebar = stop.blend(p.sidebar);
						let raised = stop.blend(p.raised);
						let hover = chat.blend(p.hover);
						let selected = chat.blend(p.selected);
						for (surface_name, surface) in [
							("chat", chat),
							("sidebar", sidebar),
							("raised", raised),
							("hover", hover),
							("selected", selected),
						] {
							assert_surface(
								&format!("{label}/{stop_name}"),
								p,
								surface_name,
								surface,
							);
						}
					}
					let popup = opaque_surfaces(p);
					assert!(
						contrast(popup.muted, popup.raised) >= 4.5,
						"{label}: muted on opaque raised"
					);
				} else {
					assert!(
						contrast(p.text, p.chat) >= 7.0,
						"{label}: body text on chat < 7.0"
					);
					for (surface_name, surface) in [
						("chat", p.chat),
						("sidebar", p.sidebar),
						("raised", p.raised),
						("hover", p.hover),
						("selected", p.selected),
					] {
						assert_surface(&label, p, surface_name, surface);
					}
				}
			}
		}

		let mut custom = builtin_colors(true, Variant::Standard);
		custom.positive = rgb(0x147a4c);
		custom.danger = rgb(0xc42836);
		assert_eq!(custom.positive_fill(), rgb(0x147a4c));
		assert_eq!(custom.danger_fill(), rgb(0xc42836));

		for bright in [Color32::WHITE, rgb(0x4ade80), rgb(0xf87171), rgb(0xfde047)] {
			custom.positive = bright;
			custom.danger = bright;
			assert!(contrast(Color32::WHITE, custom.positive_fill()) >= 4.5);
			assert!(contrast(Color32::WHITE, custom.danger_fill()) >= 4.5);
		}
	}

	#[test]
	fn shared_a11y_helpers_clamp_elide_and_configure_disabled_alpha() {
		let ctx = egui::Context::default();
		apply(&ctx);
		assert!(ctx.style_of(egui::Theme::Dark).visuals.disabled_alpha >= 0.6);
		assert!(ctx.style_of(egui::Theme::Light).visuals.disabled_alpha >= 0.7);

		for (viewport_width, preferred, expected) in [
			(1000.0_f32, 320.0_f32, 320.0_f32),
			(280.0, 320.0, 248.0),
			(180.0, 320.0, 200.0),
			(180.0, 160.0, 160.0),
		] {
			let mut actual = 0.0;
			ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(viewport_width, 200.0),
					)),
					..Default::default()
				},
				|_| {
					actual = clamped_popup_width(&ctx, preferred);
				},
			)
			.drop_without_applying_deltas();
			assert!(
				(actual - expected).abs() < 0.5,
				"viewport={viewport_width} preferred={preferred} actual={actual} expected={expected}"
			);
		}

		let long = "A deliberately long channel or setting label that must elide cleanly";
		let mut label_rect = egui::Rect::NOTHING;
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(260.0, 200.0),
				)),
				..Default::default()
			},
			|ui| {
				ui.set_width(96.0);
				label_rect = truncated_label(ui, long).rect;
				notice_banner(ui, "Controls in this section are disabled while offline.");
				ui.add_enabled_ui(false, |ui| {
					let _ = button(ui, "Save", ButtonKind::Primary);
					let _ = button(ui, "Cancel", ButtonKind::Neutral);
					let _ = primary_button(ui, "Continue");
				});
			},
		);
		assert!(label_rect.width() > 0.0 && label_rect.width() <= 96.5);
		output.drop_without_applying_deltas();
	}
}

/// Release channel shown in the title bar; stable builds show nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Channel {
	#[default]
	Stable,
	Nightly,
	Dev,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Build {
	pub channel: Channel,
	pub version: &'static str,
}
/// Flat solid release pill with a channel glyph and the version. None for stable builds.
pub fn build_badge(ui: &mut egui::Ui, build: Build) -> Option<egui::Response> {
	let (label, hint, bg) = match build.channel {
		Channel::Stable => return None,
		Channel::Nightly => (
			"NIGHTLY",
			"Nightly build from the latest main. Unofficial client; live compatibility is unverified.",
			accessible_white_fill(rgb(DEFAULT_PRIMARY_RGB)),
		),
		Channel::Dev => (
			"DEV",
			"Local development build. Unofficial client; live compatibility is unverified.",
			accessible_white_fill(rgb(0xa35800)),
		),
	};
	let font = FontId::new(FONT_CAPTION, semibold_family(ui.ctx()));
	let title = ui
		.painter()
		.layout_no_wrap(label.to_owned(), font, Color32::WHITE);
	let version = (!build.version.is_empty()).then(|| {
		ui.painter().layout_no_wrap(
			format!("v{}", build.version),
			numeric_font(FONT_CAPTION),
			Color32::from_white_alpha(225),
		)
	});
	const HEIGHT: f32 = 20.0;
	const PAD: f32 = 8.0;
	const GLYPH: f32 = 12.0;
	let width = PAD
		+ GLYPH
		+ 5.0 + title.size().x
		+ version.as_ref().map_or(0.0, |v| 13.0 + v.size().x)
		+ PAD;
	let (rect, response) = ui.allocate_exact_size(egui::vec2(width, HEIGHT), egui::Sense::hover());
	let painter = ui.painter();
	let radius = HEIGHT / 2.0;
	painter.rect_filled(rect, radius, bg);
	let glyph = egui::Rect::from_center_size(
		egui::pos2(rect.left() + PAD + GLYPH / 2.0, rect.center().y),
		egui::Vec2::splat(GLYPH),
	);
	match build.channel {
		Channel::Nightly => {
			// Crescent moon: a white disc with a pill-coloured bite.
			painter.circle_filled(glyph.center(), 4.6, Color32::WHITE);
			painter.circle_filled(glyph.center() + egui::vec2(2.4, -1.8), 4.0, bg);
		}
		Channel::Dev | Channel::Stable => {
			// Code chevrons: < >
			let s = Stroke::new(1.5, Color32::WHITE);
			let c = glyph.center();
			painter.line_segment([c + egui::vec2(-1.5, -3.5), c + egui::vec2(-4.5, 0.0)], s);
			painter.line_segment([c + egui::vec2(-4.5, 0.0), c + egui::vec2(-1.5, 3.5)], s);
			painter.line_segment([c + egui::vec2(1.5, -3.5), c + egui::vec2(4.5, 0.0)], s);
			painter.line_segment([c + egui::vec2(4.5, 0.0), c + egui::vec2(1.5, 3.5)], s);
		}
	}
	let mut x = glyph.right() + 5.0;
	painter.galley(
		egui::pos2(x, rect.center().y - title.size().y / 2.0),
		title.clone(),
		Color32::WHITE,
	);
	x += title.size().x;
	if let Some(version) = version {
		x += 6.0;
		painter.line_segment(
			[
				egui::pos2(x, rect.top() + 5.0),
				egui::pos2(x, rect.bottom() - 5.0),
			],
			Stroke::new(1.0, Color32::from_white_alpha(90)),
		);
		x += 7.0;
		painter.galley(
			egui::pos2(x, rect.center().y - version.size().y / 2.0),
			version,
			Color32::WHITE,
		);
	}
	Some(response.on_hover_text(hint))
}

/// Discord-style settings row with a pill switch on the right. Clicking anywhere on the row
/// toggles `enabled`; the accessible label is `label`.
/// Blur control. Every compositor Serein targets (macOS, DWM acrylic, KDE and Wayland blur)
/// only turns its own fixed blur on or off, so a strength slider would promise control that
/// does not exist. The stored percentage stays for themes: zero is off, anything else on.
pub fn blur_control(ui: &mut egui::Ui, label: &str, hint: &str, blur: &mut u8) -> egui::Response {
	let mut on = *blur > 0;
	let response = switch(ui, label, Some(hint), &mut on);
	if response.changed() {
		*blur = if on { 50 } else { 0 };
	}
	response
}

pub fn switch(
	ui: &mut egui::Ui,
	label: &str,
	description: Option<&str>,
	enabled: &mut bool,
) -> egui::Response {
	crate::settings::reveal_search_target(ui, label);
	let label = crate::i18n::translate_if_key(label);
	let description = description.map(crate::i18n::translate_if_key);
	let p = palette(ui);
	let active = ui.is_enabled();
	let pad_x = 8.0;
	let width = ui.available_width();
	let text_width = (width - 40.0 - 12.0 - pad_x * 2.0).max(1.0);
	let title_color = if active {
		p.text_strong
	} else {
		p.text_strong.gamma_multiply(0.55)
	};
	let detail_color = if active {
		p.muted
	} else {
		p.muted.gamma_multiply(0.6)
	};
	let title = ui.painter().layout(
		label.to_owned(),
		FontId::new(FONT_CHAT, medium_family(ui.ctx())),
		title_color,
		text_width,
	);
	let detail = description.map(|text| {
		ui.painter().layout(
			text.to_owned(),
			FontId::proportional(FONT_BODY),
			detail_color,
			text_width,
		)
	});
	let first_line_h = title
		.rows
		.first()
		.map_or(title.size().y, |row| row.height())
		.max(20.0);
	let text_height = title.size().y + detail.as_ref().map_or(0.0, |d| d.size().y + 4.0);
	let (rect, mut response) = ui.allocate_exact_size(
		egui::vec2(width, text_height.max(24.0) + 16.0),
		egui::Sense::click(),
	);
	if response.clicked() {
		*enabled = !*enabled;
		response.mark_changed();
	}
	response
		.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, active, *enabled, &label));
	let hot = active && (response.hovered() || response.has_focus());
	let painter = ui.painter();
	if hot {
		painter.rect_filled(rect, RADIUS_CONTROL, row_highlight(ui, p.hover, 1.0));
	}
	focus_outline(ui, &response, RADIUS_CONTROL);
	let mut y = rect.top() + 8.0;
	painter.galley(
		egui::pos2(rect.left() + pad_x, y),
		title.clone(),
		title_color,
	);
	y += title.size().y + 4.0;
	if let Some(detail) = detail {
		painter.galley(egui::pos2(rect.left() + pad_x, y), detail, detail_color);
	}
	let pill = egui::Rect::from_center_size(
		egui::pos2(
			rect.right() - pad_x - 20.0,
			rect.top() + 8.0 + first_line_h * 0.5,
		),
		egui::vec2(40.0, 24.0),
	);
	// The knob slides and the track tints over `animation_time`; settled switches are static.
	let on = ui.ctx().animate_bool_with_time_and_easing(
		response.id.with("switch"),
		*enabled,
		ui.style().animation_time * 1.25,
		egui::emath::easing::cubic_out,
	);
	let mut fill = p.base.lerp_to_gamma(p.accent, on);
	if hot {
		fill = if *enabled {
			fill.linear_multiply(1.08)
		} else {
			mix(fill, p.text, 0.08)
		};
	}
	if !active {
		fill = fill.gamma_multiply(0.4);
	}
	painter.rect_filled(pill, 12, fill);
	painter.rect_stroke(
		pill,
		12,
		Stroke::new(
			1.0,
			if hot && !*enabled {
				mix(p.border, p.accent, 0.55)
			} else {
				p.border.lerp_to_gamma(fill, on)
			},
		),
		egui::StrokeKind::Inside,
	);
	let knob = egui::pos2(
		egui::lerp((pill.left() + 12.0)..=(pill.right() - 12.0), on),
		pill.center().y,
	);
	painter.circle(
		knob,
		9.0,
		Color32::WHITE.gamma_multiply(if active { 1.0 } else { 0.65 }),
		Stroke::new(1.0, Color32::from_black_alpha(if active { 38 } else { 18 })),
	);
	response
}

/// Height of every inline [`button`]; dialog footers size their action row from it.
pub const BUTTON_HEIGHT: f32 = 36.0;
/// Height of compact inline actions used in dense popovers and card strips.
pub const COMPACT_BUTTON_HEIGHT: f32 = 28.0;

/// Visual weight of an inline [`button`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ButtonKind {
	/// Accent-filled confirming action. One per surface.
	Primary,
	/// Positive confirming action (e.g. Join Voice, Add Friend).
	Positive,
	/// Destructive confirming action.
	Danger,
	/// Borderless companion, used for "Cancel".
	Neutral,
	/// Bordered companion for a secondary but non-dismissing action.
	Outline,
}

/// Compact inline button. Sizes, radius, focus ring and disabled styling are identical
/// everywhere: dialog footers, settings toolbars and page headers all use this.
pub fn button(ui: &mut egui::Ui, label: &str, kind: ButtonKind) -> egui::Response {
	button_enabled(ui, true, label, kind)
}

/// Compact inline button with an explicit enabled flag so callers inside
/// `horizontal_wrapped` can disable it without opening a constrained child `Ui`.
pub fn button_enabled(
	ui: &mut egui::Ui,
	enabled: bool,
	label: &str,
	kind: ButtonKind,
) -> egui::Response {
	button_sized(
		ui,
		enabled,
		label,
		kind,
		BUTTON_HEIGHT,
		FONT_BODY,
		32.0,
		92.0,
		72.0,
	)
}

/// Smaller inline action button (`28px` tall) sharing the exact tokens, focus ring, and
/// contrast guarantees of [`button`], for dense popovers and list cards.
pub fn compact_button(ui: &mut egui::Ui, label: &str, kind: ButtonKind) -> egui::Response {
	compact_button_enabled(ui, true, label, kind)
}

pub fn compact_button_enabled(
	ui: &mut egui::Ui,
	enabled: bool,
	label: &str,
	kind: ButtonKind,
) -> egui::Response {
	button_sized(
		ui,
		enabled,
		label,
		kind,
		COMPACT_BUTTON_HEIGHT,
		FONT_CAPTION,
		20.0,
		60.0,
		52.0,
	)
}

#[allow(clippy::too_many_arguments)]
fn button_sized(
	ui: &mut egui::Ui,
	enabled: bool,
	label: &str,
	kind: ButtonKind,
	base_height: f32,
	font_size: f32,
	pad_x: f32,
	min_width_solid: f32,
	min_width_neutral: f32,
) -> egui::Response {
	let enabled = enabled && ui.is_enabled();
	let label = crate::i18n::translate_if_key(label);
	let p = palette(ui);
	let (fill, stroke, text) = match kind {
		ButtonKind::Primary => (p.accent, Stroke::NONE, p.accent_text),
		ButtonKind::Positive => (p.positive_fill(), Stroke::NONE, Color32::WHITE),
		ButtonKind::Danger => (p.danger_fill(), Stroke::NONE, Color32::WHITE),
		ButtonKind::Neutral => (Color32::TRANSPARENT, Stroke::NONE, p.text),
		ButtonKind::Outline => (
			Color32::TRANSPARENT,
			Stroke::new(1.0, p.border),
			p.text_strong,
		),
	};
	let font = FontId::new(font_size, medium_family(ui.ctx()));
	let max_width = ui.max_rect().width().max(1.0);
	let galley = ui.painter().layout(
		label.to_owned(),
		font,
		Color32::WHITE,
		(max_width - pad_x).max(1.0),
	);
	let min_width = if kind == ButtonKind::Neutral {
		min_width_neutral
	} else {
		min_width_solid
	};
	let width = (galley.size().x + pad_x).max(min_width).min(max_width);
	let height = base_height.max(galley.size().y + 10.0);
	let sense = if enabled {
		egui::Sense::click()
	} else {
		egui::Sense::hover()
	};
	let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), sense);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &label));
	let hot = enabled && (response.hovered() || response.has_focus());
	let solid = matches!(
		kind,
		ButtonKind::Primary | ButtonKind::Positive | ButtonKind::Danger
	);
	let (fill, stroke, text) = if !enabled {
		if kind == ButtonKind::Neutral {
			(Color32::TRANSPARENT, Stroke::NONE, p.muted)
		} else {
			(p.raised, Stroke::new(1.0, p.border), p.muted)
		}
	} else {
		let fill = if response.is_pointer_button_down_on() {
			if solid {
				fill.gamma_multiply(0.84)
			} else {
				p.selected
			}
		} else if hot {
			if solid {
				fill.linear_multiply(1.1)
			} else {
				p.hover
			}
		} else {
			fill
		};
		let stroke = if kind == ButtonKind::Outline && (hot || response.is_pointer_button_down_on())
		{
			Stroke::new(1.0, mix(p.border, p.accent, 0.55))
		} else {
			stroke
		};
		let text = if solid && contrast(text, fill) < 4.5 {
			if contrast(Color32::BLACK, fill) > contrast(Color32::WHITE, fill) {
				Color32::BLACK
			} else {
				Color32::WHITE
			}
		} else if hot && kind == ButtonKind::Neutral {
			p.text_strong
		} else {
			text
		};
		(fill, stroke, text)
	};
	let painter = ui.painter();
	painter.rect(rect, RADIUS_CONTROL, fill, stroke, egui::StrokeKind::Inside);
	if enabled && response.has_focus() {
		let ring = if solid { text } else { p.link };
		painter.rect_stroke(
			rect.shrink(1.0),
			RADIUS_CONTROL.saturating_sub(1),
			Stroke::new(2.0, ring),
			egui::StrokeKind::Inside,
		);
	}
	painter.galley_with_override_text_color(
		rect.center() - galley.size() * 0.5,
		galley.clone(),
		text,
	);
	response
}

/// Sentence-case label above a form control.
pub fn label(ui: &mut egui::Ui, text: &str) -> egui::Response {
	let text = crate::i18n::translate_if_key(text);
	let colors = palette(ui);
	let response = ui.label(eyebrow(ui, text, colors.muted));
	ui.add_space(6.0);
	response
}

/// Small muted explanation under a form control.
pub fn hint(ui: &mut egui::Ui, text: &str) {
	let text = crate::i18n::translate_if_key(text);
	let colors = palette(ui);
	ui.add_space(4.0);
	ui.add(egui::Label::new(RichText::new(text).size(FONT_CAPTION).color(colors.muted)).wrap());
}

/// Text input with the dialog's inset fill and an accent focus ring.
pub fn input(ui: &mut egui::Ui, edit: egui::TextEdit<'_>) -> egui::Response {
	input_styled(ui, edit.desired_width(f32::INFINITY))
}

/// Same styling as [`input`], preserving the caller-supplied `width`.
pub fn input_width(ui: &mut egui::Ui, edit: egui::TextEdit<'_>, width: f32) -> egui::Response {
	input_styled(ui, edit.desired_width(width))
}

fn input_styled(ui: &mut egui::Ui, edit: egui::TextEdit<'_>) -> egui::Response {
	let colors = palette(ui);
	let response = ui.add(
		edit.background_color(colors.base).frame(
			egui::Frame::new()
				.fill(colors.base)
				.corner_radius(RADIUS_CONTROL)
				.inner_margin(egui::Margin::symmetric(12, 9)),
		),
	);
	let stroke = if response.has_focus() {
		Stroke::new(2.0, colors.accent)
	} else {
		Stroke::new(1.0, colors.border)
	};
	ui.painter().rect_stroke(
		response.rect,
		RADIUS_CONTROL,
		stroke,
		egui::StrokeKind::Inside,
	);
	response
}

/// Semantic tone for [`status_pill`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StatusTone {
	Neutral,
	Accent,
	Success,
	Warning,
	Danger,
}

/// Compact rounded pill badge using `palette(ui)` tokens with guaranteed >= 4.5:1 text contrast.
pub fn status_pill(ui: &mut egui::Ui, label: &str, tone: StatusTone) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let colors = palette(ui);
	let (fill, border, fg) = status_pill_colors(colors, tone);
	let font = FontId::new(FONT_CAPTION, medium_family(ui.ctx()));
	let galley = ui.painter().layout_no_wrap(label.clone(), font, fg);
	let height = (galley.size().y + 5.0).max(20.0);
	let size = egui::vec2(galley.size().x + 16.0, height);
	let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
	let radius = (rect.height() * 0.5).ceil().clamp(1.0, 255.0) as u8;
	ui.painter()
		.rect(rect, radius, fill, border, egui::StrokeKind::Inside);
	ui.painter().galley(
		egui::pos2(rect.left() + 8.0, rect.center().y - galley.size().y * 0.5),
		galley,
		fg,
	);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), &label));
	response
}

fn status_pill_colors(colors: Palette, tone: StatusTone) -> (Color32, Stroke, Color32) {
	let surface = match colors.backdrop {
		Some([a, b]) => mix(a, b, 0.5).to_opaque().blend(colors.raised),
		None => colors.raised.to_opaque(),
	};
	let (tint, tint_weight, stroke_alpha) = match tone {
		StatusTone::Neutral => (colors.muted, 0.14, 0.35),
		StatusTone::Accent => (colors.accent, 0.16, 0.42),
		StatusTone::Success => (colors.positive, 0.15, 0.40),
		StatusTone::Warning => (colors.warning, 0.16, 0.42),
		StatusTone::Danger => (colors.danger, 0.16, 0.42),
	};
	let fill = mix(surface, tint.to_opaque(), tint_weight);
	let border = if tone == StatusTone::Neutral {
		Stroke::new(1.0, colors.border)
	} else {
		Stroke::new(1.0, tint.gamma_multiply(stroke_alpha))
	};
	let fallback = if luminance(fill) < 0.25 {
		Color32::WHITE
	} else {
		Color32::BLACK
	};
	let mut fg = if tone == StatusTone::Neutral {
		colors.text
	} else {
		tint.to_opaque()
	};
	if contrast(fg, fill) < 4.5 {
		fg = ensure_contrast(fg, fill, fallback);
	}
	(fill, border, fg)
}

fn ensure_contrast(color: Color32, bg: Color32, fallback: Color32) -> Color32 {
	for step in 1..=16u32 {
		let ch = |a: u8, b: u8| ((u32::from(a) * (16 - step) + u32::from(b) * step) / 16) as u8;
		let candidate = Color32::from_rgb(
			ch(color.r(), fallback.r()),
			ch(color.g(), fallback.g()),
			ch(color.b(), fallback.b()),
		);
		if contrast(candidate, bg) >= 4.5 {
			return candidate;
		}
	}
	fallback
}

/// Unified Signal Desk search field: inset base surface, `8px` radius, leading search glyph,
/// `1px` border (`2px` accent on focus), and an inline clear (`×`) button when non-empty.
pub fn search_input(
	ui: &mut egui::Ui,
	id_salt: impl std::hash::Hash + std::fmt::Debug,
	query: &mut String,
	placeholder: &str,
) -> egui::Response {
	let id = ui.make_persistent_id(id_salt);
	search_input_with_id(ui, id, query, placeholder)
}

/// Same as [`search_input`], using a caller-supplied [`egui::Id`] for explicit focus tracking.
pub fn search_input_with_id(
	ui: &mut egui::Ui,
	id: egui::Id,
	query: &mut String,
	placeholder: &str,
) -> egui::Response {
	let placeholder = crate::i18n::translate_if_key(placeholder);
	let colors = palette(ui);
	let focused = ui.memory(|m| m.has_focus(id));
	let mut cleared = false;
	let mut clear_rect_hit = false;
	let frame = egui::Frame::new()
		.fill(colors.base)
		.corner_radius(RADIUS_CONTROL)
		.inner_margin(egui::Margin::symmetric(10, 4));
	let inner = frame.show(ui, |ui| {
		ui.set_width(ui.available_width());
		ui.spacing_mut().interact_size.y = 26.0;
		ui.horizontal(|ui| {
			ui.set_min_height(26.0);
			ui.spacing_mut().item_spacing.x = 8.0;
			crate::icons::inline(
				ui,
				crate::icons::Icon::Search,
				15.0,
				if focused { colors.text } else { colors.muted },
			);
			let clear_reserve = if query.is_empty() { 0.0 } else { 28.0 };
			let edit_width = (ui.available_width() - clear_reserve).max(40.0);
			let response = ui.add(
				egui::TextEdit::singleline(query)
					.id(id)
					.align(egui::Align2::LEFT_CENTER)
					.frame(egui::Frame::NONE.inner_margin(egui::Margin {
						left: 4,
						..egui::Margin::ZERO
					}))
					.desired_width(edit_width)
					.hint_text(
						RichText::new(&placeholder)
							.size(FONT_BODY)
							.color(colors.muted),
					),
			);
			if !query.is_empty() {
				let (clear_rect, clear_resp) =
					ui.allocate_exact_size(egui::Vec2::splat(20.0), egui::Sense::click());
				let clear_hot = ui.is_enabled() && (clear_resp.hovered() || clear_resp.has_focus());
				if clear_hot {
					ui.painter()
						.circle_filled(clear_rect.center(), 9.0, colors.hover);
				}
				crate::icons::paint(
					ui.painter(),
					crate::icons::Icon::Close,
					clear_rect.shrink(4.0),
					if clear_hot {
						colors.text_strong
					} else {
						colors.muted
					},
				);
				focus_outline(ui, &clear_resp, 10);
				clear_resp.widget_info(|| {
					egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Clear")
				});
				if clear_resp.clicked() {
					query.clear();
					cleared = true;
					clear_rect_hit = true;
					response.request_focus();
				} else if ui
					.input(|i| i.pointer.interact_pos())
					.is_some_and(|p| clear_rect.contains(p))
				{
					clear_rect_hit = true;
				}
			}
			response
		})
		.inner
	});
	// Draw the border inside the stable frame rect so focus never shifts layout bounds.
	let stroke = if focused {
		Stroke::new(2.0, colors.accent)
	} else {
		Stroke::new(1.0, colors.border)
	};
	ui.painter().rect_stroke(
		inner.response.rect,
		RADIUS_CONTROL,
		stroke,
		egui::StrokeKind::Inside,
	);
	let mut response = inner.inner;
	if !clear_rect_hit
		&& ui.is_enabled()
		&& ui.input(|i| {
			(i.pointer.primary_pressed() || i.pointer.primary_clicked())
				&& i.pointer
					.interact_pos()
					.is_some_and(|pos| inner.response.rect.contains(pos))
		}) {
		response.request_focus();
	}
	if cleared {
		response.mark_changed();
	}
	response
}

/// Severity of a [`notice`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
	Info,
	Success,
	Warning,
	Error,
}

/// Tinted callout used for dialog status, permission and failure messages. Replaces the bare
/// coloured labels these dialogs used to print.
pub fn notice(ui: &mut egui::Ui, level: Level, text: &str) {
	let text = crate::i18n::translate_if_key(text);
	let colors = palette(ui);
	let (tint, icon) = match level {
		Level::Info => (colors.accent, crate::icons::Icon::Info),
		Level::Success => (colors.positive, crate::icons::Icon::Check),
		Level::Warning => (colors.warning, crate::icons::Icon::ShieldWarning),
		Level::Error => (colors.danger, crate::icons::Icon::ErrorCircle),
	};
	egui::Frame::new()
		.fill(tint.gamma_multiply(0.13))
		.stroke(Stroke::new(1.0, tint.gamma_multiply(0.45)))
		.corner_radius(RADIUS_CONTROL)
		.inner_margin(egui::Margin::symmetric(12, 10))
		.show(ui, |ui| {
			ui.set_width(ui.available_width());
			ui.horizontal_top(|ui| {
				ui.spacing_mut().item_spacing.x = 8.0;
				let (rect, _) =
					ui.allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::hover());
				crate::icons::paint(ui.painter(), icon, rect, tint);
				ui.add(
					egui::Label::new(RichText::new(text).size(FONT_BODY).color(colors.text)).wrap(),
				);
			});
		});
}

/// Tinted callout with an explicit close button so persistent non-blocking warnings can be dismissed.
pub fn dismissible_notice(
	ui: &mut egui::Ui,
	level: Level,
	text: &str,
	dismiss_label: &str,
) -> bool {
	let text = crate::i18n::translate_if_key(text);
	let dismiss_label = crate::i18n::translate_if_key(dismiss_label);
	let colors = palette(ui);
	let (tint, icon) = match level {
		Level::Info => (colors.accent, crate::icons::Icon::Info),
		Level::Success => (colors.positive, crate::icons::Icon::Check),
		Level::Warning => (colors.warning, crate::icons::Icon::ShieldWarning),
		Level::Error => (colors.danger, crate::icons::Icon::ErrorCircle),
	};
	let mut dismissed = false;
	egui::Frame::new()
		.fill(tint.gamma_multiply(0.13))
		.stroke(Stroke::new(1.0, tint.gamma_multiply(0.45)))
		.corner_radius(RADIUS_CONTROL)
		.inner_margin(egui::Margin::symmetric(12, 10))
		.show(ui, |ui| {
			ui.set_width(ui.available_width());
			ui.horizontal_top(|ui| {
				ui.spacing_mut().item_spacing.x = 8.0;
				let (rect, _) =
					ui.allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::hover());
				crate::icons::paint(ui.painter(), icon, rect, tint);
				let text_width = (ui.available_width() - 20.0 - 8.0).max(1.0);
				ui.allocate_ui_with_layout(
					egui::vec2(text_width, 0.0),
					egui::Layout::top_down(egui::Align::Min),
					|ui| {
						ui.set_width(text_width);
						ui.add(
							egui::Label::new(
								RichText::new(text).size(FONT_BODY).color(colors.text),
							)
							.wrap(),
						);
					},
				);
				dismissed = crate::icons::button_with_radius(
					ui,
					crate::icons::Icon::Close,
					20.0,
					RADIUS_MICRO,
					&dismiss_label,
				)
				.clicked();
			});
		});
	dismissed
}

/// Compact neutral callout banner for explaining why a settings section or action is unavailable.
pub fn notice_banner(ui: &mut egui::Ui, text: &str) {
	let text = crate::i18n::translate_if_key(text);
	let p = palette(ui);
	egui::Frame::new()
		.fill(p.raised)
		.stroke(Stroke::new(1.0, p.border))
		.corner_radius(RADIUS_CONTROL)
		.inner_margin(egui::Margin::symmetric(10, 8))
		.show(ui, |ui| {
			ui.set_width(ui.available_width());
			ui.add(egui::Label::new(RichText::new(text).size(FONT_BODY).color(p.text)).wrap());
		});
}

/// Clamp a preferred popup or popover width to the viewport with 16px horizontal breathing room.
pub fn clamped_popup_width(ctx: &egui::Context, preferred: f32) -> f32 {
	preferred.min((ctx.content_rect().width() - 32.0).max(200.0))
}

/// Single-line truncated label that reveals its full plain text on hover whenever elided.
pub fn truncated_label(ui: &mut egui::Ui, text: impl Into<egui::WidgetText>) -> egui::Response {
	let galley = text.into().into_galley(
		ui,
		Some(egui::TextWrapMode::Truncate),
		ui.available_width().max(0.0),
		egui::FontSelection::Default,
	);
	let elided = galley.elided && !galley.text().is_empty();
	let hover_galley = elided.then(|| std::sync::Arc::clone(&galley));
	let response = ui.add(egui::Label::new(galley).show_tooltip_when_elided(false));
	if let Some(hover_galley) = hover_galley {
		if ui.is_enabled() {
			response.on_hover_ui(|ui| crate::icons::wrapped_tooltip(ui, hover_galley.text()))
		} else {
			response
				.on_disabled_hover_ui(|ui| crate::icons::wrapped_tooltip(ui, hover_galley.text()))
		}
	} else {
		response
	}
}

/// Horizontal rule between settings sections. One spacing rhythm everywhere.
pub fn divider(ui: &mut egui::Ui) {
	ui.add_space(24.0);
	ui.separator();
	ui.add_space(24.0);
}

/// Heading at the top of a settings page, matching the server and channel settings pages.
pub fn page_title(ui: &mut egui::Ui, title: &str) {
	let title = crate::i18n::translate_if_key(title);
	let compact = ui.available_width() < 360.0;
	ui.add(egui::Label::new(page_heading(ui, title, compact)).wrap());
	ui.add_space(12.0);
}

/// Top of a settings page: title and supporting line on the left, optional `actions` laid out
/// right-to-left on the same row. Every server and channel settings page opens with this.
pub fn page_header(
	ui: &mut egui::Ui,
	title: &str,
	subtitle: Option<&str>,
	actions: impl FnOnce(&mut egui::Ui),
) {
	let title = crate::i18n::translate_if_key(title);
	let subtitle = subtitle.map(crate::i18n::translate_if_key);
	let total_width = ui.available_width();
	if total_width < 420.0 {
		ui.vertical(|ui| {
			ui.spacing_mut().item_spacing.y = HEADING_GAP;
			ui.add(egui::Label::new(page_heading(ui, title, true)).wrap());
			if let Some(subtitle) = subtitle {
				ui.add(egui::Label::new(supporting_text(ui, subtitle)).wrap());
			}
			ui.add_space(4.0);
			ui.horizontal_wrapped(|ui| {
				ui.spacing_mut().item_spacing.x = 8.0;
				actions(ui);
			});
		});
	} else {
		// Actions take only their natural width from the right; with none, the title and
		// subtitle get the whole row.
		ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
			ui.spacing_mut().item_spacing.x = 8.0;
			actions(ui);
			let width = ui.available_width();
			ui.allocate_ui_with_layout(
				egui::vec2(width, 0.0),
				egui::Layout::top_down(egui::Align::Min),
				|ui| {
					ui.set_width(width);
					ui.spacing_mut().item_spacing.y = HEADING_GAP;
					ui.add(egui::Label::new(page_heading(ui, title, width < 360.0)).wrap());
					if let Some(subtitle) = subtitle {
						ui.add(egui::Label::new(supporting_text(ui, subtitle)).wrap());
					}
				},
			);
		});
	}
	ui.add_space(20.0);
}

/// Title of a settings group, with an optional supporting line under it.
pub fn section(ui: &mut egui::Ui, title: &str, help: Option<&str>) {
	let title = crate::i18n::translate_if_key(title);
	let help = help.map(crate::i18n::translate_if_key);
	ui.scope(|ui| {
		ui.spacing_mut().item_spacing.y = HEADING_GAP;
		ui.label(section_title(ui, title));
		if let Some(help) = help {
			ui.add(egui::Label::new(supporting(ui, help)).wrap());
		}
	});
	ui.add_space(8.0);
}

/// Height for a virtualized list that fills the rest of a settings page, leaving `reserved`
/// pixels for the controls below it. Keeps every list scrolling against the page instead of
/// guessing a height from the window size.
pub fn list_height(ui: &egui::Ui, reserved: f32) -> f32 {
	(ui.available_height() - reserved).max(160.0)
}

/// Rounded settings card that groups related rows on the raised surface.
/// Dark opaque themes separate surfaces by value alone without a redundant 1px border.
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
	let p = palette(ui);
	let stroke = if p.is_dark() && chat_alpha(ui) == 255 {
		Stroke::NONE
	} else {
		hairline(ui)
	};
	egui::Frame::new()
		.fill(p.raised)
		.stroke(stroke)
		.corner_radius(RADIUS_OVERLAY)
		.inner_margin(egui::Margin::symmetric(16, 12))
		.show(ui, |ui| {
			ui.set_width(ui.available_width());
			add(ui)
		})
		.inner
}

/// Shared chrome for clickable cards; callers retain their own layout and response.
pub fn interactive_card_frame(ui: &egui::Ui, response: &egui::Response) -> egui::Frame {
	let p = palette(ui);
	let hot = ui.is_enabled() && (response.hovered() || response.has_focus());
	egui::Frame::new()
		.fill(if hot { p.hover } else { p.raised })
		.stroke(Stroke::new(1.0, if hot { p.accent } else { p.border }))
		.corner_radius(RADIUS_OVERLAY)
}

/// Centered icon, title and explanation for empty, idle and loading views.
pub fn empty_state(ui: &mut egui::Ui, icon: crate::icons::Icon, title: &str, detail: &str) {
	let title = crate::i18n::translate_if_key(title);
	let detail = crate::i18n::translate_if_key(detail);
	let p = palette(ui);
	egui::Frame::new()
		.inner_margin(if ui.available_width() < 360.0 {
			egui::Margin::symmetric(12, 18)
		} else {
			egui::Margin::symmetric(24, 32)
		})
		.show(ui, |ui| {
			ui.set_width(ui.available_width());
			ui.vertical_centered(|ui| {
				ui.spacing_mut().item_spacing.y = 6.0;
				let (rect, _) =
					ui.allocate_exact_size(egui::Vec2::splat(32.0), egui::Sense::hover());
				crate::icons::paint(ui.painter(), icon, rect.shrink(2.0), p.muted);
				ui.add_space(8.0);
				ui.add(egui::Label::new(section_title(ui, title)).wrap());
				if !detail.is_empty() {
					ui.add(egui::Label::new(supporting(ui, detail)).wrap());
				}
			});
		});
}

/// Unsaved-change status and actions. Returns `(save_clicked, reset_clicked)`.
pub fn save_bar(
	ui: &mut egui::Ui,
	saving: Option<&str>,
	can_save: bool,
	can_reset: bool,
) -> (bool, bool) {
	let saving = saving.map_or_else(
		|| crate::i18n::translate("design-save-bar-careful-you-have-unsaved-changes"),
		crate::i18n::translate,
	);
	let p = palette(ui);
	if ui.available_width() < 360.0 {
		ui.vertical(|ui| {
			ui.add(egui::Label::new(medium(ui, &saving, FONT_BODY).color(p.text_strong)).wrap());
			ui.horizontal_wrapped(|ui| {
				ui.spacing_mut().item_spacing.x = 8.0;
				let reset = ui
					.add_enabled_ui(can_reset, |ui| {
						button(ui, "design-save-bar-reset", ButtonKind::Neutral)
					})
					.inner
					.clicked();
				let save = ui
					.add_enabled_ui(can_save, |ui| {
						button(ui, "design-save-bar-save-changes", ButtonKind::Primary)
					})
					.inner
					.clicked();
				(save, reset)
			})
			.inner
		})
		.inner
	} else {
		ui.horizontal(|ui| {
			ui.spacing_mut().item_spacing.x = 8.0;
			ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
				let save = ui
					.add_enabled_ui(can_save, |ui| {
						button(ui, "design-save-bar-save-changes", ButtonKind::Primary)
					})
					.inner
					.clicked();
				let reset = ui
					.add_enabled_ui(can_reset, |ui| {
						button(ui, "design-save-bar-reset", ButtonKind::Neutral)
					})
					.inner
					.clicked();
				ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
					ui.add(
						egui::Label::new(medium(ui, &saving, FONT_BODY).color(p.text_strong))
							.truncate(),
					);
				});
				(save, reset)
			})
			.inner
		})
		.inner
	}
}

/// Exclusive choice drawn as one connected group of segments on an inset track. For a small
/// set of short labels: editor tabs, dark/light pickers. Returns the index clicked this frame.
pub fn segmented(ui: &mut egui::Ui, labels: &[&str], selected: usize) -> Option<usize> {
	if labels.is_empty() {
		return None;
	}
	let labels: Vec<_> = labels
		.iter()
		.map(|label| crate::i18n::translate_if_key(label))
		.collect();
	let p = palette(ui);
	let font = FontId::new(FONT_BODY, medium_family(ui.ctx()));
	let widths: Vec<f32> = labels
		.iter()
		.map(|label| {
			ui.painter()
				.layout_no_wrap(label.clone(), font.clone(), p.text)
				.size()
				.x + 28.0
		})
		.collect();
	const OUTER_RADIUS: u8 = 10;
	const TRACK_PAD: u8 = 4;
	const INNER_RADIUS: u8 = inner_radius(OUTER_RADIUS, TRACK_PAD);
	let height = 32.0;
	let total = widths.iter().sum::<f32>() + 8.0;
	let (rect, base) = ui.allocate_exact_size(
		egui::vec2(total.min(ui.available_width()), height + 8.0),
		egui::Sense::hover(),
	);
	// Fit both the paint and hit targets into the track on narrow/localized pages.
	let inset = f32::from(TRACK_PAD).min(rect.width() * 0.5);
	let scale = ((rect.width() - inset * 2.0) / (total - 8.0)).min(1.0);
	// Interact before painting so the whole group can be drawn in one pass.
	let mut x = rect.left() + inset;
	let segments: Vec<(egui::Rect, egui::Response)> = widths
		.iter()
		.enumerate()
		.map(|(index, width)| {
			let segment = egui::Rect::from_min_size(
				egui::pos2(x, rect.top() + 4.0),
				egui::vec2(*width * scale, height),
			);
			x += width * scale;
			let response = ui.interact(segment, base.id.with(index), egui::Sense::click());
			(segment, response)
		})
		.collect();
	let enabled = ui.is_enabled();
	let painter = ui.painter();
	painter.rect(
		rect,
		OUTER_RADIUS,
		p.base.gamma_multiply(if enabled { 1.0 } else { 0.5 }),
		Stroke::new(1.0, p.border),
		egui::StrokeKind::Inside,
	);
	let mut clicked = None;
	if let Some((target, _)) = segments.get(selected) {
		let left = glide(ui, base.id.with("left"), target.left(), 0.18);
		let right = glide(ui, base.id.with("right"), target.right(), 0.18);
		painter.rect_filled(
			egui::Rect::from_x_y_ranges(left..=right.max(left), target.y_range()),
			INNER_RADIUS,
			p.selected,
		);
	}
	for (index, (segment, response)) in segments.iter().enumerate() {
		let active = index == selected;
		let hot = enabled && (response.hovered() || response.has_focus());
		if hot && !active {
			painter.rect_filled(*segment, INNER_RADIUS, p.hover);
		}
		focus_outline(ui, response, INNER_RADIUS);
		let color = if !enabled {
			p.muted.gamma_multiply(0.5)
		} else if active {
			p.text_strong
		} else if hot {
			p.text
		} else {
			p.muted
		};
		let mut job =
			egui::text::LayoutJob::simple_singleline(labels[index].clone(), font.clone(), color);
		job.wrap = egui::text::TextWrapping::truncate_at_width((segment.width() - 16.0).max(0.0));
		let galley = painter.layout_job(job);
		let elided = galley.elided;
		painter.galley(segment.center() - galley.size() * 0.5, galley, color);
		let label = labels[index].to_owned();
		if elided {
			response.clone().on_hover_text(&label);
		}
		response.widget_info(|| {
			egui::WidgetInfo::selected(egui::Role::RadioButton, enabled, active, &label)
		});
		if response.clicked() && !active {
			clicked = Some(index);
		}
	}
	clicked
}

/// Compact multi-select row with a leading image, two text lines and an outlined checkbox.
/// The entire row is one keyboard-accessible target; `leading` only paints inside its rect.
pub fn selection_row(
	ui: &mut egui::Ui,
	selected: bool,
	title: &str,
	detail: &str,
	leading: impl FnOnce(&mut egui::Ui, egui::Rect),
) -> egui::Response {
	let p = palette(ui);
	let (rect, response) =
		ui.allocate_exact_size(egui::vec2(ui.available_width(), 56.0), egui::Sense::click());
	response.widget_info(|| {
		egui::WidgetInfo::selected(
			egui::Role::CheckBox,
			ui.is_enabled(),
			selected,
			format!("{title}, {detail}"),
		)
	});
	if !ui.is_rect_visible(rect) {
		return response;
	}
	if selected || response.hovered() || response.has_focus() {
		ui.painter().rect_filled(
			rect,
			RADIUS_CONTROL,
			if selected { p.selected } else { p.hover },
		);
	}
	focus_outline(ui, &response, RADIUS_CONTROL);
	leading(
		ui,
		egui::Rect::from_center_size(
			egui::pos2(rect.left() + 26.0, rect.center().y),
			egui::Vec2::splat(32.0),
		),
	);
	let marker = egui::Rect::from_center_size(
		egui::pos2(rect.right() - 20.0, rect.center().y),
		egui::Vec2::splat(20.0),
	);
	ui.painter().rect_filled(
		marker,
		RADIUS_MICRO,
		if selected { p.accent } else { p.base },
	);
	ui.painter().rect_stroke(
		marker,
		RADIUS_MICRO,
		Stroke::new(1.5, if selected { p.accent } else { p.muted }),
		egui::StrokeKind::Inside,
	);
	if selected {
		crate::icons::paint(
			ui.painter(),
			crate::icons::Icon::Check,
			marker.shrink(3.0),
			p.accent_text,
		);
	}
	let left = rect.left() + 52.0;
	let right = marker.left() - 12.0;
	let text_width = (right - left).max(1.0);
	let title_color = if ui.is_enabled() {
		p.text_strong
	} else {
		p.muted
	};
	let line = |value: &str, font, color| {
		let mut job = egui::text::LayoutJob::simple_singleline(value.to_owned(), font, color);
		job.wrap = egui::text::TextWrapping::truncate_at_width(text_width);
		ui.painter().layout_job(job)
	};
	let name = line(
		title,
		FontId::new(FONT_CHAT, semibold_family(ui.ctx())),
		title_color,
	);
	let scope = line(detail, FontId::proportional(FONT_CAPTION), p.muted);
	let elided = name.elided || scope.elided;
	ui.painter()
		.galley(egui::pos2(left, rect.top() + 9.0), name, title_color);
	ui.painter()
		.galley(egui::pos2(left, rect.top() + 30.0), scope, p.muted);
	if elided {
		return response.on_hover_ui(|ui| {
			crate::icons::wrapped_tooltip(ui, title);
			crate::icons::wrapped_tooltip(ui, detail);
		});
	}
	response
}

/// Settings row: title and optional detail on the left, `control` laid out right-to-left on
/// the right. Combo boxes, colour wells and buttons all sit on the same baseline this way.
pub fn row<R>(
	ui: &mut egui::Ui,
	title: &str,
	detail: Option<&str>,
	control: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
	crate::settings::reveal_search_target(ui, title);
	let title = crate::i18n::translate_if_key(title);
	let detail = detail.map(crate::i18n::translate_if_key);
	let p = palette(ui);
	let width = ui.available_width();
	let text = |ui: &mut egui::Ui| {
		ui.spacing_mut().item_spacing.y = 2.0;
		ui.add(egui::Label::new(row_title(ui, &title)).wrap());
		if let Some(detail) = &detail {
			ui.add(
				egui::Label::new(
					RichText::new(detail.as_str())
						.size(FONT_BODY)
						.color(p.muted),
				)
				.wrap(),
			);
		}
	};
	if width < 360.0 {
		ui.vertical(|ui| {
			ui.scope(text);
			ui.horizontal_wrapped(control).inner
		})
		.inner
	} else {
		ui.horizontal(|ui| {
			ui.spacing_mut().item_spacing.x = 12.0;
			ui.allocate_ui_with_layout(
				egui::vec2(width * 0.55, 0.0),
				egui::Layout::top_down(egui::Align::Min),
				text,
			);
			ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), control)
				.inner
		})
		.inner
	}
}

/// Quiet inline action for secondary verbs such as "Reset" or "Try again": muted text that
/// brightens and underlines on hover instead of a full button.
pub fn text_action(ui: &mut egui::Ui, label: &str) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let p = palette(ui);
	let galley = ui.painter().layout_no_wrap(
		label.to_owned(),
		FontId::new(FONT_BODY, medium_family(ui.ctx())),
		p.muted,
	);
	let (rect, response) =
		ui.allocate_exact_size(galley.size() + egui::vec2(12.0, 12.0), egui::Sense::click());
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
	let enabled = ui.is_enabled();
	let hot = enabled && (response.hovered() || response.has_focus());
	let color = if !enabled {
		p.muted.gamma_multiply(0.5)
	} else if hot {
		p.text_strong
	} else {
		p.muted
	};
	let painter = ui.painter();
	if hot {
		painter.rect_filled(rect, RADIUS_CONTROL, p.hover);
	}
	focus_outline(ui, &response, RADIUS_CONTROL);
	let pos = rect.center() - galley.size() * 0.5;
	painter.galley_with_override_text_color(pos, galley.clone(), color);
	if hot {
		painter.line_segment(
			[
				egui::pos2(pos.x, rect.bottom() - 5.0),
				egui::pos2(pos.x + galley.size().x, rect.bottom() - 5.0),
			],
			Stroke::new(1.0, color),
		);
	}
	response
}

/// One choice in an exclusive group: the whole row toggles, with a radio marker at the left
/// and an optional explanation under the label.
pub fn radio_row(
	ui: &mut egui::Ui,
	selected: bool,
	label: &str,
	detail: Option<&str>,
) -> egui::Response {
	crate::settings::reveal_search_target(ui, label);
	let label = crate::i18n::translate_if_key(label);
	let detail = detail.map(crate::i18n::translate_if_key);
	let p = palette(ui);
	let width = ui.available_width();
	let text_width = (width - 52.0).max(80.0);
	let title = ui.painter().layout(
		label.to_owned(),
		FontId::new(FONT_CHAT, medium_family(ui.ctx())),
		p.text_strong,
		text_width,
	);
	let detail = detail.map(|text| {
		ui.painter().layout(
			text.to_owned(),
			FontId::proportional(FONT_BODY),
			p.muted,
			text_width,
		)
	});
	let first_line_h = title
		.rows
		.first()
		.map_or(title.size().y, |row| row.height())
		.max(20.0);
	let text_height = title.size().y + detail.as_ref().map_or(0.0, |d| d.size().y + 2.0);
	let (rect, response) = ui.allocate_exact_size(
		egui::vec2(width, text_height.max(20.0) + 16.0),
		egui::Sense::click(),
	);
	response.widget_info(|| {
		egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), selected, &label)
	});
	let enabled = ui.is_enabled();
	let hot = enabled && (response.hovered() || response.has_focus());
	let painter = ui.painter();
	if hot {
		painter.rect_filled(rect, RADIUS_CONTROL, p.hover);
	}
	focus_outline(ui, &response, RADIUS_CONTROL);
	let marker = egui::pos2(rect.left() + 14.0, rect.top() + 8.0 + first_line_h * 0.5);
	let ring = if selected {
		p.accent
	} else if hot {
		p.text
	} else {
		p.muted
	};
	painter.circle_stroke(
		marker,
		9.0,
		Stroke::new(2.0, ring.gamma_multiply(if enabled { 1.0 } else { 0.4 })),
	);
	if selected {
		painter.circle_filled(
			marker,
			4.5,
			ring.gamma_multiply(if enabled { 1.0 } else { 0.4 }),
		);
	}
	let text_color = if enabled {
		p.text_strong
	} else {
		p.text_strong.gamma_multiply(0.5)
	};
	let mut y = rect.top() + 8.0;
	painter.galley(egui::pos2(rect.left() + 36.0, y), title.clone(), text_color);
	y += title.size().y + 2.0;
	if let Some(detail) = detail {
		painter.galley(egui::pos2(rect.left() + 36.0, y), detail, p.muted);
	}
	response
}

/// Continuous value with a thin track, accent fill and a round grab. Dragging anywhere on the
/// track moves the value; arrow keys nudge it while focused. Click the value to type an exact
/// number, committed on Enter or focus loss so intermediate digits do not change settings.
pub fn slider<T: egui::emath::Numeric>(
	ui: &mut egui::Ui,
	value: &mut T,
	range: std::ops::RangeInclusive<T>,
	suffix: &str,
) -> egui::Response {
	let p = palette(ui);
	let (min, max) = (range.start().to_f64(), range.end().to_f64());
	let span = (max - min).max(f64::EPSILON);
	let width = ui.available_width();
	let (id, rect) = ui.allocate_space(egui::vec2(width, 28.0));
	let readout_width = 64.0_f32.min((rect.width() * 0.4).floor()).max(0.0);
	let track_right_pad = if rect.width() >= 120.0 { 16.0 } else { 9.0 };
	let mut response = ui.interact(
		rect.with_max_x(
			(rect.right() - readout_width - if rect.width() >= 120.0 { 4.0 } else { 0.0 })
				.max(rect.left()),
		),
		id,
		egui::Sense::click_and_drag(),
	);
	let mut track = egui::Rect::from_min_max(
		egui::pos2(rect.left() + 9.0, rect.center().y - 3.0),
		egui::pos2(
			rect.right() - readout_width - track_right_pad,
			rect.center().y + 3.0,
		),
	);
	track.max.x = track.max.x.max(track.min.x + 1.0);
	let enabled = ui.is_enabled();
	let mut current = value.to_f64();
	if enabled {
		let primary_down_on =
			response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down());
		if (response.dragged() || response.clicked() || response.drag_started() || primary_down_on)
			&& let Some(pointer) = response.interact_pointer_pos()
		{
			let t = ((pointer.x - track.left()) / track.width()).clamp(0.0, 1.0) as f64;
			current = min + t * span;
		}
		if response.has_focus() {
			let step = if T::INTEGRAL { 1.0 } else { span / 100.0 };
			let mut delta = 0.0;
			ui.input(|input| {
				if input.key_pressed(egui::Key::ArrowLeft)
					|| input.key_pressed(egui::Key::ArrowDown)
				{
					delta -= step;
				}
				if input.key_pressed(egui::Key::ArrowRight) || input.key_pressed(egui::Key::ArrowUp)
				{
					delta += step;
				}
			});
			current += delta;
		}
	}
	if current.is_finite() {
		if T::INTEGRAL {
			current = current.round();
		}
		current = current.clamp(min, max);
		if current != value.to_f64() {
			*value = T::from_f64(current);
			response.mark_changed();
		}
	} else {
		current = min;
	}
	let readout = if T::INTEGRAL {
		format!("{}{suffix}", current as i64)
	} else {
		format!("{current:.1}{suffix}")
	};
	response.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), current, readout.clone()));
	let t = ((current - min) / span) as f32;
	let knob = egui::pos2(track.left() + track.width() * t, track.center().y);
	let hot = enabled && (response.hovered() || response.dragged() || response.has_focus());
	let alpha = if enabled { 1.0 } else { 0.4 };
	let painter = ui.painter();
	painter.rect_filled(track, 3, p.border.gamma_multiply(alpha));
	painter.rect_filled(
		track.with_max_x(knob.x.max(track.left())),
		3,
		p.accent.gamma_multiply(alpha),
	);
	painter.circle(
		knob,
		if response.dragged() {
			9.0
		} else if hot {
			8.5
		} else {
			8.0
		},
		Color32::WHITE.gamma_multiply(alpha),
		Stroke::new(
			1.0,
			Color32::from_black_alpha(if enabled {
				if hot { 72 } else { 44 }
			} else {
				18
			}),
		),
	);
	if enabled && response.has_focus() {
		painter.circle_stroke(knob, 11.0, Stroke::new(2.0, p.link));
	}
	let pill = egui::Rect::from_center_size(
		egui::pos2(rect.right() - readout_width * 0.5, track.center().y),
		egui::vec2(readout_width, 20.0),
	);
	let fmt_suffix = suffix.to_string();
	let parse_suffix = fmt_suffix.clone();
	let editor = ui
		.scope_builder(
			egui::UiBuilder::new().max_rect(pill).layout(
				egui::Layout::top_down(egui::Align::Max)
					.with_main_justify(true)
					.with_cross_justify(true),
			),
			|ui| {
				ui.style_mut().override_font_id = Some(numeric_font(FONT_CAPTION));
				ui.spacing_mut().interact_size.y = 20.0;
				ui.spacing_mut().button_padding.y = 0.0;
				ui.spacing_mut().button_padding.x = 4.0;
				ui.add(
					egui::DragValue::new(value)
						.clip_text(true)
						.range(range)
						.speed(if T::INTEGRAL { 1.0 } else { span / 100.0 })
						.fixed_decimals(if T::INTEGRAL { 0 } else { 1 })
						.custom_formatter(move |n, _| {
							if T::INTEGRAL {
								format!("{}{fmt_suffix}", n.round() as i64)
							} else {
								format!("{n:.1}{fmt_suffix}")
							}
						})
						.custom_parser(move |text| {
							let trimmed = text.trim().trim_end_matches(&parse_suffix).trim();
							trimmed.parse::<f64>().ok()
						})
						.update_while_editing(false),
				)
			},
		)
		.inner;
	if enabled && (response.hovered() || response.dragged()) {
		ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
	}
	response | editor
}

/// Offline pointer/keyboard check for the shared settings control.
#[cfg(debug_assertions)]
#[cfg_attr(test, test)]
pub fn debug_slider_check() {
	let ctx = egui::Context::default();
	apply(&ctx);
	let mut value = 94u16;
	let mut frame = |events| {
		let mut rect = egui::Rect::NOTHING;
		let mut changed = false;
		ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(500.0, 100.0),
				)),
				events,
				..Default::default()
			},
			|ui| {
				let response = slider(ui, &mut value, 80..=150, "%");
				rect = response.rect;
				changed = response.changed();
			},
		)
		.drop_without_applying_deltas();
		(value, changed, rect)
	};
	frame(vec![]);
	let (_, _, rect) = frame(vec![]);
	let pointer = |pos, pressed| {
		vec![
			egui::Event::PointerMoved(pos),
			egui::Event::PointerButton {
				pos,
				button: egui::PointerButton::Primary,
				pressed,
				modifiers: egui::Modifiers::NONE,
			},
		]
	};
	let edit = rect.right_center() - egui::vec2(32.0, 0.0);
	for input in ["110", "999", "invalid"] {
		let before = frame(vec![]).0;
		frame(pointer(edit, true));
		assert_eq!(
			frame(pointer(edit, false)).0,
			before,
			"clicking the value must not move the track"
		);
		frame(vec![]);
		assert_eq!(
			frame(vec![egui::Event::Text(input.into())]).0,
			before,
			"typing must wait for commit"
		);
		let (value, changed, _) = frame(vec![egui::Event::Key {
			key: egui::Key::Enter,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: egui::Modifiers::NONE,
		}]);
		assert_eq!(
			value,
			match input {
				"110" => 110,
				"999" => 150,
				_ => before,
			}
		);
		assert_eq!(changed, value != before);
		frame(vec![]);
	}
	let left = rect.left_center() + egui::vec2(9.0, 0.0);
	frame(pointer(left, true));
	assert_eq!(frame(pointer(left, false)).0, 80, "track clicks still work");
	println!(
		"Settings slider debug check passed: click to edit, deferred commit, range bounds, invalid input, and track clicks."
	);
}

/// Titled [`slider`] with an optional explanation, for settings pages.
pub fn slider_row<T: egui::emath::Numeric>(
	ui: &mut egui::Ui,
	title: &str,
	detail: Option<&str>,
	value: &mut T,
	range: std::ops::RangeInclusive<T>,
	suffix: &str,
) -> egui::Response {
	crate::settings::reveal_search_target(ui, title);
	let title = crate::i18n::translate_if_key(title);
	let detail = detail.map(crate::i18n::translate_if_key);
	ui.scope(|ui| {
		ui.spacing_mut().item_spacing.y = HEADING_GAP;
		ui.add(egui::Label::new(row_title(ui, &title)).wrap());
		if let Some(detail) = detail {
			ui.add(egui::Label::new(supporting(ui, detail)).wrap());
		}
		ui.add_space(4.0);
		slider(ui, value, range, suffix)
	})
	.inner
}

/// Hairline between rows inside a [`card`], with the card's vertical rhythm.
pub fn card_divider(ui: &mut egui::Ui) {
	let p = palette(ui);
	ui.add_space(6.0);
	let (rect, _) =
		ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
	ui.painter()
		.hline(rect.x_range(), rect.center().y, Stroke::new(1.0, p.border));
	ui.add_space(6.0);
}

/// Card body with a sentence-case group heading above it.
pub fn group<R>(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
	crate::settings::reveal_search_target(ui, title);
	let title = crate::i18n::translate_if_key(title);
	let p = palette(ui);
	ui.add_space(4.0);
	ui.label(semibold(ui, title, FONT_BODY).color(p.text_strong));
	ui.add_space(6.0);
	card(ui, add)
}

/// Full-width clickable list row with unified hover highlight, focus outline,
/// left-aligned content slot, and optional right-aligned trailing controls.
pub fn list_row<R>(
	ui: &mut egui::Ui,
	id_salt: impl std::hash::Hash + std::fmt::Debug,
	height: f32,
	selected: bool,
	leading: impl FnOnce(&mut egui::Ui),
	trailing: impl FnOnce(&mut egui::Ui) -> R,
) -> (egui::Response, R) {
	let p = palette(ui);
	let enabled = ui.is_enabled();
	let height = height.max(ROW_HEIGHT);
	let (rect, response) = ui.allocate_exact_size(
		egui::vec2(ui.available_width(), height),
		egui::Sense::hover(),
	);
	let row_id = ui.make_persistent_id(id_salt);
	let row_response = ui.interact(
		rect,
		row_id,
		if enabled {
			egui::Sense::click()
		} else {
			egui::Sense::hover()
		},
	);
	let hot = enabled
		&& (row_response.hovered() || row_response.has_focus() || response.contains_pointer());
	if selected {
		ui.painter().rect_filled(rect, RADIUS_CONTROL, p.selected);
	} else if hot {
		ui.painter()
			.rect_filled(rect, RADIUS_CONTROL, row_highlight(ui, p.hover, 1.0));
	}
	focus_outline(ui, &row_response, RADIUS_CONTROL);
	let inner_rect = rect.shrink2(egui::vec2(8.0, 0.0));
	let mut trailing_result = None;
	ui.scope_builder(
		egui::UiBuilder::new()
			.max_rect(inner_rect)
			.layout(egui::Layout::right_to_left(egui::Align::Center)),
		|ui| {
			ui.spacing_mut().item_spacing.x = 8.0;
			trailing_result = Some(trailing(ui));
			let lead_w = ui.available_width().max(1.0);
			ui.allocate_ui_with_layout(
				egui::vec2(lead_w, inner_rect.height()),
				egui::Layout::left_to_right(egui::Align::Center),
				|ui| {
					ui.set_max_width(lead_w);
					leading(ui);
				},
			);
		},
	);
	(
		row_response,
		trailing_result.expect("trailing closure always runs"),
	)
}

/// Static neutral placeholder rows matching target list geometry while loading.
/// Never pulses or fades so lists never jump or flash empty before data arrives.
pub fn skeleton_rows(ui: &mut egui::Ui, count: usize, row_height: f32, with_avatar: bool) {
	let p = palette(ui);
	let fill = p.hover;
	let width = ui.available_width().max(0.0);
	let row_height = row_height.max(24.0);
	ui.spacing_mut().item_spacing.y = 4.0;
	for index in 0..count {
		let (rect, _) = ui.allocate_exact_size(egui::vec2(width, row_height), egui::Sense::hover());
		if !ui.is_rect_visible(rect) {
			continue;
		}
		let painter = ui.painter();
		let mut left = rect.left() + 8.0;
		if with_avatar {
			let avatar_size = (row_height - 12.0).clamp(20.0, 40.0);
			if rect.width() >= avatar_size + 16.0 {
				painter.circle_filled(
					egui::pos2(left + avatar_size * 0.5, rect.center().y),
					avatar_size * 0.5,
					fill,
				);
				left += avatar_size + 10.0;
			}
		}
		let usable = (rect.right() - 12.0 - left).max(0.0);
		if usable < 4.0 {
			continue;
		}
		let title_frac = match index % 3 {
			0 => 0.42,
			1 => 0.58,
			_ => 0.34,
		};
		if row_height >= 40.0 {
			let title_w = (usable * title_frac).clamp(4.0, usable);
			let detail_w = (usable * (title_frac + 0.22).min(0.85)).clamp(4.0, usable);
			painter.rect_filled(
				egui::Rect::from_min_size(
					egui::pos2(left, rect.center().y - 10.0),
					egui::vec2(title_w, 10.0),
				),
				RADIUS_MICRO,
				fill,
			);
			painter.rect_filled(
				egui::Rect::from_min_size(
					egui::pos2(left, rect.center().y + 4.0),
					egui::vec2(detail_w, 8.0),
				),
				RADIUS_MICRO,
				fill.gamma_multiply(0.7),
			);
		} else {
			let bar_w = (usable * title_frac).clamp(4.0, usable);
			painter.rect_filled(
				egui::Rect::from_min_size(
					egui::pos2(left, rect.center().y - 5.0),
					egui::vec2(bar_w, 10.0),
				),
				RADIUS_MICRO,
				fill,
			);
		}
	}
}

/// Inline two-step confirmation strip replacing nested destructive confirmation modals.
/// Returns `Some(true)` when confirmed, `Some(false)` when canceled, or `None` while pending.
pub fn inline_confirm(
	ui: &mut egui::Ui,
	message: &str,
	confirm_label: &str,
	cancel_label: &str,
	danger: bool,
) -> Option<bool> {
	let message = crate::i18n::translate_if_key(message);
	let confirm_text = crate::i18n::translate_if_key(confirm_label);
	let cancel_text = crate::i18n::translate_if_key(cancel_label);
	let p = palette(ui);
	let fill = if danger {
		p.danger.gamma_multiply(0.12)
	} else {
		p.raised
	};
	let stroke = if danger { Stroke::NONE } else { hairline(ui) };
	let confirm_kind = if danger {
		ButtonKind::Danger
	} else {
		ButtonKind::Primary
	};
	let mut decision = None;
	egui::Frame::new()
		.fill(fill)
		.stroke(stroke)
		.corner_radius(RADIUS_CONTROL)
		.inner_margin(egui::Margin::symmetric(12, 8))
		.show(ui, |ui| {
			let avail_w = ui.available_width().max(0.0);
			ui.set_width(avail_w);
			let btn_font = FontId::new(FONT_CAPTION, medium_family(ui.ctx()));
			let confirm_w = (ui
				.painter()
				.layout_no_wrap(confirm_text.clone(), btn_font.clone(), p.text)
				.size()
				.x + 20.0)
				.max(60.0);
			let cancel_w = (ui
				.painter()
				.layout_no_wrap(cancel_text.clone(), btn_font, p.text)
				.size()
				.x + 20.0)
				.max(52.0);
			let actions_w = confirm_w + 8.0 + cancel_w;
			if avail_w < 420.0 || actions_w + 120.0 > avail_w {
				ui.vertical(|ui| {
					ui.spacing_mut().item_spacing.y = 8.0;
					ui.add(
						egui::Label::new(RichText::new(&message).size(FONT_BODY).color(p.text))
							.wrap(),
					);
					ui.horizontal_wrapped(|ui| {
						ui.spacing_mut().item_spacing.x = 8.0;
						if compact_button(ui, &confirm_text, confirm_kind).clicked() {
							decision = Some(true);
						}
						if compact_button(ui, &cancel_text, ButtonKind::Neutral).clicked() {
							decision = Some(false);
						}
					});
				});
			} else {
				let gap = 12.0;
				let text_w = (avail_w - actions_w - gap).max(1.0);
				let msg_galley = ui.painter().layout(
					message.clone(),
					FontId::proportional(FONT_BODY),
					p.text,
					text_w,
				);
				let row_h = msg_galley.size().y.max(COMPACT_BUTTON_HEIGHT);
				ui.horizontal_top(|ui| {
					ui.spacing_mut().item_spacing.x = 0.0;
					let (text_rect, _) =
						ui.allocate_exact_size(egui::vec2(text_w, row_h), egui::Sense::hover());
					ui.painter().galley(
						egui::pos2(
							text_rect.left(),
							text_rect.center().y - msg_galley.size().y * 0.5,
						),
						msg_galley,
						p.text,
					);
					ui.add_space(gap);
					ui.allocate_ui_with_layout(
						egui::vec2(actions_w, row_h),
						egui::Layout::right_to_left(egui::Align::Center),
						|ui| {
							ui.spacing_mut().item_spacing.x = 8.0;
							if compact_button(ui, &confirm_text, confirm_kind).clicked() {
								decision = Some(true);
							}
							if compact_button(ui, &cancel_text, ButtonKind::Neutral).clicked() {
								decision = Some(false);
							}
						},
					);
				});
			}
		});
	decision
}

/// Compact selectable chip for wrapping preset grids, matching `segmented` styling.
pub fn choice_chip(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let p = palette(ui);
	let enabled = ui.is_enabled();
	let max_w = ui.available_width().max(0.0);
	let font = FontId::new(FONT_BODY, medium_family(ui.ctx()));
	let mut job = egui::text::LayoutJob::simple_singleline(label.clone(), font, p.text);
	job.wrap = egui::text::TextWrapping::truncate_at_width((max_w - 24.0).max(0.0));
	let galley = ui.painter().layout_job(job);
	let elided = galley.elided;
	let size = egui::vec2(
		(galley.size().x + 24.0).min(max_w).max(0.0),
		COMPACT_BUTTON_HEIGHT,
	);
	let (rect, response) = ui.allocate_exact_size(
		size,
		if enabled {
			egui::Sense::click()
		} else {
			egui::Sense::hover()
		},
	);
	let radius = inner_radius(10, 4);
	let hot = enabled && (response.hovered() || response.has_focus());
	let (fill, stroke) = if selected {
		(p.selected, Stroke::new(1.0, mix(p.border, p.accent, 0.65)))
	} else if hot {
		(p.hover, Stroke::new(1.0, mix(p.border, p.accent, 0.4)))
	} else {
		(p.raised, Stroke::new(1.0, p.border))
	};
	let fg = if !enabled {
		p.muted.gamma_multiply(0.55)
	} else if selected || hot {
		p.text_strong
	} else {
		p.text
	};
	ui.painter()
		.rect(rect, radius, fill, stroke, egui::StrokeKind::Inside);
	focus_outline(ui, &response, radius);
	ui.painter()
		.galley(rect.center() - galley.size() * 0.5, galley, fg);
	response.widget_info(|| {
		egui::WidgetInfo::selected(egui::Role::RadioButton, enabled, selected, &label)
	});
	if elided {
		response.on_hover_text(label)
	} else {
		response
	}
}

/// Syntax colours for fenced code blocks: one dark and one light set, tuned to stay legible
/// on the `raised` surface every preset uses as its code background.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CodeColors {
	pub keyword: Color32,
	pub type_name: Color32,
	pub function: Color32,
	pub string: Color32,
	pub comment: Color32,
	pub number: Color32,
	pub constant: Color32,
	pub attribute: Color32,
	pub tag: Color32,
	pub punctuation: Color32,
	pub added: Color32,
	pub removed: Color32,
}
impl CodeColors {
	pub fn color(&self, token: crate::highlight::Token, plain: Color32) -> Color32 {
		use crate::highlight::Token;
		match token {
			Token::Plain => plain,
			Token::Keyword => self.keyword,
			Token::Type => self.type_name,
			Token::Function => self.function,
			Token::String => self.string,
			Token::Comment => self.comment,
			Token::Number => self.number,
			Token::Constant => self.constant,
			Token::Attribute => self.attribute,
			Token::Tag => self.tag,
			Token::Punctuation => self.punctuation,
			Token::Added => self.added,
			Token::Removed => self.removed,
		}
	}
}
pub fn code_colors(ui: &egui::Ui) -> CodeColors {
	let p = palette(ui);
	if p.is_dark() {
		CodeColors {
			keyword: rgb(0xc792ea),
			type_name: rgb(0xffcb6b),
			function: rgb(0x82aaff),
			string: rgb(0xa5d97a),
			comment: p.muted,
			number: rgb(0xf78c6c),
			constant: rgb(0xf07178),
			attribute: rgb(0x89ddff),
			tag: rgb(0xf07178),
			punctuation: mix(p.text, p.muted, 0.5),
			added: p.positive,
			removed: p.danger,
		}
	} else {
		CodeColors {
			keyword: rgb(0x7c3aed),
			type_name: rgb(0xb45309),
			function: rgb(0x1d4ed8),
			string: rgb(0x15803d),
			comment: p.muted,
			number: rgb(0xc2410c),
			constant: rgb(0xbe185d),
			attribute: rgb(0x0e7490),
			tag: rgb(0xbe123c),
			punctuation: mix(p.text, p.muted, 0.5),
			added: p.positive,
			removed: p.danger,
		}
	}
}

/// Linear blend of two colours in premultiplied space; `t` = 0 keeps `a`, 1 gives `b`.
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
	let lerp = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
	Color32::from_rgba_premultiplied(
		lerp(a.r(), b.r()),
		lerp(a.g(), b.g()),
		lerp(a.b(), b.b()),
		lerp(a.a(), b.a()),
	)
}

#[cfg(test)]
mod signal_desk_tests {
	use super::*;

	#[test]
	fn destination_change_is_bounded_and_reduced_motion_is_static() {
		let ctx = egui::Context::default();
		let lane = std::cell::Cell::new("header");
		let width = std::cell::Cell::new(180.0);
		let draw = |time, destination, focused| {
			let input = egui::RawInput {
				time: Some(time),
				focused,
				..Default::default()
			};
			let output = ctx.run_ui(input, |ui| {
				let rect =
					egui::Rect::from_min_size(ui.min_rect().min, egui::vec2(width.get(), 30.0));
				destination_signal(
					ui,
					egui::Id::unique(lane.get()),
					egui::Id::unique(destination),
					rect,
				);
			});
			let shape = output
				.shapes
				.iter()
				.find_map(|shape| match shape.shape {
					egui::Shape::LineSegment { points, stroke } if stroke.width == 2.0 => {
						Some((points[1] - points[0]).x)
					}
					_ => None,
				})
				.expect("visible destination line");
			output.drop_without_applying_deltas();
			shape
		};
		assert_eq!(draw(0.0, 1, true), 24.0);
		assert_eq!(draw(1.0, 2, true), 128.0);
		let mid = draw(1.08, 2, true);
		assert!(mid > 24.0 && mid < 128.0);
		assert_eq!(
			draw(1.09, 3, true),
			128.0,
			"a new destination replaces the old transition"
		);
		assert_eq!(draw(1.10, 3, false), 24.0, "focus loss settles the signal");
		assert_eq!(draw(1.5, 3, true), 24.0);
		set_reduced_motion(&ctx, true);
		assert_eq!(draw(2.0, 4, true), 24.0);
		for theme in [egui::Theme::Light, egui::Theme::Dark] {
			assert_eq!(ctx.style_of(theme).animation_time, 0.0);
		}
		set_reduced_motion(&ctx, false);
		assert_eq!(draw(3.0, 5, true), 128.0);
		assert_eq!(draw(3.2, 5, true), 24.0);

		lane.set("settings");
		assert_eq!(draw(3.3, 6, true), 24.0, "a different lane starts settled");
		lane.set("header");
		assert_eq!(
			draw(3.4, 5, true),
			24.0,
			"another lane cannot restart the header"
		);
		lane.set("settings");
		assert_eq!(draw(3.5, 7, true), 24.0, "a returning lane does not flash");
		width.set(56.0);
		assert_eq!(
			draw(3.6, 8, true),
			56.0,
			"motion stays within the available width"
		);
	}
}

#[cfg(test)]
mod sign_in_widget_tests {
	use super::*;
	#[test]
	fn control_palettes_ignore_window_transparency_for_presets_and_translucent_themes() {
		let mut theme = extensions::Theme::default();
		for (appearance, chat, raised, backdrop) in [
			(
				&mut theme.light,
				"#f4f4f488",
				"#efebe780",
				["#d8d8d8", "#ffffff"],
			),
			(
				&mut theme.dark,
				"#18182088",
				"#20202880",
				["#101018", "#303038"],
			),
		] {
			appearance.colors.insert("chat".into(), chat.into());
			appearance.colors.insert("raised".into(), raised.into());
			appearance.backdrop = Some(backdrop.map(str::to_owned));
		}
		for theme in [None, Some(&theme)] {
			set_extension_theme(theme);
			for variant in Variant::ALL {
				for dark in [false, true] {
					set_window_effects(false, 15, 50);
					let controls = control_colors(dark, variant);
					let window = colors(dark, variant);
					for amount in [0, 15, 50, 85, 100] {
						set_window_effects(true, amount, 50);
						assert_eq!(control_colors(dark, variant), controls);
						let faded = colors(dark, variant);
						for (actual, original) in [
							(faded.base, window.base),
							(faded.sidebar, window.sidebar),
							(faded.chat, window.chat),
							(faded.raised, window.raised),
						] {
							assert_eq!(
								actual.a(),
								(u16::from(original.a()) * u16::from(100 - amount) / 100) as u8
							);
						}
						assert_eq!((faded.text, faded.muted), (window.text, window.muted));
					}
				}
			}
		}
		set_extension_theme(None);
		set_window_effects(false, 15, 50);
	}

	#[test]
	fn window_image_backdrop_applies_transparency_to_the_original_tint_once() {
		let ctx = egui::Context::default();
		ctx.set_theme(egui::ThemePreference::Light);
		set_extension_theme(None);
		set_background_image(
			&ctx,
			Some(std::sync::Arc::new(egui::ColorImage::filled(
				[2, 2],
				Color32::WHITE,
			))),
		);
		let base = resolved_colors(false, variant()).base.to_opaque();
		for amount in [0, 50, 100] {
			set_window_effects(true, amount, 0);
			let expected = base.gamma_multiply(f32::from(100 - amount) / 100.0);
			let output = ctx.run_ui(egui::RawInput::default(), |_| paint_backdrop(&ctx));
			let mut vertices = 0;
			for shape in &output.shapes {
				if let egui::Shape::Mesh(mesh) = &shape.shape
					&& mesh.texture_id == egui::TextureId::default()
				{
					for vertex in &mesh.vertices {
						assert_eq!(vertex.color, expected);
						vertices += 1;
					}
				}
			}
			assert!(vertices > 0);
			output.drop_without_applying_deltas();
		}
		set_background_image(&ctx, None);
		set_window_effects(false, 15, 50);
	}

	#[test]
	fn transparency_composes_with_background_images_and_section_opacity() {
		let ctx = egui::Context::default();
		ctx.set_theme(egui::ThemePreference::Dark);
		for target in [
			extensions::BackgroundTarget::Window,
			extensions::BackgroundTarget::Chat,
		] {
			let mut theme = extensions::Theme::default();
			theme.dark.background = Some(extensions::Background {
				opacity: 100,
				target,
				sections: Some(extensions::SectionOpacity {
					message_list: 80,
					..Default::default()
				}),
				..Default::default()
			});
			set_extension_theme(Some(&theme));
			set_background_image(
				&ctx,
				Some(std::sync::Arc::new(egui::ColorImage::filled(
					[2, 2],
					Color32::WHITE,
				))),
			);
			for (enabled, transparency, expected_alpha) in
				[(false, 100, 255), (true, 50, 128), (true, 100, 0)]
			{
				set_window_effects(enabled, transparency, 0);
				let output = ctx.run_ui(egui::RawInput::default(), |ui| {
					paint_backdrop(&ctx);
					paint_chat_background(ui, ui.max_rect());
					if target == extensions::BackgroundTarget::Window {
						let surface = section_surface(
							ui,
							colors(true, Variant::Standard).chat,
							ImageSection::MessageList,
						);
						let expected = if !enabled {
							204
						} else if transparency == 50 {
							102
						} else {
							0
						};
						assert_eq!(surface.a(), expected);
					}
				});
				let mut vertices = 0;
				for shape in &output.shapes {
					if let egui::Shape::Mesh(mesh) = &shape.shape {
						for vertex in &mesh.vertices {
							assert!(vertex.color.a() <= expected_alpha);
							assert!(vertex.color.a() >= expected_alpha.saturating_sub(1));
							vertices += 1;
						}
					}
				}
				assert!(vertices > 0);
				output.drop_without_applying_deltas();
			}
		}
		set_extension_theme(None);
		set_window_effects(false, 15, 50);
	}

	#[test]
	fn custom_themes_follow_the_resolved_system_appearance() {
		let mut theme = extensions::Theme::default();
		theme.light.colors.insert("chat".into(), "#fafaf0".into());
		theme.dark.colors.insert("chat".into(), "#101820".into());
		set_extension_theme(Some(&theme));
		let ctx = egui::Context::default();
		apply(&ctx);
		ctx.set_theme(egui::ThemePreference::System);
		for (detected, chat) in [
			(egui::Theme::Light, rgb(0xfafaf0)),
			(egui::Theme::Dark, rgb(0x101820)),
		] {
			// Wayland and X11 report no system theme; the desktop's detected preference lands here.
			ctx.options_mut(|options| options.fallback_theme = detected);
			ctx.run_ui(egui::RawInput::default(), |ui| {
				assert_eq!(ui.ctx().theme(), detected);
				assert_eq!(palette(ui).chat, chat);
			})
			.drop_without_applying_deltas();
		}
		set_extension_theme(None);
	}

	/// The sign-in screen depends on these two: a row that reports a click and shows both
	/// identity lines, and an expander that reports a click without owning its own state.
	#[test]
	fn account_row_and_disclosure_click_and_label_themselves() {
		for light in [false, true] {
			let ctx = egui::Context::default();
			ctx.set_theme(if light {
				egui::ThemePreference::Light
			} else {
				egui::ThemePreference::Dark
			});
			apply(&ctx);
			let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 120.0));
			let run = |events: Vec<egui::Event>| {
				let mut clicks = (false, false);
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(area),
						focused: true,
						events,
						..Default::default()
					},
					|ui| {
						ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
							ui.spacing_mut().item_spacing.y = 0.0;
							clicks.0 = account_row(ui, "Riley Quinn", "@riley").clicked();
							clicks.1 = disclosure(ui, "About NuSerein", false).clicked();
						});
					},
				);
				let mut text = Vec::new();
				fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
					match shape {
						egui::Shape::Text(t) => out.push(t.galley.job.text.clone()),
						egui::Shape::Vec(shapes) => {
							for shape in shapes {
								collect(shape, out);
							}
						}
						_ => {}
					}
				}
				for shape in &output.shapes {
					collect(&shape.shape, &mut text);
				}
				output.drop_without_applying_deltas();
				(text, clicks)
			};
			let (text, _) = run(vec![]);
			for expected in ["Riley Quinn", "@riley", "About NuSerein", "RQ"] {
				assert!(text.iter().any(|value| value == expected), "{expected}");
			}
			// The row owns the full width; the expander sits directly beneath it.
			for (position, row) in [
				(egui::pos2(160.0, 27.0), true),
				(egui::pos2(160.0, 68.0), false),
			] {
				let mut clicks = (false, false);
				for pressed in [true, false] {
					clicks = run(vec![
						egui::Event::PointerMoved(position),
						egui::Event::PointerButton {
							pos: position,
							button: egui::PointerButton::Primary,
							pressed,
							modifiers: egui::Modifiers::NONE,
						},
					])
					.1;
				}
				assert_eq!(clicks, (row, !row));
			}
		}
	}

	#[test]
	fn narrow_sliders_stay_finite_and_keep_positive_track_direction() {
		for width in [60.0_f32, 82.0_f32] {
			let ctx = egui::Context::default();
			apply(&ctx);
			let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 28.0));
			let mut value = 50.0_f32;
			let mut step = |events: Vec<egui::Event>| {
				ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(200.0, 80.0),
						)),
						focused: true,
						events,
						..Default::default()
					},
					|ui| {
						ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
							let _ = slider(ui, &mut value, 0.0..=100.0, "%");
						});
					},
				)
				.drop_without_applying_deltas();
				value
			};
			let readout_width = 64.0_f32.min((width * 0.4).floor()).max(0.0);
			let left_x = 9.0;
			let right_x = (width - readout_width - 9.0).max(left_x + 1.0);
			let mid_x = (left_x + right_x) * 0.5;
			step(vec![]);
			let press = |x: f32, pressed: bool| {
				let pos = egui::pos2(x, 14.0);
				vec![
					egui::Event::PointerMoved(pos),
					egui::Event::PointerButton {
						pos,
						button: egui::PointerButton::Primary,
						pressed,
						modifiers: egui::Modifiers::NONE,
					},
				]
			};
			let at_left = step(press(left_x, true));
			assert!(
				at_left.is_finite(),
				"width={width} produced non-finite {at_left}"
			);
			assert_eq!(at_left, 0.0, "width={width}");
			let at_mid = step(vec![egui::Event::PointerMoved(egui::pos2(mid_x, 14.0))]);
			assert!(
				at_mid.is_finite() && at_mid > at_left && at_mid < 100.0,
				"width={width}: drag right must increase monotonically, got {at_mid}"
			);
			let at_right = step(vec![egui::Event::PointerMoved(egui::pos2(right_x, 14.0))]);
			assert!(at_right.is_finite(), "width={width}");
			assert_eq!(at_right, 100.0, "width={width}");
			step(press(right_x, false));
		}
	}

	#[test]
	fn background_image_drops_cpu_pixels_after_upload_and_restores_after_preview() {
		use std::sync::Arc;
		let ctx = egui::Context::default();
		let installed = Arc::new(egui::ColorImage::new([8, 8], vec![egui::Color32::RED; 64]));
		let installed_weak = Arc::downgrade(&installed);
		set_background_image_keyed(&ctx, Some((701, Some(installed))));
		ctx.tex_manager().write().take_delta().clear();
		assert!(
			installed_weak.upgrade().is_none(),
			"CPU ColorImage must be dropped once uploaded to GPU texture"
		);
		assert!(has_any_background_texture());
		// Subsequent calls with the same token and None image keep the uploaded GPU texture.
		set_background_image_keyed(&ctx, Some((701, None)));
		assert_eq!(
			with_background_texture(|texture| texture.size()),
			Some([8, 8])
		);

		let preview = Arc::new(egui::ColorImage::new([4, 4], vec![egui::Color32::BLUE; 16]));
		let preview_weak = Arc::downgrade(&preview);
		set_preview_background_image(&ctx, Some(preview));
		ctx.tex_manager().write().take_delta().clear();
		assert!(preview_weak.upgrade().is_none());
		assert_eq!(
			with_background_texture(|texture| texture.size()),
			Some([4, 4])
		);

		set_preview_background_image(&ctx, None);
		assert_eq!(
			with_background_texture(|texture| texture.size()),
			Some([8, 8])
		);

		set_background_image_keyed(&ctx, None);
		assert!(!has_any_background_texture());
	}

	#[test]
	fn color_desaturation_preserves_alpha_and_reduces_chroma_to_grayscale_at_zero() {
		let vivid = Color32::from_rgba_unmultiplied(240, 60, 120, 200);
		assert_eq!(desaturate(vivid, 100), vivid);
		let gray = desaturate(vivid, 0);
		assert_eq!(gray.a(), 200);
		assert_eq!(gray.r(), gray.g());
		assert_eq!(gray.g(), gray.b());
		let mid = desaturate(vivid, 50);
		assert_eq!(mid.a(), 200);
		assert!(mid.r() < vivid.r() && mid.r() > gray.r());
		assert!(mid.g() > vivid.g() && mid.g() < gray.g());
	}

	#[test]
	fn os_reduced_motion_sync_overrides_manual_toggle_only_when_enabled() {
		let mut view = crate::MessagingUi {
			reduce_interface_motion: false,
			os_reduced_motion: Some(true),
			..Default::default()
		};
		view.appearance.sync_os_reduced_motion = false;
		assert!(!view.effective_reduced_motion());
		view.appearance.sync_os_reduced_motion = true;
		assert!(view.effective_reduced_motion());
		view.os_reduced_motion = Some(false);
		view.reduce_interface_motion = true;
		assert!(!view.effective_reduced_motion());
		view.os_reduced_motion = None;
		assert!(view.effective_reduced_motion());
	}

	#[test]
	fn palette_is_dark_reflects_dark_only_presets_even_under_light_mode() {
		assert!(!control_colors(false, Variant::Standard).is_dark());
		assert!(control_colors(true, Variant::Standard).is_dark());
		for variant in [
			Variant::Eclipse,
			Variant::Slate,
			Variant::Nightfall,
			Variant::Ember,
			Variant::Verdant,
			Variant::Afterglow,
		] {
			assert!(
				control_colors(false, variant).is_dark(),
				"{variant:?} must report is_dark() == true even when light mode is requested"
			);
			assert!(control_colors(true, variant).is_dark());
		}
	}

	#[test]
	fn search_input_clears_query_when_clear_button_clicked() {
		let ctx = egui::Context::default();
		apply(&ctx);
		let mut query = String::from("signal desk");
		let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 40.0));
		let pos = egui::pos2(area.right() - 20.0, area.center().y);
		let mut run = |events: Vec<egui::Event>| {
			let mut changed = false;
			ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(300.0, 80.0),
					)),
					focused: true,
					events,
					..Default::default()
				},
				|ui| {
					ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
						let resp = search_input(ui, "test-search", &mut query, "Search");
						changed = resp.changed();
					});
				},
			)
			.drop_without_applying_deltas();
			changed
		};
		let _ = run(vec![]);
		let _ = run(vec![
			egui::Event::PointerMoved(pos),
			egui::Event::PointerButton {
				pos,
				button: egui::PointerButton::Primary,
				pressed: true,
				modifiers: egui::Modifiers::NONE,
			},
		]);
		let changed = run(vec![
			egui::Event::PointerMoved(pos),
			egui::Event::PointerButton {
				pos,
				button: egui::PointerButton::Primary,
				pressed: false,
				modifiers: egui::Modifiers::NONE,
			},
		]);
		assert!(query.is_empty(), "clicking clear button must empty query");
		assert!(changed, "clearing search input must mark response changed");
	}

	#[test]
	fn inner_radius_respects_padding_and_micro_floor() {
		assert_eq!(inner_radius(12, 4), 8);
		assert_eq!(inner_radius(12, 6), 6);
		assert_eq!(inner_radius(10, 4), 6);
		assert_eq!(inner_radius(12, 10), RADIUS_MICRO);
		assert_eq!(inner_radius(4, 8), RADIUS_MICRO);
	}

	#[test]
	fn fallback_avatar_colors_meet_aa_contrast_with_white() {
		for seed in [
			"Alice", "Bob", "Carol", "Dave", "Eve", "Frank", "Grace", "Heidi",
		] {
			let bg = fallback_avatar_color(seed);
			assert!(
				contrast(Color32::WHITE, bg) >= 4.5,
				"{seed}: bg={bg:?} contrast={:.2}",
				contrast(Color32::WHITE, bg)
			);
		}
	}

	#[test]
	fn wave2_shared_primitives_render_statically_with_no_fade() {
		let ctx = egui::Context::default();
		apply(&ctx);
		let out = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(640.0, 480.0),
				)),
				focused: true,
				..Default::default()
			},
			|ui| {
				skeleton_rows(ui, 3, 44.0, true);
				let _ = numeric_cell(ui, 80.0, "1,024", palette(ui).text);
				let _ = list_row(
					ui,
					"sample-row",
					ROW_HEIGHT,
					false,
					|ui| {
						ui.label("Row");
					},
					|ui| compact_button(ui, "Open", ButtonKind::Neutral),
				);
				let _ = inline_confirm(ui, "Remove item?", "Remove", "Cancel", true);
				let _ = choice_chip(ui, true, "Balanced");
				ui.label(eyebrow(ui, "Field label", palette(ui).muted));
			},
		);
		let mut texts = Vec::new();
		for shape in &out.shapes {
			crate::test_ui::logical_text(&shape.shape, &mut texts);
		}
		assert!(
			texts.iter().any(|(text, _)| text == "Field label"),
			"eyebrow must stay sentence-case"
		);
		out.drop_without_applying_deltas();
	}

	#[test]
	fn scrollbars_use_foreground_color_and_minimal_track() {
		let ctx = egui::Context::default();
		apply(&ctx);
		for theme in [egui::Theme::Dark, egui::Theme::Light] {
			let scroll = ctx.style_of(theme).spacing.scroll;
			assert!(scroll.foreground_color);
			assert_eq!(scroll.bar_width, 6.0);
			assert_eq!(scroll.floating_width, 4.0);
			assert_eq!(scroll.handle_min_length, 32.0);
			assert_eq!(scroll.dormant_background_opacity, 0.0);
			assert_eq!(scroll.active_background_opacity, 0.0);
			assert_eq!(scroll.active_handle_opacity, 0.48);
		}
	}

	#[test]
	fn inline_confirm_aligns_text_with_buttons_and_narrow_primitives_stay_bounded() {
		let ctx = egui::Context::default();
		apply(&ctx);
		for width in [440.0_f32, 460.0_f32, 600.0_f32] {
			let out = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(width, 200.0),
					)),
					focused: true,
					..Default::default()
				},
				|ui| {
					ui.scope_builder(
						egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(width, 200.0),
						)),
						|ui| {
							let _ = inline_confirm(ui, "Remove item?", "Remove", "Cancel", true);
						},
					);
				},
			);
			let mut texts = Vec::new();
			for shape in &out.shapes {
				crate::test_ui::logical_text(&shape.shape, &mut texts);
			}
			let msg = texts
				.iter()
				.find(|(text, _)| text == "Remove item?")
				.unwrap()
				.1;
			let cancel = texts.iter().find(|(text, _)| text == "Cancel").unwrap().1;
			let confirm = texts.iter().find(|(text, _)| text == "Remove").unwrap().1;
			if width >= 460.0 {
				assert!(
					(msg.center().y - cancel.center().y).abs() <= 2.5,
					"width={width}: msg={msg:?} cancel={cancel:?}"
				);
				assert!(
					msg.right() <= cancel.left() + 0.5,
					"width={width}: msg={msg:?} overlaps cancel={cancel:?}"
				);
				assert!(
					cancel.right() <= confirm.left() + 0.5,
					"width={width}: cancel={cancel:?} overlaps confirm={confirm:?}"
				);
			} else {
				assert!(
					msg.bottom() <= cancel.top() + 0.5,
					"width={width}: stacked msg={msg:?} should sit above cancel={cancel:?}"
				);
			}
			out.drop_without_applying_deltas();
		}

		// Tiny containers and negative numeric_cell widths must stay bounded without panicking.
		let out = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(72.0, 200.0),
				)),
				..Default::default()
			},
			|ui| {
				ui.scope_builder(
					egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(64.0, 200.0),
					)),
					|ui| {
						skeleton_rows(ui, 2, 44.0, true);
						let _ = numeric_cell(ui, -10.0, "42", palette(ui).text);
						let avail = ui.available_width();
						let chip = choice_chip(ui, false, "A very long preset option label");
						assert!(
							chip.rect.width() <= 64.5,
							"avail={avail} chip.rect={:?}",
							chip.rect
						);
						let mut on = true;
						let _ = switch(ui, "A narrow switch label", Some("Detail"), &mut on);
					},
				);
			},
		);
		for shape in &out.shapes {
			if let egui::Shape::Rect(r) = &shape.shape {
				assert!(
					r.rect.right() <= 64.5,
					"primitive rect overflowed 64px container: {:?}",
					r.rect
				);
			}
		}
		out.drop_without_applying_deltas();
	}

	#[test]
	fn search_input_separates_icon_from_text_and_keeps_bounds_on_focus() {
		let ctx = egui::Context::default();
		apply(&ctx);
		let id = egui::Id::unique("search-spacing-test");
		let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 120.0));
		let render = |focused: bool| {
			let mut query = String::new();
			let mut edit_rect = egui::Rect::NOTHING;
			let mut outer_rect = egui::Rect::NOTHING;
			let out = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(area),
					focused: true,
					..Default::default()
				},
				|ui| {
					if focused {
						ui.memory_mut(|m| m.request_focus(id));
					}
					ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
						let before = ui.cursor().top();
						edit_rect = search_input_with_id(ui, id, &mut query, "Search").rect;
						outer_rect = egui::Rect::from_min_max(
							egui::pos2(area.left(), before),
							egui::pos2(area.right(), ui.min_rect().bottom()),
						);
					});
				},
			);
			let icon_right = out
				.shapes
				.iter()
				.filter_map(|s| {
					matches!(s.shape, egui::Shape::Mesh(_))
						.then(|| s.shape.visual_bounding_rect())
						.filter(|rect| rect.width() <= 20.0)
						.map(|rect| rect.right())
				})
				.next()
				.expect("Icon::Search mesh is painted");
			// Logical 15px icon ends at frame.left + 10 (inner_margin) + 15 = 25.0.
			let logical_icon_right = area.left() + 10.0 + 15.0;
			assert!(
				edit_rect.left() - icon_right >= 6.0,
				"focused={focused}: TextEdit left ({}) must be >= 6px clear of Icon::Search mesh right ({icon_right})",
				edit_rect.left()
			);
			assert!(
				edit_rect.left() - logical_icon_right >= 8.0,
				"focused={focused}: TextEdit left ({}) must be >= 8px clear of logical icon right ({logical_icon_right})",
				edit_rect.left()
			);
			out.drop_without_applying_deltas();
			outer_rect
		};
		let unfocused_rect = render(false);
		let focused_rect = render(true);
		assert!(
			(unfocused_rect.width() - focused_rect.width()).abs() < 0.01
				&& (unfocused_rect.height() - focused_rect.height()).abs() < 0.01,
			"focus border must not shift search_input bounds: {unfocused_rect:?} vs {focused_rect:?}"
		);
	}

	#[test]
	fn input_width_preserves_requested_width() {
		let ctx = egui::Context::default();
		apply(&ctx);
		let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(480.0, 120.0));
		let mut value = String::new();
		let mut width = 0.0;
		let out = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(area),
				..Default::default()
			},
			|ui| {
				ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
					let resp = input_width(ui, egui::TextEdit::singleline(&mut value), 160.0);
					width = resp.rect.width();
				});
			},
		);
		out.drop_without_applying_deltas();
		assert!(
			(width - 160.0).abs() <= 1.0,
			"expected input_width(160) to stay at requested width 160.0, got {width}"
		);
	}

	#[test]
	fn status_pill_meets_aa_contrast_across_all_variants() {
		for dark in [true, false] {
			for variant in Variant::ALL {
				let colors = builtin_colors(dark, variant);
				for tone in [
					StatusTone::Neutral,
					StatusTone::Accent,
					StatusTone::Success,
					StatusTone::Warning,
					StatusTone::Danger,
				] {
					let (fill, _, fg) = status_pill_colors(colors, tone);
					let ratio = contrast(fg, fill);
					assert!(
						ratio >= 4.5,
						"dark={dark} variant={variant:?} tone={tone:?}: contrast={ratio:.2} (fg={fg:?} fill={fill:?})"
					);
				}
			}
		}
	}
}
