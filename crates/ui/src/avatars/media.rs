use super::{Animation, Avatars, GifFrames, REQUESTS, RETRY, paint_texture};
use egui::{Color32, ColorImage, TextureHandle};
use std::{
	collections::HashMap,
	fmt,
	sync::Arc,
	time::{Duration, Instant},
};

/// Powers of two up to 256, then about sqrt(2) apart, so a texture is minified by at most ~1.41x.
/// egui-wgpu textures have no mip chain, and larger ratios alias.
const LADDER: [u32; 12] = [
	32, 64, 128, 256, 368, 512, 720, 1024, 1440, 2048, 2880, 4096,
];
pub(crate) const MEDIA_MAX_WIDTH: f32 = 550.0;
pub(crate) const MEDIA_MAX_HEIGHT: f32 = 350.0;
const MAX_SOURCE: usize = 2048;
pub const MAX_FRAMES: usize = 240;
/// Matches the worker's `ANIMATION_CANVAS` limit so animated renditions never fail decode in a loop.
const ANIMATION_MAX_EDGE: u32 = 2048;
const SIZING: [&str; 7] = [
	"width", "height", "size", "format", "quality", "animated", "fit",
];
const INLINE_STILL_BYTES: usize = 96 * 1024 * 1024;
const INLINE_STILLS: usize = 384;
const INLINE_FRAME_BYTES: usize = 96 * 1024 * 1024;
const INLINE_ANIMATIONS: usize = 96;
const VIEWER_BYTES: usize = 128 * 1024 * 1024;
const SLOTS: usize = 2048;
const CANONICAL: usize = 4096;
const HELD: usize = 4;
const ATTEMPTS: usize = 8;
const FADE: Duration = Duration::from_millis(150);
const DIM: f32 = 48.0;
// Keep recent scroll-back cheap without retaining a day's inline image textures.
const IDLE_TEXTURES: Duration = Duration::from_secs(180);
const PENDING_TIMEOUT: Duration = Duration::from_secs(30);

/// Returns true when a signed Discord CDN attachment URL carries an `ex` hex expiry timestamp
/// that is already in the past, so cached SQLite messages wait for live history to refresh it.
pub(super) fn is_expired_discord_signed_url(url: &str, now_unix: u64) -> bool {
	let Some(rest) = url.strip_prefix("https://") else {
		return false;
	};
	let host = rest.split('/').next().unwrap_or("");
	if !host.eq_ignore_ascii_case("cdn.discordapp.com")
		&& !host.eq_ignore_ascii_case("media.discordapp.net")
	{
		return false;
	}
	let before_frag = rest.split('#').next().unwrap_or(rest);
	let Some((_, query)) = before_frag.split_once('?') else {
		return false;
	};
	for pair in query.split('&') {
		if let Some((key, value)) = pair.split_once('=')
			&& key.eq_ignore_ascii_case("ex")
			&& let Ok(expiry) = u64::from_str_radix(value, 16)
		{
			// Ignore tiny synthetic test values (e.g. ex=1 / ex=abc); real Discord signed URLs
			// are Unix epoch timestamps well past 2021 (>= 0x6000_0000).
			return expiry >= 0x6000_0000 && expiry <= now_unix;
		}
	}
	false
}

fn media_retry_delay(count: u8) -> Option<Duration> {
	match count {
		0 | 1 => Some(RETRY),
		2 => Some(RETRY * 3),
		3 => Some(RETRY * 12),
		_ => None,
	}
}

/// Scale `width`×`height` so the longer side is at most `edge`, never upscaling.
pub fn fit_edge(width: u32, height: u32, edge: u32) -> (u32, u32) {
	let longest = u64::from(width.max(height)).max(u64::from(edge));
	(
		(u64::from(width) * u64::from(edge) / longest).max(1) as u32,
		(u64::from(height) * u64::from(edge) / longest).max(1) as u32,
	)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Edge(u32);

impl Edge {
	pub fn for_target(needed_px: f32, native_longest: Option<u32>) -> Self {
		let rung = LADDER
			.into_iter()
			.find(|rung| *rung as f32 >= needed_px)
			.unwrap_or(LADDER[LADDER.len() - 1]);
		Self(native_longest.map_or(rung, |native| rung.min(native.max(1))))
	}
	pub fn get(self) -> u32 {
		self.0
	}
}

/// What the proxy is asked for. `Exact` keeps metadata aspect; `Longest` when it has no size.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Size {
	Exact { width: u32, height: u32 },
	Longest(Edge),
}

impl Size {
	pub fn new(edge: Edge, native: Option<[u32; 2]>) -> Self {
		match native {
			Some([width, height]) => {
				let (width, height) = fit_edge(width, height, edge.0);
				Self::Exact { width, height }
			}
			None => Self::Longest(edge),
		}
	}
	pub fn longest(self) -> u32 {
		match self {
			Self::Exact { width, height } => width.max(height),
			Self::Longest(edge) => edge.0,
		}
	}
	pub fn capped(self, max_edge: u32) -> Self {
		let max_edge = max_edge.max(1);
		match self {
			Self::Exact { width, height } if width.max(height) > max_edge => {
				let (width, height) = fit_edge(width, height, max_edge);
				Self::Exact { width, height }
			}
			Self::Exact { .. } => self,
			Self::Longest(edge) => Self::Longest(Edge(edge.0.min(max_edge))),
		}
	}
	fn parse(text: &str) -> Option<Self> {
		let side = |text: &str| {
			text.parse::<u32>()
				.ok()
				.filter(|side| (1..=LADDER[LADDER.len() - 1]).contains(side))
		};
		match text.strip_prefix('e') {
			Some(edge) => Some(Self::Longest(Edge(side(edge)?))),
			None => {
				let (width, height) = text.split_once('x')?;
				Some(Self::Exact {
					width: side(width)?,
					height: side(height)?,
				})
			}
		}
	}
}

impl fmt::Display for Size {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Exact { width, height } => write!(f, "{width}x{height}"),
			Self::Longest(edge) => write!(f, "e{}", edge.0),
		}
	}
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Motion {
	Still,
	Animated,
}

/// Which working set pays for the pixels and which worker queue fetches them first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Lane {
	Inline,
	Viewer,
}

impl Lane {
	/// Decoded frame budget for one animation in this lane.
	pub const fn frame_bytes(self) -> usize {
		match self {
			Self::Inline => 40 * 1024 * 1024,
			Self::Viewer => 96 * 1024 * 1024,
		}
	}
}

/// Canonical identity of one picture: signatures kept in order, sizing and format removed.
/// Host and path trust stays in the desktop worker.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Source(Arc<str>);

fn matches_sizing_key(raw_key: &str) -> bool {
	let mut buf = [0u8; 16];
	let mut len = 0usize;
	let bytes = raw_key.as_bytes();
	let mut i = 0;
	while i < bytes.len() {
		let b = if bytes[i] == b'%' && i + 2 < bytes.len() {
			let Some(hi) = (bytes[i + 1] as char).to_digit(16) else {
				return false;
			};
			let Some(lo) = (bytes[i + 2] as char).to_digit(16) else {
				return false;
			};
			i += 3;
			((hi << 4) | lo) as u8
		} else {
			let b = bytes[i];
			i += 1;
			b
		};
		if len == buf.len() {
			return false;
		}
		buf[len] = b;
		len += 1;
	}
	let Ok(decoded) = std::str::from_utf8(&buf[..len]) else {
		return false;
	};
	SIZING
		.iter()
		.any(|sizing| sizing.eq_ignore_ascii_case(decoded))
}

impl Source {
	fn canonical(raw: &str) -> Option<Self> {
		if raw.len() > MAX_SOURCE {
			return None;
		}
		if model::valid_gif_url(raw) || model::valid_gif_preview(raw) {
			return Some(Self(raw.into()));
		}
		// Preserve fragments verbatim so the download worker can enforce its trust policy.
		let (before_frag, frag) = match raw.split_once('#') {
			Some((before, frag)) => (before, Some(frag)),
			None => (raw, None),
		};
		let Some((base, query)) = before_frag.split_once('?') else {
			return Some(Self(raw.into()));
		};
		// Filter sizing keys verbatim so signed query percent-encoding and `+` are never mutated.
		let mut kept = String::new();
		for pair in query.split('&') {
			if pair.is_empty() {
				continue;
			}
			let key = pair.split_once('=').map_or(pair, |(key, _)| key);
			if matches_sizing_key(key) {
				continue;
			}
			if !kept.is_empty() {
				kept.push('&');
			}
			kept.push_str(pair);
		}
		let mut text = if kept.is_empty() {
			base.to_owned()
		} else {
			format!("{base}?{kept}")
		};
		if let Some(frag) = frag {
			text.push('#');
			text.push_str(frag);
		}
		(text.len() <= MAX_SOURCE).then(|| Self(text.into()))
	}
	pub fn as_str(&self) -> &str {
		&self.0
	}
}

/// One requested picture. The only producer and parser of `media:` keys.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Rendition {
	pub source: Source,
	pub motion: Motion,
	pub size: Size,
	pub lane: Lane,
}

impl Rendition {
	pub fn key(&self) -> String {
		let lane = match self.lane {
			Lane::Inline => 'i',
			Lane::Viewer => 'v',
		};
		let motion = match self.motion {
			Motion::Still => 's',
			Motion::Animated => 'a',
		};
		format!(
			"media:{lane}{motion}:{}:{}",
			self.size,
			self.source.as_str()
		)
	}
	/// Re-canonicalizes the source, so a key built elsewhere cannot smuggle sizing params.
	pub fn parse(key: &str) -> Option<Self> {
		let (class, rest) = key.strip_prefix("media:")?.split_once(':')?;
		let (size, source) = rest.split_once(':')?;
		let (lane, motion) = match class.as_bytes() {
			[lane, motion] => (*lane, *motion),
			_ => return None,
		};
		Some(Self {
			lane: match lane {
				b'i' => Lane::Inline,
				b'v' => Lane::Viewer,
				_ => return None,
			},
			motion: match motion {
				b's' => Motion::Still,
				b'a' => Motion::Animated,
				_ => return None,
			},
			size: Size::parse(size)?,
			source: Source::canonical(source)?,
		})
	}
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Surface {
	Inline,
	Banner,
	Viewer,
	/// A covering picker tile; its caller paints the loading and failed placeholders.
	Tile,
	/// A circular embed author or footer icon; collapses cleanly when unavailable.
	Icon,
}

impl Surface {
	fn lane(self) -> Lane {
		match self {
			Self::Viewer => Lane::Viewer,
			Self::Inline | Self::Banner | Self::Tile | Self::Icon => Lane::Inline,
		}
	}
	fn point_limit(self) -> f32 {
		match self {
			Self::Viewer => 4096.0,
			Self::Icon => 64.0,
			Self::Inline | Self::Banner | Self::Tile => MEDIA_MAX_WIDTH,
		}
	}
	fn allows_upscale(self) -> bool {
		matches!(self, Self::Viewer)
	}
	fn covers(self) -> bool {
		matches!(self, Self::Banner | Self::Tile | Self::Icon)
	}
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Quality {
	Placeholder { failed: bool },
	Upgrading,
	Degraded,
	Full,
}

enum StandIn {
	ThumbHash,
	Label,
}

pub(crate) struct Shown {
	pub response: egui::Response,
	pub quality: Quality,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Learned {
	#[default]
	Unknown,
	Still,
	/// A gifv clip the platform decoder cannot play; the embed falls back to its GIF or poster.
	Unplayable,
}

#[derive(Clone, Copy)]
enum Attempt {
	Pending {
		started: Instant,
		prior_failures: u8,
	},
	Failed {
		at: Instant,
		count: u8,
	},
	Rejected,
}

enum Pixels {
	Still(TextureHandle),
	Playing {
		still: TextureHandle,
		animation: Animation,
	},
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pool {
	Stills,
	Frames,
	Viewer,
}

impl Pool {
	fn limits(self) -> (usize, usize) {
		match self {
			Self::Stills => (INLINE_STILL_BYTES, INLINE_STILLS),
			Self::Frames => (INLINE_FRAME_BYTES, INLINE_ANIMATIONS),
			Self::Viewer => (VIEWER_BYTES, usize::MAX),
		}
	}
}

struct Held {
	motion: Motion,
	size: Size,
	lane: Lane,
	pixels: Pixels,
	arrived: Instant,
	painted: Instant,
	used: u64,
	painted_pass: u64,
	frame_pass: u64,
}

impl Held {
	fn playing(&self) -> bool {
		matches!(self.pixels, Pixels::Playing { .. })
	}
	fn bytes(&self) -> usize {
		match &self.pixels {
			Pixels::Still(still) => still.byte_size(),
			Pixels::Playing { still, animation } => still.byte_size() + animation.bytes,
		}
	}
	fn pool(&self) -> Pool {
		match (self.lane, &self.pixels) {
			(Lane::Viewer, _) => Pool::Viewer,
			(Lane::Inline, Pixels::Still(_)) => Pool::Stills,
			(Lane::Inline, Pixels::Playing { .. }) => Pool::Frames,
		}
	}
}

#[derive(Default)]
struct Slot {
	held: Vec<Held>,
	attempts: Vec<(Motion, Size, Attempt)>,
	learned: Learned,
	learned_dimensions: Option<[u32; 2]>,
	used: u64,
}

impl Slot {
	fn index(&self, motion: Motion, size: Size) -> Option<usize> {
		self.held
			.iter()
			.position(|held| held.motion == motion && held.size == size)
	}
	fn attempt(&self, motion: Motion, size: Size) -> Option<Attempt> {
		self.attempts
			.iter()
			.find(|(m, s, _)| *m == motion && *s == size)
			.map(|(_, _, attempt)| *attempt)
	}
	fn pending(&self, motion: Motion, size: Size) -> bool {
		matches!(self.attempt(motion, size), Some(Attempt::Pending { .. }))
	}
	fn pending_failures(&self, motion: Motion, size: Size) -> Option<u8> {
		match self.attempt(motion, size) {
			Some(Attempt::Pending { prior_failures, .. }) => Some(prior_failures),
			_ => None,
		}
	}
	#[cfg(any(test, feature = "demo"))]
	fn record_pending(&mut self, motion: Motion, size: Size) {
		self.record_pending_at(motion, size, Instant::now());
	}
	fn record_pending_at(&mut self, motion: Motion, size: Size, now: Instant) {
		let prior_failures = match self.attempt(motion, size) {
			Some(Attempt::Failed { count, .. }) => count,
			Some(Attempt::Pending { prior_failures, .. }) => prior_failures,
			_ => 0,
		};
		self.record(
			motion,
			size,
			Attempt::Pending {
				started: now,
				prior_failures,
			},
		);
	}
	fn record(&mut self, motion: Motion, size: Size, attempt: Attempt) {
		if let Some(entry) = self
			.attempts
			.iter_mut()
			.find(|(m, s, _)| *m == motion && *s == size)
		{
			entry.2 = attempt;
			return;
		}
		if self.attempts.len() >= ATTEMPTS {
			// A dropped pending entry would discard its result on arrival; drop settled ones first.
			let oldest = self
				.attempts
				.iter()
				.position(|(.., attempt)| !matches!(attempt, Attempt::Pending { .. }))
				.unwrap_or(0);
			self.attempts.remove(oldest);
		}
		self.attempts.push((motion, size, attempt));
	}
	fn forget(&mut self, motion: Motion, size: Size) {
		self.attempts.retain(|(m, s, _)| *m != motion || *s != size);
	}
	fn record_dimensions(&mut self, size: [u32; 2]) {
		let area = u64::from(size[0]) * u64::from(size[1]);
		if area == 0 {
			return;
		}
		let replace = self
			.learned_dimensions
			.is_none_or(|[w, h]| area >= u64::from(w) * u64::from(h));
		if replace {
			self.learned_dimensions = Some(size);
		}
	}
	fn carried_start(&self, size: Size, now: Instant) -> Instant {
		self.held
			.iter()
			.filter(|held| held.size != size)
			.filter_map(|held| match &held.pixels {
				Pixels::Playing { animation, .. } => Some((held.size.longest(), animation.started)),
				Pixels::Still(_) => None,
			})
			.max_by_key(|(longest, _)| *longest)
			.map_or(now, |(_, started)| started)
	}
}

struct Choice {
	base: Option<usize>,
	fade: Option<(usize, f32)>,
	quality: Quality,
	request: bool,
}

fn choose(slot: &Slot, motion: Motion, size: Size, now: Instant, fade_secs: f32) -> Choice {
	let wanted = size.longest();
	let candidates = || {
		slot.held
			.iter()
			.enumerate()
			.filter(move |(_, held)| held.motion == motion)
	};
	let moving = motion == Motion::Animated && candidates().any(|(_, held)| held.playing());
	let ranked = || candidates().filter(move |(_, held)| !moving || held.playing());
	let longest = |(_, held): &(usize, &Held)| held.size.longest();
	let sharp = ranked()
		.filter(|(_, held)| held.size.longest() >= wanted)
		.min_by_key(longest);
	if let Some((index, held)) = sharp.filter(|(_, held)| motion == Motion::Still || held.playing())
	{
		let below = ranked()
			.filter(|(_, other)| other.size.longest() < held.size.longest())
			.max_by_key(longest)
			.map(|(index, _)| index);
		let fade = (fade_secs > 0.0)
			.then(|| {
				let progress =
					now.saturating_duration_since(held.arrived).as_secs_f32() / fade_secs;
				below.filter(|_| progress < 1.0).map(|b| (b, progress))
			})
			.flatten();
		return match fade {
			Some((below, progress)) => Choice {
				base: Some(below),
				fade: Some((index, progress)),
				quality: Quality::Full,
				request: false,
			},
			None => Choice {
				base: Some(index),
				fade: None,
				quality: Quality::Full,
				request: false,
			},
		};
	}
	let shown = sharp
		.or_else(|| ranked().max_by_key(longest))
		.map(|(index, _)| index);
	let (failed, request) = match slot.attempt(motion, size) {
		Some(Attempt::Pending { started, .. }) => (
			false,
			now.saturating_duration_since(started) >= PENDING_TIMEOUT,
		),
		Some(Attempt::Rejected) => (true, false),
		Some(Attempt::Failed { at, count }) => match media_retry_delay(count) {
			Some(delay) if now.saturating_duration_since(at) < delay => (true, false),
			None => (true, false),
			Some(_) => (false, true),
		},
		None => (false, true),
	};
	Choice {
		base: shown,
		fade: None,
		quality: match (shown, failed) {
			(Some(_), false) => Quality::Upgrading,
			(Some(_), true) => Quality::Degraded,
			(None, failed) => Quality::Placeholder { failed },
		},
		request,
	}
}

#[derive(Default)]
pub(crate) struct MediaLibrary {
	slots: HashMap<Source, Slot>,
	canonical: HashMap<Box<str>, Option<Source>>,
	clock: u64,
	swept_pass: u64,
	frame_pass: u64,
	last_frame_pass: u64,
	viewer_painted: bool,
	has_viewer_held: bool,
}

impl MediaLibrary {
	fn source(&mut self, raw: &str) -> Option<Source> {
		if let Some(source) = self.canonical.get(raw) {
			return source.clone();
		}
		if self.canonical.len() >= CANONICAL {
			self.canonical.clear();
		}
		let source = Source::canonical(raw);
		self.canonical.insert(raw.into(), source.clone());
		source
	}

	fn slot(&mut self, source: &Source) -> &mut Slot {
		if !self.slots.contains_key(source)
			&& self.slots.len() >= SLOTS
			&& let Some(oldest) = self
				.slots
				.iter()
				.min_by_key(|(_, slot)| slot.used)
				.map(|(source, _)| source.clone())
		{
			self.slots.remove(&oldest);
		}
		self.clock += 1;
		let slot = self.slots.entry(source.clone()).or_default();
		slot.used = self.clock;
		slot
	}

	#[cfg(test)]
	fn want(
		&mut self,
		source: &Source,
		may_animate: bool,
		size: Size,
		lane: Lane,
		now: Instant,
	) -> (Rendition, Choice) {
		self.want_with_fade(source, may_animate, size, lane, now, FADE.as_secs_f32())
	}

	fn want_with_fade(
		&mut self,
		source: &Source,
		may_animate: bool,
		size: Size,
		lane: Lane,
		now: Instant,
		fade_secs: f32,
	) -> (Rendition, Choice) {
		let slot = self.slot(source);
		// Clamp animated requests to the worker's animation canvas so >2048 px WebP/GIF
		// images never enter an endless decode-rejection loop on HiDPI or in the lightbox.
		let animated_size = size.capped(ANIMATION_MAX_EDGE);
		// Temporary failures show a still during backoff, then retry this rendition.
		let animation_failed = match slot.attempt(Motion::Animated, animated_size) {
			Some(Attempt::Rejected) => true,
			Some(Attempt::Failed { at, count }) => media_retry_delay(count)
				.is_none_or(|delay| now.saturating_duration_since(at) < delay),
			_ => false,
		};
		let motion = if may_animate && slot.learned == Learned::Unknown && !animation_failed {
			Motion::Animated
		} else {
			Motion::Still
		};
		let target_size = if motion == Motion::Animated {
			animated_size
		} else {
			size
		};
		let mut choice = choose(slot, motion, target_size, now, fade_secs);
		if motion == Motion::Animated && choice.base.is_none() {
			choice.base = choose(slot, Motion::Still, target_size, now, fade_secs).base;
			if choice.base.is_some() {
				choice.quality = Quality::Upgrading;
			}
		}
		(
			Rendition {
				source: source.clone(),
				motion,
				size: target_size,
				lane,
			},
			choice,
		)
	}

	fn texture(
		&mut self,
		source: &Source,
		index: usize,
		ctx: &egui::Context,
		playing: bool,
		pass: u64,
	) -> Option<TextureHandle> {
		self.clock += 1;
		let frame_pass = self.frame_pass.max(1);
		let held = self.slots.get_mut(source)?.held.get_mut(index)?;
		held.used = self.clock;
		held.painted = Instant::now();
		held.painted_pass = pass;
		held.frame_pass = frame_pass;
		// Borrowing viewer pixels for a thumbnail must not move them out of the viewer budget.
		Some(match &mut held.pixels {
			Pixels::Still(still) => still.clone(),
			Pixels::Playing { still, animation } => playing
				.then(|| animation.advance(ctx))
				.flatten()
				.unwrap_or_else(|| still.clone()),
		})
	}

	pub(super) fn set_animation(&mut self, enabled: bool) {
		for slot in self.slots.values_mut() {
			slot.learned = Learned::Unknown;
			slot.attempts
				.retain(|(.., attempt)| !matches!(attempt, Attempt::Rejected));
			if !enabled {
				slot.held.retain(|held| held.motion == Motion::Still);
				slot.attempts
					.retain(|(motion, ..)| *motion == Motion::Still);
			}
		}
	}

	pub(super) fn accept_still(
		&mut self,
		ctx: &egui::Context,
		rendition: Rendition,
		image: Option<ColorImage>,
		failure: super::LoadFailure,
	) -> bool {
		let Rendition {
			source,
			motion,
			size,
			lane,
		} = rendition;
		let Some(slot) = self.slots.get_mut(&source) else {
			return false;
		};
		let Some(prior_failures) = slot.pending_failures(motion, size) else {
			return false;
		};
		let limit = size.longest() as usize;
		let Some(image) = image.filter(|image| {
			image.size[0] > 0
				&& image.size[1] > 0
				&& image.size[0] <= limit
				&& image.size[1] <= limit
				&& image.pixels.len() == image.size[0] * image.size[1]
		}) else {
			if failure == super::LoadFailure::Permanent && is_motion_video(source.as_str()) {
				if motion == Motion::Animated {
					// Retrying cannot help a clip this decoder rejects, and it is not cached on disk.
					slot.learned = Learned::Unplayable;
					slot.forget(motion, size);
				} else {
					// A rejected clip still must not download and start a decoder on every backoff.
					slot.record(motion, size, Attempt::Rejected);
				}
			} else {
				slot.record(
					motion,
					size,
					Attempt::Failed {
						at: Instant::now(),
						count: prior_failures.saturating_add(1),
					},
				);
			}
			return true;
		};
		slot.record_dimensions([image.size[0] as u32, image.size[1] as u32]);
		if motion == Motion::Still {
			slot.forget(motion, size);
		}
		let texture = ctx.load_texture("service-image", image, egui::TextureOptions::LINEAR);
		self.clock += 1;
		let used = self.clock;
		let pool = match slot.index(motion, size) {
			Some(index) => {
				let held = &mut slot.held[index];
				if lane == Lane::Inline {
					held.lane = Lane::Inline;
				}
				match &mut held.pixels {
					Pixels::Still(still) | Pixels::Playing { still, .. } => *still = texture,
				}
				held.used = used;
				held.painted = Instant::now();
				held.pool()
			}
			None => {
				if slot.held.len() >= HELD
					&& let Some(oldest) = slot
						.held
						.iter()
						.enumerate()
						.min_by_key(|(_, held)| held.used)
						.map(|(index, _)| index)
				{
					slot.held.remove(oldest);
				}
				let held = Held {
					motion,
					size,
					lane,
					pixels: Pixels::Still(texture),
					arrived: Instant::now(),
					painted: Instant::now(),
					used,
					painted_pass: self.swept_pass,
					frame_pass: 0,
				};
				let pool = held.pool();
				slot.held.push(held);
				pool
			}
		};
		if lane == Lane::Viewer {
			self.has_viewer_held = true;
		}
		self.evict(pool, (&source, motion, size));
		true
	}

	pub(super) fn accept_frames(&mut self, rendition: Rendition, frames: GifFrames) {
		let Rendition {
			source,
			motion,
			size,
			lane,
		} = rendition;
		let Some(slot) = self.slots.get_mut(&source) else {
			return;
		};
		if motion != Motion::Animated || !slot.pending(motion, size) {
			return;
		}
		slot.forget(motion, size);
		let Some(index) = slot.index(motion, size) else {
			return;
		};
		let video = is_motion_video(source.as_str());
		if frames.len() < 2 {
			// A clip that cannot play whole still shows its opening frame where nothing else can.
			slot.learned = if video {
				Learned::Unplayable
			} else {
				Learned::Still
			};
			if slot.index(Motion::Still, size).is_some() {
				slot.held.remove(index);
			} else {
				slot.held[index].motion = Motion::Still;
			}
			return;
		}
		let now = Instant::now();
		let total: Duration = frames.iter().map(|(delay, _)| *delay).sum();
		let frame_bytes = || frames.iter().map(|(_, image)| image.pixels.len() * 4);
		let bytes = frame_bytes().sum::<usize>() + frame_bytes().max().unwrap_or(0);
		let limit = size.longest() as usize;
		if total.is_zero()
			|| frames.len() > MAX_FRAMES
			|| bytes > lane.frame_bytes()
			|| frames.iter().any(|(delay, image)| {
				*delay < Duration::from_millis(20) || image.size[0] > limit || image.size[1] > limit
			}) {
			// The decoder applies the same budget, so a retry would be rejected again.
			slot.held.remove(index);
			slot.learned = if video {
				Learned::Unplayable
			} else {
				Learned::Still
			};
			return;
		}
		let started = slot.carried_start(size, now);
		let held = &mut slot.held[index];
		if lane == Lane::Inline {
			held.lane = Lane::Inline;
		}
		let still = match &held.pixels {
			Pixels::Still(still) | Pixels::Playing { still, .. } => still.clone(),
		};
		held.pixels = Pixels::Playing {
			still,
			animation: Animation {
				frames,
				texture: None,
				total,
				started,
				played: now,
				next_upload: now,
				frame: usize::MAX,
				bytes,
			},
		};
		held.arrived = now;
		let pool = held.pool();
		self.evict(pool, (&source, motion, size));
	}

	fn evict(&mut self, pool: Pool, keep: (&Source, Motion, Size)) {
		let (byte_limit, count_limit) = pool.limits();
		loop {
			let (mut bytes, mut count) = (0, 0);
			let mut oldest: Option<(u64, &Source, usize)> = None;
			for (source, slot) in &self.slots {
				for (index, held) in slot.held.iter().enumerate() {
					if held.pool() != pool {
						continue;
					}
					bytes += held.bytes();
					count += 1;
					let kept = source == keep.0 && held.motion == keep.1 && held.size == keep.2;
					if !kept && oldest.is_none_or(|(used, ..)| held.used < used) {
						oldest = Some((held.used, source, index));
					}
				}
			}
			if bytes <= byte_limit && count <= count_limit {
				return;
			}
			let Some((_, source, index)) = oldest else {
				return;
			};
			let source = source.clone();
			if let Some(slot) = self.slots.get_mut(&source) {
				slot.held.remove(index);
			}
		}
	}

	pub(super) fn cancel_pending(&mut self, rendition: &Rendition) {
		if let Some(slot) = self.slots.get_mut(&rendition.source)
			&& slot.pending(rendition.motion, rendition.size)
		{
			slot.forget(rendition.motion, rendition.size);
		}
	}

	/// Once per frame after painting: a closed viewer releases its full-size pixels at once.
	pub(super) fn end_frame(&mut self) {
		let pass = self.frame_pass.max(1);
		self.last_frame_pass = pass;
		self.frame_pass = pass.wrapping_add(1).max(1);
		if !std::mem::take(&mut self.viewer_painted) && self.has_viewer_held {
			for slot in self.slots.values_mut() {
				slot.held.retain(|held| held.lane == Lane::Inline);
			}
			self.has_viewer_held = false;
		}
	}

	/// Inline animations not played for `IDLE_FRAMES` (scrolled away, or shown in an unfocused
	/// window) fall back to their still, freeing the decoded frames and playback texture. The
	/// frames are requested again once the rendition can play. Entire inline renditions expire
	/// after a minute without painting, even when the still pool has not filled.
	pub(super) fn release_idle(&mut self, now: Instant) {
		self.slots.retain(|_, slot| {
			slot.held.retain_mut(|held| {
				if held.lane != Lane::Inline {
					return true;
				}
				if now.saturating_duration_since(held.painted) >= IDLE_TEXTURES {
					return false;
				}
				if let Pixels::Playing { still, animation } = &held.pixels
					&& now.saturating_duration_since(animation.played) >= super::IDLE_FRAMES
				{
					held.pixels = Pixels::Still(still.clone());
				}
				true
			});
			slot.attempts.retain(|(_, _, attempt)| match attempt {
				Attempt::Failed { at, count } => media_retry_delay(*count)
					.is_none_or(|delay| now.saturating_duration_since(*at) < delay + IDLE_TEXTURES),
				Attempt::Pending { started, .. } => {
					now.saturating_duration_since(*started) < PENDING_TIMEOUT + IDLE_TEXTURES
				}
				Attempt::Rejected => true,
			});
			!slot.held.is_empty()
				|| !slot.attempts.is_empty()
				|| !matches!(slot.learned, Learned::Unknown)
				|| slot.learned_dimensions.is_some()
		});
	}
	#[cfg(test)]
	pub(super) fn next_release(&self) -> Option<Instant> {
		self.slots
			.values()
			.flat_map(|slot| &slot.held)
			.filter(|held| held.lane == Lane::Inline)
			.map(|held| match &held.pixels {
				Pixels::Playing { animation, .. } => {
					(animation.played + super::IDLE_FRAMES).min(held.painted + IDLE_TEXTURES)
				}
				Pixels::Still(_) => held.painted + IDLE_TEXTURES,
			})
			.min()
	}

	/// Next idle wakeup that can actually reclaim memory: active animations (which release
	/// decoded frames after `IDLE_FRAMES` when unfocused) and off-screen/stale stills not
	/// painted on the latest pass. Visible static stills do not schedule 60 s no-op wakeups.
	pub(super) fn next_idle_wakeup(&self) -> Option<Instant> {
		let last = self.last_frame_pass;
		self.slots
			.values()
			.flat_map(|slot| &slot.held)
			.filter(|held| held.lane == Lane::Inline)
			.filter_map(|held| {
				let stale = last == 0 || held.frame_pass != last;
				match &held.pixels {
					Pixels::Playing { animation, .. } => {
						let anim = animation.played + super::IDLE_FRAMES;
						Some(if stale {
							anim.min(held.painted + IDLE_TEXTURES)
						} else {
							anim
						})
					}
					Pixels::Still(_) => stale.then(|| held.painted + IDLE_TEXTURES),
				}
			})
			.min()
	}

	/// False once this clip failed to decode, so a gifv embed can use its GIF or poster instead.
	pub(super) fn playable(&mut self, raw: &str) -> bool {
		self.source(raw).is_none_or(|source| {
			self.slots
				.get(&source)
				.is_none_or(|slot| slot.learned != Learned::Unplayable)
		})
	}

	fn sweep(&mut self, pass: u64) {
		if self.swept_pass == pass {
			return;
		}
		self.swept_pass = pass;
		for slot in self.slots.values_mut() {
			slot.held
				.retain(|held| held.lane == Lane::Inline || held.painted_pass + 1 >= pass);
		}
	}

	#[cfg(any(test, feature = "demo"))]
	fn accept_demo(&mut self, ctx: &egui::Context, rendition: &Rendition) {
		let (width, height) = match rendition.size {
			Size::Exact { width, height } => (width as usize, height as usize),
			Size::Longest(edge) => {
				let (width, height) = fit_edge(320, 180, edge.0);
				(width as usize, height as usize)
			}
		};
		let mut image = ColorImage::filled([width, height], Color32::from_rgb(40, 50, 70));
		for y in 0..height {
			for x in 0..width {
				let (u, v) = (x * 320 / width, y * 180 / height);
				image.pixels[y * width + x] = if u < 8 || v < 8 || u >= 312 || v >= 172 {
					Color32::WHITE
				} else if u % 40 < 4 || v % 40 < 4 {
					Color32::from_rgb(80, 180, 160)
				} else {
					Color32::from_rgb(40, 50, 70)
				};
			}
		}
		self.slot(&rendition.source)
			.record_pending(rendition.motion, rendition.size);
		self.accept_still(
			ctx,
			rendition.clone(),
			Some(image),
			super::LoadFailure::Permanent,
		);
	}
}

#[cfg(test)]
impl MediaLibrary {
	fn find(&self, rendition: &Rendition) -> Option<&Held> {
		let slot = self.slots.get(&rendition.source)?;
		slot.held.get(slot.index(rendition.motion, rendition.size)?)
	}
	pub(super) fn texture_id(&self, rendition: &Rendition) -> Option<egui::TextureId> {
		match &self.find(rendition)?.pixels {
			Pixels::Still(still) | Pixels::Playing { still, .. } => Some(still.id()),
		}
	}
	pub(super) fn animation(&mut self, rendition: &Rendition) -> Option<&mut Animation> {
		let slot = self.slots.get_mut(&rendition.source)?;
		let index = slot.index(rendition.motion, rendition.size)?;
		match &mut slot.held[index].pixels {
			Pixels::Playing { animation, .. } => Some(animation),
			Pixels::Still(_) => None,
		}
	}
	pub(super) fn bytes(&self) -> usize {
		self.slots
			.values()
			.flat_map(|slot| &slot.held)
			.map(Held::bytes)
			.sum()
	}
}

pub fn is_motion_video(url: &str) -> bool {
	let path = url.split(['?', '#']).next().unwrap_or(url);
	path.rsplit_once('.').is_some_and(|(_, extension)| {
		extension.eq_ignore_ascii_case("mp4")
			|| extension.eq_ignore_ascii_case("mov")
			|| extension.eq_ignore_ascii_case("m4v")
			|| extension.eq_ignore_ascii_case("webm")
	})
}

pub(super) fn is_admitted_motion_video_host(url: &str) -> bool {
	model::valid_gif_url(url)
		|| model::valid_gif_video_source(url)
		|| model::valid_discord_media_url(url)
}

fn pick(media: &model::EmbedMedia, animate: bool) -> Option<(&str, bool)> {
	fn path(url: &str) -> &str {
		url.split(['?', '#']).next().unwrap_or(url)
	}
	fn has_ext(url: &str, expected: &str) -> bool {
		path(url)
			.rsplit_once('.')
			.is_some_and(|(_, extension)| extension.eq_ignore_ascii_case(expected))
	}
	if animate
		&& let Some(video) = media
			.proxy_url
			.as_deref()
			.filter(|url| is_motion_video(url) && is_admitted_motion_video_host(url))
			.or_else(|| {
				media
					.url
					.as_deref()
					.filter(|url| is_motion_video(url) && is_admitted_motion_video_host(url))
			}) {
		return Some((video, true));
	}
	let original_gif = media.url.as_deref().filter(|url| {
		animate
			&& (model::valid_gif_url(url)
				|| url.starts_with("https://cdn.discordapp.com/")
				|| url.starts_with("https://media.discordapp.net/"))
			&& has_ext(url, "gif")
	});
	let raw = original_gif
		.or(media.proxy_url.as_deref())
		.or(media.url.as_deref())?;
	let may_animate =
		animate && (has_ext(raw, "gif") || has_ext(raw, "webp") || media.is_animated());
	Some((raw, may_animate))
}

#[cfg(test)]
mod retention_tests {
	use super::*;

	fn load(library: &mut MediaLibrary, ctx: &egui::Context, index: usize) -> Rendition {
		let source = library
			.source(&format!(
				"https://cdn.discordapp.com/attachments/1/{index}/photo.png"
			))
			.unwrap();
		let (rendition, _) = library.want(
			&source,
			false,
			Size::Exact {
				width: 512,
				height: 288,
			},
			Lane::Inline,
			Instant::now(),
		);
		library
			.slot(&source)
			.record_pending(rendition.motion, rendition.size);
		assert!(library.accept_still(
			ctx,
			rendition.clone(),
			Some(ColorImage::filled([512, 288], Color32::WHITE)),
			super::super::LoadFailure::Permanent,
		));
		rendition
	}

	#[test]
	fn a_gif_whose_animation_fails_falls_back_to_its_still() {
		let ctx = egui::Context::default();
		let mut library = MediaLibrary::default();
		let source = library
			.source("https://cdn.discordapp.com/attachments/1/2/large.gif?ex=1&is=2&hm=3")
			.unwrap();
		let size = Size::Exact {
			width: 435,
			height: 350,
		};
		let (animated, choice) = library.want(&source, true, size, Lane::Inline, Instant::now());
		assert_eq!(animated.motion, Motion::Animated);
		assert!(choice.request);
		library.slot(&source).record_pending(Motion::Animated, size);
		assert!(library.accept_still(&ctx, animated, None, super::super::LoadFailure::Transient,));
		let (still, choice) = library.want(&source, true, size, Lane::Inline, Instant::now());
		assert_eq!(still.motion, Motion::Still);
		assert!(choice.request, "The still is requested right away");
	}

	#[test]
	fn offscreen_still_expires_and_can_be_requested_again() {
		let ctx = egui::Context::default();
		let mut library = MediaLibrary::default();
		let rendition = load(&mut library, &ctx, 1);
		ctx.tex_manager().write().take_delta().clear();
		let painted = library.find(&rendition).unwrap().painted;
		assert_eq!(library.next_release(), Some(painted + IDLE_TEXTURES));
		library.release_idle(painted + IDLE_TEXTURES - Duration::from_millis(1));
		assert!(library.texture_id(&rendition).is_some());
		library.release_idle(painted + IDLE_TEXTURES);
		assert_eq!(library.bytes(), 0);
		assert!(library.next_release().is_none());
		let mut delta = ctx.tex_manager().write().take_delta();
		assert_eq!(delta.free.len(), 1);
		delta.clear();
		let (_, choice) = library.want(
			&rendition.source,
			false,
			rendition.size,
			Lane::Inline,
			Instant::now(),
		);
		assert!(choice.request);
		assert!(choice.base.is_none());
		load(&mut library, &ctx, 1);
		assert!(library.texture_id(&rendition).is_some());
	}

	#[test]
	fn painting_refreshes_the_still_deadline_and_viewer_is_exempt() {
		let ctx = egui::Context::default();
		let mut library = MediaLibrary::default();
		let visible = load(&mut library, &ctx, 1);
		let hidden = load(&mut library, &ctx, 2);
		let viewer = load(&mut library, &ctx, 3);
		let now = Instant::now();
		for slot in library.slots.values_mut() {
			for held in &mut slot.held {
				held.painted = now - IDLE_TEXTURES;
			}
		}
		library.slots.get_mut(&viewer.source).unwrap().held[0].lane = Lane::Viewer;
		library.has_viewer_held = true;
		drop(library.texture(&visible.source, 0, &ctx, false, 1));
		library.release_idle(Instant::now());
		assert!(library.texture_id(&visible).is_some());
		assert!(library.texture_id(&hidden).is_none());
		assert!(library.texture_id(&viewer).is_some());
		assert_eq!(
			library.next_release(),
			Some(library.find(&visible).unwrap().painted + IDLE_TEXTURES)
		);
		library.release_idle(Instant::now() + IDLE_TEXTURES);
		assert!(library.texture_id(&visible).is_none());
		assert!(library.texture_id(&viewer).is_some());
		assert!(library.next_release().is_none());
		library.end_frame();
		assert_eq!(
			library.bytes(),
			0,
			"Closed viewers still release immediately"
		);
	}

	#[test]
	#[ignore = "release retained-texture workload; no window, network or account"]
	fn still_memory_workload() {
		let ctx = egui::Context::default();
		let mut library = MediaLibrary::default();
		for index in 0..160 {
			load(&mut library, &ctx, index);
			// Consume uploads as a renderer would; pending upload pixels are a separate cost.
			ctx.tex_manager().write().take_delta().clear();
		}
		let peak = library.bytes();
		// Navigate to a text-only view, then advance the maintenance clock by a minute.
		library.release_idle(Instant::now() + Duration::from_secs(61));
		println!(
			"still memory workload: peak_bytes={peak} settled_bytes={}",
			library.bytes()
		);
	}

	#[test]
	fn animated_edge_clamps_to_2048_and_static_webp_upgrades_after_learning_still() {
		let ctx = egui::Context::default();
		let mut library = MediaLibrary::default();
		let source = library
			.source("https://cdn.discordapp.com/attachments/1/2/huge.webp?ex=1&is=2&hm=3")
			.unwrap();
		let size = Size::Exact {
			width: 4096,
			height: 2048,
		};
		let (want, choice) = library.want(&source, true, size, Lane::Viewer, Instant::now());
		assert_eq!(want.motion, Motion::Animated);
		assert_eq!(
			want.size,
			Size::Exact {
				width: 2048,
				height: 1024
			}
		);
		assert!(choice.request);
		library.slot(&source).record_pending(want.motion, want.size);
		assert!(library.accept_still(
			&ctx,
			want.clone(),
			Some(ColorImage::filled([2048, 1024], Color32::WHITE)),
			super::super::LoadFailure::Permanent,
		));
		library.accept_frames(want, Vec::new());
		// Learned Still now allows requesting full 4096x2048 in Viewer without looping.
		let (upgraded, choice) = library.want(&source, true, size, Lane::Viewer, Instant::now());
		assert_eq!(upgraded.motion, Motion::Still);
		assert_eq!(upgraded.size, size);
		assert!(choice.request);
	}

	#[test]
	fn media_retry_backoff_caps_at_three_retries_and_transient_video_failure_does_not_poison() {
		let ctx = egui::Context::default();
		let mut library = MediaLibrary::default();
		let source = library
			.source("https://cdn.discordapp.com/attachments/1/2/missing.png")
			.unwrap();
		let size = Size::Exact {
			width: 128,
			height: 128,
		};
		let mut now = Instant::now();
		for expected_wait in [RETRY, RETRY * 3, RETRY * 12] {
			let (want, choice) = library.want(&source, false, size, Lane::Inline, now);
			assert!(choice.request);
			library.slot(&source).record_pending(want.motion, want.size);
			assert!(library.accept_still(&ctx, want, None, super::super::LoadFailure::Transient,));
			let (_, during_backoff) = library.want(&source, false, size, Lane::Inline, now);
			assert!(!during_backoff.request);
			now = Instant::now() + expected_wait + Duration::from_secs(1);
		}
		// 4th attempt fails -> retries exhausted permanently.
		let (want, choice) = library.want(&source, false, size, Lane::Inline, now);
		assert!(choice.request);
		library.slot(&source).record_pending(want.motion, want.size);
		assert!(library.accept_still(&ctx, want, None, super::super::LoadFailure::Transient,));
		let (_, exhausted) = library.want(
			&source,
			false,
			size,
			Lane::Inline,
			Instant::now() + Duration::from_secs(3600),
		);
		assert!(!exhausted.request);
		assert_eq!(exhausted.quality, Quality::Placeholder { failed: true });

		// Transient failure on a gifv video must NOT mark it Learned::Unplayable.
		let clip = "https://images-ext-1.discordapp.net/external/abcdef0123456789/https/media.giphy.com/media/1/giphy.mp4";
		let clip_source = library.source(clip).unwrap();
		let (want, _) = library.want(&clip_source, true, size, Lane::Inline, Instant::now());
		library
			.slot(&clip_source)
			.record_pending(want.motion, want.size);
		assert!(library.accept_still(&ctx, want, None, super::super::LoadFailure::Transient,));
		assert!(library.playable(clip));
	}

	#[test]
	fn canonical_source_preserves_signed_query_encoding_and_strips_sizing() {
		let raw = "https://cdn.discordapp.com/attachments/1/2/pic.png?ex=67A0&sig=a%2Bb%2fc&flag&width=1024&%68eight=512&format=webp";
		let canonical = Source::canonical(raw).unwrap();
		assert_eq!(
			canonical.as_str(),
			"https://cdn.discordapp.com/attachments/1/2/pic.png?ex=67A0&sig=a%2Bb%2fc&flag"
		);
		let with_frag =
			"https://cdn.discordapp.com/attachments/1/2/pic.png?ex=67A0&width=100#section";
		assert_eq!(
			Source::canonical(with_frag).unwrap().as_str(),
			"https://cdn.discordapp.com/attachments/1/2/pic.png?ex=67A0#section"
		);
	}

	#[test]
	fn learned_dimensions_survive_idle_texture_eviction() {
		let ctx = egui::Context::default();
		let mut avatars = Avatars::default();
		let media = model::EmbedMedia {
			url: Some("https://cdn.discordapp.com/attachments/1/2/nodims.png".into()),
			..Default::default()
		};
		let source = avatars.media.source(media.url.as_deref().unwrap()).unwrap();
		let (rendition, _) = avatars.media.want(
			&source,
			false,
			Size::Longest(Edge::for_target(512.0, None)),
			Lane::Inline,
			Instant::now(),
		);
		avatars
			.media
			.slot(&source)
			.record_pending(rendition.motion, rendition.size);
		assert!(avatars.media.accept_still(
			&ctx,
			rendition.clone(),
			Some(ColorImage::filled([400, 300], Color32::WHITE)),
			super::super::LoadFailure::Permanent,
		));
		assert_eq!(avatars.media_dimensions(&media), Some([400, 300]));
		let painted = avatars.media.find(&rendition).unwrap().painted;
		avatars.media.release_idle(painted + IDLE_TEXTURES);
		assert_eq!(avatars.media.bytes(), 0);
		assert_eq!(avatars.media_dimensions(&media), Some([400, 300]));
	}
}

impl Avatars {
	/// Synchronized favorite whose media is a clip or a Discord-hosted file: it plays like a
	/// gifv embed, covering its picker tile. False while nothing is painted yet.
	pub(crate) fn paint_gif_media(
		&mut self,
		ui: &mut egui::Ui,
		gif: &model::Gif,
		rect: egui::Rect,
		demo: bool,
	) -> bool {
		if model::valid_discord_media_url(&gif.preview)
			&& let Ok(url) = url::Url::parse(&gif.preview)
			&& url.path().starts_with("/attachments/")
			&& !url.query_pairs().any(|(key, _)| key == "hm")
		{
			// Synced attachment favorites lost their signature; requests cannot refresh it.
			return false;
		}
		// Synced favorites without dimensions carry a 1×1 layout placeholder, not a size.
		let native = (gif.width > 1 || gif.height > 1).then_some([gif.width, gif.height]);
		let [width, height] = native.unwrap_or_default();
		let media = model::EmbedMedia {
			url: Some(gif.preview.clone()),
			width,
			height,
			..Default::default()
		};
		!matches!(
			self.paint_media(ui, &media, rect, native, demo, Surface::Tile),
			Quality::Placeholder { .. }
		)
	}

	/// Service dimensions when present, otherwise the largest decoded rendition (surviving idle eviction).
	pub(crate) fn media_dimensions(&mut self, media: &model::EmbedMedia) -> Option<[u32; 2]> {
		if media.width > 0 && media.height > 0 {
			return Some([media.width.min(16384), media.height.min(16384)]);
		}
		let (raw, _) = pick(media, self.animate_gifs)?;
		let source = self.media.source(raw)?;
		let slot = self.media.slots.get(&source)?;
		slot.held
			.iter()
			.map(|held| {
				let texture = match &held.pixels {
					Pixels::Still(still) | Pixels::Playing { still, .. } => still,
				};
				let [width, height] = texture.size();
				[width as u32, height as u32]
			})
			.max_by_key(|[width, height]| u64::from(*width) * u64::from(*height))
			.or(slot.learned_dimensions)
	}

	/// Paint only an already retained still. The stage must not fan out preview requests.
	pub(crate) fn paint_retained_stream_preview(
		&mut self,
		ui: &egui::Ui,
		raw: &str,
		rect: egui::Rect,
	) -> bool {
		let Some(source) = self.media.canonical.get(raw).and_then(Clone::clone) else {
			return false;
		};
		let Some(index) = self.media.slots.get(&source).and_then(|slot| {
			slot.held
				.iter()
				.position(|image| image.motion == Motion::Still)
		}) else {
			return false;
		};
		let Some(texture) = self.media.texture(
			&source,
			index,
			ui.ctx(),
			false,
			ui.ctx().cumulative_pass_nr(),
		) else {
			return false;
		};
		paint_texture(ui, &texture, rect, 8, true, Color32::WHITE);
		true
	}

	pub(crate) fn show_media(
		&mut self,
		ui: &mut egui::Ui,
		media: &model::EmbedMedia,
		max_size: egui::Vec2,
		demo: bool,
		surface: Surface,
	) -> Shown {
		let viewer = surface == Surface::Viewer;
		let bound = surface.point_limit();
		let max_size = egui::vec2(
			max_size.x.min(ui.available_width()).clamp(1.0, bound),
			max_size.y.clamp(1.0, bound),
		);
		let native = (media.width > 0 && media.height > 0)
			.then(|| [media.width.min(16384), media.height.min(16384)]);
		let original = self
			.media_dimensions(media)
			.map_or(egui::vec2(320.0, 180.0), |[width, height]| {
				egui::vec2(width as f32, height as f32)
			});
		let scale = (max_size.x / original.x).min(max_size.y / original.y).min(
			if surface.allows_upscale() || native.is_none() {
				f32::INFINITY
			} else {
				1.0
			},
		);
		let size = if surface.covers() {
			max_size
		} else {
			(original * scale).max(egui::vec2(1.0, 1.0))
		};
		let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
		let quality = if ui.is_rect_visible(rect) {
			self.paint_media(ui, media, rect, native, demo, surface)
		} else {
			Quality::Placeholder { failed: false }
		};
		let label = if viewer && quality == Quality::Upgrading {
			"Embedded image, loading full quality"
		} else {
			"Embedded image"
		};
		response
			.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, ui.is_enabled(), label));
		Shown { response, quality }
	}

	/// Render a circular embed author/footer icon; omits the box when the icon failed permanently.
	pub(crate) fn show_embed_icon(
		&mut self,
		ui: &mut egui::Ui,
		media: &model::EmbedMedia,
		diameter: f32,
		demo: bool,
	) {
		let Some((raw, _)) = pick(media, self.animate_gifs) else {
			return;
		};
		let Some(source) = self.media.source(raw) else {
			return;
		};
		if !demo && let Some(slot) = self.media.slots.get(&source) {
			let failed_permanently = slot.held.is_empty()
				&& !slot.attempts.is_empty()
				&& slot.attempts.iter().all(|(_, _, attempt)| {
					matches!(attempt, Attempt::Rejected)
						|| matches!(attempt, Attempt::Failed { count, .. } if media_retry_delay(*count).is_none())
				});
			if failed_permanently {
				return;
			}
		}
		let native = self.media_dimensions(media);
		let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(diameter), egui::Sense::hover());
		if ui.is_rect_visible(rect) {
			self.paint_media(ui, media, rect, native, demo, Surface::Icon);
		}
	}

	fn paint_media(
		&mut self,
		ui: &mut egui::Ui,
		media: &model::EmbedMedia,
		rect: egui::Rect,
		native: Option<[u32; 2]>,
		demo: bool,
		surface: Surface,
	) -> Quality {
		let cover = surface.covers();
		let viewer = surface == Surface::Viewer;
		let radius = if surface == Surface::Icon {
			(rect.width().min(rect.height()) * 0.5).ceil().min(255.0) as u8
		} else {
			crate::design::RADIUS_CONTROL
		};
		let Some((source, may_animate)) = pick(media, self.animate_gifs)
			.and_then(|(raw, may_animate)| Some((self.media.source(raw)?, may_animate)))
		else {
			if !matches!(surface, Surface::Tile | Surface::Icon) {
				self.paint_stand_in(ui, media, rect, radius, cover, demo, false);
			}
			return Quality::Placeholder { failed: true };
		};
		let now = Instant::now();
		let pass = ui.ctx().cumulative_pass_nr();
		self.media.sweep(pass);
		let ppp = ui.ctx().pixels_per_point();
		let needed = match native {
			Some([width, height]) => {
				let (width, height) = (width as f32, height as f32);
				let (x, y) = (rect.width() / width, rect.height() / height);
				width.max(height) * if cover { x.max(y) } else { x.min(y) } * ppp
			}
			None => rect.size().max_elem() * ppp,
		};
		let heic = source
			.as_str()
			.split('?')
			.next()
			.and_then(|path| path.rsplit_once('.'))
			.is_some_and(|(_, ext)| {
				ext.eq_ignore_ascii_case("heic") || ext.eq_ignore_ascii_case("heif")
			});
		let size = if viewer && (heic || native.is_none()) {
			// Use the maximum existing rendition instead of treating a thumbnail as native size.
			Size::Longest(Edge::for_target(4096.0, None))
		} else {
			Size::new(
				Edge::for_target(needed, native.map(|[width, height]| width.max(height))),
				native,
			)
		};
		let lane = surface.lane();
		let fade_secs = crate::design::motion_duration(ui, FADE.as_secs_f32());
		self.media.viewer_painted |= viewer;
		let (want, choice) =
			self.media
				.want_with_fade(&source, may_animate && !demo, size, lane, now, fade_secs);
		#[cfg(any(test, feature = "demo"))]
		let choice = if demo && choice.quality != Quality::Full {
			self.media.accept_demo(ui.ctx(), &want);
			self.media
				.want_with_fade(&source, false, size, lane, now, fade_secs)
				.1
		} else {
			choice
		};
		let playing = self.animate_gifs && ui.ctx().input(|input| input.focused);
		// A shown still waits for playback before asking for frames, so an unfocused window
		// does not decode frames that would only be released again unplayed.
		let deferred = want.motion == Motion::Animated && !playing && choice.base.is_some();
		let expired_cached = self.defer_expired_media
			&& is_expired_discord_signed_url(source.as_str(), model::unix_now());
		if choice.request && !deferred && !demo && !expired_cached {
			if self.requests.len() < REQUESTS {
				self.requests.push(want.key());
				self.media
					.slot(&source)
					.record_pending_at(want.motion, want.size, now);
			} else {
				self.request_cap_hit = true;
				ui.ctx().request_repaint();
			}
		} else if !demo
			&& ui.input(|input| input.focused)
			&& let Some(Attempt::Failed { at, count }) = self
				.media
				.slots
				.get(&source)
				.and_then(|slot| slot.attempt(want.motion, want.size))
			&& let Some(delay) = media_retry_delay(count)
		{
			ui.ctx().request_repaint_after(
				delay
					.saturating_sub(now.saturating_duration_since(at))
					.max(Duration::from_secs(1)),
			);
		}
		let mut texture = |index| self.media.texture(&source, index, ui.ctx(), playing, pass);
		let base = choice.base.and_then(&mut texture);
		let fade = (fade_secs > 0.0)
			.then(|| {
				choice
					.fade
					.and_then(|(index, progress)| Some((texture(index)?, progress)))
			})
			.flatten();
		let loading = matches!(
			choice.quality,
			Quality::Upgrading | Quality::Placeholder { failed: false }
		);
		let dim = match fade {
			Some((_, progress)) => 1.0 - progress,
			None if loading => 1.0,
			None => 0.0,
		};
		let painted = match &base {
			Some(texture) => Some(paint_texture(
				ui,
				texture,
				rect,
				radius,
				cover,
				Color32::WHITE,
			)),
			None if matches!(surface, Surface::Tile | Surface::Icon) => None,
			None => {
				let failed = choice.quality == Quality::Placeholder { failed: true };
				match self.paint_stand_in(ui, media, rect, radius, cover, demo, failed) {
					StandIn::ThumbHash => Some(rect),
					StandIn::Label => None,
				}
			}
		};
		if viewer
			&& dim > 0.0
			&& let Some(painted) = painted
		{
			ui.painter().rect_filled(
				painted,
				radius,
				Color32::from_black_alpha((DIM * dim) as u8),
			);
		}
		if let Some((texture, progress)) = &fade {
			paint_texture(
				ui,
				texture,
				rect,
				radius,
				cover,
				Color32::WHITE.gamma_multiply(*progress),
			);
			ui.ctx().request_repaint();
		}
		choice.quality
	}

	#[allow(clippy::too_many_arguments)]
	fn paint_stand_in(
		&mut self,
		ui: &mut egui::Ui,
		media: &model::EmbedMedia,
		rect: egui::Rect,
		radius: u8,
		cover: bool,
		demo: bool,
		failed: bool,
	) -> StandIn {
		let colors = crate::design::palette(ui);
		if self.paint_placeholder(ui, &media.placeholder, rect, radius, cover) {
			return StandIn::ThumbHash;
		}
		ui.painter().rect_filled(rect, radius, colors.raised);
		let show_label = rect.width() >= 100.0 && rect.height() >= 56.0;
		let icon_size = rect.size().min_elem().mul_add(0.4, 0.0).clamp(16.0, 28.0);
		let icon_center = if show_label {
			rect.center() - egui::vec2(0.0, 10.0)
		} else {
			rect.center()
		};
		if rect.width() >= 20.0 && rect.height() >= 20.0 {
			crate::icons::paint(
				ui.painter(),
				crate::icons::Icon::Image,
				egui::Rect::from_center_size(icon_center, egui::Vec2::splat(icon_size)),
				colors.muted,
			);
		}
		if show_label {
			ui.painter().text(
				icon_center + egui::vec2(0.0, icon_size * 0.5 + 10.0),
				egui::Align2::CENTER_CENTER,
				if demo {
					"Synthetic preview"
				} else if failed {
					"Preview unavailable"
				} else {
					"Image preview"
				},
				egui::FontId::proportional(crate::design::FONT_CAPTION),
				colors.muted,
			);
		}
		StandIn::Label
	}
}

#[cfg(feature = "demo")]
pub fn debug_heic_layout_check() {
	let ctx = egui::Context::default();
	let mut images = Avatars::default();
	let media = model::EmbedMedia {
		url: Some("https://cdn.discordapp.com/attachments/1/2/photo.heic".into()),
		..Default::default()
	};
	let frame = |images: &mut Avatars, surface| {
		let mut rect = egui::Rect::NOTHING;
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(1000.0, 800.0),
				)),
				..Default::default()
			},
			|ui| {
				rect = images
					.show_media(ui, &media, egui::vec2(550.0, 350.0), false, surface)
					.response
					.rect;
			},
		);
		output.drop_without_applying_deltas();
		rect
	};
	frame(&mut images, Surface::Inline);
	let key = images.take_requests().pop().unwrap();
	images.accept(
		&ctx,
		key,
		Some(ColorImage::filled([300, 225], Color32::WHITE)),
	);
	let rect = frame(&mut images, Surface::Inline);
	assert!((rect.width() / rect.height() - 4.0 / 3.0).abs() < 0.01);
	assert!((rect.height() - 350.0).abs() < 0.01);
	assert_eq!(images.media_dimensions(&media), Some([300, 225]));
	images.take_requests();
	frame(&mut images, Surface::Viewer);
	let key = images.take_requests().pop().unwrap();
	assert!(key.starts_with("media:vs:e4096:"), "{key}");
	images.accept(
		&ctx,
		key,
		Some(ColorImage::filled([1024, 768], Color32::WHITE)),
	);
	assert_eq!(images.media_dimensions(&media), Some([1024, 768]));
	let rect = frame(&mut images, Surface::Viewer);
	assert!((rect.width() / rect.height() - 4.0 / 3.0).abs() < 0.01);
}
