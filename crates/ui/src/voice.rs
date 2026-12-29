use crate::channel_marks::{self, Emphasis};
use crate::design::LazyHover;
use crate::{MessagingUi, design};
use client_core::{
	Command, State,
	auth::AuthState,
	voice::{Participant, Phase, RosterEntry},
};
use egui::RichText;
use model::{
	Id,
	server_admin::VoiceChange,
	voice_settings::{InputProfile, NoiseSuppression},
};

/// Local mutes share the 64 per-user volume slots sent to the mixer.
const MAX_USER_MUTES: usize = 64;

pub(super) struct VoiceDrag(pub Id, pub Id, pub Id);

pub(super) struct CallSwitch {
	from: (Id, u64),
	channel: Id,
	ring: bool,
	generation: u64,
	confirmed_at: Option<std::time::Instant>,
	audio: Option<(bool, bool)>,
	watch: Option<Id>,
}

/// Eligibility and disabled explanation for the same preview action.
fn stream_preview_watch_state(state: &State, channel: Id, user: Id) -> (bool, &'static str) {
	if state
		.voice
		.active
		.as_ref()
		.is_some_and(|call| call.channel == channel && call.is_watching(user))
	{
		return (false, "voice-stream-preview-already-watching");
	}
	if state.user.as_ref().is_some_and(|own| own.id == user) {
		return (false, "voice-stream-preview-own");
	}
	match state.voice.active.as_ref() {
		Some(call) if call.channel != channel && state.can_call(channel) => (true, ""),
		Some(call) if call.channel != channel => (false, "voice-stream-preview-unavailable-join"),
		Some(call)
			if matches!(call.phase, Phase::Connected | Phase::Waiting)
				&& call.watched_streams.len() >= client_core::voice::MAX_WATCHED_STREAMS =>
		{
			(false, "voice-stream-limit-reached")
		}
		Some(call) if matches!(call.phase, Phase::Connected | Phase::Waiting) => (true, ""),
		Some(call) if call.phase == Phase::Failed => (false, "voice-stream-preview-call-failed"),
		Some(_) => (false, "voice-stream-preview-wait-call"),
		None if state.can_call(channel) => (true, ""),
		None => (false, "voice-stream-preview-unavailable-join"),
	}
}

fn watch_label(state: &State, channel: Id, name: &str) -> String {
	let target = state
		.channel(channel)
		.map_or("", |c| state.conversation_name(c));
	let key = match &state.voice.active {
		Some(call) if call.channel == channel => "watch-owner",
		Some(_) => "watch-switch-muted",
		None => "watch-join-muted",
	};
	crate::i18n::translate_args(key, &[("name", name), ("channel", target)])
}

fn stream_live(state: &State, channel: Id, user: Id) -> bool {
	state
		.voice
		.roster
		.iter()
		.any(|e| e.channel == channel && e.participant.user == user && e.participant.streaming)
		|| state.voice.active.as_ref().is_some_and(|c| {
			c.channel == channel
				&& c.guild.is_none()
				&& matches!(c.phase, Phase::Connected | Phase::Waiting)
				&& c.participants.iter().any(|p| p.user == user && p.streaming)
		})
}

fn call_error_message(error: &str) -> String {
	let key = match error {
		"Calls are unavailable in the offline preview. No microphone is accessed." => {
			"voice-call-error-preview"
		}
		"Voice is unavailable in this session." => "voice-call-error-unavailable",
		"Reconnect to Discord before calling." => "voice-call-error-reconnect",
		"Waiting for the previous call to disconnect." => "voice-call-error-waiting",
		"You are already in this call." => "voice-call-error-already",
		"Joining this channel is unavailable with current permission information." => {
			"voice-call-error-permission"
		}
		"Joining this call is no longer available" => "voice-call-error-stale",
		_ => return error.to_owned(),
	};
	crate::i18n::translate(key)
}

type StreamScope = (u64, Id, u64, Id);
type CallScope = (u64, Id, u64);
const POPOUT_ROSTER_LIMIT: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PopoutTarget {
	Stream(Id),
	Call,
}

/// The deferred renderer owns one bounded projection and one explicit control intent.
pub(super) struct VoicePopout {
	scope: CallScope,
	target: PopoutTarget,
	id: egui::ViewportId,
	trigger: egui::Id,
	display: std::sync::Arc<std::sync::Mutex<VoicePopoutDisplay>>,
}

#[derive(Default)]
struct VoicePopoutDisplay {
	closed: bool,
	pinned: bool,
	picture: Option<StreamPicture>,
	grid: Option<PopoutGrid>,
	stream_controls: Option<PopoutStreamControls>,
	control: Option<PopoutControl>,
	zoom: f32,
	pan: egui::Vec2,
}

struct PopoutStreamControls {
	scope: StreamScope,
	muted: bool,
	volume: u16,
	paused: bool,
	streamer_name: String,
	viewer_count: usize,
}

#[derive(Clone, Copy)]
enum PopoutControl {
	Microphone,
	Deafen,
	Disconnect,
	StreamMute(StreamScope, bool),
	StreamVolume(StreamScope, u16),
	StreamPause(StreamScope, bool),
	StopWatching(StreamScope),
	StreamOutputSettings(StreamScope),
}

struct PopoutGrid {
	tiles: Vec<PopoutTile>,
	footer: Option<String>,
	controls: [(PopoutControl, bool, String); 3],
}

struct PopoutTile {
	name: String,
	picture: Option<StreamPicture>,
	mirrored: bool,
	is_stream: bool,
	speaking: bool,
	quiet: Option<crate::icons::Icon>,
}

impl PopoutGrid {
	fn render(&self, ui: &mut egui::Ui, rect: egui::Rect, empty: &str) {
		if self.tiles.is_empty() {
			ui.put(
				rect,
				egui::Label::new(RichText::new(empty).color(STAGE_MUTED)).wrap(),
			);
			return;
		}
		let mut grid = ui.new_child(
			egui::UiBuilder::new()
				.id_salt("popout-call-grid")
				.max_rect(rect),
		);
		grid.shrink_clip_rect(rect);
		egui::ScrollArea::vertical()
			.auto_shrink([false, false])
			.max_height(rect.height())
			.show(&mut grid, |ui| {
				let columns = if ui.available_width() < 420.0 || self.tiles.len() == 1 {
					1
				} else if ui.available_width() < 760.0 || self.tiles.len() < 5 {
					2
				} else {
					3
				};
				let width = ((ui.available_width() - 12.0 - 8.0 * (columns - 1) as f32)
					/ columns as f32)
					.max(1.0);
				let height = (width * 9.0 / 16.0).clamp(80.0, 300.0);
				let speaking = design::palette(ui).positive;
				for row in self.tiles.chunks(columns) {
					ui.horizontal(|ui| {
						ui.spacing_mut().item_spacing.x = 8.0;
						for tile in row {
							let (bounds, response) = ui.allocate_exact_size(
								egui::vec2(width, height),
								egui::Sense::hover(),
							);
							if !ui.is_rect_visible(bounds) {
								continue;
							}
							ui.painter().rect_filled(bounds, 8, TILE_FILL);
							match &tile.picture {
								Some(StreamPicture::Hdr(picture)) => {
									picture.paint(ui, fit_rect_pixels(ui, bounds, picture.size))
								}
								Some(StreamPicture::Sdr(picture)) if tile.is_stream => {
									let fitted = fit_rect_pixels(ui, bounds, picture.size);
									ui.put(
										fitted,
										egui::Image::from_texture((picture.id, fitted.size()))
											.corner_radius(8),
									);
								}
								Some(StreamPicture::Sdr(picture)) => cover_image(
									ui,
									bounds,
									picture.id,
									picture.size,
									tile.mirrored,
									design::RADIUS_CONTROL,
								),
								None => {
									let icon = tile.quiet.unwrap_or(crate::icons::Icon::People);
									crate::icons::paint(
										ui.painter(),
										icon,
										egui::Rect::from_center_size(
											bounds.center(),
											egui::Vec2::splat(24.0),
										),
										STAGE_MUTED,
									);
								}
							}
							name_badge(ui, bounds, &tile.name, tile.quiet, 1.0);
							if tile.speaking {
								ui.painter().rect_stroke(
									bounds,
									8,
									egui::Stroke::new(2.0, speaking),
									egui::StrokeKind::Inside,
								);
							}
							response.on_hover_text(&tile.name);
						}
					});
				}
				if let Some(footer) = &self.footer {
					ui.label(RichText::new(footer).color(STAGE_MUTED));
				}
			});
	}
}

enum StreamPicture {
	Sdr(egui::load::SizedTexture),
	Hdr(crate::MediaView),
}

/// Interactive scroll-wheel zoom (1.0x–4.0x) centered on the cursor, drag pan while zoomed,
/// and double-click zoom reset (or fullscreen toggle when already at 1.0x) using the caller's
/// single interaction response so clicks, context menus, and hover tooltips are never swallowed.
fn apply_stream_zoom_pan(
	ui: &egui::Ui,
	resp: &egui::Response,
	rect: egui::Rect,
	base: egui::Rect,
	zoom: &mut f32,
	pan: &mut egui::Vec2,
) -> (egui::Rect, bool) {
	*zoom = zoom.clamp(1.0, 4.0);
	let mut toggle_fullscreen = false;
	if resp.double_clicked() {
		if *zoom > 1.01 {
			*zoom = 1.0;
			*pan = egui::Vec2::ZERO;
		} else {
			toggle_fullscreen = true;
		}
	}
	if resp.hovered() {
		let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
		if scroll_y.abs() > 0.1 {
			let old_zoom = *zoom;
			let factor = (1.0 + scroll_y * 0.0025).clamp(0.75, 1.35);
			let new_zoom = (old_zoom * factor).clamp(1.0, 4.0);
			if (new_zoom - old_zoom).abs() > f32::EPSILON {
				let cursor = ui
					.input(|i| i.pointer.hover_pos())
					.unwrap_or_else(|| base.center());
				let offset = cursor - base.center();
				*pan = (*pan - offset) * (new_zoom / old_zoom) + offset;
				*zoom = new_zoom;
			}
		}
	}
	if *zoom <= 1.001 {
		*zoom = 1.0;
		*pan = egui::Vec2::ZERO;
		return (base, toggle_fullscreen);
	}
	if resp.dragged_by(egui::PointerButton::Primary) {
		*pan += resp.drag_delta();
	}
	let scaled = base.size() * *zoom;
	let max_x = ((scaled.x - rect.width()) * 0.5).max(0.0);
	let max_y = ((scaled.y - rect.height()) * 0.5).max(0.0);
	pan.x = pan.x.clamp(-max_x, max_x);
	pan.y = pan.y.clamp(-max_y, max_y);
	(
		egui::Rect::from_center_size(base.center() + *pan, scaled),
		toggle_fullscreen,
	)
}

impl VoicePopoutDisplay {
	fn close(&mut self) {
		self.picture = None;
		self.grid = None;
		self.stream_controls = None;
		self.control = None;
		self.zoom = 1.0;
		self.pan = egui::Vec2::ZERO;
		self.closed = true;
	}

	fn level(&self) -> egui::WindowLevel {
		if self.pinned {
			egui::WindowLevel::AlwaysOnTop
		} else {
			egui::WindowLevel::Normal
		}
	}

	fn render(&mut self, ui: &mut egui::Ui, labels: &VoicePopoutLabels) {
		if self.closed {
			return;
		}
		let ctx = ui.ctx().clone();
		let mut close = ui.input_mut(|input| {
			input.viewport().close_requested()
				|| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
		});
		if !close {
			egui::CentralPanel::default()
				.frame(egui::Frame::new().fill(STAGE_FILL).inner_margin(12))
				.show(ui, |ui| {
					apply_stage_visuals(ui);
					ui.horizontal_wrapped(|ui| {
						let pin = if self.pinned {
							&labels.unpin
						} else {
							&labels.pin
						};
						if ui.button(pin.as_str()).clicked() {
							self.pinned = !self.pinned;
							ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(self.level()));
						}
						close = ui.button(labels.close.as_str()).clicked();
						if !close
							&& self.grid.is_none()
							&& self.zoom > 1.01 && ui
							.button(format!("{} ({:.1}x)", labels.zoom_reset, self.zoom))
							.clicked()
						{
							self.zoom = 1.0;
							self.pan = egui::Vec2::ZERO;
						}
						if !close
							&& self.grid.is_none()
							&& let Some(stream) = &self.stream_controls
							&& !stream.streamer_name.is_empty()
						{
							let mut title = stream.streamer_name.clone();
							if stream.viewer_count > 0 {
								title.push_str(" · ");
								title.push_str(&crate::i18n::translate_args(
									"screen-viewers-count",
									&[("count", &stream.viewer_count.to_string())],
								));
							}
							ui.label(
								RichText::new(title)
									.size(design::FONT_CAPTION)
									.color(STAGE_MUTED),
							);
						}
						if !close && let Some(grid) = &self.grid {
							for (action, enabled, label) in &grid.controls {
								if ui
									.add_enabled(
										*enabled && self.control.is_none(),
										egui::Button::new(label.as_str()),
									)
									.clicked()
								{
									self.control = Some(*action);
									ctx.request_repaint_of(egui::ViewportId::ROOT);
								}
							}
						}
					});
					if !close && let Some(stream) = &self.stream_controls {
						// Always render every control unconditionally so dragging the volume slider
						// never disappears or aborts while a previous control intent is in flight.
						ui.horizontal_wrapped(|ui| {
							if labels.output_issue {
								ui.label(
									RichText::new(crate::i18n::translate(
										"voice-stream-audio-output-failed",
									))
									.color(STAGE_TEXT),
								);
								if ui
									.button("Choose another output device in Voice & Video")
									.clicked() && self.control.is_none()
								{
									self.control =
										Some(PopoutControl::StreamOutputSettings(stream.scope));
								}
							}
							let pause_label = if stream.paused {
								&labels.stream_resume
							} else {
								&labels.stream_pause
							};
							if ui.button(pause_label.as_str()).clicked() && self.control.is_none() {
								self.control =
									Some(PopoutControl::StreamPause(stream.scope, !stream.paused));
							}
							if design::choice_chip(ui, stream.muted, &labels.stream_mute).clicked()
								&& self.control.is_none()
							{
								self.control =
									Some(PopoutControl::StreamMute(stream.scope, !stream.muted));
							}
							if ui.button(&labels.stream_stop).clicked() && self.control.is_none() {
								self.control = Some(PopoutControl::StopWatching(stream.scope));
							}
						});
						let mut volume = stream.volume;
						if gain_slider(ui, &mut volume, &labels.stream_volume).changed()
							&& self.control.is_none()
						{
							self.control = Some(PopoutControl::StreamVolume(stream.scope, volume));
						}
						if self.control.is_some() {
							ctx.request_repaint_of(egui::ViewportId::ROOT);
						}
					}
					ui.add_space(8.0);
					let rect = ui.available_rect_before_wrap();
					if close || rect.width() <= 0.0 || rect.height() <= 0.0 {
						return;
					}
					if let Some(grid) = &self.grid {
						grid.render(ui, rect, &labels.status);
						return;
					}
					ui.painter().rect_filled(rect, 6, TILE_FILL);
					match &self.picture {
						Some(StreamPicture::Hdr(picture)) => {
							let resp = ui.interact(
								rect,
								egui::Id::unique("popout-stream-zoom"),
								egui::Sense::click_and_drag(),
							);
							let base = fit_rect_pixels(ui, rect, picture.size);
							let (zoomed, _) = apply_stream_zoom_pan(
								ui,
								&resp,
								rect,
								base,
								&mut self.zoom,
								&mut self.pan,
							);
							ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
								ui.set_clip_rect(rect.intersect(ui.clip_rect()));
								picture.paint(ui, zoomed);
							});
						}
						Some(StreamPicture::Sdr(picture)) => {
							let resp = ui.interact(
								rect,
								egui::Id::unique("popout-stream-zoom"),
								egui::Sense::click_and_drag(),
							);
							let base = fit_rect_pixels(ui, rect, picture.size);
							let (zoomed, _) = apply_stream_zoom_pan(
								ui,
								&resp,
								rect,
								base,
								&mut self.zoom,
								&mut self.pan,
							);
							ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
								ui.set_clip_rect(rect.intersect(ui.clip_rect()));
								ui.put(
									zoomed,
									egui::Image::from_texture((picture.id, zoomed.size())),
								);
							});
						}
						None => {
							ui.put(
								rect,
								egui::Label::new(RichText::new(&labels.status).color(STAGE_MUTED))
									.wrap(),
							);
						}
					}
				});
		}
		if close {
			self.close();
			ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
			ctx.request_repaint_of(egui::ViewportId::ROOT);
		}
	}
}

struct VoicePopoutLabels {
	pin: String,
	unpin: String,
	close: String,
	zoom_reset: String,
	status: String,
	stream_mute: String,
	stream_volume: String,
	stream_pause: String,
	stream_resume: String,
	stream_stop: String,
	output_issue: bool,
}

pub(super) struct Fullscreen {
	scope: (u64, Id, u64),
	target: StageFocus,
	ctx: egui::Context,
	previous: bool,
	entered: bool,
	trigger: egui::Id,
}

fn connected_call_scope(state: &State) -> Option<CallScope> {
	let call = state.voice.active.as_ref()?;
	((state.demo || (state.auth == AuthState::Authenticated && state.user.is_some()))
		&& matches!(call.phase, Phase::Connected | Phase::Waiting)
		&& state.can_view(call.channel))
	.then_some((state.generation, call.channel, call.request))
}

fn watched_stream_scope_for(state: &State, streamer: Id) -> Option<StreamScope> {
	let (generation, channel, request) = connected_call_scope(state)?;
	state
		.voice
		.active
		.as_ref()?
		.is_watching(streamer)
		.then_some((generation, channel, request, streamer))
}

fn watched_stream_scope(state: &State) -> Option<StreamScope> {
	let (generation, channel, request) = connected_call_scope(state)?;
	Some((
		generation,
		channel,
		request,
		state.voice.active.as_ref()?.primary_watched_stream()?,
	))
}

fn watched_stream_scopes(state: &State) -> Vec<StreamScope> {
	let Some((generation, channel, request)) = connected_call_scope(state) else {
		return Vec::new();
	};
	let Some(call) = state.voice.active.as_ref() else {
		return Vec::new();
	};
	call.watched_streams
		.iter()
		.map(|stream| (generation, channel, request, stream.streamer))
		.collect()
}

impl PopoutTarget {
	fn scope(self, state: &State) -> Option<CallScope> {
		match self {
			Self::Stream(user) => watched_stream_scope_for(state, user)
				.map(|(generation, channel, request, _)| (generation, channel, request)),
			Self::Call => connected_call_scope(state).filter(|scope| !state.is_stage(scope.1)),
		}
	}
}

impl MessagingUi {
	fn open_voice_popout(&mut self, state: &State, target: PopoutTarget, trigger: &egui::Response) {
		let Some(scope) = target.scope(state) else {
			return;
		};
		if !self.voice_popout_available || trigger.ctx.embed_viewports() {
			return;
		}
		self.sync_voice_popout(&trigger.ctx, state);
		if let Some(popout) = &self.voice_popout {
			if popout.target == target {
				trigger
					.ctx
					.send_viewport_cmd_to(popout.id, egui::ViewportCommand::Focus);
				return;
			}
			if let Ok(mut display) = popout.display.lock() {
				display.close();
			}
			self.sync_voice_popout(&trigger.ctx, state);
		}
		self.voice_popout = Some(VoicePopout {
			scope,
			target,
			id: egui::ViewportId::from_hash_of((
				"voice-popout",
				scope,
				target,
				trigger.ctx.cumulative_pass_nr(),
			)),
			trigger: trigger.id,
			display: Default::default(),
		});
		trigger.ctx.request_repaint();
	}

	/// Consume at most one child intent, checking the current call and watch separately.
	pub fn apply_popout_control(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
	) -> Option<Command> {
		self.sync_voice_popout(ctx, state);
		let popout = self.voice_popout.as_ref()?;
		let control = popout.display.lock().ok()?.control.take()?;
		let channel = popout.scope.1;
		let call_controls = popout.target == PopoutTarget::Call && !state.demo;
		let stream_matches = |scope: StreamScope| match popout.target {
			PopoutTarget::Call => watched_stream_scope_for(state, scope.3) == Some(scope),
			PopoutTarget::Stream(user) => {
				user == scope.3 && watched_stream_scope_for(state, user) == Some(scope)
			}
		};
		let result = match control {
			PopoutControl::StreamMute(scope, muted) if stream_matches(scope) => {
				self.set_voice_stream_muted_for(scope.3, muted);
				None
			}
			PopoutControl::StreamVolume(scope, volume) if stream_matches(scope) => {
				self.set_voice_stream_volume_for(scope.3, volume);
				None
			}
			PopoutControl::StreamPause(scope, paused) if stream_matches(scope) => {
				self.set_voice_stream_paused_local_for(scope, paused);
				None
			}
			PopoutControl::StreamOutputSettings(scope) if stream_matches(scope) => {
				self.exit_voice_fullscreen();
				self.open_voice_settings();
				ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
				None
			}
			PopoutControl::StopWatching(scope) if stream_matches(scope) => {
				if matches!(popout.target, PopoutTarget::Stream(_))
					&& state.selected == Some(channel)
				{
					ctx.memory_mut(|memory| memory.request_focus(popout.trigger));
				}
				self.stop_current_watch(state, scope);
				None
			}
			PopoutControl::Disconnect if call_controls => state.leave_call(),
			PopoutControl::Microphone | PopoutControl::Deafen if call_controls => {
				let deafen = matches!(control, PopoutControl::Deafen);
				if !self.controls_enabled(state)
					|| !state.can_call(channel)
					|| (!deafen && !state.can_speak(channel))
				{
					return None;
				}
				let (muted, deafened) = self.toggle_voice(deafen);
				state.set_call_mute(muted, deafened)
			}
			_ => None,
		};
		self.sync_voice_popout(ctx, state);
		result
	}

	/// Retire on account/call/stream change even when the root only runs logic (tray/quit).
	pub fn sync_voice_popout(&mut self, ctx: &egui::Context, state: &State) {
		let Some(popout) = &self.voice_popout else {
			return;
		};
		let closed = popout.display.lock().map_or(true, |display| display.closed);
		let (known, requested) = ctx.input(|input| {
			input
				.raw
				.viewports
				.get(&popout.id)
				.map_or((false, false), |info| (true, info.close_requested()))
		});
		let current =
			self.voice_popout_available && popout.target.scope(state) == Some(popout.scope);
		if !current || closed || requested {
			if let Ok(mut display) = popout.display.lock() {
				display.close();
			}
			if known {
				ctx.send_viewport_cmd_to(popout.id, egui::ViewportCommand::Visible(false));
			}
			if current && state.selected == Some(popout.scope.1) {
				ctx.memory_mut(|memory| memory.request_focus(popout.trigger));
			}
			self.voice_popout = None;
		}
	}

	fn stream_audio_issue(&self, scope: Option<StreamScope>) -> bool {
		scope
			.and_then(|scope| self.watched_stream_ui(scope))
			.is_some_and(|entry| entry.audio_issue)
	}

	fn current_stream_status(&self, scope: Option<StreamScope>, _demo: bool) -> String {
		let key = scope
			.and_then(|scope| self.watched_stream_ui(scope))
			.map(|entry| entry.status)
			.filter(|status| !status.is_empty())
			.unwrap_or("voice-stream-connecting");
		crate::i18n::translate_if_key(key)
	}

	fn stream_picture(&self, scope: StreamScope, demo: bool) -> Option<StreamPicture> {
		let entry = self.watched_stream_ui(scope)?;
		if entry.picture_scope != Some(scope) && !(demo && entry.picture_scope.is_none()) {
			return None;
		}
		entry
			.hdr
			.clone()
			.map(StreamPicture::Hdr)
			.or_else(|| entry.view.map(StreamPicture::Sdr))
	}

	fn popout_grid(&self, state: &State, scope: CallScope) -> PopoutGrid {
		let channel = scope.1;
		let call = state.voice.active.as_ref().expect("validated pop-out call");
		let cameras_current = self.voice_call_picture_scope == Some(scope);
		let entries = stage_participants(state, channel);
		let truncated = entries.len() > POPOUT_ROSTER_LIMIT;
		let mut tiles: Vec<_> = entries
			.iter()
			.take(POPOUT_ROSTER_LIMIT)
			.map(|entry| {
				let (_, name) = resolve_member(state, entry);
				let participant = shown_participant(state, entry);
				let own = state
					.user
					.as_ref()
					.is_some_and(|own| own.id == participant.user);
				let disabled_video = !own && self.voice_remote_video_blocked(participant.user);
				let picture = if !cameras_current || !participant.video || disabled_video {
					None
				} else if own {
					self.voice_camera_preview
						.as_ref()
						.map(egui::load::SizedTexture::from_handle)
						.map(StreamPicture::Sdr)
				} else {
					self.voice_remote_hdr
						.iter()
						.find(|(id, _)| *id == participant.user)
						.map(|(_, picture)| StreamPicture::Hdr(picture.clone()))
						.or_else(|| {
							self.remote_texture(participant.user)
								.copied()
								.map(StreamPicture::Sdr)
						})
				};
				let quiet = if participant.deafened || participant.server_deafened {
					Some(crate::icons::Icon::HeadphonesSlash)
				} else if participant.muted || participant.server_muted {
					Some(crate::icons::Icon::MicrophoneSlash)
				} else {
					None
				};
				PopoutTile {
					name: name.chars().take(128).collect(),
					picture,
					mirrored: own && self.voice_mirror_camera(),
					is_stream: false,
					speaking: self.is_speaking(state, channel, &participant),
					quiet,
				}
			})
			.collect();
		for (idx, stream) in watched_stream_scopes(state).into_iter().enumerate() {
			let name = participant_user(state, channel, stream.3).map_or_else(
				|| crate::i18n::translate("voice-stream-participant"),
				|user| user.name.chars().take(128).collect(),
			);
			tiles.insert(
				idx,
				PopoutTile {
					name: crate::i18n::translate_args(
						"voice-stream-owner-screen",
						&[("name", &name)],
					),
					picture: self.stream_picture(stream, state.demo),
					mirrored: false,
					is_stream: true,
					speaking: false,
					quiet: None,
				},
			);
		}
		let can_speak = state.can_speak(channel);
		let can_audio = self.controls_enabled(state) && state.can_call(channel);
		let muted = self.voice_muted || self.voice_deafened || !can_speak || call.server_muted;
		PopoutGrid {
			tiles,
			footer: match (self.voice_temporarily_muted(state), truncated) {
				(true, more) => {
					let mut text = crate::i18n::translate("voice-mic-temporarily-muted");
					if more {
						text.push_str(" · ");
						text.push_str(&crate::i18n::translate_args(
							"voice-call-popout-more",
							&[("count", &POPOUT_ROSTER_LIMIT.to_string())],
						));
					}
					Some(text)
				}
				(false, true) => Some(crate::i18n::translate_args(
					"voice-call-popout-more",
					&[("count", &POPOUT_ROSTER_LIMIT.to_string())],
				)),
				(false, false) => None,
			},
			controls: [
				(
					PopoutControl::Microphone,
					can_audio && can_speak,
					crate::i18n::translate(if muted {
						"voice-mute-toggle-unmute"
					} else {
						"voice-mute-toggle-mute"
					}),
				),
				(
					PopoutControl::Deafen,
					can_audio,
					crate::i18n::translate(if self.voice_deafened {
						"voice-mute-toggle-undeafen"
					} else {
						"voice-mute-toggle-deafen"
					}),
				),
				(
					PopoutControl::Disconnect,
					!state.demo,
					crate::i18n::translate("voice-call-controls-disconnect"),
				),
			],
		}
	}

	/// Register one deferred child and publish display handles after the main frame's intents.
	pub fn show_voice_popout(&mut self, ctx: &egui::Context, state: &State) {
		self.sync_voice_popout(ctx, state);
		let Some(popout) = &self.voice_popout else {
			return;
		};
		let stream = match popout.target {
			PopoutTarget::Stream(user) => {
				Some((popout.scope.0, popout.scope.1, popout.scope.2, user))
			}
			PopoutTarget::Call => None,
		};
		let control_stream = stream.or_else(|| watched_stream_scope(state));
		let level = {
			let Ok(mut display) = popout.display.lock() else {
				return;
			};
			display.picture = stream.and_then(|scope| self.stream_picture(scope, state.demo));
			display.stream_controls = control_stream.map(|scope| {
				let streamer_name = participant_user(state, scope.1, scope.3).map_or_else(
					|| crate::i18n::translate("voice-stream-participant"),
					|user| user.name.chars().take(128).collect(),
				);
				let viewer_count = state
					.voice
					.active
					.as_ref()
					.and_then(|call| call.watched_stream(scope.3))
					.map_or(0, |stream| stream.viewers.len());
				PopoutStreamControls {
					scope,
					muted: self.voice_stream_muted_for(scope.3),
					volume: self.voice_stream_level_for(scope.3),
					paused: self.voice_stream_paused_local_for(scope),
					streamer_name,
					viewer_count,
				}
			});
			display.grid = (popout.target == PopoutTarget::Call)
				.then(|| self.popout_grid(state, popout.scope));
			display.level()
		};
		let labels = VoicePopoutLabels {
			pin: crate::i18n::translate("voice-stream-popout-pin"),
			unpin: crate::i18n::translate("voice-stream-popout-unpin"),
			close: crate::i18n::translate("voice-stream-popout-close"),
			zoom_reset: crate::i18n::translate("screen-zoom-reset"),
			stream_mute: crate::i18n::translate("voice-stream-audio-controls-mute-stream-audio"),
			stream_volume: crate::i18n::translate("voice-stream-audio-controls-stream-volume"),
			stream_pause: crate::i18n::translate("screen-pause-stream"),
			stream_resume: crate::i18n::translate("screen-resume-stream"),
			stream_stop: crate::i18n::translate("voice-stream-stop-watching"),
			output_issue: self.stream_audio_issue(control_stream),
			status: if stream.is_none() {
				crate::i18n::translate("voice-call-popout-empty")
			} else {
				self.current_stream_status(stream, state.demo)
			},
		};
		let title = crate::i18n::translate(if stream.is_some() {
			"voice-stream-popout-title"
		} else {
			"voice-call-popout-title"
		});
		let display = popout.display.clone();
		ctx.show_viewport_deferred(
			popout.id,
			egui::ViewportBuilder::default()
				.with_title(title)
				.with_inner_size([640.0, 410.0])
				.with_min_inner_size([260.0, 182.0])
				.with_window_level(level),
			move |ui, class| {
				if class == egui::ViewportClass::Deferred
					&& let Ok(mut display) = display.lock()
				{
					display.render(ui, &labels);
				}
			},
		);
		ctx.request_repaint_of(popout.id);
	}

	fn popout_visible(
		&self,
		ctx: &egui::Context,
		state: &State,
		channel: Id,
		target: PopoutTarget,
	) -> bool {
		self.voice_popout.as_ref().is_some_and(|popout| {
			popout.scope.1 == channel
				&& (popout.target == target || popout.target == PopoutTarget::Call)
				&& popout.target.scope(state) == Some(popout.scope)
				&& ctx.input(|input| {
					input.raw.viewports.get(&popout.id).is_some_and(|info| {
						info.native_pixels_per_point.is_some()
							&& info.visible() != Some(false)
							&& !info.close_requested()
					})
				}) && popout.display.lock().is_ok_and(|display| !display.closed)
		})
	}

	pub(super) fn exit_voice_fullscreen(&mut self) {
		if let Some(fullscreen) = self.voice_fullscreen.take() {
			self.voice_fullscreen_request = Some(fullscreen.previous);
			fullscreen
				.ctx
				.memory_mut(|memory| memory.request_focus(fullscreen.trigger));
			fullscreen.ctx.request_repaint();
		}
	}

	pub(super) fn is_voice_fullscreen(&self) -> bool {
		self.voice_fullscreen.is_some()
	}

	fn fullscreen_scope(&self, state: &State, focus: StageFocus) -> Option<(u64, Id, u64)> {
		let call = state.voice.active.as_ref()?;
		let scope = (state.generation, call.channel, call.request);
		(call.phase != Phase::Failed
			&& state.can_view(call.channel)
			&& match focus {
				StageFocus::LocalScreen => {
					self.screen.context == Some(scope)
						&& self.screen.busy()
						&& self.screen.preview.is_some()
				}
				StageFocus::Stream(user) => call.is_watching(user),
				StageFocus::Participant(user) => {
					let entries = stage_participants(state, call.channel);
					entries.iter().any(|entry| {
						entry.participant.user == user
							&& self.tile_has_video(state, call.channel, &Tile::Participant(entry))
					})
				}
			})
		.then_some(scope)
	}

	fn begin_voice_fullscreen_target(
		&mut self,
		state: &State,
		target: StageFocus,
		trigger: &egui::Response,
	) {
		if let Some(scope) = self.fullscreen_scope(state, target) {
			if matches!(target, StageFocus::Stream(_)) {
				if let Some(popout) = &self.voice_popout
					&& let Ok(mut display) = popout.display.lock()
				{
					display.close();
				}
				self.sync_voice_popout(&trigger.ctx, state);
			}
			self.voice_fullscreen = Some(Fullscreen {
				scope,
				target,
				ctx: trigger.ctx.clone(),
				previous: trigger
					.ctx
					.input(|input| input.viewport().fullscreen.unwrap_or(false)),
				entered: false,
				trigger: trigger.id,
			});
			self.voice_fullscreen_request = Some(true);
		}
	}

	pub(super) fn show_fullscreen_voice(&mut self, ctx: &egui::Context, state: &mut State) -> bool {
		let Some(fullscreen) = &self.voice_fullscreen else {
			return false;
		};
		let (scope, focus) = (fullscreen.scope, fullscreen.target);
		// Sync OS viewport fullscreen exits (e.g., native window controls or F11).
		match ctx.input(|input| input.viewport().fullscreen) {
			Some(true) => {
				if let Some(fullscreen) = &mut self.voice_fullscreen {
					fullscreen.entered = true;
				}
			}
			Some(false) if self.voice_fullscreen.as_ref().is_some_and(|f| f.entered) => {
				self.exit_voice_fullscreen();
				return false;
			}
			_ => {}
		}
		if self.fullscreen_scope(state, focus) != Some(scope) {
			self.exit_voice_fullscreen();
			return false;
		}
		let (_, channel, _) = scope;
		let screen = ctx.content_rect();
		let id = egui::Id::unique("voice-fullscreen");
		let popup_open = egui::Popup::is_any_open(ctx);
		let mut exit = !popup_open
			&& ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
		if !exit && !popup_open && !ctx.egui_wants_keyboard_input() {
			let (toggle_exit, toggle_pause, toggle_mute, zoom_reset, zoom_in, zoom_out) = ctx
				.input_mut(|input| {
					(
						input.consume_key(egui::Modifiers::NONE, egui::Key::F),
						input.consume_key(egui::Modifiers::NONE, egui::Key::Space),
						input.consume_key(egui::Modifiers::NONE, egui::Key::M),
						input.consume_key(egui::Modifiers::NONE, egui::Key::Num0),
						input.consume_key(egui::Modifiers::NONE, egui::Key::Plus)
							|| input.consume_key(egui::Modifiers::NONE, egui::Key::Equals),
						input.consume_key(egui::Modifiers::NONE, egui::Key::Minus),
					)
				});
			if toggle_exit {
				exit = true;
			}
			if let StageFocus::Stream(user) = focus {
				let stream_scope = (scope.0, scope.1, scope.2, user);
				if toggle_mute {
					let muted = !self.voice_stream_muted_for(user);
					self.set_voice_stream_muted_for(user, muted);
				}
				if (toggle_pause || zoom_reset || zoom_in || zoom_out)
					&& let Some(entry) = self.ensure_watched_stream_ui(stream_scope)
				{
					if toggle_pause {
						entry.paused_local = !entry.paused_local;
					}
					if zoom_reset {
						entry.zoom = 1.0;
						entry.pan = egui::Vec2::ZERO;
					} else if zoom_in {
						entry.zoom = (entry.zoom * 1.25).clamp(1.0, 4.0);
					} else if zoom_out {
						entry.zoom = (entry.zoom / 1.25).clamp(1.0, 4.0);
						if entry.zoom <= 1.01 {
							entry.zoom = 1.0;
							entry.pan = egui::Vec2::ZERO;
						}
					}
				}
			}
		}
		let overlay = egui::Modal::new(id)
			.area(
				egui::Modal::default_area(id)
					.anchor(egui::Align2::LEFT_TOP, egui::Vec2::ZERO)
					.fade_in(false),
			)
			.backdrop_color(egui::Color32::BLACK)
			.frame(egui::Frame::NONE)
			.show(ctx, |ui| {
				ui.set_min_size(screen.size());
				let rect = egui::Rect::from_min_size(screen.min, screen.size());
				ui.painter().rect_filled(rect, 0, STAGE_FILL);
				let exit_rect = egui::Rect::from_min_size(
					rect.right_top() + egui::vec2(-52.0, 12.0),
					egui::Vec2::splat(40.0),
				);
				let bottom_controls_zone = egui::Rect::from_min_max(
					egui::pos2(
						(rect.right() - 180.0).max(rect.left()),
						rect.bottom() - 64.0,
					),
					rect.right_bottom(),
				);
				let keep_visible = ui.rect_contains_pointer(exit_rect.expand(8.0))
					|| ui.rect_contains_pointer(bottom_controls_zone);
				let reveal = self.stage_chrome_reveal(
					ui,
					rect,
					keep_visible,
					"voice-fullscreen-chrome",
					true,
				);
				self.voice_chrome_hidden = 1.0 - reveal;
				match focus {
					StageFocus::LocalScreen => self.screen_tile(ui, state, rect, false),
					StageFocus::Stream(user) => {
						let hit = ui.interact(
							rect,
							id.with(("stream-hit", channel, user)),
							egui::Sense::click_and_drag(),
						);
						let (toggle_fs, _) = self.stream_tile(
							ui,
							state,
							rect,
							channel,
							user,
							true,
							StreamInsets::FULLSCREEN,
							Some(&hit),
						);
						if toggle_fs {
							exit = true;
						}
						self.stream_context_menu(&hit, state, channel, user, false);
					}
					StageFocus::Participant(user) => {
						let entries = stage_participants(state, channel);
						if let Some(entry) = entries.iter().find(|e| e.participant.user == user) {
							let hit = ui.interact(
								rect,
								id.with(("participant-hit", channel, user)),
								egui::Sense::click(),
							);
							self.participant_tile(ui, state, entry, rect, false, false);
							self.voice_participant_menu(&hit, state, entry);
						} else {
							exit = true;
						}
					}
				}
				self.voice_chrome_hidden = 0.0;
				if reveal > 0.0 {
					let mut exit_ui = ui.new_child(egui::UiBuilder::new().max_rect(exit_rect));
					exit_ui.set_opacity(reveal);
					let button = exit_ui.put(
						exit_rect,
						egui::Button::new("")
							.fill(egui::Color32::from_black_alpha(180))
							.corner_radius(8),
					);
					crate::icons::paint(
						exit_ui.painter(),
						crate::icons::Icon::ExitFullscreen,
						button.rect.shrink(9.0),
						egui::Color32::WHITE,
					);
					button.widget_info(|| {
						egui::WidgetInfo::labeled(
							egui::Role::Button,
							true,
							crate::i18n::translate("video-provider-exit-fullscreen"),
						)
					});
					exit |= button
						.on_hover_text(crate::i18n::translate("voice-fullscreen-exit-hint"))
						.clicked();
				}
			});
		// "Stop watching" inside the fullscreen tile applies now, not after leaving fullscreen.
		self.apply_watch_request(state);
		exit |= (!popup_open && overlay.should_close())
			|| self.fullscreen_scope(state, focus) != Some(scope);
		if exit {
			self.exit_voice_fullscreen();
		}
		true
	}

	/// Effective screen-share audio level, independent of participant voice levels.
	pub fn voice_stream_volume(&self) -> u16 {
		if self.voice_stream_muted {
			0
		} else {
			self.voice_stream_volume.unwrap_or(100).min(200)
		}
	}

	/// Fixed session overrides; zero IDs are unused slots. A locally muted speaker is mixed at
	/// zero gain, so unmuting restores the volume chosen for them.
	pub fn voice_user_volumes(&self) -> [(u64, u16); 64] {
		let mut values = self
			.voice_user_volumes
			.as_deref()
			.copied()
			.unwrap_or([(0, 100); 64]);
		for user in self.voice_user_muted.iter().copied() {
			if let Some(slot) = values.iter_mut().find(|(id, _)| *id == user) {
				slot.1 = 0;
			} else if let Some(index) = values.iter().position(|(id, _)| *id == 0).or_else(|| {
				values
					.iter()
					.rposition(|(id, _)| !self.voice_user_muted.contains(id))
			}) {
				values[index] = (user, 0);
			}
		}
		values
	}

	/// Locally muted speakers, for persistence to device settings.
	pub fn voice_user_mutes(&self) -> &[u64] {
		&self.voice_user_muted
	}

	/// Restore persisted local mutes, e.g. at startup.
	pub fn set_voice_user_mutes(&mut self, values: &[u64]) {
		self.voice_user_muted = values
			.iter()
			.copied()
			.filter(|user| *user != 0)
			.take(MAX_USER_MUTES)
			.collect();
	}

	pub(super) fn voice_user_locally_muted(&self, user: Id) -> bool {
		self.voice_user_muted.contains(&user.0)
	}

	pub(super) fn set_voice_user_locally_muted(&mut self, user: Id, muted: bool) {
		self.voice_user_muted.retain(|id| *id != user.0);
		if muted && self.voice_user_muted.len() < MAX_USER_MUTES {
			self.voice_user_muted.push(user.0);
		}
	}

	/// Non-default volume overrides, for persistence to device settings.
	pub fn voice_user_volume_overrides(&self) -> Vec<(u64, u16)> {
		self.voice_user_volumes
			.as_deref()
			.into_iter()
			.flatten()
			.filter(|(id, volume)| *id != 0 && *volume != 100)
			.copied()
			.collect()
	}

	/// Restore persisted per-user volume overrides, e.g. at startup.
	pub fn set_voice_user_volume_overrides(&mut self, values: &[(u64, u16)]) {
		if values.is_empty() {
			self.voice_user_volumes = None;
			return;
		}
		let mut array = [(0u64, 100u16); 64];
		for (slot, value) in array.iter_mut().zip(values.iter().take(64)) {
			*slot = *value;
		}
		self.voice_user_volumes = Some(Box::new(array));
	}

	pub(super) fn set_voice_user_volume(&mut self, user: Id, volume: u16) {
		if volume == 100 {
			if let Some(slot) = self
				.voice_user_volumes
				.as_deref_mut()
				.and_then(|values| values.iter_mut().find(|(id, _)| *id == user.0))
			{
				*slot = (0, 100);
			}
			return;
		}
		let values = self
			.voice_user_volumes
			.get_or_insert_with(|| Box::new([(0, 100); 64]));
		let index = values
			.iter()
			.position(|(id, _)| *id == user.0)
			.or_else(|| values.iter().position(|(id, _)| *id == 0))
			.unwrap_or_else(|| {
				values.rotate_left(1);
				63
			});
		values[index] = (user.0, volume);
	}

	fn toggle_tile_pin(&mut self, focus: StageFocus) {
		if let Some(pos) = self.voice_pinned_tiles.iter().position(|p| *p == focus) {
			self.voice_pinned_tiles.remove(pos);
		} else {
			if self.voice_pinned_tiles.len() >= 8 {
				self.voice_pinned_tiles.remove(0);
			}
			self.voice_pinned_tiles.push(focus);
		}
	}

	fn voice_participant_menu(
		&mut self,
		response: &egui::Response,
		state: &State,
		entry: &RosterEntry,
	) {
		crate::user_menu::popup(response, egui::Popup::default_response_id(response))
			.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
			.show(|ui| {
				ui.set_width(design::clamped_popup_width(ui.ctx(), 220.0));
				let id = entry.participant.user.0;
				let own = state.user.as_ref().is_some_and(|u| u.id.0 == id);
				let tile_focus = StageFocus::Participant(entry.participant.user);
				let pinned = self.voice_pinned_tiles.contains(&tile_focus);
				if ui
					.button(crate::i18n::translate(if pinned {
						"voice-unpin-tile"
					} else {
						"voice-pin-tile"
					}))
					.clicked()
				{
					self.toggle_tile_pin(tile_focus);
					ui.close();
				}
				if self.fullscreen_scope(state, tile_focus).is_some()
					&& ui
						.button(crate::i18n::translate("voice-tile-fullscreen"))
						.clicked()
				{
					self.begin_voice_fullscreen_target(state, tile_focus, response);
					ui.close();
				}
				if own {
					let mut mirror = self.voice_mirror_camera();
					if design::switch(ui, "voice-mirror-camera", None, &mut mirror).changed() {
						self.set_voice_mirror_camera(mirror);
					}
				} else {
					let disabled = self.voice_video_disabled(entry.participant.user);
					if ui
						.button(crate::i18n::translate(if disabled {
							"voice-enable-video"
						} else {
							"voice-disable-video"
						}))
						.clicked()
					{
						self.set_voice_video_disabled(entry.participant.user, !disabled);
						ui.close();
					}
				}
				ui.separator();
				if let Some(call) = state
					.voice
					.active
					.as_ref()
					.filter(|call| call.channel == entry.channel && call.guild.is_none())
					&& !own && !call.participants.iter().any(|p| p.user.0 == id)
				{
					let stop = state
						.voice
						.ringing(call.channel)
						.contains(&entry.participant.user);
					let enabled = state
						.ring_recipient(call.channel, call.request, entry.participant.user, stop)
						.is_some();
					if ui
						.add_enabled(
							enabled,
							egui::Button::new(crate::i18n::translate(if stop {
								"voice-recipient-stop-ringing"
							} else {
								"voice-recipient-ring"
							})),
						)
						.clicked()
					{
						self.ring_request =
							Some((call.channel, call.request, entry.participant.user, stop));
						ui.close();
					}
					ui.separator();
				}
				if !own && !inactive_recipient(state, entry.channel, entry.participant.user) {
					let muted = self.voice_user_locally_muted(entry.participant.user);
					if ui
						.button(crate::i18n::translate_if_key(
							&(if muted {
								crate::i18n::translate("voice-voice-participant-menu-unmute")
							} else {
								crate::i18n::translate("voice-voice-participant-menu-mute")
							}),
						))
						.on_hover_text(crate::i18n::translate(
							"voice-voice-participant-menu-silence-this-person-on-this-device-only-nobody-else-is",
						))
						.clicked()
					{
						self.set_voice_user_locally_muted(entry.participant.user, !muted);
					}
					let mut volume = self
						.voice_user_volumes
						.as_deref()
						.and_then(|values| values.iter().find(|(user, _)| *user == id))
						.map_or(100, |(_, volume)| *volume);
					let changed =
						gain_slider(ui, &mut volume, "voice-voice-participant-menu-user-volume")
							.changed();
					let reset = ui
						.add_enabled(
							volume != 100,
							egui::Button::new(crate::i18n::translate(
								"voice-voice-participant-menu-reset-volume",
							)),
						)
						.clicked();
					if changed || reset {
						self.set_voice_user_volume(
							entry.participant.user,
							if reset { 100 } else { volume },
						);
					}
					ui.separator();
				}
				let (guild, channel, user) = (entry.guild, entry.channel, entry.participant.user);
				let can_move =
					state.can_moderate_voice(guild, channel, user, VoiceChange::Move(None));
				let muted = entry.participant.server_muted;
				let can_mute =
					state.can_moderate_voice(guild, channel, user, VoiceChange::Mute(!muted));
				let deafened = entry.participant.server_deafened;
				let can_deafen =
					state.can_moderate_voice(guild, channel, user, VoiceChange::Deafen(!deafened));
				if can_move || can_mute || can_deafen {
					let enabled = !state.server_admin.pending
						&& (state.demo
							|| (state.gateway_connected && state.auth == AuthState::Authenticated));
					ui.add_enabled_ui(enabled, |ui| {
						if can_mute
							&& ui
								.button(crate::i18n::translate(if muted {
									"voice-server-unmute"
								} else {
									"voice-server-mute"
								}))
								.clicked()
						{
							self.voice_moderation =
								Some((guild, channel, user, VoiceChange::Mute(!muted)));
							ui.close();
						}
						if can_deafen
							&& ui
								.button(crate::i18n::translate(if deafened {
									"voice-server-undeafen"
								} else {
									"voice-server-deafen"
								}))
								.clicked()
						{
							self.voice_moderation =
								Some((guild, channel, user, VoiceChange::Deafen(!deafened)));
							ui.close();
						}
						if can_move {
							let move_targets: Vec<(Id, String)> = state
								.channels
								.iter()
								.filter(|target| {
									target.guild == Some(guild)
										&& matches!(target.kind, 2 | 13)
										&& target.id != channel && state.can_view(target.id)
										&& state.permission(target.id, model::permissions::CONNECT)
											== Some(true)
								})
								.map(|target| (target.id, target.name.clone()))
								.collect();
							if !move_targets.is_empty() {
								ui.menu_button(crate::i18n::translate("voice-move-to"), |ui| {
									egui::ScrollArea::vertical()
										.max_height(240.0)
										.show(ui, |ui| {
											crate::scroll::claim_wheel_content(ui);
											for (target_id, target_name) in &move_targets {
												let change = VoiceChange::Move(Some(*target_id));
												if ui.button(target_name).clicked() {
													self.voice_moderation =
														Some((guild, channel, user, change));
													ui.close();
												}
											}
										});
								});
							}
							if ui
								.button(crate::i18n::translate("voice-disconnect-member"))
								.clicked()
							{
								self.voice_moderation =
									Some((guild, channel, user, VoiceChange::Move(None)));
								ui.close();
							}
						}
					});
					ui.separator();
				}
				if let Some(user) = resolve_member(state, entry).0 {
					crate::user_menu::contents_scoped(
						ui,
						state,
						user,
						&mut self.profile,
						&mut self.user_action,
						None,
						(guild.0 != 0).then_some(guild),
					);
				}
			});
	}

	fn is_speaking(&self, state: &State, channel: Id, participant: &Participant) -> bool {
		!inactive_recipient(state, channel, participant.user)
			&& !self.voice_user_locally_muted(participant.user)
			&& !participant.muted
			&& !participant.deafened
			&& !participant.server_muted
			&& !participant.server_deafened
			&& state.voice.active.as_ref().is_some_and(|call| {
				call.channel == channel
					&& matches!(call.phase, Phase::Connected | Phase::Waiting)
					&& !call.deafened
					&& !call.server_deafened
			}) && self.voice_speaking.contains(&participant.user)
	}

	pub(super) fn voice_channel_button(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		channel: &model::Channel,
		selected: bool,
		draggable: bool,
	) -> egui::Response {
		let colors = design::palette(ui);
		let call = state
			.voice
			.active
			.as_ref()
			.filter(|c| c.channel == channel.id);
		let connected = call.is_some_and(|c| matches!(c.phase, Phase::Waiting | Phase::Connected));
		let elapsed = call.and_then(elapsed_label);
		let access = state.channel_access(channel.id);
		let viewable = !access.hidden();
		let status = state.voice_channel_status(channel.id);
		let (rect, response) = ui
			.push_id(channel.id, |ui| {
				ui.allocate_exact_size(
					egui::vec2(
						ui.available_width(),
						if status.is_some() { 52.0 } else { 34.0 },
					),
					if viewable {
						if draggable {
							egui::Sense::click_and_drag()
						} else {
							egui::Sense::click()
						}
					} else {
						egui::Sense::hover()
					},
				)
			})
			.inner;
		let bounds = rect.shrink2(egui::vec2(0.0, 1.0));
		let row = egui::Rect::from_min_size(bounds.min, egui::vec2(bounds.width(), 32.0));
		let settings_row = row;
		let mut row = row;
		row.max.x -=
			crate::channel_menu::ChannelMenu::settings_lane(state, channel.id, row.width());
		let hovered = viewable && (response.hovered() || response.has_focus());
		if selected {
			ui.painter().rect_filled(bounds, 8, colors.selected);
		} else if hovered {
			ui.painter().rect_filled(
				bounds,
				8,
				crate::design::row_highlight(ui, colors.hover, 1.0),
			);
		}
		let (unread, count) = crate::notifications::row_activity(state, channel, viewable);
		let unread_while_connected = unread && connected;
		let text_color = channel_marks::tint(
			&colors,
			access,
			if !viewable {
				Emphasis::Unavailable
			} else if connected {
				Emphasis::Connected
			} else if selected || hovered {
				Emphasis::Focused
			} else {
				Emphasis::Idle
			},
		);
		if unread_while_connected && !selected && !access.muted() {
			ui.painter().rect_filled(
				egui::Rect::from_center_size(
					egui::pos2(row.left() - 6.0, row.center().y),
					egui::vec2(4.0, 8.0),
				),
				2,
				colors.text_strong,
			);
		}
		let glyph = egui::Rect::from_center_size(
			row.left_center() + egui::vec2(18.0, 0.0),
			egui::Vec2::splat(20.0),
		);
		channel_marks::paint_glyph(
			ui.painter(),
			access,
			crate::icons::Icon::Speaker,
			glyph,
			text_color,
		);
		channel_marks::paint(ui.painter(), access, row, glyph, text_color);
		let marks = channel_marks::trailing(access);
		let guild_id = channel.guild;
		let can_open_chat = viewable && channel.kind == 2;
		let can_invite = viewable
			&& guild_id.is_some_and(|g| {
				state.can_create_server_invite(g, channel.id)
					&& !state.server_invite_pending()
					&& !state.server_action_pending()
			});
		let pointer_over_row = viewable && (hovered || ui.rect_contains_pointer(bounds));
		let quick_count = usize::from(can_open_chat) + usize::from(can_invite);
		let show_quick = pointer_over_row && quick_count > 0;
		let quick_slot_width = if quick_count > 0 {
			quick_count as f32 * 22.0 + 4.0
		} else {
			0.0
		};
		let in_channel = (channel.user_limit > 0).then(|| {
			state
				.voice
				.roster
				.iter()
				.filter(|entry| entry.channel == channel.id)
				.count()
		});
		let limit_full = in_channel.is_some_and(|n| n >= channel.user_limit as usize);
		let user_limit_text = in_channel.map(|n| {
			crate::i18n::translate_args(
				"voice-sidebar-user-limit",
				&[
					("count", &n.to_string()),
					("limit", &channel.user_limit.to_string()),
				],
			)
		});
		let limit_width = user_limit_text.as_ref().map_or(0.0, |text| {
			(text.len() as f32 * 7.2 + 14.0).clamp(36.0, 68.0)
		});
		let elapsed_width = if elapsed.is_some() { 64.0 } else { 0.0 };
		let badge_width = if count > 0 { 34.0 } else { 0.0 };
		let right_slot = (elapsed_width + limit_width).max(quick_slot_width);
		let trailing_width = right_slot + badge_width + marks;
		let mut name = egui::text::LayoutJob::simple(
			channel.name.clone(),
			egui::FontId::new(15.0, design::medium_family(ui.ctx())),
			text_color,
			(row.width() - 40.0 - trailing_width).max(10.0),
		);
		name.wrap.max_rows = 1;
		let name = ui.painter().layout_job(name);
		let name_rect = egui::Rect::from_min_size(
			egui::pos2(row.left() + 34.0, row.center().y - name.size().y * 0.5),
			egui::vec2(
				(row.width() - 40.0 - trailing_width).max(10.0),
				name.size().y,
			),
		);
		ui.painter()
			.with_clip_rect(name_rect)
			.galley(name_rect.min, name, text_color);
		if show_quick {
			let mut cursor_x = row.right() - marks - 2.0;
			if can_invite && let Some(g) = guild_id {
				cursor_x -= 22.0;
				let btn_rect = egui::Rect::from_center_size(
					egui::pos2(cursor_x + 11.0, row.center().y),
					egui::Vec2::splat(20.0),
				);
				let resp = ui.interact(
					btn_rect,
					response.id.with("voice-quick-invite"),
					egui::Sense::click(),
				);
				if resp.hovered() {
					ui.painter()
						.rect_filled(btn_rect, design::RADIUS_MICRO, colors.raised);
				}
				crate::icons::paint(
					ui.painter(),
					crate::icons::Icon::AddPeople,
					btn_rect.shrink(3.0),
					if resp.hovered() {
						colors.text_strong
					} else {
						colors.muted
					},
				);
				if resp
					.on_hover_text(crate::i18n::translate("voice-sidebar-create-invite"))
					.on_hover_cursor(egui::CursorIcon::PointingHand)
					.clicked()
				{
					self.channel_menu.invite_requested = Some((g, channel.id));
				}
			}
			if can_open_chat {
				cursor_x -= 22.0;
				let btn_rect = egui::Rect::from_center_size(
					egui::pos2(cursor_x + 11.0, row.center().y),
					egui::Vec2::splat(20.0),
				);
				let resp = ui.interact(
					btn_rect,
					response.id.with("voice-quick-chat"),
					egui::Sense::click(),
				);
				if resp.hovered() {
					ui.painter()
						.rect_filled(btn_rect, design::RADIUS_MICRO, colors.raised);
				}
				crate::icons::paint(
					ui.painter(),
					crate::icons::Icon::Forum,
					btn_rect.shrink(3.0),
					if resp.hovered() {
						colors.text_strong
					} else {
						colors.muted
					},
				);
				if resp
					.on_hover_text(crate::i18n::translate("voice-sidebar-open-chat"))
					.on_hover_cursor(egui::CursorIcon::PointingHand)
					.clicked()
				{
					self.voice_channel_open_chat_request = Some(channel.id);
				}
			}
		} else {
			if let Some(limit_text) = &user_limit_text {
				let pill_rect = egui::Rect::from_center_size(
					row.right_center() - egui::vec2(marks + elapsed_width + limit_width * 0.5, 0.0),
					egui::vec2((limit_width - 4.0).max(24.0), 18.0),
				);
				if limit_full {
					ui.painter()
						.rect_filled(pill_rect, design::RADIUS_MICRO, colors.raised);
				}
				ui.painter().text(
					pill_rect.center(),
					egui::Align2::CENTER_CENTER,
					limit_text,
					design::numeric_font(design::FONT_CAPTION),
					if limit_full {
						colors.warning
					} else {
						colors.muted
					},
				);
			}
			if let Some(elapsed) = &elapsed {
				ui.painter().text(
					row.right_center() - egui::vec2(8.0 + marks, 0.0),
					egui::Align2::RIGHT_CENTER,
					elapsed,
					design::numeric_font(design::FONT_CAPTION),
					text_color,
				);
			}
		}
		if count > 0 {
			crate::notifications::badge(
				ui,
				row.right_center() - egui::vec2(20.0 + marks + right_slot, 0.0),
				count,
				if selected {
					colors.selected
				} else if hovered {
					colors.hover
				} else {
					colors.sidebar
				},
			);
		}
		if elapsed.is_some() && ui.is_rect_visible(response.rect) && ui.input(|input| input.focused)
		{
			ui.ctx()
				.request_repaint_after(std::time::Duration::from_secs(1));
		}
		if let Some(status) = status {
			let mut job = egui::text::LayoutJob::simple(
				status.replace(['\r', '\n'], " "),
				egui::FontId::proportional(12.0),
				colors.muted,
				(row.width() - 42.0).max(1.0),
			);
			job.wrap.max_rows = 1;
			let text = ui.painter().layout_job(job);
			let position = egui::pos2(row.left() + 34.0, row.bottom());
			ui.painter()
				.with_clip_rect(bounds)
				.galley(position, text, colors.muted);
		}
		self.channel_menu
			.row_settings(ui, state, channel, settings_row, response.id);
		response.widget_info(|| {
			egui::WidgetInfo::selected(
				egui::Role::Button,
				viewable,
				selected,
				format!(
					"{} {}{}{}{}; {} {}{}",
					channel.name,
					crate::i18n::translate("voice-voice-channel-button-voice-channel"),
					channel_marks::label(access),
					if connected {
						crate::i18n::translate("voice-voice-channel-button-connected")
					} else {
						String::new()
					},
					if unread_while_connected {
						crate::i18n::translate("categories-channel-list-unread")
					} else {
						String::new()
					},
					count,
					crate::i18n::translate("categories-channel-list-notifications"),
					status.map(|value| format!("; {value}")).unwrap_or_default(),
				),
			)
		});
		response.on_hover_text_with(|| {
			let mut text = format!(
				"{} · {}{}",
				channel.name,
				crate::i18n::translate("voice-channel-hover-view"),
				channel_marks::label(access),
			);
			if connected {
				text.push_str(" · ");
				text.push_str(&crate::i18n::translate("voice-channel-hover-connected"));
			}
			if let Some(status) = status {
				text.push('\n');
				text.push_str(status);
			}
			text
		})
	}

	/// True when the camera action asks the sidebar to show the already joined channel.
	pub(super) fn voice_participant(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		entry: &RosterEntry,
	) -> bool {
		if !state.can_view(entry.channel) {
			return false;
		}
		let mut show_camera = false;
		let colors = design::palette(ui);
		let (user, name) = resolve_member(state, entry);
		ui.push_id(
			("voice-participant", entry.channel, entry.participant.user),
			|ui| {
				let draggable = !state.server_admin.pending
					&& (state.demo
						|| (state.gateway_connected && state.auth == AuthState::Authenticated))
					&& state.can_moderate_voice(
						entry.guild,
						entry.channel,
						entry.participant.user,
						VoiceChange::Move(None),
					);
				let (rect, row) = ui.allocate_exact_size(
					egui::vec2(ui.available_width(), 34.0),
					if draggable {
						egui::Sense::click_and_drag()
					} else {
						egui::Sense::click()
					},
				);
				if draggable && row.drag_started_by(egui::PointerButton::Primary) {
					row.dnd_set_drag_payload(VoiceDrag(
						entry.guild,
						entry.channel,
						entry.participant.user,
					));
				}
				row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
				let hovered = row.contains_pointer() || row.has_focus();
				if hovered {
					ui.painter().rect_filled(
						rect.shrink2(egui::vec2(0.0, 1.0)),
						8,
						crate::design::row_highlight(ui, colors.hover, 1.0),
					);
				}
				let name_color = if hovered {
					colors.text_strong
				} else {
					colors.muted
				};
				let mut inner = ui.new_child(
					egui::UiBuilder::new()
						.max_rect(rect)
						.layout(egui::Layout::left_to_right(egui::Align::Center)),
				);
				inner.spacing_mut().item_spacing.x = 6.0;
				// The name label carries the row's only tooltip.
				let avatar = match user {
					Some(user) => self.avatars.show_quiet(&mut inner, user, 28.0, state.demo),
					None => {
						let (r, response) = inner
							.allocate_exact_size(egui::Vec2::splat(28.0), egui::Sense::hover());
						design::paint_avatar(&inner, name, 28.0, r);
						response
					}
				};
				if self.is_speaking(state, entry.channel, &entry.participant) {
					speaking_avatar(&inner, &avatar, name);
				}
				let locally_muted = self.voice_user_locally_muted(entry.participant.user);
				let shown = shown_participant(state, entry);
				inner.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
					// Deafening implies muted; Discord shows only the headphones then.
					if shown.deafened || shown.server_deafened {
						status_icon(
							ui,
							crate::icons::Icon::HeadphonesSlash,
							colors.muted,
							if shown.server_deafened {
								"voice-voice-participant-deafened-by-server"
							} else {
								"voice-voice-participant-deafened"
							},
						);
					} else if shown.muted || shown.server_muted {
						status_icon(
							ui,
							crate::icons::Icon::MicrophoneSlash,
							colors.muted,
							if shown.server_muted {
								"voice-voice-participant-muted-by-server"
							} else {
								"voice-voice-participant-microphone-muted"
							},
						);
					}
					if locally_muted {
						status_icon(
							ui,
							crate::icons::Icon::Speaker,
							colors.danger,
							"voice-voice-participant-muted-for-you-on-this-device",
						);
					}
					if shown.video {
						// Cameras arrive on the call transport, not through Go Live. Outside
						// the joined call this is a status, never an implicit join or subscription.
						let available = state.voice.active.as_ref().is_some_and(|call| {
							call.channel == entry.channel
								&& matches!(call.phase, Phase::Connected | Phase::Waiting)
						}) && self.tile_has_video(
							state,
							entry.channel,
							&Tile::Participant(entry),
						);
						let key = if available {
							"watch-camera-focus"
						} else {
							"watch-camera-on"
						};
						let label = crate::i18n::translate_args(key, &[("name", name)]);
						if available {
							if crate::icons::button(ui, crate::icons::Icon::Video, 26.0, &label)
								.clicked()
							{
								self.voice_focus = Some(StageFocus::Participant(shown.user));
								show_camera = true;
							}
						} else {
							status_icon(ui, crate::icons::Icon::Video, colors.muted, &label);
						}
					}
					if entry.participant.streaming {
						let label = watch_label(state, entry.channel, name);
						let (enabled, reason) = stream_preview_watch_state(
							state,
							entry.channel,
							entry.participant.user,
						);
						let watch = ui
							.add_enabled_ui(enabled, |ui| {
								let response = ui
									.small_button(crate::i18n::translate("voice-live-badge-live"));
								response.widget_info(|| {
									egui::WidgetInfo::labeled(egui::Role::Button, enabled, &label)
								});
								response.on_hover_ui(|ui| crate::icons::wrapped_tooltip(ui, &label))
							})
							.inner
							.on_disabled_hover_text(crate::i18n::translate_if_key(reason));
						if watch.clicked() {
							self.stream_preview_watch =
								Some((entry.channel, entry.participant.user));
						}
					}
					ui.allocate_ui_with_layout(
						egui::vec2(ui.available_width(), 28.0),
						egui::Layout::left_to_right(egui::Align::Center),
						|ui| {
							ui.add(
								egui::Label::new(RichText::new(name).color(name_color))
									.truncate()
									.show_tooltip_when_elided(false)
									.selectable(false),
							)
							.on_hover_text(name);
						},
					);
				});
				self.voice_participant_menu(&row, state, entry);
				if entry.participant.streaming {
					self.stream_preview_popup(ui, &row, state, entry);
				}
				if entry.participant.streaming
					&& row.double_clicked()
					&& stream_preview_watch_state(state, entry.channel, entry.participant.user).0
				{
					if self.profile.open_user().map(|user| user.id) == Some(entry.participant.user)
					{
						self.profile.hide();
					}
					self.stream_preview_watch = Some((entry.channel, entry.participant.user));
				} else if let Some(user) = user {
					self.profile.person_click(ui, &row, None, user);
				}
			},
		);
		show_camera
	}

	fn stream_preview_popup(
		&mut self,
		ui: &mut egui::Ui,
		row: &egui::Response,
		state: &State,
		entry: &RosterEntry,
	) {
		let target = (entry.guild, entry.channel, entry.participant.user);
		let viewport = ui.ctx().content_rect();
		let popup_width =
			design::clamped_popup_width(ui.ctx(), 324.0).min((viewport.width() - 16.0).max(1.0));
		let content_width = (popup_width - 24.0).max(1.0);
		let preview_width = content_width.min((viewport.height() - 110.0).max(1.0) * 300.0 / 169.0);
		let preview_size = egui::vec2(preview_width, preview_width * 169.0 / 300.0);
		let mut tooltip = egui::Tooltip::for_enabled(row)
			.gap(8.0)
			.width(popup_width)
			.accessible_name(crate::i18n::translate("voice-stream-preview-title"));
		tooltip.popup = tooltip.popup.align(egui::RectAlign::RIGHT_START).frame(
			egui::Frame::popup(&row.ctx.style_of(row.ctx.theme()))
				.fill(design::palette(ui).raised)
				.inner_margin(12)
				.corner_radius(design::RADIUS_OVERLAY),
		);
		let open = tooltip.popup.is_open();
		if open {
			let frame = ui.ctx().cumulative_frame_nr();
			if !self
				.stream_preview_open
				.is_some_and(|(previous, last_frame)| {
					previous == target && frame <= last_frame.saturating_add(1)
				}) {
				self.stream_preview_request = Some(target);
			}
			self.stream_preview_open = Some((target, frame));
		}
		let colors = design::palette(ui);
		tooltip.show(|ui| {
			ui.set_width(content_width);
			ui.spacing_mut().item_spacing.y = 10.0;
			ui.label(
				design::semibold(
					ui,
					crate::i18n::translate("voice-stream-preview-heading"),
					design::FONT_CHAT,
				)
				.color(colors.text_strong),
			);
			let url = state
				.voice
				.preview
				.as_ref()
				.filter(|preview| (preview.guild, preview.channel, preview.user) == target)
				.and_then(|preview| preview.url.clone())
				.or_else(|| {
					state.demo.then(|| {
						format!(
							"https://cdn.discordapp.com/streams/guild:{}:{}:{}/0123456789abcdef.png",
							entry.guild, entry.channel, entry.participant.user
						)
					})
				});
			if let Some(url) = url {
				self.avatars.show_media(
					ui,
					&model::EmbedMedia {
						url: Some(url),
						width: 512,
						height: 288,
						..Default::default()
					},
					preview_size,
					state.demo,
					crate::avatars::Surface::Banner,
				);
			} else {
				let (rect, _) = ui.allocate_exact_size(preview_size, egui::Sense::hover());
				ui.painter().rect_filled(
					rect,
					design::inner_radius(design::RADIUS_OVERLAY, 12),
					colors.canvas,
				);
				let preview = state
					.voice
					.preview
					.as_ref()
					.filter(|preview| (preview.guild, preview.channel, preview.user) == target);
				if preview.is_some_and(|preview| preview.loading) {
					let size = rect.width().min(rect.height()).min(24.0);
					let response = ui.put(
						egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(size)),
						crate::design::Busy::new().color(colors.muted),
					);
					response.widget_info(|| {
						egui::WidgetInfo::labeled(
							egui::Role::Label,
							true,
							crate::i18n::translate("voice-stream-preview-loading"),
						)
					});
				} else {
					let label = preview.and_then(|preview| preview.error).map_or_else(
						|| crate::i18n::translate("voice-stream-preview-unavailable"),
						crate::i18n::translate_if_key,
					);
					let margin = egui::vec2(
						(rect.width() / 10.0).min(8.0),
						(rect.height() / 10.0).min(8.0),
					);
					ui.scope_builder(
						egui::UiBuilder::new()
							.max_rect(rect.shrink2(margin))
							.layout(egui::Layout::centered_and_justified(
								egui::Direction::TopDown,
							)),
						|ui| {
							ui.set_clip_rect(ui.clip_rect().intersect(rect));
							ui.add(
								egui::Label::new(
									RichText::new(label).size(13.0).color(colors.muted),
								)
								.wrap(),
							);
						},
					);
				}
			}
			let watching = state.voice.active.as_ref().is_some_and(|call| {
				call.channel == entry.channel && call.is_watching(entry.participant.user)
			});
			let (can_watch, disabled_reason) =
				stream_preview_watch_state(state, entry.channel, entry.participant.user);
			let (_, name) = resolve_member(state, entry);
			let label = if watching {
				crate::i18n::translate("voice-connection-watching")
			} else {
				watch_label(state, entry.channel, name)
			};
			let button = ui
				.add_enabled_ui(can_watch, |ui| {
					ui.add(egui::Button::new(label.as_str()).wrap())
				})
				.inner
				.on_disabled_hover_text(crate::i18n::translate_if_key(disabled_reason));
			if button.clicked() {
				self.stream_preview_watch = Some((entry.channel, entry.participant.user));
				ui.close();
			}
		});
		if !open
			&& self
				.stream_preview_open
				.is_some_and(|(previous, _)| previous == target)
		{
			self.stream_preview_open = None;
		}
	}

	pub(super) fn apply_stream_preview_watch(
		&mut self,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		// After a join, the continuation belongs to that exact call, never a later one.
		if let Some((generation, request, channel, user)) = self.watch_after_join {
			if let Some(call) = state.voice.active.as_ref().filter(|call| {
				state.generation == generation
					&& call.request == request
					&& call.channel == channel
					&& call.phase != Phase::Failed
			}) {
				if matches!(call.phase, Phase::Connected | Phase::Waiting) {
					self.stream_preview_watch.get_or_insert((channel, user));
					self.watch_after_join = None;
				}
			} else {
				self.watch_after_join = None;
			}
		}
		let Some((channel, user)) = self.stream_preview_watch.take() else {
			return;
		};
		if !stream_live(state, channel, user) {
			state.status = "This stream is no longer live";
			self.toasts.push(
				design::Level::Error,
				crate::i18n::translate("voice-watch-error-not-live"),
			);
			return;
		}
		match state
			.voice
			.active
			.as_ref()
			.map(|call| (call.channel, call.phase))
		{
			None => {
				if self.call_unavailable(state, channel).is_some()
					|| !self.join_stream_muted(state, channel, user, commands)
				{
					state.status = "Could not join this stream's voice channel";
					self.toasts.push(
						design::Level::Error,
						crate::i18n::translate("voice-watch-error-join"),
					);
				}
			}
			Some((active, _)) if active != channel => {
				if self.voice_switch.is_none()
					&& self
						.request_call_audio(state, channel, false, None, commands)
						.is_ok()
				{
					if let Some(switch) = &mut self.voice_switch {
						switch.watch = Some(user);
					}
				} else {
					self.toasts.push(
						design::Level::Error,
						crate::i18n::translate("voice-switch-error-destination"),
					);
				}
			}
			Some((_, Phase::Connected | Phase::Waiting)) => {
				let already = state
					.voice
					.active
					.as_ref()
					.is_some_and(|call| call.is_watching(user));
				if already {
					self.voice_focus = Some(StageFocus::Stream(user));
				} else if state.watch_stream(user).is_some() {
					self.on_stream_watched(state, user);
				} else if state.voice.active.as_ref().is_some_and(|call| {
					call.watched_streams.len() >= client_core::voice::MAX_WATCHED_STREAMS
				}) {
					self.toasts.push(
						design::Level::Error,
						crate::i18n::translate("voice-stream-limit-reached"),
					);
				} else {
					state.status = "This stream is not available in the connected voice channel";
					self.toasts.push(
						design::Level::Error,
						crate::i18n::translate("voice-watch-error-unavailable"),
					);
				}
			}
			Some((_, Phase::Failed)) => {
				self.toasts.push(
					design::Level::Error,
					crate::i18n::translate("voice-stream-preview-call-failed"),
				);
			}
			Some((_, _)) => {}
		}
	}

	/// Guild voice channel: Discord-style black stage with participant tiles and, when
	/// connected, the call control bar; otherwise a Join Voice button.
	pub(super) fn voice_channel(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		channel: Id,
		commands: &mut Vec<Command>,
	) {
		let connected = state
			.voice
			.active
			.as_ref()
			.is_some_and(|call| call.channel == channel);
		let stage = ui.available_rect_before_wrap();
		ui.painter().rect_filled(stage, 0, STAGE_FILL);
		let (rect, _) = ui.allocate_exact_size(stage.size(), egui::Sense::hover());
		let notices = self.stage_notices(state, channel, connected);
		let call_error = state
			.voice
			.active
			.as_ref()
			.filter(|c| c.channel == channel)
			.and_then(|c| c.error);
		let bottom = CONTROL_HEIGHT + 2.0 * STAGE_MARGIN;
		let bar = egui::Rect::from_min_max(
			egui::pos2(rect.left(), rect.bottom() - bottom),
			rect.right_bottom(),
		);
		let full = connected && self.voice_focus.is_some() && !self.voice_focus_participants;
		// In the call, hover chrome auto-hides after 2.5 s of pointer stillness over focused video.
		let reveal = if connected {
			self.stage_chrome_reveal(
				ui,
				rect,
				ui.rect_contains_pointer(bar),
				"voice-stage-chrome",
				self.voice_focus.is_some(),
			)
		} else {
			1.0
		};
		let body = if full {
			rect
		} else {
			egui::Rect::from_min_max(
				rect.left_top() + egui::vec2(STAGE_MARGIN, STAGE_MARGIN),
				egui::pos2(rect.right() - STAGE_MARGIN, rect.bottom() - bottom),
			)
		};
		let mut body_ui = ui.new_child(
			egui::UiBuilder::new()
				.max_rect(body)
				.layout(egui::Layout::top_down(egui::Align::Min)),
		);
		// A short stage clips notices and tiles instead of drawing them over the call bar.
		body_ui.set_clip_rect(body.intersect(ui.clip_rect()));
		if state.is_stage(channel) {
			body_ui.scope(|ui| {
				*ui.visuals_mut() = egui::Visuals::dark();
				ui.visuals_mut().override_text_color = Some(STAGE_TEXT);
				ui.visuals_mut().panel_fill = STAGE_FILL;
				egui::ScrollArea::vertical()
					.id_salt("stage-community-controls")
					.max_height((body.height() * 0.55).max(80.0))
					.show(ui, |ui| {
						crate::scroll::claim_wheel_content(ui);
						self.community_ui.stage_controls(
							ui,
							state,
							channel,
							&mut self.avatars,
							commands,
						);
					});
			});
		}
		if !full {
			stage_notices(&mut body_ui, &notices);
			call_failure(&mut body_ui, call_error, STAGE_TEXT);
		}
		if !state.can_view(channel) {
			body_ui.label(
				RichText::new(crate::i18n::translate(
					"voice-voice-channel-participant-list-unavailable-with-the-current-access",
				))
				.color(STAGE_MUTED),
			);
		} else {
			let entries = stage_participants(state, channel);
			if entries.is_empty() {
				body_ui.add_space((body_ui.available_height() * 0.4).max(0.0));
				body_ui.vertical_centered(|ui| {
					ui.label(
						design::semibold(
							ui,
							crate::i18n::translate_if_key(
								if !state.demo && !state.gateway_connected {
									"voice-voice-channel-participant-list-unavailable-while-disconnected"
								} else {
									"voice-voice-channel-no-one-s-here-yet"
								},
							),
							18.0,
						)
						.color(STAGE_TEXT),
					);
				});
			} else {
				if !state.demo && !state.gateway_connected {
					body_ui.label(
						RichText::new(crate::i18n::translate(
							"voice-voice-channel-last-known-participants-a-reconnect-to-refresh",
						))
						.small()
						.color(STAGE_MUTED),
					);
				}
				let focused_insets = StreamInsets {
					top: 8.0,
					bottom: if full { 80.0 } else { 8.0 },
					sharp_corners: full,
					overlay: false,
				};
				self.voice_chrome_hidden = 1.0 - reveal;
				self.participant_tiles(
					&mut body_ui,
					state,
					channel,
					&entries,
					false,
					focused_insets,
				);
				self.voice_chrome_hidden = 0.0;
			}
		}
		if full && (!notices.is_empty() || call_error.is_some()) {
			let notice_rect = egui::Rect::from_min_max(
				rect.left_top() + egui::vec2(STAGE_MARGIN, STAGE_MARGIN),
				egui::pos2(
					rect.right() - STAGE_MARGIN,
					(rect.bottom() - bottom).max(rect.top() + STAGE_MARGIN),
				),
			);
			let mut notice_ui = ui.new_child(
				egui::UiBuilder::new()
					.max_rect(notice_rect)
					.layout(egui::Layout::top_down(egui::Align::Min)),
			);
			notice_ui.set_clip_rect(notice_rect.intersect(ui.clip_rect()));
			egui::Frame::new()
				.fill(egui::Color32::from_black_alpha(190))
				.corner_radius(6)
				.inner_margin(egui::Margin::symmetric(10, 6))
				.show(&mut notice_ui, |ui| {
					stage_notices(ui, &notices);
					call_failure(ui, call_error, STAGE_TEXT);
				});
		}
		self.apply_watch_request(state);
		if full {
			chrome_shade(ui, rect, 96.0, false, reveal);
		}
		if connected {
			if !full || reveal > 0.0 {
				let mut bar_ui = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(
					egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
				));
				if full {
					bar_ui.set_opacity(reveal);
				}
				// In grid view, Mute, Leave, and keyboard focus remain visible without a pointer.
				self.call_controls(&mut bar_ui, state, channel, commands);
			}
		} else {
			let mut bar_ui = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(
				egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
			));
			bar_ui.horizontal_centered(|ui| {
				ui.add_space((ui.available_width() - 160.0).max(0.0) * 0.5);
				self.call_button(ui, state, channel, commands);
			});
		}
	}

	/// Which stage tiles a channel would show, in stage order.
	fn stage_tiles<'a>(
		&self,
		state: &State,
		channel: Id,
		entries: &'a [RosterEntry],
	) -> Vec<Tile<'a>> {
		let call = state
			.voice
			.active
			.as_ref()
			.filter(|call| call.channel == channel && call.phase != Phase::Failed);
		let mut tiles = Vec::with_capacity(entries.len() + 2);
		if call.is_some_and(|call| {
			self.screen.context == Some((state.generation, channel, call.request))
				&& self.screen.busy()
		}) {
			tiles.push(Tile::LocalScreen);
		}
		// Every remote share gets its own box beside its streamer's tile; watched streams
		// lead in watch order, while unwatched shares remain clickable invite tiles.
		if let Some(call) = call {
			for watched in &call.watched_streams {
				tiles.push(Tile::Stream(watched.streamer));
			}
		}
		let own = state.user.as_ref().map(|user| user.id);
		tiles.extend(
			entries
				.iter()
				.map(|entry| entry.participant.user)
				.filter(|user| {
					!call.is_some_and(|call| call.is_watching(*user)) && Some(*user) != own
				})
				.filter(|user| {
					entries
						.iter()
						.any(|entry| entry.participant.user == *user && entry.participant.streaming)
				})
				.map(Tile::Stream),
		);
		tiles.extend(entries.iter().map(Tile::Participant));
		tiles
	}

	/// True once any stage tile carries video or a live share, so the direct-message stage
	/// can grow.
	pub(super) fn stage_shows_video(&self, state: &State, channel: Id) -> bool {
		let entries = stage_participants(state, channel);
		self.stage_tiles(state, channel, &entries)
			.iter()
			.any(|tile| {
				matches!(tile, Tile::Stream(_)) || self.tile_has_video(state, channel, tile)
			})
	}

	/// Stage tiles: a best-fit paginated grid (max 24/page), multi-pin spotlight, or one enlarged
	/// video with the rest in a strip below.
	///
	/// `dm` drops the tile plates while no one shares video, matching Discord's
	/// direct-message calls where idle participants are avatars on the stage.
	fn participant_tiles(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		channel: Id,
		entries: &[RosterEntry],
		dm: bool,
		focused_insets: StreamInsets,
	) {
		const GRID_PAGE_SIZE: usize = 24;
		if self.popout_visible(ui.ctx(), state, channel, PopoutTarget::Call) {
			ui.label(
				RichText::new(crate::i18n::translate("voice-call-popout-playing"))
					.color(STAGE_MUTED),
			);
			return;
		}
		let tiles = self.stage_tiles(state, channel, entries);
		if tiles.is_empty() {
			return;
		}
		self.voice_pinned_tiles
			.retain(|pin| tiles.iter().any(|tile| tile.focus() == *pin));
		// Focus survives only while that tile still shows video; Escape restores the grid.
		let focus = self.voice_focus.filter(|focus| {
			tiles
				.iter()
				.any(|tile| tile.focus() == *focus && self.tile_has_video(state, channel, tile))
		});
		let collapse = ui.is_enabled()
			&& focus.is_some()
			&& !egui::Popup::is_any_open(ui.ctx())
			&& ui.ctx().memory(|m| m.top_modal_layer().is_none())
			&& ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
		let focus = focus.filter(|_| !collapse);
		self.voice_focus = focus;
		// A live share turns the avatar-only DM stage into boxed tiles, as in Discord.
		let video = tiles.iter().any(|tile| {
			matches!(tile, Tile::Stream(_) | Tile::LocalScreen)
				|| self.tile_has_video(state, channel, tile)
		});
		let visible: Vec<usize> = if self.voice_hide_non_video && video {
			let filtered: Vec<usize> = tiles
				.iter()
				.enumerate()
				.filter(|(_, tile)| {
					matches!(tile, Tile::Stream(_) | Tile::LocalScreen)
						|| self.tile_has_video(state, channel, tile)
						|| self.voice_pinned_tiles.contains(&tile.focus())
				})
				.map(|(i, _)| i)
				.collect();
			if filtered.is_empty() {
				(0..tiles.len()).collect()
			} else {
				filtered
			}
		} else {
			(0..tiles.len()).collect()
		};
		let frameless = dm && !video && !state.is_group_dm(channel);
		let area = ui.available_rect_before_wrap();
		if area.width() < 40.0 || area.height() < 40.0 {
			return;
		}
		let mut toggle = None;
		if let Some(focus) = focus {
			let index = tiles
				.iter()
				.position(|tile| tile.focus() == focus)
				.expect("validated focus");
			// The enlarged tile keeps the stage; everyone else becomes a small strip below it,
			// only when the pill-bar toggle asks for them.
			// A short stage drops the strip instead of squeezing the enlarged tile.
			let others: Vec<usize> = visible
				.iter()
				.copied()
				.filter(|position| *position != index)
				.collect();
			let strip = if !others.is_empty()
				&& self.voice_focus_participants
				&& area.height() >= MIN_STRIP + TILE_GAP + MIN_FOCUS
			{
				(area.height() * 0.18).clamp(MIN_STRIP, 124.0)
			} else {
				0.0
			};
			let main = egui::Rect::from_min_size(
				area.min,
				egui::vec2(
					area.width(),
					area.height() - strip - if strip > 0.0 { TILE_GAP } else { 0.0 },
				),
			);
			toggle = self.tile(
				ui,
				state,
				channel,
				&tiles[index],
				main,
				false,
				true,
				focused_insets,
			);
			if strip > 0.0 {
				let strip_rect = egui::Rect::from_min_size(
					egui::pos2(area.left(), main.bottom() + TILE_GAP),
					egui::vec2(area.width(), strip),
				);
				let mut strip_ui = ui.new_child(egui::UiBuilder::new().max_rect(strip_rect));
				strip_ui.set_clip_rect(strip_rect.intersect(ui.clip_rect()));
				let height = (strip - 18.0).max(24.0);
				let size = egui::vec2((height * 16.0 / 9.0).min(area.width()), height);
				let count = others.len();
				let width = size.x * count as f32 + TILE_GAP * count.saturating_sub(1) as f32;
				// All participants remain reachable when the focused strip is narrower than
				// the roster. Its scroll state and tile count stay bounded by this call.
				egui::ScrollArea::horizontal()
					.id_salt(("voice-focus-strip", channel))
					.auto_shrink([false, false])
					.max_height(strip)
					.show(&mut strip_ui, |ui| {
						crate::scroll::claim_wheel_content(ui);
						ui.spacing_mut().item_spacing.x = TILE_GAP;
						ui.horizontal(|ui| {
							ui.add_space(((area.width() - width) * 0.5).max(0.0));
							for pos in others {
								let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
								if ui.is_rect_visible(rect)
									&& let Some(focus) = self.tile(
										ui,
										state,
										channel,
										&tiles[pos],
										rect,
										false,
										false,
										StreamInsets::TILE,
									) {
									toggle = Some(focus);
								}
							}
						});
					});
			}
		} else if !self.voice_pinned_tiles.is_empty() {
			let pinned_idx: Vec<usize> = self
				.voice_pinned_tiles
				.iter()
				.filter_map(|pin| visible.iter().copied().find(|&i| tiles[i].focus() == *pin))
				.collect();
			let rest_idx: Vec<usize> = visible
				.iter()
				.copied()
				.filter(|i| !pinned_idx.contains(i))
				.collect();
			let strip = if !rest_idx.is_empty() && area.height() >= MIN_STRIP + TILE_GAP + MIN_FOCUS
			{
				(area.height() * 0.20).clamp(MIN_STRIP, 124.0)
			} else {
				0.0
			};
			let main = egui::Rect::from_min_size(
				area.min,
				egui::vec2(
					area.width(),
					area.height() - strip - if strip > 0.0 { TILE_GAP } else { 0.0 },
				),
			);
			let show_unpin_bar =
				pinned_idx.len() > 1 && main.width() >= 120.0 && main.height() > 180.0;
			let grid_main = if show_unpin_bar {
				let unpin_label = crate::i18n::translate("voice-unpin-all");
				let unpin_w = (ui
					.painter()
					.layout_no_wrap(
						unpin_label.clone(),
						egui::FontId::proportional(design::FONT_CAPTION),
						egui::Color32::WHITE,
					)
					.size()
					.x + 18.0)
					.min((main.width() - 8.0).max(60.0));
				let unpin_rect = egui::Rect::from_min_size(
					main.right_top() + egui::vec2(-unpin_w, 0.0),
					egui::vec2(unpin_w, 26.0),
				);
				if ui
					.put(
						unpin_rect,
						egui::Button::new(
							RichText::new(unpin_label)
								.size(design::FONT_CAPTION)
								.color(egui::Color32::WHITE),
						)
						.fill(egui::Color32::from_black_alpha(180))
						.corner_radius(design::RADIUS_MICRO),
					)
					.clicked()
				{
					self.voice_pinned_tiles.clear();
				}
				egui::Rect::from_min_max(egui::pos2(main.left(), main.top() + 32.0), main.max)
			} else {
				main
			};
			let (columns, size) = best_fit(pinned_idx.len().max(1), grid_main.size(), 680.0);
			if size.x >= 24.0 && size.y >= 24.0 {
				let rows = pinned_idx.len().div_ceil(columns);
				let content = size.y * rows as f32 + TILE_GAP * (rows as f32 - 1.0);
				let top = grid_main.top() + ((grid_main.height() - content) * 0.5).max(0.0);
				let single_pin = pinned_idx.len() == 1;
				for row in 0..rows {
					let first = row * columns;
					let in_row = (pinned_idx.len() - first).min(columns);
					let width = size.x * in_row as f32 + TILE_GAP * (in_row as f32 - 1.0);
					let mut x = grid_main.center().x - width * 0.5;
					let y = top + (size.y + TILE_GAP) * row as f32;
					for &idx in &pinned_idx[first..first + in_row] {
						let rect = egui::Rect::from_min_size(egui::pos2(x, y), size);
						x += size.x + TILE_GAP;
						if let Some(focus) = self.tile(
							ui,
							state,
							channel,
							&tiles[idx],
							rect,
							false,
							single_pin,
							StreamInsets::TILE,
						) {
							toggle = Some(focus);
						}
					}
				}
			}
			if strip > 0.0 {
				let strip_rect = egui::Rect::from_min_size(
					egui::pos2(area.left(), main.bottom() + TILE_GAP),
					egui::vec2(area.width(), strip),
				);
				let mut strip_ui = ui.new_child(egui::UiBuilder::new().max_rect(strip_rect));
				strip_ui.set_clip_rect(strip_rect.intersect(ui.clip_rect()));
				let height = (strip - 18.0).max(24.0);
				let size = egui::vec2((height * 16.0 / 9.0).min(area.width()), height);
				let count = rest_idx.len();
				let width = size.x * count as f32 + TILE_GAP * count.saturating_sub(1) as f32;
				egui::ScrollArea::horizontal()
					.id_salt(("voice-pinned-strip", channel))
					.auto_shrink([false, false])
					.max_height(strip)
					.show(&mut strip_ui, |ui| {
						crate::scroll::claim_wheel_content(ui);
						ui.spacing_mut().item_spacing.x = TILE_GAP;
						ui.horizontal(|ui| {
							ui.add_space(((area.width() - width) * 0.5).max(0.0));
							for pos in rest_idx {
								let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
								if ui.is_rect_visible(rect)
									&& let Some(focus) = self.tile(
										ui,
										state,
										channel,
										&tiles[pos],
										rect,
										false,
										false,
										StreamInsets::TILE,
									) {
									toggle = Some(focus);
								}
							}
						});
					});
			}
		} else {
			let total_pages = visible.len().div_ceil(GRID_PAGE_SIZE).max(1);
			self.voice_grid_page = self.voice_grid_page.min(total_pages - 1);
			let pager_height = if total_pages > 1 { 34.0 } else { 0.0 };
			let grid_area = egui::Rect::from_min_max(
				area.min,
				egui::pos2(area.right(), (area.bottom() - pager_height).max(area.top())),
			);
			let page_start = self.voice_grid_page * GRID_PAGE_SIZE;
			let page_end = (page_start + GRID_PAGE_SIZE).min(visible.len());
			let page_slice = &visible[page_start..page_end];
			// Pick the column count that makes the tiles largest inside the stage, so two
			// participants fill the width instead of sitting in a corner. Frameless DM avatars
			// instead keep Discord's tight spacing and shrink to fit a short panel.
			let (columns, size) = if frameless {
				frameless_fit(page_slice.len(), grid_area.size())
			} else {
				best_fit(page_slice.len(), grid_area.size(), 620.0)
			};
			if size.x >= 24.0 && size.y >= 24.0 {
				let rows = page_slice.len().div_ceil(columns);
				let content = size.y * rows as f32 + TILE_GAP * (rows as f32 - 1.0);
				let top = grid_area.top() + ((grid_area.height() - content) * 0.5).max(0.0);
				for row in 0..rows {
					let first = row * columns;
					let in_row = (page_slice.len() - first).min(columns);
					let width = size.x * in_row as f32 + TILE_GAP * (in_row as f32 - 1.0);
					let mut x = grid_area.center().x - width * 0.5;
					let y = top + (size.y + TILE_GAP) * row as f32;
					for &idx in &page_slice[first..first + in_row] {
						let rect = egui::Rect::from_min_size(egui::pos2(x, y), size);
						x += size.x + TILE_GAP;
						if let Some(focus) = self.tile(
							ui,
							state,
							channel,
							&tiles[idx],
							rect,
							frameless,
							false,
							StreamInsets::TILE,
						) {
							toggle = Some(focus);
						}
					}
				}
			}
			if total_pages > 1 {
				let pager_rect = egui::Rect::from_min_max(
					egui::pos2(area.left(), grid_area.bottom() + 4.0),
					area.max,
				);
				let mut pager_ui = ui.new_child(
					egui::UiBuilder::new()
						.max_rect(pager_rect)
						.layout(egui::Layout::left_to_right(egui::Align::Center)),
				);
				pager_ui.centered_and_justified(|ui| {
					apply_stage_visuals(ui);
					ui.horizontal(|ui| {
						ui.spacing_mut().item_spacing.x = 8.0;
						if ui
							.add_enabled(
								self.voice_grid_page > 0,
								egui::Button::new(crate::i18n::translate("voice-grid-prev")),
							)
							.clicked()
						{
							self.voice_grid_page = self.voice_grid_page.saturating_sub(1);
						}
						ui.label(
							RichText::new(crate::i18n::translate_args(
								"voice-grid-page",
								&[
									("current", &(self.voice_grid_page + 1).to_string()),
									("total", &total_pages.to_string()),
								],
							))
							.font(design::numeric_font(design::FONT_CAPTION))
							.color(STAGE_TEXT),
						);
						if ui
							.add_enabled(
								self.voice_grid_page + 1 < total_pages,
								egui::Button::new(crate::i18n::translate("voice-grid-next")),
							)
							.clicked()
						{
							self.voice_grid_page += 1;
						}
					});
				});
			}
		}
		if let Some(focus) = toggle {
			self.voice_focus = (self.voice_focus != Some(focus)).then_some(focus);
		}
	}

	fn watching(&self, state: &State, channel: Id, streamer: Id) -> bool {
		state.voice.active.as_ref().is_some_and(|call| {
			call.channel == channel && call.phase != Phase::Failed && call.is_watching(streamer)
		})
	}

	fn remote_texture(&self, user: Id) -> Option<&egui::load::SizedTexture> {
		self.voice_remote_video
			.iter()
			.find(|(id, _)| *id == user)
			.map(|(_, texture)| texture)
	}

	fn tile_has_video(&self, state: &State, channel: Id, tile: &Tile<'_>) -> bool {
		match tile {
			Tile::LocalScreen => self.screen.preview.is_some() && !self.screen.hide_local_preview,
			Tile::Stream(streamer) => self.watching(state, channel, *streamer),
			Tile::Participant(entry) => {
				let own = state
					.user
					.as_ref()
					.is_some_and(|user| user.id == entry.participant.user);
				if own {
					self.voice_camera_preview.is_some()
						&& state.voice.active.as_ref().is_some_and(|call| {
							call.channel == channel && call.camera && call.phase != Phase::Failed
						})
				} else {
					!self.voice_remote_video_blocked(entry.participant.user)
						&& entry.participant.video
						&& (self.remote_texture(entry.participant.user).is_some()
							|| self
								.voice_remote_hdr
								.iter()
								.any(|(user, _)| *user == entry.participant.user))
				}
			}
		}
	}

	/// One stage tile. Returns its focus key when a video tile is clicked to enlarge or restore.
	#[allow(clippy::too_many_arguments)] // Placement and framing flags of one tile.
	fn tile(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		channel: Id,
		tile: &Tile<'_>,
		rect: egui::Rect,
		frameless: bool,
		focused: bool,
		insets: StreamInsets,
	) -> Option<StageFocus> {
		let has_video = self.tile_has_video(state, channel, tile);
		let playing_stream = matches!(tile, Tile::Stream(_)) && has_video;
		let response = ui.interact(
			rect,
			ui.scope_id().with(("voice-tile", tile.key())),
			if playing_stream {
				egui::Sense::click_and_drag()
			} else if has_video
				|| matches!(
					tile,
					Tile::Participant(_) | Tile::Stream(_) | Tile::LocalScreen
				) {
				egui::Sense::click()
			} else {
				egui::Sense::hover()
			},
		);
		if !ui.is_rect_visible(rect) {
			return None;
		}
		let compact = rect.height() < 132.0;
		let mut stream_control_clicked = false;
		let hint = match tile {
			Tile::LocalScreen => {
				self.screen_tile(ui, state, rect, compact);
				let tile_focus = StageFocus::LocalScreen;
				let pinned = self.voice_pinned_tiles.contains(&tile_focus);
				egui::Popup::context_menu(&response)
					.width(design::clamped_popup_width(ui.ctx(), 220.0))
					.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
					.show(|ui| {
						if self.screen.phase == crate::screen::SharePhase::Live
							&& ui
								.button(crate::i18n::translate("screen-change-windows"))
								.clicked()
						{
							self.screen.open_change_source(state);
							ui.close();
						}
						if ui
							.button(crate::i18n::translate(if self.screen.hide_local_preview {
								"screen-show-local-preview"
							} else {
								"screen-hide-local-preview"
							}))
							.clicked()
						{
							self.screen.hide_local_preview = !self.screen.hide_local_preview;
							ui.close();
						}
						if ui
							.button(crate::i18n::translate(if pinned {
								"voice-unpin-tile"
							} else {
								"voice-pin-tile"
							}))
							.clicked()
						{
							self.toggle_tile_pin(tile_focus);
							ui.close();
						}
						if self.fullscreen_scope(state, tile_focus).is_some()
							&& ui
								.button(crate::i18n::translate("voice-tile-fullscreen"))
								.clicked()
						{
							self.begin_voice_fullscreen_target(state, tile_focus, &response);
							ui.close();
						}
						ui.separator();
						if ui
							.button(crate::i18n::translate("voice-share-stop"))
							.clicked()
						{
							self.screen.request = Some(crate::screen::Request::Stop);
							ui.close();
						}
					});
				self.screen.capture_status.map_or_else(
					|| crate::i18n::translate("voice-stream-local-preview"),
					crate::i18n::translate_if_key,
				)
			}
			Tile::Stream(streamer) if has_video => {
				let (toggle_fs, clicked_ctrl) = self.stream_tile(
					ui,
					state,
					rect,
					channel,
					*streamer,
					focused,
					insets,
					Some(&response),
				);
				stream_control_clicked = clicked_ctrl;
				if toggle_fs {
					self.begin_voice_fullscreen_target(
						state,
						StageFocus::Stream(*streamer),
						&response,
					);
				}
				self.stream_context_menu(&response, state, channel, *streamer, true);
				let owner = participant_user(state, channel, *streamer).map_or_else(
					|| crate::i18n::translate("voice-stream-participant"),
					|user| user.name.clone(),
				);
				format!(
					"{} · {}",
					crate::i18n::translate_args("voice-stream-owner-screen", &[("name", &owner)]),
					crate::i18n::translate("voice-stream-watching-hint"),
				)
			}
			Tile::Stream(streamer) => {
				let (can_watch, reason) = stream_preview_watch_state(state, channel, *streamer);
				let name = participant_user(state, channel, *streamer)
					.map_or_else(|| streamer.to_string(), |u| u.name.clone());
				let label = watch_label(state, channel, &name);
				let preview = state
					.voice
					.preview
					.as_ref()
					.filter(|preview| {
						preview.channel == channel
							&& preview.user == *streamer
							&& state.channel(channel).and_then(|entry| entry.guild)
								== Some(preview.guild)
					})
					.and_then(|preview| preview.url.as_deref());
				self.stream_invite_tile(ui, &response, rect, &name, can_watch, compact, preview);
				response.widget_info(|| {
					egui::WidgetInfo::labeled(egui::Role::Button, can_watch, &label)
				});
				if can_watch && response.clicked() {
					// In the call, watch directly (DM calls have no guild roster entry);
					// otherwise join the channel first, like the hover preview's button.
					if state
						.voice
						.active
						.as_ref()
						.is_some_and(|call| call.channel == channel)
					{
						self.watch_request =
							state.voice.active.as_ref().map(|call| {
								(state.generation, call.channel, call.request, *streamer)
							});
					} else {
						self.stream_preview_watch = Some((channel, *streamer));
					}
				}
				if can_watch {
					response
						.on_hover_cursor(egui::CursorIcon::PointingHand)
						.on_hover_text(label);
					return None;
				}
				crate::i18n::translate(reason)
			}
			Tile::Participant(entry) => {
				self.participant_tile(ui, state, entry, rect, frameless, compact);
				self.voice_participant_menu(&response, state, entry);
				resolve_member(state, entry).1.to_owned()
			}
		};
		if has_video {
			let label = crate::i18n::translate(if focused {
				"voice-stream-return-grid"
			} else {
				"voice-stream-enlarge"
			});
			response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
			let hover = if hint.is_empty() {
				label
			} else {
				format!("{hint} · {label}")
			};
			let zoomed_stream = match tile {
				Tile::Stream(streamer) => watched_stream_scope_for(state, *streamer)
					.and_then(|scope| self.watched_stream_ui(scope))
					.is_some_and(|entry| entry.zoom > 1.01),
				_ => false,
			};
			if !stream_control_clicked
				&& response.clicked()
				&& !response.double_clicked()
				&& !zoomed_stream
			{
				return Some(tile.focus());
			}
			response.on_hover_text(hover);
		} else if !hint.is_empty() {
			response.on_hover_text(hint);
		}
		None
	}

	fn stream_context_menu(
		&mut self,
		response: &egui::Response,
		state: &State,
		_channel: Id,
		streamer: Id,
		allow_fullscreen: bool,
	) {
		let tile_focus = StageFocus::Stream(streamer);
		let pinned = self.voice_pinned_tiles.contains(&tile_focus);
		let scope = watched_stream_scope_for(state, streamer);
		let paused_local = scope.is_some_and(|s| self.voice_stream_paused_local_for(s));
		let zoom = scope
			.and_then(|s| self.watched_stream_ui(s))
			.map_or(1.0, |e| e.zoom);
		egui::Popup::context_menu(response)
			.width(design::clamped_popup_width(&response.ctx, 240.0))
			.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
			.show(|ui| {
				self.stream_audio_controls(ui, Some(streamer));
				ui.separator();
				if ui
					.button(crate::i18n::translate(if paused_local {
						"screen-resume-stream"
					} else {
						"screen-pause-stream"
					}))
					.clicked()
				{
					if let Some(scope) = scope {
						self.set_voice_stream_paused_local_for(scope, !paused_local);
					}
					ui.close();
				}
				if zoom > 1.01
					&& ui
						.button(crate::i18n::translate("screen-zoom-reset"))
						.clicked()
				{
					if let Some(scope) = scope
						&& let Some(entry) = self.watched_stream_ui_mut(scope)
					{
						entry.zoom = 1.0;
						entry.pan = egui::Vec2::ZERO;
					}
					ui.close();
				}
				if allow_fullscreen {
					if ui
						.button(crate::i18n::translate(if pinned {
							"voice-unpin-tile"
						} else {
							"voice-pin-tile"
						}))
						.clicked()
					{
						self.toggle_tile_pin(tile_focus);
						ui.close();
					}
					if self.fullscreen_scope(state, tile_focus).is_some()
						&& ui
							.button(crate::i18n::translate("voice-tile-fullscreen"))
							.clicked()
					{
						self.begin_voice_fullscreen_target(state, tile_focus, response);
						ui.close();
					}
					if self.voice_popout_available
						&& PopoutTarget::Stream(streamer).scope(state).is_some()
						&& ui
							.button(crate::i18n::translate("voice-stream-popout-open"))
							.clicked()
					{
						self.open_voice_popout(state, PopoutTarget::Stream(streamer), response);
						ui.close();
					}
				}
				ui.separator();
				if ui
					.button(crate::i18n::translate("voice-stream-stop-watching"))
					.clicked()
				{
					self.stop_watch_scope = scope;
					ui.close();
				}
			});
	}

	fn screen_tile(&mut self, ui: &mut egui::Ui, state: &State, rect: egui::Rect, compact: bool) {
		if !ui.is_rect_visible(rect) {
			return;
		}
		let content = if self.screen.hide_local_preview {
			ui.painter().rect_filled(rect, 8, TILE_FILL);
			ui.scope_builder(
				egui::UiBuilder::new()
					.max_rect(rect.shrink(12.0))
					.layout(egui::Layout::top_down(egui::Align::Center)),
				|ui| {
					apply_stage_visuals(ui);
					ui.add_space(((rect.height() - 80.0) * 0.5).max(4.0));
					ui.label(
						RichText::new(crate::i18n::translate("screen-local-preview-hidden"))
							.size(design::FONT_CAPTION)
							.color(STAGE_MUTED),
					);
					ui.add_space(6.0);
					ui.horizontal(|ui| {
						if ui
							.button(crate::i18n::translate("screen-show-local-preview"))
							.clicked()
						{
							self.screen.hide_local_preview = false;
						}
						if self.screen.phase == crate::screen::SharePhase::Live
							&& ui
								.button(crate::i18n::translate("screen-change-windows"))
								.clicked()
						{
							self.screen.open_change_source(state);
						}
					});
				},
			);
			rect
		} else {
			self.screen.preview_painted(ui.ctx());
			self.screen
				.preview
				.as_ref()
				.map(|texture| {
					let content = fit_rect(rect, texture.size_vec2());
					ui.put(
						content,
						egui::Image::from_texture((texture.id(), content.size()))
							.corner_radius(design::RADIUS_CONTROL),
					);
					content
				})
				.unwrap_or(rect)
		};
		if !compact {
			name_badge(
				ui,
				content,
				&crate::i18n::translate("voice-stream-your-screen"),
				None,
				self.badge_opacity(),
			);
			if let Some(call) = state.voice.active.as_ref() {
				stream_viewers_badge(
					ui,
					state,
					call.channel,
					content,
					&call.stream_viewers,
					"local-stream-viewers",
					self.badge_opacity(),
				);
			}
			if !self.screen.hide_local_preview
				&& content.width() >= 200.0
				&& content.height() >= 84.0
			{
				let right_inset = if self.is_voice_fullscreen() {
					60.0
				} else {
					8.0
				};
				let mut x = content.right() - right_inset;
				let y = content.top() + 8.0;
				let max_button_w = ((x - content.left() - 16.0) * 0.5).max(80.0);
				let hide_label = crate::i18n::translate("screen-hide-local-preview");
				let hide_w = (ui
					.painter()
					.layout_no_wrap(
						hide_label.clone(),
						egui::FontId::proportional(design::FONT_CAPTION),
						egui::Color32::WHITE,
					)
					.size()
					.x + 20.0)
					.clamp(80.0, max_button_w);
				x -= hide_w;
				let hide_rect =
					egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(hide_w, 26.0));
				if ui
					.put(
						hide_rect,
						egui::Button::new(
							RichText::new(hide_label)
								.size(design::FONT_CAPTION)
								.color(egui::Color32::WHITE),
						)
						.wrap_mode(egui::TextWrapMode::Truncate)
						.fill(egui::Color32::from_black_alpha(175))
						.corner_radius(design::RADIUS_MICRO),
					)
					.clicked()
				{
					self.screen.hide_local_preview = true;
				}
				if self.screen.phase == crate::screen::SharePhase::Live && content.width() >= 320.0
				{
					let change_label = crate::i18n::translate("screen-change-windows");
					let change_w = (ui
						.painter()
						.layout_no_wrap(
							change_label.clone(),
							egui::FontId::proportional(design::FONT_CAPTION),
							egui::Color32::WHITE,
						)
						.size()
						.x + 20.0)
						.clamp(80.0, max_button_w);
					x -= change_w + 6.0;
					let change_rect =
						egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(change_w, 26.0));
					if ui
						.put(
							change_rect,
							egui::Button::new(
								RichText::new(change_label)
									.size(design::FONT_CAPTION)
									.color(egui::Color32::WHITE),
							)
							.wrap_mode(egui::TextWrapMode::Truncate)
							.fill(egui::Color32::from_black_alpha(175))
							.corner_radius(design::RADIUS_MICRO),
						)
						.clicked()
					{
						self.screen.open_change_source(state);
					}
				}
			}
		}
	}

	fn stream_quality_badge_text(
		&self,
		state: &State,
		channel: Id,
		streamer: Id,
	) -> Option<String> {
		let call = state
			.voice
			.active
			.as_ref()
			.filter(|c| c.channel == channel && c.phase != Phase::Failed)?;
		let ctx = (state.generation, channel, call.request);
		let snap = self
			.voice_diagnostics
			.get_stream(ctx, streamer)
			.or_else(|| {
				(call.watched_streams.len() == 1)
					.then(|| {
						self.voice_diagnostics
							.get(ctx, model::voice_diagnostics::ConnectionKind::ScreenReceive)
							.filter(|snap| snap.streamer.is_none())
					})
					.flatten()
			})?;
		let video = snap
			.participants
			.iter()
			.find(|p| p.user == streamer.0)
			.and_then(|p| p.video)
			.or_else(|| snap.participants.iter().find_map(|p| p.video));
		let mut parts = Vec::with_capacity(3);
		if let Some((_, h)) = video
			.and_then(|v| v.dimensions)
			.filter(|&(w, h)| w > 0 && h > 0)
		{
			parts.push(format!("{h}p"));
		} else if let Some(cfg) = snap.video.filter(|v| v.height > 0) {
			parts.push(format!("{}p", cfg.height));
		}
		let fps_milli = video
			.map(|v| v.decoded_fps_milli)
			.filter(|&f| f > 0)
			.unwrap_or(snap.decoded_fps_milli);
		if fps_milli >= 500 {
			let fps = (fps_milli + 500) / 1000;
			parts.push(format!("{fps} fps"));
		}
		if let Some(codec) = video.and_then(|v| v.codec).or(snap.received_video_codec) {
			let name = match codec {
				model::voice_settings::VideoCodec::H264 => "H.264",
				model::voice_settings::VideoCodec::H265 => "H.265",
				model::voice_settings::VideoCodec::Av1 => "AV1",
			};
			parts.push(name.to_owned());
		}
		(!parts.is_empty()).then(|| parts.join(" · "))
	}

	/// One watched screen share tile: latest decoded picture (or status), badges, and per-tile controls.
	/// Returns `(toggle_fullscreen, control_clicked)`.
	#[allow(clippy::too_many_arguments)]
	fn stream_tile(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		rect: egui::Rect,
		channel: Id,
		streamer: Id,
		focused: bool,
		insets: StreamInsets,
		hit: Option<&egui::Response>,
	) -> (bool, bool) {
		let radius: u8 = if insets.sharp_corners { 0 } else { 8 };
		if !insets.overlay
			&& self.popout_visible(ui.ctx(), state, channel, PopoutTarget::Stream(streamer))
		{
			ui.painter().rect_filled(rect, radius, TILE_FILL);
			if rect.height() >= 72.0 {
				ui.put(
					rect,
					egui::Label::new(
						RichText::new(crate::i18n::translate("voice-stream-popout-playing"))
							.color(STAGE_MUTED),
					)
					.wrap(),
				);
			}
			return (false, false);
		}
		let name = participant_user(state, channel, streamer).map_or_else(
			|| crate::i18n::translate("voice-stream-participant"),
			|user| user.name.clone(),
		);
		let scope = watched_stream_scope_for(state, streamer).filter(|scope| scope.1 == channel);
		let (current_picture, hdr_view, sdr_view, mut zoom, mut pan, mut paused_local) =
			if let Some(scope) = scope {
				let entry = self.watched_stream_ui(scope);
				let current_picture = entry.is_some_and(|e| {
					e.picture_scope == Some(scope) || (state.demo && e.picture_scope.is_none())
				});
				let hdr_view = entry.and_then(|e| e.hdr.clone());
				let sdr_view = entry.and_then(|e| e.view);
				let zoom = entry.map_or(1.0, |e| e.zoom);
				let pan = entry.map_or(egui::Vec2::ZERO, |e| e.pan);
				let paused_local = entry.is_some_and(|e| e.paused_local);
				(current_picture, hdr_view, sdr_view, zoom, pan, paused_local)
			} else {
				(false, None, None, 1.0, egui::Vec2::ZERO, false)
			};
		let zoom_enabled = current_picture && rect.height() >= 132.0;
		let mut toggle_fullscreen = false;
		let mut control_clicked = false;
		// Always paint the stage tile backdrop behind letterboxed frames.
		ui.painter().rect_filled(rect, radius, TILE_FILL);
		if current_picture && let Some(media) = &hdr_view {
			let base = fit_rect_pixels(ui, rect, media.size);
			let painted = if zoom_enabled && let Some(resp) = hit {
				let (zoomed, dbl) =
					apply_stream_zoom_pan(ui, resp, rect, base, &mut zoom, &mut pan);
				toggle_fullscreen = dbl;
				zoomed
			} else {
				base
			};
			ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
				ui.set_clip_rect(rect.intersect(ui.clip_rect()));
				media.paint(ui, painted);
			});
		} else if current_picture && let Some(texture) = sdr_view {
			let base = fit_rect_pixels(ui, rect, texture.size);
			let painted = if zoom_enabled && let Some(resp) = hit {
				let (zoomed, dbl) =
					apply_stream_zoom_pan(ui, resp, rect, base, &mut zoom, &mut pan);
				toggle_fullscreen = dbl;
				zoomed
			} else {
				base
			};
			ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
				ui.set_clip_rect(rect.intersect(ui.clip_rect()));
				let mut image = egui::Image::from_texture((texture.id, painted.size()));
				if radius > 0 {
					image = image.corner_radius(radius);
				}
				ui.put(painted, image);
			});
		} else {
			let status = self.current_stream_status(scope, state.demo);
			let label = egui::WidgetText::from(RichText::new(status).color(STAGE_MUTED))
				.into_galley(
					ui,
					Some(egui::TextWrapMode::Truncate),
					(rect.width() - 20.0).max(1.0),
					egui::TextStyle::Body,
				);
			if rect.height() >= label.size().y + 12.0 {
				ui.painter().with_clip_rect(rect).galley(
					rect.center() - label.size() * 0.5,
					label,
					STAGE_MUTED,
				);
			}
		}
		let chrome_top = (rect.top() + (insets.top - 8.0).max(0.0)).min(rect.bottom());
		let chrome_bottom = (rect.bottom() - (insets.bottom - 8.0).max(0.0)).max(chrome_top);
		let chrome_rect = egui::Rect::from_min_max(
			egui::pos2(rect.left(), chrome_top),
			egui::pos2(rect.right(), chrome_bottom),
		);
		let watched_meta = state
			.voice
			.active
			.as_ref()
			.filter(|call| call.channel == channel)
			.and_then(|call| call.watched_stream(streamer));
		let remote_paused = watched_meta.is_some_and(|w| w.paused);
		if paused_local && rect.height() >= 72.0 {
			ui.painter()
				.rect_filled(rect, radius, egui::Color32::from_black_alpha(150));
			ui.scope_builder(
				egui::UiBuilder::new()
					.max_rect(chrome_rect)
					.layout(egui::Layout::top_down(egui::Align::Center)),
				|ui| {
					apply_stage_visuals(ui);
					ui.add_space(((chrome_rect.height() - 56.0) * 0.5).max(8.0));
					ui.label(
						RichText::new(crate::i18n::translate("screen-stream-paused-local"))
							.size(13.0)
							.color(egui::Color32::WHITE),
					);
					ui.add_space(4.0);
					if ui
						.button(crate::i18n::translate("screen-resume-stream"))
						.clicked()
					{
						paused_local = false;
						control_clicked = true;
					}
				},
			);
		} else if remote_paused && rect.height() >= 72.0 {
			ui.painter()
				.rect_filled(rect, radius, egui::Color32::from_black_alpha(135));
			ui.scope_builder(
				egui::UiBuilder::new()
					.max_rect(chrome_rect)
					.layout(egui::Layout::top_down(egui::Align::Center)),
				|ui| {
					ui.add_space(((chrome_rect.height() - 24.0) * 0.5).max(8.0));
					ui.label(
						RichText::new(crate::i18n::translate("voice-stream-paused-remote"))
							.size(13.0)
							.color(egui::Color32::WHITE),
					);
				},
			);
		}
		let opacity = self.badge_opacity();
		// Even a small strip-sized share names whose screen it is while chrome is visible.
		if chrome_rect.height() >= 72.0 && opacity > 0.0 {
			name_badge(
				ui,
				chrome_rect,
				&crate::i18n::translate_args("voice-stream-owner-screen", &[("name", &name)]),
				None,
				opacity,
			);
			if let Some(meta) = watched_meta {
				stream_viewers_badge(
					ui,
					state,
					channel,
					chrome_rect,
					&meta.viewers,
					("watched-stream-viewers", streamer.0),
					opacity,
				);
			}
			// Top-right corner: leave room for fullscreen's 40x40 exit button when overlaid.
			let mut right_x = if insets.overlay {
				chrome_rect.right() - 60.0
			} else {
				chrome_rect.right() - 8.0
			};
			let top_y = if insets.overlay {
				rect.top() + 19.0
			} else {
				chrome_rect.top() + 8.0
			};
			// Multi-stream / grid tiles (>= 220px wide) show compact non-overlapping hover actions.
			if !focused
				&& !insets.overlay
				&& chrome_rect.width() >= 220.0
				&& chrome_rect.height() >= 110.0
			{
				let audio_popup_id =
					ui.make_persistent_id(("stream-tile-audio", channel, streamer));
				let audio_open = egui::Popup::is_id_open(ui.ctx(), audio_popup_id);
				if ui.rect_contains_pointer(rect) || audio_open {
					const BTN: f32 = 28.0;
					const GAP: f32 = 4.0;
					let colors = stage_palette();
					let stop_rect = egui::Rect::from_min_size(
						egui::pos2(right_x - BTN, top_y),
						egui::Vec2::splat(BTN),
					);
					let fs_rect = egui::Rect::from_min_size(
						egui::pos2(stop_rect.left() - GAP - BTN, top_y),
						egui::Vec2::splat(BTN),
					);
					let audio_rect = egui::Rect::from_min_size(
						egui::pos2(fs_rect.left() - GAP - BTN, top_y),
						egui::Vec2::splat(BTN),
					);
					let pause_rect = egui::Rect::from_min_size(
						egui::pos2(audio_rect.left() - GAP - BTN, top_y),
						egui::Vec2::splat(BTN),
					);
					right_x = pause_rect.left() - 6.0;

					let stop_label = crate::i18n::translate("voice-stream-stop-watching");
					let stop_resp = ui.interact(
						stop_rect,
						ui.make_persistent_id(("stream-tile-stop", channel, streamer)),
						egui::Sense::click(),
					);
					ui.painter().rect_filled(
						stop_rect,
						6,
						if stop_resp.hovered() {
							colors.danger_fill()
						} else {
							egui::Color32::from_black_alpha(180)
						},
					);
					crate::icons::paint(
						ui.painter(),
						crate::icons::Icon::Close,
						stop_rect.shrink(7.0),
						egui::Color32::WHITE,
					);
					design::focus_outline(ui, &stop_resp, 6);
					stop_resp.widget_info(|| {
						egui::WidgetInfo::labeled(egui::Role::Button, true, &stop_label)
					});
					if stop_resp.on_hover_text(stop_label).clicked() {
						self.stop_watch_scope = scope;
						control_clicked = true;
					}

					let fs_label = crate::i18n::translate("voice-tile-fullscreen");
					let fs_resp = ui.interact(
						fs_rect,
						ui.make_persistent_id(("stream-tile-fs", channel, streamer)),
						egui::Sense::click(),
					);
					ui.painter().rect_filled(
						fs_rect,
						6,
						egui::Color32::from_black_alpha(if fs_resp.hovered() { 220 } else { 180 }),
					);
					crate::icons::paint(
						ui.painter(),
						crate::icons::Icon::Fullscreen,
						fs_rect.shrink(7.0),
						egui::Color32::WHITE,
					);
					design::focus_outline(ui, &fs_resp, 6);
					fs_resp.widget_info(|| {
						egui::WidgetInfo::labeled(egui::Role::Button, true, &fs_label)
					});
					if fs_resp.on_hover_text(fs_label).clicked() {
						toggle_fullscreen = true;
						control_clicked = true;
					}

					let silenced = self.voice_stream_volume_for(streamer) == 0;
					let audio_label = crate::i18n::translate("voice-stream-tile-stream-audio");
					let audio_resp = ui.interact(
						audio_rect,
						ui.make_persistent_id(("stream-tile-audio-btn", channel, streamer)),
						egui::Sense::click(),
					);
					ui.painter().rect_filled(
						audio_rect,
						6,
						egui::Color32::from_black_alpha(if audio_resp.hovered() || audio_open {
							220
						} else {
							180
						}),
					);
					crate::icons::paint(
						ui.painter(),
						if silenced {
							crate::icons::Icon::SpeakerSlash
						} else {
							crate::icons::Icon::Speaker
						},
						audio_rect.shrink(7.0),
						if silenced {
							colors.danger
						} else {
							egui::Color32::WHITE
						},
					);
					design::focus_outline(ui, &audio_resp, 6);
					audio_resp.widget_info(|| {
						egui::WidgetInfo::labeled(egui::Role::Button, true, &audio_label)
					});
					if audio_resp.clicked() {
						control_clicked = true;
					}
					let audio_resp = audio_resp.on_hover_text(audio_label);
					egui::Popup::menu(&audio_resp)
						.id(audio_popup_id)
						.width(design::clamped_popup_width(ui.ctx(), 240.0))
						.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
						.show(|ui| self.stream_audio_controls(ui, Some(streamer)));

					let pause_label = crate::i18n::translate(if paused_local {
						"screen-resume-stream"
					} else {
						"screen-pause-stream"
					});
					let pause_resp = ui.interact(
						pause_rect,
						ui.make_persistent_id(("stream-tile-pause", channel, streamer)),
						egui::Sense::click(),
					);
					ui.painter().rect_filled(
						pause_rect,
						6,
						egui::Color32::from_black_alpha(if pause_resp.hovered() {
							220
						} else {
							180
						}),
					);
					crate::icons::paint(
						ui.painter(),
						if paused_local {
							crate::icons::Icon::Play
						} else {
							crate::icons::Icon::Pause
						},
						pause_rect.shrink(7.0),
						if paused_local {
							colors.accent
						} else {
							egui::Color32::WHITE
						},
					);
					design::focus_outline(ui, &pause_resp, 6);
					pause_resp.widget_info(|| {
						egui::WidgetInfo::labeled(egui::Role::Button, true, &pause_label)
					});
					if pause_resp.on_hover_text(pause_label).clicked() {
						paused_local = !paused_local;
						control_clicked = true;
					}
				}
			}
			if zoom > 1.01 && (right_x - chrome_rect.left()) >= 220.0 {
				let reset_label = format!(
					"{} ({:.1}x)",
					crate::i18n::translate("screen-zoom-reset"),
					zoom
				);
				let reset_w = (ui
					.painter()
					.layout_no_wrap(
						reset_label.clone(),
						egui::FontId::proportional(design::FONT_CAPTION),
						egui::Color32::WHITE,
					)
					.size()
					.x + 18.0)
					.min((right_x - chrome_rect.left() - 8.0).max(60.0));
				let reset_rect = egui::Rect::from_min_size(
					egui::pos2(right_x - reset_w, top_y),
					egui::vec2(reset_w, 26.0),
				);
				right_x = reset_rect.left() - 6.0;
				if ui
					.put(
						reset_rect,
						egui::Button::new(
							RichText::new(reset_label)
								.size(design::FONT_CAPTION)
								.color(egui::Color32::WHITE),
						)
						.fill(egui::Color32::from_black_alpha(180))
						.corner_radius(design::RADIUS_MICRO),
					)
					.on_hover_text(crate::i18n::translate("screen-zoom-hint"))
					.clicked()
				{
					zoom = 1.0;
					pan = egui::Vec2::ZERO;
					control_clicked = true;
				}
			}
			if ui.rect_contains_pointer(rect)
				&& chrome_rect.width() >= 220.0
				&& let Some(quality) = self.stream_quality_badge_text(state, channel, streamer)
			{
				let mut painter = ui.painter().clone();
				painter.multiply_opacity(opacity);
				let font = egui::FontId::new(design::FONT_CAPTION, design::medium_family(ui.ctx()));
				let galley = painter.layout_no_wrap(quality, font, STAGE_TEXT);
				let pill_w =
					(galley.size().x + 14.0).min((right_x - chrome_rect.left() - 120.0).max(0.0));
				if pill_w >= galley.size().x + 12.0 {
					let pill_rect = egui::Rect::from_min_size(
						egui::pos2(right_x - pill_w, top_y + 1.0),
						egui::vec2(pill_w, 24.0),
					);
					painter.rect_filled(
						pill_rect,
						design::RADIUS_MICRO,
						egui::Color32::from_black_alpha(160),
					);
					painter.galley(
						egui::pos2(
							pill_rect.left() + 7.0,
							pill_rect.center().y - galley.size().y * 0.5,
						),
						galley,
						STAGE_TEXT,
					);
				}
			}
		}
		if self.stream_audio_issue(scope) && rect.width() >= 100.0 && rect.height() >= 34.0 {
			let width = (rect.width() - 16.0).min(270.0);
			let clicked = ui
				.scope(|ui| {
					apply_stage_visuals(ui);
					ui.put(
						egui::Rect::from_min_size(
							chrome_rect.left_top() + egui::vec2(8.0, 38.0),
							egui::vec2(width, 26.0),
						),
						egui::Button::new(crate::i18n::translate(
							"voice-stream-audio-output-failed",
						))
						.truncate(),
					)
					.on_hover_text("Choose another output device in Voice & Video")
					.clicked()
				})
				.inner;
			if clicked {
				self.exit_voice_fullscreen();
				self.open_voice_settings();
				control_clicked = true;
			}
		}
		if let Some(scope) = scope
			&& let Some(entry) = self.ensure_watched_stream_ui(scope)
		{
			entry.zoom = zoom;
			entry.pan = pan;
			entry.paused_local = paused_local;
		}
		// Fullscreen has no call bar, so it keeps its own bottom-right controls while visible.
		if insets.overlay && opacity > 0.0 {
			self.stream_overlay_controls(ui, rect, state, streamer, opacity);
		}
		(toggle_fullscreen, control_clicked)
	}

	/// Bottom-right actions over a fullscreen share: Pause, Stream Audio, and Stop Watching.
	fn stream_overlay_controls(
		&mut self,
		ui: &mut egui::Ui,
		rect: egui::Rect,
		state: &State,
		streamer: Id,
		opacity: f32,
	) {
		if rect.width() < 96.0 || rect.height() < 54.0 || opacity <= 0.0 {
			return;
		}
		let scope = watched_stream_scope_for(state, streamer);
		let paused_local = scope.is_some_and(|s| self.voice_stream_paused_local_for(s));
		let height = 40.0;
		let stop_label = crate::i18n::translate("voice-stream-stop-watching");
		let stop = egui::Rect::from_min_size(
			rect.right_bottom() - egui::vec2(12.0 + height, 12.0 + height),
			egui::Vec2::splat(height),
		);
		let audio = egui::Rect::from_min_size(
			stop.left_top() - egui::vec2(8.0 + height, 0.0),
			egui::Vec2::splat(height),
		);
		let colors = stage_palette();
		let bar_bounds = egui::Rect::from_min_max(
			egui::pos2((audio.left() - 8.0 - height).max(rect.left()), stop.top()),
			stop.max,
		);
		let mut overlay_ui = ui.new_child(egui::UiBuilder::new().max_rect(bar_bounds));
		overlay_ui.set_opacity(opacity);
		if rect.width() >= 156.0 {
			let pause = egui::Rect::from_min_size(
				audio.left_top() - egui::vec2(8.0 + height, 0.0),
				egui::Vec2::splat(height),
			);
			let pause_resp = overlay_ui.allocate_rect(pause, egui::Sense::click());
			overlay_ui.painter().rect_filled(
				pause,
				design::RADIUS_CONTROL,
				egui::Color32::from_black_alpha(if pause_resp.hovered() { 220 } else { 170 }),
			);
			let pause_label = crate::i18n::translate(if paused_local {
				"screen-resume-stream"
			} else {
				"screen-pause-stream"
			});
			crate::icons::paint(
				overlay_ui.painter(),
				if paused_local {
					crate::icons::Icon::Play
				} else {
					crate::icons::Icon::Pause
				},
				pause.shrink(10.0),
				if paused_local {
					colors.accent
				} else {
					egui::Color32::WHITE
				},
			);
			design::focus_outline(&overlay_ui, &pause_resp, design::RADIUS_CONTROL);
			pause_resp
				.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &pause_label));
			if pause_resp.on_hover_text(pause_label).clicked()
				&& let Some(scope) = scope
			{
				self.set_voice_stream_paused_local_for(scope, !paused_local);
			}
		}
		let response = overlay_ui.allocate_rect(audio, egui::Sense::click());
		overlay_ui.painter().rect_filled(
			audio,
			design::RADIUS_CONTROL,
			egui::Color32::from_black_alpha(if response.hovered() { 220 } else { 170 }),
		);
		let silenced = self.voice_stream_volume_for(streamer) == 0;
		crate::icons::paint(
			overlay_ui.painter(),
			if silenced {
				crate::icons::Icon::SpeakerSlash
			} else {
				crate::icons::Icon::Speaker
			},
			audio.shrink(10.0),
			if silenced {
				colors.danger
			} else {
				egui::Color32::WHITE
			},
		);
		design::focus_outline(&overlay_ui, &response, design::RADIUS_CONTROL);
		let audio_label = crate::i18n::translate("voice-stream-tile-stream-audio");
		response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &audio_label));
		let response = response.on_hover_text(audio_label);
		egui::Popup::menu(&response)
			.width(design::clamped_popup_width(overlay_ui.ctx(), 240.0))
			.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
			.show(|ui| self.stream_audio_controls(ui, Some(streamer)));
		let response = overlay_ui.allocate_rect(stop, egui::Sense::click());
		overlay_ui.painter().rect_filled(
			stop,
			design::RADIUS_CONTROL,
			if response.hovered() {
				colors.danger_fill()
			} else {
				egui::Color32::from_black_alpha(170)
			},
		);
		crate::icons::paint(
			overlay_ui.painter(),
			crate::icons::Icon::Close,
			stop.shrink(10.0),
			egui::Color32::WHITE,
		);
		design::focus_outline(&overlay_ui, &response, design::RADIUS_CONTROL);
		response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &stop_label));
		if response.on_hover_text(stop_label).clicked() {
			self.stop_watch_scope = scope;
		}
	}

	/// Separate stream identity, live state, and the primary action.
	#[allow(clippy::too_many_arguments)] // Geometry, identity and watch affordance for one tile.
	fn stream_invite_tile(
		&mut self,
		ui: &egui::Ui,
		response: &egui::Response,
		rect: egui::Rect,
		name: &str,
		enabled: bool,
		compact: bool,
		preview: Option<&str>,
	) {
		let colors = stage_palette();
		let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
		painter.rect(
			rect,
			design::RADIUS_CONTROL,
			TILE_FILL,
			egui::Stroke::new(1.0, egui::Color32::from_white_alpha(16)),
			egui::StrokeKind::Inside,
		);
		let card = fit_rect(rect, egui::vec2(16.0, 9.0));
		let has_preview =
			preview.is_some_and(|url| self.avatars.paint_retained_stream_preview(ui, url, card));
		if has_preview {
			painter.rect_filled(card, 8, egui::Color32::from_black_alpha(150));
		}
		let painter = painter.with_clip_rect(card.intersect(ui.clip_rect()));
		let strong = if enabled { STAGE_TEXT } else { STAGE_MUTED };
		let text = |label: String, width: f32, size: f32, color| {
			let mut job = egui::text::LayoutJob::simple_singleline(
				label,
				egui::FontId::new(size, design::medium_family(ui.ctx())),
				color,
			);
			job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
			painter.layout_job(job)
		};
		if card.height() >= 54.0 {
			let badge = text(
				crate::i18n::translate("stream-card-live"),
				48.0,
				design::FONT_CAPTION,
				egui::Color32::WHITE,
			);
			let badge_pos = card.right_top() + egui::vec2(-badge.size().x - 11.0, 9.0);
			painter.rect_filled(
				egui::Rect::from_min_size(badge_pos, badge.size()).expand2(egui::vec2(5.0, 2.0)),
				design::RADIUS_MICRO,
				colors.danger_fill(),
			);
			painter.galley(badge_pos, badge, egui::Color32::WHITE);
			let owner = text(
				name.to_owned(),
				card.width() - 75.0,
				design::FONT_BODY,
				STAGE_TEXT,
			);
			painter.galley(card.left_top() + egui::vec2(10.0, 8.0), owner, STAGE_TEXT);
		}
		let center = card.center();
		if !has_preview && !compact && card.height() >= 124.0 {
			let tile = egui::Rect::from_center_size(
				center - egui::vec2(0.0, 16.0),
				egui::Vec2::splat(44.0),
			);
			painter.rect_filled(tile, design::RADIUS_MICRO, PILL_FILL);
			crate::icons::paint(
				&painter,
				crate::icons::Icon::ScreenShare,
				tile.shrink(10.0),
				STAGE_MUTED,
			);
		}
		let action = text(
			crate::i18n::translate("stream-card-watch"),
			card.width() - 24.0,
			design::FONT_BODY,
			strong,
		);
		let action_center = if card.height() >= 124.0 {
			center + egui::vec2(0.0, 29.0)
		} else {
			card.center_bottom() - egui::vec2(0.0, 14.0)
		};
		let button =
			egui::Rect::from_center_size(action_center, action.size() + egui::vec2(20.0, 8.0));
		painter.rect_filled(
			button,
			design::RADIUS_MICRO,
			egui::Color32::from_white_alpha(if response.hovered() || response.has_focus() {
				62
			} else {
				34
			}),
		);
		painter.galley(action_center - action.size() * 0.5, action, strong);
		design::focus_outline(ui, response, design::RADIUS_CONTROL);
	}

	fn stream_audio_controls(&mut self, ui: &mut egui::Ui, streamer: Option<Id>) {
		ui.set_width(design::clamped_popup_width(ui.ctx(), 220.0));
		if let Some(streamer) = streamer {
			let mut muted = self.voice_stream_muted_for(streamer);
			if design::switch(
				ui,
				"voice-stream-audio-controls-mute-stream-audio",
				None,
				&mut muted,
			)
			.changed()
			{
				self.set_voice_stream_muted_for(streamer, muted);
			}
			let mut level = self.voice_stream_level_for(streamer);
			if gain_slider(ui, &mut level, "voice-stream-audio-controls-stream-volume").changed() {
				self.set_voice_stream_volume_for(streamer, level);
			}
			if level != 100 && design::text_action(ui, "voice-stream-volume-reset").clicked() {
				self.set_voice_stream_volume_for(streamer, 100);
			}
		} else {
			design::switch(
				ui,
				"voice-stream-audio-controls-mute-stream-audio",
				None,
				&mut self.voice_stream_muted,
			);
			let level = self.voice_stream_volume.get_or_insert(100);
			gain_slider(ui, level, "voice-stream-audio-controls-stream-volume");
			if *level != 100 && design::text_action(ui, "voice-stream-volume-reset").clicked() {
				*level = 100;
			}
		}
	}

	fn stop_current_watch(&mut self, state: &mut State, scope: StreamScope) {
		if watched_stream_scope_for(state, scope.3) == Some(scope) {
			state.stop_watching_stream(scope.3);
			self.voice_streams.retain(|entry| entry.scope != scope);
			self.voice_pinned_tiles
				.retain(|pin| *pin != StageFocus::Stream(scope.3));
			if self.voice_focus == Some(StageFocus::Stream(scope.3)) {
				self.voice_focus = None;
				self.voice_focus_participants = false;
			}
			// Returning from 2+ watched streams to 1 keeps the sole remaining stream focused cleanly.
			if let Some(call) = state.voice.active.as_ref()
				&& call.watched_streams.len() == 1
				&& let Some(remaining) = call.primary_watched_stream()
				&& self.voice_pinned_tiles.len() == 1
				&& self.voice_pinned_tiles[0] == StageFocus::Stream(remaining)
			{
				self.voice_pinned_tiles.clear();
				self.voice_focus = Some(StageFocus::Stream(remaining));
			}
		}
	}

	fn stop_all_watches(&mut self, state: &mut State) {
		state.stop_watching_all();
		self.voice_streams.clear();
		self.voice_pinned_tiles
			.retain(|pin| !matches!(pin, StageFocus::Stream(_)));
		if matches!(self.voice_focus, Some(StageFocus::Stream(_))) {
			self.voice_focus = None;
			self.voice_focus_participants = false;
		}
	}

	fn on_stream_watched(&mut self, state: &State, user: Id) {
		let Some(call) = state.voice.active.as_ref() else {
			return;
		};
		if call.watched_streams.len() <= 1 {
			self.voice_focus = Some(StageFocus::Stream(user));
		} else {
			self.voice_focus = None;
			self.voice_focus_participants = false;
			for watched in &call.watched_streams {
				let focus = StageFocus::Stream(watched.streamer);
				if !self.voice_pinned_tiles.contains(&focus) && self.voice_pinned_tiles.len() < 8 {
					self.voice_pinned_tiles.push(focus);
				}
			}
		}
	}

	/// Pin all currently watched streams into the multi-stream spotlight grid (offline demo helper).
	#[cfg(feature = "demo")]
	pub fn pin_watched_streams(&mut self, state: &State) {
		let Some(call) = state.voice.active.as_ref() else {
			return;
		};
		self.voice_focus = None;
		self.voice_focus_participants = false;
		self.voice_pinned_tiles.clear();
		for watched in &call.watched_streams {
			let focus = StageFocus::Stream(watched.streamer);
			if self.voice_pinned_tiles.len() < 8 {
				self.voice_pinned_tiles.push(focus);
			}
		}
	}

	/// Apply a tile's watch click once the stage has mutable state again.
	pub(super) fn apply_watch_request(&mut self, state: &mut State) {
		if let Some(scope) = self.stop_watch_scope.take() {
			self.stop_current_watch(state, scope);
		}
		if let Some((generation, channel, request, user)) = self.watch_request.take()
			&& generation == state.generation
			&& state
				.voice
				.active
				.as_ref()
				.is_some_and(|call| call.channel == channel && call.request == request)
			&& stream_live(state, channel, user)
			&& state.watch_stream(user).is_some()
		{
			self.on_stream_watched(state, user);
		}
	}
	pub(super) fn apply_ring_request(&mut self, state: &mut State, commands: &mut Vec<Command>) {
		if let Some((channel, request, recipient, stop)) = self.ring_request.take()
			&& let Some(command) = state.ring_recipient(channel, request, recipient, stop)
		{
			state.voice.ring_error = None;
			commands.push(command);
		}
	}

	fn participant_tile(
		&mut self,
		ui: &mut egui::Ui,
		state: &State,
		entry: &RosterEntry,
		rect: egui::Rect,
		frameless: bool,
		compact: bool,
	) {
		let size = rect.size();
		let (user, name) = resolve_member(state, entry);
		let colors = stage_palette();
		let own = state
			.user
			.as_ref()
			.is_some_and(|user| user.id == entry.participant.user);
		let call = state
			.voice
			.active
			.as_ref()
			.filter(|call| call.channel == entry.channel && call.phase != Phase::Failed);
		let inactive = inactive_recipient(state, entry.channel, entry.participant.user);
		let disabled_video = !own && self.voice_remote_video_blocked(entry.participant.user);
		let video = if own && call.is_some_and(|call| call.camera) {
			self.voice_camera_preview.as_ref().map(|texture| {
				(
					texture.id(),
					texture.size_vec2(),
					self.voice_mirror_camera(),
				)
			})
		} else if !disabled_video && entry.participant.video {
			self.remote_texture(entry.participant.user)
				.map(|texture| (texture.id, texture.size, false))
		} else {
			None
		};
		let hdr = (!own && !disabled_video && entry.participant.video)
			.then(|| {
				self.voice_remote_hdr
					.iter()
					.find(|(user, _)| *user == entry.participant.user)
			})
			.flatten()
			.map(|(_, media)| media);
		let has_video = video.is_some() || hdr.is_some();
		if !frameless {
			ui.painter().rect(
				rect,
				design::RADIUS_CONTROL,
				TILE_FILL,
				egui::Stroke::new(1.0, egui::Color32::from_white_alpha(16)),
				egui::StrokeKind::Inside,
			);
		}
		if let Some(media) = hdr {
			if rect.is_positive() && media.size.x > 0.0 && media.size.y > 0.0 {
				let scale = (rect.width() / media.size.x).min(rect.height() / media.size.y);
				media.paint(
					ui,
					egui::Rect::from_center_size(rect.center(), media.size * scale),
				);
			}
		} else if let Some((id, image, mirror)) = video {
			cover_image(ui, rect, id, image, mirror, design::RADIUS_CONTROL);
		}
		if disabled_video && entry.participant.video && !compact && rect.width() >= 110.0 {
			let label = crate::i18n::translate("voice-video-disabled-badge");
			let galley = ui.painter().layout_no_wrap(
				label,
				egui::FontId::proportional(design::FONT_CAPTION),
				STAGE_MUTED,
			);
			let badge_w = (galley.size().x + 12.0).min((rect.width() - 16.0).max(24.0));
			let badge = egui::Rect::from_min_size(
				rect.left_top() + egui::vec2(8.0, 8.0),
				egui::vec2(badge_w, 20.0),
			);
			ui.painter().rect_filled(
				badge,
				design::RADIUS_MICRO,
				egui::Color32::from_black_alpha(170),
			);
			ui.painter().with_clip_rect(badge).galley(
				badge.center() - galley.size() * 0.5,
				galley,
				STAGE_MUTED,
			);
		}
		if self
			.voice_pinned_tiles
			.contains(&StageFocus::Participant(entry.participant.user))
			&& !compact
			&& rect.width() >= 80.0
		{
			let pin_rect = egui::Rect::from_min_size(
				rect.right_top() + egui::vec2(-28.0, 8.0),
				egui::Vec2::splat(20.0),
			);
			ui.painter().rect_filled(
				pin_rect,
				design::RADIUS_MICRO,
				egui::Color32::from_black_alpha(170),
			);
			crate::icons::paint(
				ui.painter(),
				crate::icons::Icon::Pin,
				pin_rect.shrink(3.0),
				colors.accent,
			);
		}
		let speaking = self.is_speaking(state, entry.channel, &entry.participant);
		let avatar_size = tile_avatar(size, frameless);
		let ringing = inactive
			&& state
				.voice
				.ringing(entry.channel)
				.contains(&entry.participant.user);
		let offset = if compact {
			0.0
		} else if frameless {
			14.0
		} else {
			10.0
		};
		let avatar_rect = egui::Rect::from_center_size(
			rect.center() - egui::vec2(0.0, offset),
			egui::Vec2::splat(avatar_size),
		);
		let mut avatar_ui = ui.new_child(egui::UiBuilder::new().max_rect(avatar_rect));
		if has_video {
			avatar_ui.set_opacity(0.0);
		} else if ringing {
			// Only a ringing recipient keeps a faded seat before joining.
			avatar_ui.set_opacity(0.45);
		}
		if ringing && !has_video {
			ringing_pulse(ui, avatar_rect);
		}
		let avatar = if let Some(user) = user {
			self.avatars
				.show(&mut avatar_ui, user, avatar_size, state.demo)
		} else {
			design::avatar(&mut avatar_ui, name, avatar_size)
		};
		// Mute state reads as Discord's red ring plus the matching slashed glyph.
		let shown = shown_participant(state, entry);
		let silenced = if inactive {
			None
		} else if shown.deafened || shown.server_deafened {
			Some(crate::icons::Icon::HeadphonesSlash)
		} else if shown.muted || shown.server_muted {
			Some(crate::icons::Icon::MicrophoneSlash)
		} else if self.voice_user_locally_muted(entry.participant.user) {
			// Silenced on this device only; the speaker glyph separates it from a microphone mute.
			Some(crate::icons::Icon::Speaker)
		} else {
			None
		};
		if let Some(icon) = silenced
			&& !has_video
		{
			ui.painter().circle_stroke(
				avatar.rect.center(),
				avatar.rect.width() * 0.5 + 2.0,
				egui::Stroke::new(2.0, colors.danger),
			);
			// The badge scales down with small avatars so it never hides the face.
			let radius = (avatar_size * 0.2).clamp(7.0, 12.0);
			let badge = avatar.rect.right_bottom() - egui::Vec2::splat(avatar_size * 0.14);
			ui.painter().circle_filled(badge, radius, STAGE_FILL);
			ui.painter()
				.circle_filled(badge, radius - 2.0, colors.danger_fill());
			crate::icons::paint(
				ui.painter(),
				icon,
				egui::Rect::from_center_size(badge, egui::Vec2::splat(radius)),
				egui::Color32::WHITE,
			);
		}
		if silenced.is_none() && speaking {
			if !has_video && frameless {
				speaking_avatar(ui, &avatar, name);
			}
			if !frameless {
				ui.painter().rect_stroke(
					rect.shrink(1.0),
					design::RADIUS_CONTROL.saturating_sub(1),
					egui::Stroke::new(2.0, colors.positive),
					egui::StrokeKind::Inside,
				);
			}
		}
		if let Some(effect) = state.active_voice_effect(entry.channel, entry.participant.user) {
			let pill = egui::Rect::from_min_size(
				rect.left_top() + egui::vec2(8.0, 8.0),
				egui::vec2(28.0, 24.0),
			);
			ui.painter().rect(
				pill,
				12,
				colors.surface,
				egui::Stroke::new(1.0, colors.accent),
				egui::StrokeKind::Inside,
			);
			let painted = match effect.emoji_id {
				Some(id) => self
					.avatars
					.custom_image(ui.ctx(), id, 16.0, state.demo)
					.map(|image| {
						image.paint_at(
							ui,
							egui::Rect::from_center_size(pill.center(), egui::vec2(16.0, 16.0)),
						)
					})
					.is_some(),
				None => effect
					.emoji_name
					.as_deref()
					.and_then(|emoji| {
						crate::emoji_picker::resolve_unicode_image(ui.ctx(), emoji, 16.0)
					})
					.map(|image| {
						image.paint_at(
							ui,
							egui::Rect::from_center_size(pill.center(), egui::vec2(16.0, 16.0)),
						)
					})
					.is_some(),
			};
			if !painted {
				crate::icons::paint(
					ui.painter(),
					crate::icons::Icon::Soundboard,
					pill.shrink(5.0),
					colors.accent,
				);
			}
		}
		if !has_video {
			self.voice_participant_menu(&avatar, state, entry);
		}
		if inactive {
			let label = crate::i18n::translate(if ringing {
				"voice-recipient-ringing"
			} else {
				"voice-recipient-not-in-call"
			});
			let status = format!("{name} · {label}");
			avatar.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &status));
			avatar.clone().on_hover_text(status);
			// Plates keep a small corner status; the frameless DM stage relies on the ring.
			if !frameless && !compact {
				let status_rect = egui::Rect::from_min_size(
					rect.left_top() + egui::vec2(8.0, 6.0),
					egui::vec2((size.x - 16.0).max(16.0), 18.0),
				);
				ui.scope_builder(egui::UiBuilder::new().max_rect(status_rect), |ui| {
					design::truncated_label(
						ui,
						RichText::new(label)
							.size(design::FONT_CAPTION)
							.color(STAGE_MUTED),
					);
				});
			}
		}
		if !has_video && let Some(user) = user {
			self.profile.person_click(ui, &avatar, None, user);
		}
		// Discord's LIVE pill marks a streamer on every tile size; strip tiles get a small one
		// so it never covers the avatar.
		if entry.participant.streaming {
			let live_label = crate::i18n::translate("voice-live-badge-live");
			let font = egui::FontId::new(design::FONT_CAPTION, design::medium_family(ui.ctx()));
			let galley = ui
				.painter()
				.layout_no_wrap(live_label, font, egui::Color32::WHITE);
			let pill = if compact {
				egui::vec2((galley.size().x + 8.0).max(34.0), 16.0)
			} else {
				egui::vec2((galley.size().x + 12.0).max(40.0), 20.0)
			};
			let margin = if compact { 5.0 } else { 8.0 };
			let live = egui::Rect::from_min_size(rect.left_top() + egui::Vec2::splat(margin), pill);
			ui.painter()
				.rect_filled(live, design::RADIUS_MICRO, colors.danger_fill());
			ui.painter().galley(
				live.center() - galley.size() * 0.5,
				galley,
				egui::Color32::WHITE,
			);
		}
		if compact {
			return;
		}
		// Name label with the mute glyph: a bottom-left badge on plates, centred under the
		// avatar once the plates are gone.
		if frameless {
			// One truncated line: tight avatar spacing must not wrap long names into the bar.
			let mut job = egui::text::LayoutJob::simple_singleline(
				name.to_owned(),
				egui::FontId::new(13.0, design::medium_family(ui.ctx())),
				STAGE_TEXT,
			);
			job.wrap = egui::text::TextWrapping::truncate_at_width((size.x - 8.0).max(20.0));
			let galley = ui.painter().layout_job(job);
			ui.painter().galley(
				egui::pos2(
					rect.center().x - galley.size().x * 0.5,
					avatar_rect.bottom() + 24.0 - galley.size().y * 0.5,
				),
				galley,
				STAGE_TEXT,
			);
		} else {
			name_badge(
				ui,
				rect,
				name,
				silenced.filter(|_| has_video),
				self.badge_opacity(),
			);
		}
	}

	fn stage_notices(&self, state: &State, channel: Id, connected: bool) -> Vec<(String, bool)> {
		let mut notices = Vec::new();
		if let Some(call) = state.voice.active.as_ref().filter(|c| c.channel == channel) {
			if let Some((_, _, error)) = state
				.voice
				.ring_error
				.filter(|(id, request, _)| *id == channel && *request == call.request)
			{
				notices.push((error.into(), true));
			}
			if self.screen.context == Some((state.generation, channel, call.request)) {
				let status = self.screen.capture_status.unwrap_or(self.screen.status);
				if !status.is_empty() {
					notices.push((crate::i18n::translate_if_key(status), false));
				}
				if self.screen.adapting {
					notices.push((
						crate::i18n::translate("screen-adaptive-quality-active"),
						false,
					));
				}
			}
			if !self.voice_camera_status.is_empty() {
				notices.push((self.voice_camera_status.into(), false));
			}
			if call.camera
				&& let Some(
					status @ (model::voice_settings::CameraDenoisingStatus::Unavailable
					| model::voice_settings::CameraDenoisingStatus::ResolutionUnsupported
					| model::voice_settings::CameraDenoisingStatus::TooSlow),
				) = self.call_camera_denoising_status
			{
				notices.push((
					crate::i18n::translate(camera_denoising_status_key(status)),
					true,
				));
			}
			if call.watched_streams.is_empty() && !self.voice_stream_notice.is_empty() {
				notices.push((self.voice_stream_notice.into(), false));
			}
			if call.server_deafened {
				notices.push((crate::i18n::translate("voice-stage-server-deafened"), false));
			} else if call.server_muted {
				notices.push((crate::i18n::translate("voice-stage-server-muted"), false));
			}
			if !state.demo && !state.can_speak(channel) {
				notices.push((crate::i18n::translate("voice-stage-listen-only"), false));
			} else if !state.demo
				&& state.permission(channel, model::permissions::USE_VAD) != Some(true)
			{
				notices.push((crate::i18n::translate("voice-stage-push-to-talk"), false));
			}
		} else if !connected {
			if state.demo {
				notices.push((crate::i18n::translate("voice-stage-synthetic"), false));
			} else if let Some(reason) = self.call_unavailable(state, channel) {
				notices.push((call_error_message(reason), false));
			}
		}
		notices
	}

	pub(crate) fn call_unavailable(&self, state: &State, channel: Id) -> Option<&'static str> {
		if state.demo {
			Some("Calls are unavailable in the offline preview. No microphone is accessed.")
		} else if !self.voice_available {
			Some("Voice is unavailable in this session.")
		} else if state.auth != AuthState::Authenticated || !state.gateway_connected {
			Some("Reconnect to Discord before calling.")
		} else if self
			.voice_switch
			.as_ref()
			.is_some_and(|switch| switch.confirmed_at.is_some())
		{
			Some("Waiting for the previous call to disconnect.")
		} else if state
			.voice
			.active
			.as_ref()
			.is_some_and(|call| call.channel == channel)
		{
			Some("You are already in this call.")
		} else if !state.can_call(channel) {
			Some("Joining this channel is unavailable with current permission information.")
		} else {
			None
		}
	}

	/// Device-free membership check with a synthetic connected DM call.
	#[cfg(all(debug_assertions, feature = "demo"))]
	pub fn debug_call_membership_check(mut state: State) {
		state.demo = false;
		let call = state.voice.active.as_ref().unwrap();
		let channel = call.channel;
		let own = state.user.as_ref().unwrap().id;
		let peer = call
			.participants
			.iter()
			.find(|p| p.user != own)
			.unwrap()
			.user;
		assert!(
			stage_participants(&state, channel)
				.iter()
				.any(|p| p.participant.user == peer)
		);
		state.apply_voice(client_core::voice::Event::State {
			guild: None,
			member: None,
			server_muted: false,
			server_deafened: false,
			stage: Default::default(),
			request: None,
			channel: None,
			user: peer,
			session: None,
			negotiation_revision: None,
			muted: false,
			deafened: false,
			video: false,
			streaming: false,
		});
		assert!(
			!stage_participants(&state, channel)
				.iter()
				.any(|p| p.participant.user == peer)
		);
		for ringing in [vec![peer], vec![]] {
			let expected = !ringing.is_empty();
			state.apply_voice(client_core::voice::Event::Call {
				channel,
				ringing: Some(ringing),
				participants: None,
				region: None,
				unavailable: false,
			});
			assert_eq!(
				stage_participants(&state, channel)
					.iter()
					.any(|p| p.participant.user == peer),
				expected
			);
		}
	}

	/// Device-free check; the caller supplies an offline synthetic call fixture.
	#[cfg(all(debug_assertions, feature = "demo"))]
	pub fn debug_call_switch_check(mut state: State) {
		state.demo = false;
		state.gateway_connected = true;
		assert!(state.start_call(Id(25), false).is_some());
		let mut view = Self {
			voice_available: true,
			..Default::default()
		};
		let mut commands = Vec::new();
		view.request_call(&mut state, Id(22), false, &mut commands);
		assert!(commands.is_empty());
		let from = view
			.voice_switch
			.as_ref()
			.expect("switch requires confirmation")
			.from;
		assert_eq!(state.voice.active.as_ref().unwrap().channel, from.0);
		assert!(state.leave_call().is_some());
		view.voice_switch.as_mut().unwrap().confirmed_at = Some(std::time::Instant::now());
		let ctx = egui::Context::default();
		state.apply_voice(client_core::voice::Event::Departed {
			channel: from.0,
			request: from.1 + 1,
		});
		view.show_call_switch(&ctx, &mut state, &mut commands);
		assert!(commands.is_empty());
		state.apply_voice(client_core::voice::Event::Departed {
			channel: from.0,
			request: from.1,
		});
		view.show_call_switch(&ctx, &mut state, &mut commands);
		assert!(commands.is_empty(), "audio teardown must complete too");
		view.voice_switch_ready = true;
		view.show_call_switch(&ctx, &mut state, &mut commands);
		assert!(matches!(
			commands.as_slice(),
			[Command::Voice(client_core::voice::Command::Join {
				channel: Id(22),
				ring: false,
				..
			})]
		));
		assert!(view.voice_switch.is_none());
		view.request_call(&mut state, Id(25), false, &mut commands);
		assert!(view.voice_switch.is_some());
		state.gateway_connected = false;
		view.show_call_switch(&ctx, &mut state, &mut commands);
		assert!(view.voice_switch.is_none());
	}

	pub(crate) fn request_call(
		&mut self,
		state: &mut State,
		channel: Id,
		ring: bool,
		commands: &mut Vec<Command>,
	) {
		if let Err(error) = self.request_call_audio(state, channel, ring, None, commands) {
			self.toasts
				.push(design::Level::Error, call_error_message(&error));
		}
	}

	pub(crate) fn request_call_with_audio(
		&mut self,
		state: &mut State,
		channel: Id,
		ring: bool,
		muted: bool,
		deafened: bool,
		commands: &mut Vec<Command>,
	) -> Result<(), String> {
		self.request_call_audio(state, channel, ring, Some((muted, deafened)), commands)
	}

	fn request_call_audio(
		&mut self,
		state: &mut State,
		channel: Id,
		ring: bool,
		audio: Option<(bool, bool)>,
		commands: &mut Vec<Command>,
	) -> Result<(), String> {
		if let Some(reason) = self.call_unavailable(state, channel) {
			return Err(reason.into());
		}
		if let Some(call) = &state.voice.active {
			self.voice_switch = Some(CallSwitch {
				from: (call.channel, call.request),
				channel,
				ring,
				generation: state.generation,
				confirmed_at: None,
				audio,
				watch: None,
			});
		} else {
			let (muted, deafened) = audio.unwrap_or((self.voice_muted, self.voice_deafened));
			let command = state
				.start_call_with_mute(channel, ring, muted, deafened)
				.ok_or("Joining this call is no longer available")?;
			if audio.is_some() {
				self.voice_muted = muted;
				self.voice_deafened = deafened;
			}
			commands.push(command);
		}
		Ok(())
	}

	fn join_stream_muted(
		&mut self,
		state: &mut State,
		channel: Id,
		user: Id,
		commands: &mut Vec<Command>,
	) -> bool {
		let Some(cmd) = state.start_call_with_mute(channel, false, true, self.voice_deafened)
		else {
			return false;
		};
		let call = state.voice.active.as_ref().expect("join owns a call");
		self.watch_after_join = Some((state.generation, call.request, channel, user));
		self.watch_mute_restore = Some((
			state.generation,
			call.initial_request,
			self.saved_voice_muted(),
		));
		self.voice_muted = true;
		commands.push(cmd);
		true
	}

	pub fn saved_voice_muted(&self) -> bool {
		self.watch_mute_restore
			.map_or(self.voice_muted, |(_, _, previous)| previous)
	}

	pub fn retire_watch_mute(&mut self, state: &State) {
		if let Some((generation, initial_request, previous)) = self.watch_mute_restore
			&& (state.generation != generation
				|| state
					.voice
					.active
					.as_ref()
					.is_none_or(|call| call.initial_request != initial_request))
		{
			self.voice_muted = previous;
			self.watch_mute_restore = None;
		}
	}

	pub(super) fn show_call_switch(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		let Some(switch) = &self.voice_switch else {
			return;
		};
		if switch.generation != state.generation {
			self.voice_switch = None;
			return;
		}
		if !self.voice_available
			|| !state.can_call(switch.channel)
			|| switch
				.watch
				.is_some_and(|user| !stream_live(state, switch.channel, user))
		{
			self.voice_switch = None;
			self.toasts.push(
				design::Level::Error,
				crate::i18n::translate("voice-switch-error-destination"),
			);
			return;
		}
		if let Some(started) = switch.confirmed_at {
			if state.voice.active.is_some() {
				self.voice_switch = None;
			} else if state.voice.departed == Some(switch.from) && self.voice_switch_ready {
				let switch = self.voice_switch.take().expect("pending switch");
				if let Some(user) = switch.watch {
					self.retire_watch_mute(state);
					if !self.join_stream_muted(state, switch.channel, user, commands) {
						self.toasts.push(
							design::Level::Error,
							crate::i18n::translate("voice-call-error-stale"),
						);
					}
					return;
				}
				let (muted, deafened) = switch
					.audio
					.unwrap_or((self.voice_muted, self.voice_deafened));
				if let Some(command) =
					state.start_call_with_mute(switch.channel, switch.ring, muted, deafened)
				{
					if switch.audio.is_some() {
						self.voice_muted = muted;
						self.voice_deafened = deafened;
					}
					commands.push(command);
				} else {
					self.toasts.push(
						design::Level::Error,
						crate::i18n::translate("voice-call-error-stale"),
					);
				}
			} else if started.elapsed() >= std::time::Duration::from_secs(12) {
				self.voice_switch = None;
				state.status = "Call switch cancelled: previous call did not finish disconnecting. Reconnect before calling again.";
				self.toasts.push(
					design::Level::Error,
					crate::i18n::translate("voice-switch-error-timeout"),
				);
			} else {
				ctx.request_repaint_after(std::time::Duration::from_millis(100));
			}
			return;
		}
		if state
			.voice
			.active
			.as_ref()
			.map(|call| (call.channel, call.request))
			!= Some(switch.from)
		{
			self.voice_switch = None;
			return;
		}
		let fallback_channel = crate::i18n::translate("voice-switch-selected-channel");
		let name = state
			.channel(switch.channel)
			.map_or(fallback_channel.as_str(), |channel| channel.name.as_str());
		match crate::dialog::Confirm::new(
			"switch-call",
			crate::i18n::translate("voice-switch-title"),
			if let Some(user) = switch.watch {
				let owner = participant_user(state, switch.channel, user)
					.map_or_else(|| user.to_string(), |u| u.name.clone());
				crate::i18n::translate_args(
					"watch-confirm-switch",
					&[("channel", name), ("name", &owner)],
				)
			} else {
				crate::i18n::translate_args("voice-switch-body", &[("name", name)])
			},
		)
		.confirm_label(crate::i18n::translate("voice-switch-confirm"))
		.cancel_label(crate::i18n::translate("voice-switch-cancel"))
		.show(ctx)
		{
			Some(crate::dialog::Choice::Confirmed) => {
				if let Some(command) = state.leave_call() {
					self.voice_switch
						.as_mut()
						.expect("pending switch")
						.confirmed_at = Some(std::time::Instant::now());
					commands.push(command);
				}
			}
			Some(crate::dialog::Choice::Cancelled) => self.voice_switch = None,
			None => {}
		}
	}

	pub(super) fn call_button(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		channel: Id,
		commands: &mut Vec<Command>,
	) -> egui::Response {
		let unavailable = self.call_unavailable(state, channel);
		let incoming = state.voice.incoming == Some(channel);
		let guild = state
			.channels
			.iter()
			.any(|c| c.id == channel && matches!(c.kind, 2 | 13));
		let label = if state.is_stage(channel) {
			"voice-join-audience"
		} else if guild {
			"voice-join-guild"
		} else if incoming {
			"voice-answer-call"
		} else if state.voice.has_dm_call(channel) {
			"voice-call-bar-join-call"
		} else {
			"voice-start-call"
		};
		let hint = if let Some(reason) = unavailable {
			call_error_message(reason)
		} else if state.can_speak(channel) {
			crate::i18n::translate("voice-join-audio-hint")
		} else {
			crate::i18n::translate("voice-join-listen-hint")
		};
		let label = crate::i18n::translate_if_key(label);
		// Guild channels keep Discord's green Join Voice button; DM headers use an icon.
		let response = if guild {
			let colors = design::palette(ui);
			let resp = ui.add_enabled(
				unavailable.is_none(),
				egui::Button::new(design::medium(ui, &label, 15.0).color(egui::Color32::WHITE))
					.fill(colors.positive_fill())
					.stroke(egui::Stroke::NONE)
					.corner_radius(design::RADIUS_CONTROL)
					.min_size(egui::vec2(160.0, design::BUTTON_HEIGHT)),
			);
			design::focus_outline(ui, &resp, design::RADIUS_CONTROL);
			resp
		} else {
			ui.add_enabled_ui(unavailable.is_none(), |ui| {
				crate::icons::button(ui, crate::icons::Icon::Phone, 32.0, &label)
			})
			.inner
		}
		.on_hover_text(&hint)
		.on_disabled_hover_text(hint);
		if response.clicked() {
			self.request_call(state, channel, !guild && !incoming, commands);
		}
		response
	}

	/// DM / Group DM header button that joins or starts a call with the camera enabled.
	pub(super) fn video_call_button(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		channel: Id,
		commands: &mut Vec<Command>,
	) -> egui::Response {
		let unavailable = self.call_unavailable(state, channel);
		let in_this_call = state
			.voice
			.active
			.as_ref()
			.is_some_and(|call| call.channel == channel && call.phase != Phase::Failed);
		let camera_on = state
			.voice
			.active
			.as_ref()
			.is_some_and(|call| call.channel == channel && call.camera);
		let enabled = (!self.disable_local_camera || (in_this_call && camera_on))
			&& self.voice_camera_available
			&& if in_this_call {
				!state.demo && state.can_camera(channel)
			} else {
				unavailable.is_none()
			};
		let label = crate::i18n::translate(if in_this_call {
			if camera_on {
				"voice-camera-off"
			} else {
				"voice-camera-on"
			}
		} else if state.voice.has_dm_call(channel) || state.voice.incoming_calls.contains(&channel)
		{
			"voice-join-video-call"
		} else {
			"voice-start-video-call"
		});
		let response = ui
			.add_enabled_ui(enabled, |ui| {
				crate::icons::button(ui, crate::icons::Icon::Video, 32.0, &label)
			})
			.inner
			.on_hover_text(&label)
			.on_disabled_hover_text(if self.disable_local_camera {
				crate::i18n::translate("voice-camera-disabled-hint")
			} else {
				label.clone()
			});
		if response.clicked() {
			if in_this_call {
				if (camera_on || !self.disable_local_camera)
					&& let Some(command) = state.set_call_camera(!camera_on)
				{
					self.voice_camera_status = "";
					commands.push(command);
				}
			} else if !self.disable_local_camera {
				let ring = !state.voice.incoming_calls.contains(&channel)
					&& !state.voice.has_dm_call(channel);
				self.voice_start_with_camera = true;
				self.request_call(state, channel, ring, commands);
			}
		}
		response
	}

	pub(super) fn voice_settings(&mut self, ui: &mut egui::Ui, demo: bool, active: bool) {
		let trigger = crate::icons::button(
			ui,
			crate::icons::Icon::Headphones,
			32.0,
			&crate::i18n::translate("voice-voice-settings-output-settings"),
		);
		self.voice_settings_popup(&trigger, demo, active, false);
	}

	/// Input or output half of Discord's voice popout, matching the chevron that opened it.
	fn voice_settings_popup(
		&mut self,
		trigger: &egui::Response,
		demo: bool,
		active: bool,
		input: bool,
	) {
		let id = trigger.id.with("voice-settings-open");
		let mut open = trigger
			.ctx
			.data_mut(|data| *data.get_temp_mut_or_default::<bool>(id));

		if trigger.clicked() {
			open = !open;
		}
		// Device dropdowns use egui's popup memory; keep the parent independently open.
		let close_behavior = if egui::Popup::is_any_open(&trigger.ctx) {
			egui::PopupCloseBehavior::IgnoreClicks
		} else {
			egui::PopupCloseBehavior::CloseOnClickOutside
		};
		let (outer_width, margin, max_height) =
			voice_popout_size(trigger.ctx.content_rect().size());
		let outer_width = outer_width.min(design::clamped_popup_width(&trigger.ctx, 340.0));
		egui::Popup::menu(trigger)
			.open_bool(&mut open)
			.style(|_: &mut egui::Style| {})
			.width(outer_width)
			.close_behavior(close_behavior)
			.frame(
				egui::Frame::popup(&trigger.ctx.style_of(trigger.ctx.theme()))
					.inner_margin(margin)
					.corner_radius(12),
			)
			.show(|ui| {
				let width = (outer_width - 2.0 * f32::from(margin) - 2.0).max(1.0);
				ui.set_width(width);
				ui.spacing_mut().item_spacing.y = 10.0;
				ui.label(design::semibold(
					ui,
					crate::i18n::translate_if_key(if input {
						"voice-voice-settings-popup-input"
					} else {
						"voice-voice-settings-popup-output"
					}),
					18.0,
				));
				egui::ScrollArea::vertical()
					.max_height(max_height)
					.show(ui, |ui| {
						crate::scroll::claim_wheel_content(ui);
						self.voice_popup_content(ui, demo, active, input);
					});
				ui.separator();
				// A left-aligned navigation row, like the popout's other menu rows: it leads
				// to the Voice & Video settings page rather than acting in place.
				let colors = design::palette(ui);
				if ui
					.add(
						egui::Button::new((
							crate::icons::atom(crate::icons::Icon::Gear, 18.0, colors.muted),
							design::medium(
								ui,
								crate::i18n::translate(
									"voice-voice-settings-popup-all-voice-settings",
								),
								14.0,
							)
							.color(colors.text),
							egui::Atom::grow(),
							crate::icons::atom(
								crate::icons::Icon::ChevronRight,
								16.0,
								colors.muted,
							),
						))
						.frame_when_inactive(false)
						.corner_radius(8)
						.min_size(egui::vec2(ui.available_width(), 32.0)),
					)
					.clicked()
				{
					self.open_voice_settings();
					ui.close();
				}
			});
		trigger.ctx.data_mut(|data| data.insert_temp(id, open));
	}

	/// One half of the voice popout: the device, its level and the toggles that belong to it.
	fn voice_popup_content(&mut self, ui: &mut egui::Ui, demo: bool, active: bool, input: bool) {
		let colors = design::palette(ui);
		ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
		if demo {
			design::notice_banner(
				ui,
				&crate::i18n::translate("voice-settings-offline-disabled"),
			);
		} else if !self.voice_available {
			design::notice_banner(
				ui,
				&crate::i18n::translate(
					"voice-voice-popup-content-install-a-voice-enabled-build-to-use-these-controls",
				),
			);
		}
		ui.add_enabled_ui(!demo && self.voice_available, |ui| {
			// Both settings surfaces share this path. Queue discovery once, without opening streams.
			if ui.is_enabled() && self.voice_device_status.is_empty() {
				self.voice_device_status = "voice-looking-for-audio-devices";
				self.voice_refresh_devices = true;
				ui.ctx().request_repaint();
			}
			let label = ui
				.horizontal(|ui| {
					crate::icons::inline(
						ui,
						if input {
							crate::icons::Icon::Microphone
						} else {
							crate::icons::Icon::Headphones
						},
						18.0,
						colors.muted,
					);
					ui.label(design::medium(
						ui,
						crate::i18n::translate_if_key(if input {
							"voice-voice-popup-content-microphone"
						} else {
							"voice-voice-popup-content-speakers"
						}),
						15.0,
					))
				})
				.inner;
			if input {
				device_combo(ui, "voice-input", &self.voice_inputs, &mut self.voice_input)
					.labelled_by(label.id);
				gain_slider(
					ui,
					&mut self.voice_gain.input_percent,
					"voice-voice-popup-content-microphone-gain",
				);
			} else {
				device_combo(
					ui,
					"voice-output",
					&self.voice_outputs,
					&mut self.voice_output,
				)
				.labelled_by(label.id);
				gain_slider(
					ui,
					&mut self.voice_gain.output_percent,
					"voice-voice-popup-content-speaker-volume",
				);
			}
			ui.horizontal_wrapped(|ui| {
				if ui
					.small_button(crate::i18n::translate(
						"voice-voice-popup-content-refresh-devices",
					))
					.clicked()
				{
					self.voice_refresh_devices = true;
				}
				if ui
					.small_button(crate::i18n::translate(if input {
						"voice-popout-reset-input"
					} else {
						"voice-popout-reset-output"
					}))
					.clicked()
				{
					reset_popout_level(&mut self.voice_gain, input);
				}
			});
			ui.separator();
			if input {
				let mut suppression =
					self.voice_processing.effective().suppression != NoiseSuppression::Off;
				if design::switch(
					ui,
					"voice-voice-popup-content-noise-suppression",
					Some("voice-voice-popup-content-choose-an-algorithm-in-all-voice-settings"),
					&mut suppression,
				)
				.changed()
				{
					self.voice_processing.edit().suppression = if suppression {
						NoiseSuppression::default()
					} else {
						NoiseSuppression::Off
					};
				}
				design::switch(
					ui,
					"voice-voice-popup-content-push-to-talk",
					Some(
						"voice-voice-popup-content-hold-your-configured-shortcut-when-you-want-to-speak",
					),
					&mut self.voice_push_to_talk,
				);
			} else {
				ui.label(
					RichText::new(crate::i18n::translate(
						"voice-voice-popup-content-deafen-turns-off-incoming-audio-and-mutes-your-microphone-with",
					))
					.size(12.0)
					.color(colors.muted),
				);
			}
		});
		if self.voice_microphone_unavailable && !self.voice_microphone_notice_dismissed {
			ui.label(
				RichText::new(crate::i18n::translate(
					"voice-voice-popup-content-microphone-unavailable-a-choose-another-input-you-are-still-connected",
				))
				.size(12.0)
				.color(colors.warning),
			);
		}
		if !self.voice_device_status.is_empty() {
			ui.label(
				RichText::new(crate::i18n::translate_if_key(self.voice_device_status))
					.size(12.0)
					.color(colors.muted),
			);
		}
		if active
			&& !input && let Some(code) = self.voice_privacy_code.as_ref().filter(|c| !c.is_empty())
		{
			egui::CollapsingHeader::new(crate::i18n::translate(
				"voice-voice-popup-content-voice-privacy-code",
			))
			.show(ui, |ui| {
				ui.add(
					egui::Label::new(RichText::new(code).monospace())
						.selectable(true)
						.wrap(),
				);
			});
		}
	}

	fn microphone_preview_controls(&mut self, ui: &mut egui::Ui, active: bool) {
		let colors = design::palette(ui);
		ui.label(design::medium(
			ui,
			crate::i18n::translate("voice-microphone-preview-controls-microphone-test"),
			15.0,
		));
		if active && ui.is_enabled() {
			design::notice_banner(
				ui,
				&crate::i18n::translate(
					"voice-microphone-preview-controls-leave-the-call-to-test-your-microphone-locally",
				),
			);
		} else {
			ui.label(
				RichText::new(crate::i18n::translate(if active {
					"voice-microphone-preview-controls-leave-the-call-to-test-your-microphone-locally"
				} else {
					"voice-microphone-preview-controls-hear-yourself-through-your-selected-speakers-use-headphones-to-avoid"
				}))
				.size(13.0)
				.color(colors.muted),
			);
		}
		ui.horizontal(|ui| {
			ui.spacing_mut().item_spacing.x = 12.0;
			ui.add_enabled_ui(!active, |ui| {
				if design::button(
					ui,
					&crate::i18n::translate_if_key(if self.voice_preview_requested {
						"voice-microphone-preview-controls-stop-testing"
					} else {
						"voice-microphone-preview-controls-start-testing"
					}),
					design::ButtonKind::Outline,
				)
				.clicked()
				{
					self.voice_preview_requested = !self.voice_preview_requested;
					self.voice_preview_status = "";
					self.voice_preview_level = None;
					ui.ctx().request_repaint();
				}
			});
			if self.voice_preview_requested || active {
				let db = self.voice_preview_level.unwrap_or(-100.0);
				ui.label(
					RichText::new(format!(
						"{} {db:.0} dB",
						crate::i18n::translate("voice-microphone-preview-controls-input-level")
					))
					.font(design::numeric_font(design::FONT_CAPTION))
					.color(colors.muted),
				);
			}
		});
		input_level_meter(ui, self.voice_preview_level.unwrap_or(-100.0), None);
		if !self.voice_preview_status.is_empty() {
			ui.label(
				RichText::new(crate::i18n::translate_if_key(self.voice_preview_status))
					.size(design::FONT_CAPTION)
					.color(colors.muted),
			);
		}
	}

	pub(super) fn voice_settings_content(
		&mut self,
		ui: &mut egui::Ui,
		demo: bool,
		active: bool,
		compact: bool,
	) {
		let colors = design::palette(ui);
		ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
		ui.spacing_mut().item_spacing.y = if compact { 6.0 } else { 12.0 };
		if demo {
			design::notice_banner(
				ui,
				&crate::i18n::translate("voice-settings-offline-disabled"),
			);
		} else if !self.voice_available {
			design::notice_banner(
				ui,
				&crate::i18n::translate(
					"voice-voice-settings-content-install-a-voice-enabled-build-to-use-these-controls",
				),
			);
		}
		ui.add_enabled_ui(!demo && self.voice_available, |ui| {
			if compact {
				self.voice_audio_controls(ui);
				egui::CollapsingHeader::new(crate::i18n::translate(
					"voice-voice-settings-content-voice-processing-input-mode",
				))
				.show(ui, |ui| self.voice_processing_controls(ui));
			} else {
				design::group(
					ui,
					&crate::i18n::translate("voice-voice-settings-content-devices-levels"),
					|ui| {
						self.voice_audio_controls(ui);
						design::card_divider(ui);
						self.microphone_preview_controls(ui, active);
					},
				);
				design::group(
					ui,
					&crate::i18n::translate("voice-voice-settings-content-voice-processing"),
					|ui| self.voice_processing_controls(ui),
				);
			}
		});
		if !compact {
			crate::keybinds::show_voice(
				ui,
				&mut self.keybinds,
				&mut self.keybind_capture,
				self.global_keybind_status,
			);
		}
		design::group(
			ui,
			&crate::i18n::translate("voice-voice-settings-content-camera"),
			|ui| self.camera_settings_content(ui, demo),
		);
		if active && let Some(code) = self.voice_privacy_code.as_ref().filter(|c| !c.is_empty()) {
			egui::CollapsingHeader::new(crate::i18n::translate(
				"voice-voice-settings-content-voice-privacy-code",
			))
			.show(ui, |ui| {
				ui.add(
					egui::Label::new(RichText::new(code).monospace())
						.selectable(true)
						.wrap(),
				);
				ui.label(
					RichText::new(crate::i18n::translate(
						"voice-voice-settings-content-compare-with-the-other-participants-this-code-changes-with-the",
					))
					.size(12.0)
					.color(colors.muted),
				);
			});
		}
		design::group(
			ui,
			&crate::i18n::translate("voice-video-settings-title"),
			|ui| self.video_settings_controls(ui),
		);
	}

	fn video_settings_controls(&mut self, ui: &mut egui::Ui) {
		use model::voice_settings::{
			CameraDenoising, CameraDenoisingAvailability, VideoFrameRate, VideoResolution,
		};
		let colors = design::palette(ui);
		let advanced = egui::CollapsingHeader::new(crate::i18n::translate("voice-video-advanced"))
			.id_salt("advanced-video-encoding")
			.default_open(false)
			.show(ui, |ui| self.advanced_video_encoding_controls(ui));
		advanced
			.header_response
			.on_hover_text(crate::i18n::translate("voice-video-ffmpeg-description"));
		self.video_encoding_advanced_visible = advanced.body_returned.is_some();
		ui.add_space(8.0);
		ui.label(crate::i18n::translate("voice-video-camera-resolution"))
			.on_hover_text(crate::i18n::translate(
				"voice-video-camera-resolution-description",
			));
		ui.horizontal_wrapped(|ui| {
			ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
			for resolution in VideoResolution::ALL {
				if design::choice_chip(
					ui,
					self.video_settings.camera_resolution == resolution,
					resolution.label(),
				)
				.clicked()
				{
					self.video_settings.camera_resolution = resolution;
				}
			}
		});
		ui.add_space(8.0);
		ui.label(crate::i18n::translate("voice-video-camera-frame-rate"))
			.on_hover_text(crate::i18n::translate(
				"voice-video-camera-frame-rate-description",
			));
		let fps_labels: Vec<&str> = VideoFrameRate::ALL.iter().map(|r| r.label()).collect();
		let fps_selected = VideoFrameRate::ALL
			.iter()
			.position(|&r| r == self.video_settings.camera_frame_rate)
			.unwrap_or(0);
		if let Some(choice) = design::segmented(ui, &fps_labels, fps_selected) {
			self.video_settings.camera_frame_rate = VideoFrameRate::ALL[choice];
		}
		ui.add_space(8.0);
		self.camera_denoising_probe_requested = true;
		let mut denoising = self.video_settings.camera_denoising == CameraDenoising::On;
		let (width, height) = self.video_settings.camera_resolution.camera_dimensions();
		let resolution_supported = u64::from(width) * u64::from(height) <= 1920 * 1080;
		let enabled = self.camera_denoising_availability == CameraDenoisingAvailability::Available
			&& resolution_supported;
		if ui
			.add_enabled_ui(enabled, |ui| {
				design::switch(
					ui,
					"voice-video-camera-denoising",
					Some("voice-video-camera-denoising-description"),
					&mut denoising,
				)
			})
			.inner
			.changed()
		{
			self.video_settings.camera_denoising = if denoising {
				CameraDenoising::On
			} else {
				CameraDenoising::Off
			};
		}
		let unavailable = match self.camera_denoising_availability {
			CameraDenoisingAvailability::Checking => {
				Some("voice-video-camera-denoising-gpu-checking")
			}
			CameraDenoisingAvailability::Unavailable => {
				Some("voice-video-camera-denoising-gpu-unavailable")
			}
			CameraDenoisingAvailability::Available if !resolution_supported => {
				Some("voice-video-camera-denoising-status-resolution")
			}
			CameraDenoisingAvailability::Available => None,
		};
		if let Some(reason) = unavailable {
			design::hint(ui, &crate::i18n::translate(reason));
		}
		if let Some(status) = self
			.preview_camera_denoising_status
			.or(self.call_camera_denoising_status)
		{
			design::hint(
				ui,
				&crate::i18n::translate(camera_denoising_status_key(status)),
			);
		}
		design::card_divider(ui);
		design::switch(
			ui,
			"video-hardware-decode",
			Some("video-hardware-decode-desc"),
			&mut self.video_settings.hardware_decode,
		);
		let _ = colors;
	}

	fn advanced_video_encoding_controls(&mut self, ui: &mut egui::Ui) {
		use model::voice_settings::{EncoderPreset, VideoBandwidth, VideoCodec};
		let colors = design::palette(ui);
		design::switch(
			ui,
			"video-openh264-codec",
			Some("video-openh264-codec-desc"),
			&mut self.video_settings.openh264,
		);
		design::card_divider(ui);
		ui.label(crate::i18n::translate("voice-video-codec"))
			.on_hover_text(crate::i18n::translate("voice-video-settings-apply"));
		ui.horizontal_wrapped(|ui| {
			ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
			for (codec, label) in [
				(VideoCodec::H264, "H.264"),
				(VideoCodec::H265, "H.265"),
				(VideoCodec::Av1, "AV1"),
			] {
				let openh264_override = codec == VideoCodec::H264 && self.video_settings.openh264;
				let enabled = openh264_override
					|| (!self.video_capabilities_loading
						&& !self.video_capabilities_refresh
						&& self
							.video_capabilities
							.is_some_and(|caps| caps.available(codec)));
				let response = ui
					.add_enabled_ui(enabled, |ui| {
						design::choice_chip(ui, self.video_settings.codec == codec, label)
					})
					.inner;
				if response.clicked() {
					self.video_settings.codec = codec;
				}
				if !enabled {
					response.on_disabled_hover_text(crate::i18n::translate(
						"voice-video-hardware-codec-unavailable",
					));
				}
			}
		});
		if self.video_settings.codec != VideoCodec::H264
			&& (self.video_capabilities_loading
				|| self.video_capabilities_refresh
				|| !self
					.video_capabilities
					.is_some_and(|caps| caps.available(VideoCodec::H264)))
			&& design::compact_button(
				ui,
				&crate::i18n::translate("voice-video-restore-default"),
				design::ButtonKind::Outline,
			)
			.on_hover_text(crate::i18n::translate(
				"voice-video-restore-default-description",
			))
			.clicked()
		{
			self.video_settings.codec = VideoCodec::H264;
			self.video_settings.quality = EncoderPreset::Automatic;
		}
		ui.add_space(8.0);
		ui.label(crate::i18n::translate("voice-video-bandwidth"))
			.on_hover_text(crate::i18n::translate("voice-video-bandwidth-description"));
		let bandwidth_items = [
			(VideoBandwidth::Low, "voice-video-bandwidth-low"),
			(VideoBandwidth::Medium, "voice-video-bandwidth-medium"),
			(VideoBandwidth::High, "voice-video-bandwidth-high"),
		];
		let bandwidth_labels: Vec<String> = bandwidth_items
			.iter()
			.map(|(_, key)| crate::i18n::translate(key))
			.collect();
		let bandwidth_refs: Vec<&str> = bandwidth_labels.iter().map(String::as_str).collect();
		let bandwidth_selected = bandwidth_items
			.iter()
			.position(|(profile, _)| *profile == self.video_settings.bandwidth)
			.unwrap_or(1);
		if let Some(choice) = design::segmented(ui, &bandwidth_refs, bandwidth_selected) {
			self.video_settings.bandwidth = bandwidth_items[choice].0;
		}
		let codec = self.video_settings.codec;
		let presets = self
			.video_capabilities
			.map(|caps| caps.presets(codec))
			.unwrap_or_default();
		let ready = !self.video_capabilities_loading
			&& !self.video_capabilities_refresh
			&& self
				.video_capabilities
				.is_some_and(|caps| caps.presets_ready(codec));
		if ready && !presets.contains(self.video_settings.quality) {
			self.video_settings.quality = EncoderPreset::Automatic;
		}
		ui.add_space(8.0);
		design::row(ui, "voice-video-quality-preset", None, |ui| {
			egui::ComboBox::from_id_salt("video-quality-preset")
				.width(ui.available_width().min(design::CONTROL_DROPDOWN_WIDTH))
				.selected_text(self.video_settings.quality.label())
				.truncate()
				.show_ui(ui, |ui| {
					for preset in EncoderPreset::ALL {
						if preset == EncoderPreset::Automatic || ready && presets.contains(preset) {
							ui.selectable_value(
								&mut self.video_settings.quality,
								preset,
								preset.label(),
							);
						}
					}
				});
		});
		if !ready {
			ui.label(
				egui::RichText::new(crate::i18n::translate("voice-video-presets-pending"))
					.size(design::FONT_CAPTION)
					.color(colors.muted),
			);
		} else if presets.bits() == 0 {
			ui.label(
				egui::RichText::new(crate::i18n::translate("voice-video-presets-none"))
					.size(design::FONT_CAPTION)
					.color(colors.muted),
			);
		}
		self.video_hardware_capabilities(ui);
	}

	fn video_hardware_capabilities(&mut self, ui: &mut egui::Ui) {
		use model::voice_settings::VideoCodec;
		let colors = design::palette(ui);
		if self.video_capabilities.is_none()
			&& !self.video_capabilities_loading
			&& !self.video_capabilities_refresh
			&& !self.video_encoder_tests_loading
			&& self.video_encoder_tests_request.is_none()
		{
			self.video_capabilities_refresh = true;
			ui.ctx().request_repaint();
		}
		let checking = self.video_capabilities_loading || self.video_capabilities_refresh;
		let testing =
			self.video_encoder_tests_loading || self.video_encoder_tests_request.is_some();
		ui.add_space(6.0);
		ui.horizontal_wrapped(|ui| {
			ui.add(
				egui::Label::new(design::medium(
					ui,
					crate::i18n::translate("voice-video-hardware-title"),
					design::FONT_BODY,
				))
				.wrap(),
			)
			.on_hover_text(crate::i18n::translate(
				"voice-video-hardware-query-description",
			));
			if design::compact_button_enabled(
				ui,
				!checking && !testing,
				&crate::i18n::translate("voice-video-hardware-recheck"),
				design::ButtonKind::Outline,
			)
			.on_hover_text(crate::i18n::translate("voice-video-hardware-query-detail"))
			.clicked()
			{
				self.video_capabilities_refresh = true;
				ui.ctx().request_repaint();
			}
			if checking {
				ui.add(crate::design::Busy::new().size(14.0));
				ui.label(
					RichText::new(crate::i18n::translate("voice-video-hardware-checking"))
						.size(design::FONT_CAPTION)
						.color(colors.muted),
				);
			}
		});
		for (codec, label) in [
			(VideoCodec::H264, "H.264"),
			(VideoCodec::H265, "H.265"),
			(VideoCodec::Av1, "AV1"),
		] {
			let support = hardware_driver_label(self.video_capabilities.as_ref(), codec, checking);
			ui.add(
				egui::Label::new(
					RichText::new(crate::i18n::translate_args(
						"voice-video-hardware-codec-support",
						&[("codec", label), ("support", &support)],
					))
					.size(design::FONT_CAPTION)
					.color(colors.muted),
				)
				.wrap(),
			);
			ui.add_space(3.0);
		}
		if !checking
			&& self.video_settings.codec != VideoCodec::H264
			&& self
				.video_capabilities
				.is_some_and(|caps| caps.confirmed_unavailable(self.video_settings.codec))
		{
			ui.add(
				egui::Label::new(
					RichText::new(crate::i18n::translate(
						"voice-video-hardware-selection-unavailable",
					))
					.size(design::FONT_CAPTION)
					.color(colors.warning),
				)
				.wrap(),
			);
		}
		self.video_encoder_test_controls(ui, checking, testing);
	}

	fn video_encoder_test_controls(&mut self, ui: &mut egui::Ui, checking: bool, testing: bool) {
		let colors = design::palette(ui);
		let selected = self.video_settings.codec;
		let active_codec = self
			.video_encoder_tests_request
			.or(self.video_encoder_tests_codec);
		ui.add_space(6.0);
		ui.horizontal_wrapped(|ui| {
			ui.add(
				egui::Label::new(design::medium(
					ui,
					crate::i18n::translate_args(
						"voice-video-encoder-test-title",
						&[("codec", video_codec_name(selected))],
					),
					design::FONT_BODY,
				))
				.wrap(),
			)
			.on_hover_text(crate::i18n::translate(
				"voice-video-encoder-test-description",
			));
			if design::compact_button_enabled(
				ui,
				!checking && !testing,
				&crate::i18n::translate("voice-video-encoder-test-action"),
				design::ButtonKind::Outline,
			)
			.on_hover_text(crate::i18n::translate("voice-video-encoder-test-detail"))
			.clicked()
			{
				self.video_encoder_tests_request = Some(selected);
				self.video_encoder_tests_preset = Some(self.video_settings.quality);
				ui.ctx().request_repaint();
			}
			if testing && let Some(codec) = active_codec {
				ui.add(crate::design::Busy::new().size(14.0));
				ui.label(
					RichText::new(crate::i18n::translate_args(
						"voice-video-encoder-test-running",
						&[("codec", video_codec_name(codec))],
					))
					.size(design::FONT_CAPTION)
					.color(colors.muted),
				);
			}
		});
		let preset = if self.video_encoder_tests_request == Some(selected) {
			self.video_encoder_tests_preset
		} else {
			self.video_encoder_test_presets[selected.index()]
		};
		if let Some(preset) = preset {
			ui.label(
				RichText::new(crate::i18n::translate_args(
					"voice-video-test-preset",
					&[("preset", preset.label())],
				))
				.size(design::FONT_CAPTION)
				.color(colors.muted),
			);
		}
		let selected_testing = testing && active_codec == Some(selected);
		for (screen, key) in [
			(false, "voice-video-hardware-camera"),
			(true, "voice-video-hardware-screen"),
		] {
			let support = hardware_test_label(
				self.video_encoder_tests.as_ref(),
				selected,
				screen,
				selected_testing,
			);
			ui.add(
				egui::Label::new(
					RichText::new(crate::i18n::translate_args(key, &[("support", &support)]))
						.size(design::FONT_CAPTION)
						.color(colors.muted),
				)
				.wrap(),
			);
		}
	}

	fn camera_settings_content(&mut self, ui: &mut egui::Ui, demo: bool) {
		let colors = design::palette(ui);
		ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
		if !cfg!(any(
			target_os = "windows",
			target_os = "macos",
			target_os = "linux"
		)) {
			ui.label(crate::i18n::translate(
				"voice-camera-settings-content-camera-capture-is-unavailable-on-this-platform",
			));
			return;
		}
		if demo && self.voice_cameras.is_empty() {
			self.voice_cameras = vec![
				(
					"synthetic-integrated".into(),
					"Integrated Camera (preview)".into(),
				),
				("synthetic-usb".into(), "USB Camera (preview)".into()),
			];
		}
		if ui.is_enabled()
			&& !demo && self.voice_camera_device_status.is_empty()
			&& !self.voice_camera_devices_loading
		{
			self.voice_camera_device_status = "voice-looking-for-cameras";
			self.voice_refresh_cameras = true;
			ui.ctx().request_repaint();
		}
		design::row(
			ui,
			"voice-camera-settings-content-camera-device",
			(!demo).then_some(
				"voice-camera-settings-content-changing-devices-stops-your-camera-and-takes-effect-the-next",
			),
			|ui| {
				ui.scope(|ui| {
					ui.set_width(ui.available_width().min(design::CONTROL_DROPDOWN_WIDTH));
					device_combo(
						ui,
						"voice-camera",
						&self.voice_cameras,
						&mut self.voice_camera_device,
					);
				});
			},
		);
		ui.horizontal(|ui| {
			ui.spacing_mut().item_spacing.x = 4.0;
			ui.add_enabled_ui(!demo && !self.voice_camera_devices_loading, |ui| {
				if design::text_action(
					ui,
					&crate::i18n::translate("voice-camera-settings-content-refresh-cameras"),
				)
				.clicked()
				{
					self.voice_refresh_cameras = true;
				}
			});
			if !self.voice_camera_device_status.is_empty() && !demo {
				ui.label(
					RichText::new(crate::i18n::translate_if_key(
						self.voice_camera_device_status,
					))
					.size(design::FONT_CAPTION)
					.color(colors.muted),
				);
			}
		});
		design::card_divider(ui);
		let mut mirror = self.voice_mirror_camera();
		if design::switch(
			ui,
			"voice-mirror-camera",
			Some("voice-mirror-camera-desc"),
			&mut mirror,
		)
		.changed()
		{
			self.set_voice_mirror_camera(mirror);
		}
		design::card_divider(ui);
		design::switch(
			ui,
			"voice-disable-incoming-cameras",
			Some("voice-disable-incoming-cameras-desc"),
			&mut self.disable_incoming_cameras,
		);
		design::card_divider(ui);
		if design::switch(
			ui,
			"voice-disable-local-camera",
			Some("voice-disable-local-camera-desc"),
			&mut self.disable_local_camera,
		)
		.changed() && self.disable_local_camera
		{
			self.camera_test_requested = false;
			self.voice_start_with_camera = false;
		}
		if self.voice_settings_open() {
			design::card_divider(ui);
			design::switch(
				ui,
				"voice-auto-pip",
				Some("voice-auto-pip-desc"),
				&mut self.voice_auto_pip,
			);
			design::card_divider(ui);
			if !demo && !self.camera_test_available {
				design::notice_banner(
					ui,
					&crate::i18n::translate("voice-camera-preview-unavailable"),
				);
			}
			let width = ui.available_width();
			let (rect, _) = ui.allocate_exact_size(
				egui::vec2(width, (width * 9.0 / 16.0).clamp(160.0, 300.0)),
				egui::Sense::hover(),
			);
			let preview_radius = design::inner_radius(design::RADIUS_OVERLAY, 8);
			ui.painter().rect_filled(rect, preview_radius, colors.base);
			let texture = self
				.camera_test_texture
				.as_ref()
				.or(self.voice_camera_preview.as_ref());
			let has_picture = texture.is_some();
			if let Some(texture) = texture {
				let size = texture.size_vec2();
				if rect.is_positive() && size.x > 0.0 && size.y > 0.0 {
					let scale = (rect.width() / size.x).min(rect.height() / size.y);
					let uv = if self.voice_mirror_camera() {
						egui::Rect::from_min_max(egui::pos2(1.0, 0.0), egui::pos2(0.0, 1.0))
					} else {
						egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0))
					};
					egui::Image::new(texture)
						.uv(uv)
						.corner_radius(preview_radius)
						.paint_at(
							ui,
							egui::Rect::from_center_size(rect.center(), size * scale),
						);
				}
			}
			if !has_picture || self.camera_test_requested {
				let center = if has_picture {
					egui::pos2(rect.center().x, rect.bottom() - 34.0)
				} else {
					rect.center()
				};
				let button_rect =
					egui::Rect::from_center_size(center, egui::vec2(184.0_f32.min(width), 44.0));
				ui.scope_builder(egui::UiBuilder::new().max_rect(button_rect), |ui| {
					ui.add_enabled_ui(
						!demo
							&& self.camera_test_available
							&& (!self.disable_local_camera || self.camera_test_requested),
						|ui| {
							let (icon, label) = if self.camera_test_requested {
								(crate::icons::Icon::VideoSlash, "voice-camera-preview-stop")
							} else {
								(crate::icons::Icon::Video, "voice-camera-preview-start")
							};
							let resp = design::secondary_icon_button(ui, icon, label);
							if resp.clicked()
								&& (!self.disable_local_camera || self.camera_test_requested)
							{
								self.camera_test_requested = !self.camera_test_requested;
								self.camera_test_status = "";
							}
						},
					);
				});
			}
			if !self.camera_test_status.is_empty() {
				design::hint(ui, self.camera_test_status);
			}
		}
	}

	fn camera_settings_popup(&mut self, trigger: &egui::Response, demo: bool) {
		let id = trigger.id.with("camera-settings-open");
		let mut open = trigger
			.ctx
			.data_mut(|data| *data.get_temp_mut_or_default::<bool>(id));
		if trigger.clicked() {
			open = !open;
		}
		let close_behavior = if egui::Popup::is_any_open(&trigger.ctx) {
			egui::PopupCloseBehavior::IgnoreClicks
		} else {
			egui::PopupCloseBehavior::CloseOnClickOutside
		};
		egui::Popup::menu(trigger)
			.open_bool(&mut open)
			.style(|_: &mut egui::Style| {})
			.width(design::clamped_popup_width(&trigger.ctx, 300.0))
			.close_behavior(close_behavior)
			.show(|ui| {
				if demo {
					design::notice_banner(
						ui,
						&crate::i18n::translate("voice-camera-offline-disabled"),
					);
				}
				self.camera_settings_content(ui, demo);
			});
		trigger.ctx.data_mut(|data| data.insert_temp(id, open));
	}

	fn voice_audio_controls(&mut self, ui: &mut egui::Ui) {
		// Both settings surfaces use this path. Queue discovery once, without opening streams.
		if ui.is_enabled() && self.voice_device_status.is_empty() {
			self.voice_device_status = "voice-looking-for-audio-devices";
			self.voice_refresh_devices = true;
			ui.ctx().request_repaint();
		}
		let colors = design::palette(ui);
		let mut device = |ui: &mut egui::Ui, input: bool| {
			let label = ui
				.horizontal(|ui| {
					crate::icons::inline(
						ui,
						if input {
							crate::icons::Icon::Microphone
						} else {
							crate::icons::Icon::Headphones
						},
						18.0,
						colors.muted,
					);
					ui.label(design::medium(
						ui,
						crate::i18n::translate_if_key(if input {
							"voice-voice-audio-controls-microphone"
						} else {
							"voice-voice-audio-controls-speakers"
						}),
						15.0,
					))
				})
				.inner;
			if input {
				device_combo(ui, "voice-input", &self.voice_inputs, &mut self.voice_input)
					.labelled_by(label.id);
			} else {
				device_combo(
					ui,
					"voice-output",
					&self.voice_outputs,
					&mut self.voice_output,
				)
				.labelled_by(label.id);
			}
		};
		if ui.available_width() >= 480.0 {
			ui.columns(2, |columns| {
				device(&mut columns[0], true);
				device(&mut columns[1], false);
			});
		} else {
			device(ui, true);
			device(ui, false);
		}
		gain_controls(ui, &mut self.voice_gain);
		ui.horizontal(|ui| {
			ui.spacing_mut().item_spacing.x = 4.0;
			if design::text_action(
				ui,
				&crate::i18n::translate("voice-voice-audio-controls-refresh-devices"),
			)
			.clicked()
			{
				self.voice_refresh_devices = true;
			}
			if self.voice_gain != crate::VoiceGain::default()
				&& design::text_action(
					ui,
					&crate::i18n::translate("voice-voice-audio-controls-reset-levels"),
				)
				.clicked()
			{
				self.voice_gain = crate::VoiceGain::default();
			}
			if !self.voice_device_status.is_empty() {
				ui.label(
					RichText::new(crate::i18n::translate_if_key(self.voice_device_status))
						.size(12.0)
						.color(colors.muted),
				);
			}
		});
		if self.voice_microphone_unavailable
			&& !self.voice_microphone_notice_dismissed
			&& design::dismissible_notice(
				ui,
				design::Level::Warning,
				"voice-voice-audio-controls-microphone-unavailable-a-choose-another-input-you-are-still-connected",
				"toasts-show-dismiss",
			) {
			self.voice_microphone_notice_dismissed = true;
		}
	}

	fn voice_processing_controls(&mut self, ui: &mut egui::Ui) {
		let colors = design::palette(ui);
		design::section(
			ui,
			&crate::i18n::translate("voice-voice-processing-controls-input-profile"),
			Some(&crate::i18n::translate(
				"voice-voice-processing-controls-applies-to-calls-and-your-local-microphone-test",
			)),
		);
		for (profile, label, detail) in [
			(
				InputProfile::VoiceIsolation,
				"voice-profile-isolation",
				"voice-profile-isolation-description",
			),
			(
				InputProfile::Studio,
				"voice-profile-studio",
				"voice-profile-studio-description",
			),
			(
				InputProfile::Custom,
				"voice-profile-custom",
				"voice-profile-custom-description",
			),
		] {
			if design::radio_row(
				ui,
				self.voice_processing.profile == profile,
				label,
				Some(detail),
			)
			.clicked()
			{
				self.voice_processing.profile = profile;
			}
		}
		if self.voice_processing.profile == InputProfile::Custom {
			design::card_divider(ui);
			let processing = &mut self.voice_processing.custom;
			design::switch(
				ui,
				"voice-auto-sensitivity",
				Some("voice-auto-sensitivity-desc"),
				&mut processing.auto_sensitivity,
			);
			if !processing.auto_sensitivity {
				design::card_divider(ui);
				let mut sensitivity = processing.sensitivity_db.is_some();
				if design::switch(
					ui,
					"voice-voice-processing-controls-input-threshold",
					Some(if sensitivity {
						"voice-voice-processing-controls-only-transmit-sound-above-this-level-lower-values-pick-up"
					} else {
						"voice-voice-processing-controls-open-microphone-mute-and-push-to-talk-still-apply"
					}),
					&mut sensitivity,
				)
				.changed()
				{
					processing.sensitivity_db = sensitivity.then_some(-55);
				}
				if let Some(db) = &mut processing.sensitivity_db {
					ui.add_space(4.0);
					design::slider(ui, db, -80..=0, " dB");
				}
			}
			if let Some(level) = self.voice_preview_level {
				let threshold = (!processing.auto_sensitivity)
					.then_some(processing.sensitivity_db)
					.flatten();
				ui.horizontal(|ui| {
					ui.label(
						RichText::new(format!(
							"{} {level:.0} dB",
							crate::i18n::translate("voice-microphone-preview-controls-input-level")
						))
						.font(design::numeric_font(design::FONT_CAPTION))
						.color(colors.muted),
					);
				});
				input_level_meter(ui, level, threshold);
			} else {
				design::hint(
					ui,
					&crate::i18n::translate(
						"voice-voice-processing-controls-start-the-microphone-test-or-join-a-call-to-see",
					),
				);
			}
			design::card_divider(ui);
			let choices = [
				(NoiseSuppression::Off, "voice-voice-processing-controls-off"),
				(NoiseSuppression::RnNoise, "RNNoise"),
				(NoiseSuppression::WebRtc, "WebRTC"),
				(NoiseSuppression::LavaSrV2, "LavaSRv2"),
			];
			design::row(
				ui,
				"voice-voice-processing-controls-noise-suppression",
				Some(
					"voice-voice-processing-controls-removes-keyboard-fan-and-room-noise-from-your-microphone",
				),
				|ui| {
					egui::ComboBox::from_id_salt("voice-noise-suppression")
						.selected_text(crate::i18n::translate_if_key(
							choices
								.iter()
								.find(|(value, _)| *value == processing.suppression)
								.map_or("voice-voice-processing-controls-off", |(_, label)| *label),
						))
						.width(ui.available_width().min(design::CONTROL_DROPDOWN_WIDTH))
						.show_ui(ui, |ui| {
							for (value, label) in choices {
								ui.selectable_value(
									&mut processing.suppression,
									value,
									crate::i18n::translate_if_key(label),
								);
							}
						});
				},
			);
			if processing.suppression == NoiseSuppression::LavaSrV2 {
				design::hint(
					ui,
					&crate::i18n::translate(
						self.voice_lavasr_status
							.unwrap_or("voice-lavasr-description"),
					),
				);
			}
			if processing.suppression == NoiseSuppression::WebRtc {
				ui.add_space(6.0);
				let strength = [
					"voice-suppression-strength-low",
					"voice-suppression-strength-moderate",
					"voice-suppression-strength-high",
					"voice-suppression-strength-very-high",
				];
				design::row(
					ui,
					"voice-voice-processing-controls-suppression-strength",
					None,
					|ui| {
						egui::ComboBox::from_id_salt("voice-suppression-strength")
							.selected_text(crate::i18n::translate_if_key(
								strength[usize::from(processing.suppression_level.min(3))],
							))
							.width(ui.available_width().min(design::CONTROL_DROPDOWN_WIDTH))
							.show_ui(ui, |ui| {
								for (index, label) in strength.iter().enumerate() {
									ui.selectable_value(
										&mut processing.suppression_level,
										index as u8,
										crate::i18n::translate_if_key(label),
									);
								}
							});
					},
				);
			}
			design::card_divider(ui);
			design::switch(
				ui,
				"voice-voice-processing-controls-echo-cancellation",
				Some(
					"voice-voice-processing-controls-reduce-speaker-audio-picked-up-by-your-microphone",
				),
				&mut processing.echo_cancellation,
			);
			design::card_divider(ui);
			design::switch(
				ui,
				"voice-voice-processing-controls-automatic-gain-control",
				Some("voice-voice-processing-controls-adjust-microphone-loudness-automatically"),
				&mut processing.automatic_gain,
			);
		}
		design::card_divider(ui);
		design::switch(
			ui,
			"voice-voice-processing-controls-push-to-talk",
			Some(
				"voice-voice-processing-controls-hold-your-configured-shortcut-when-you-want-to-speak",
			),
			&mut self.voice_push_to_talk,
		)
		.on_hover_text(crate::i18n::translate(
			"voice-voice-processing-controls-mute-and-deafen-always-take-priority",
		));
		if self.voice_push_to_talk {
			design::card_divider(ui);
			design::slider_row(
				ui,
				"voice-ptt-release-delay",
				Some("voice-ptt-release-delay-desc"),
				&mut self.voice_ptt_release_delay_ms,
				0..=2000,
				" ms",
			);
		}
		design::card_divider(ui);
		design::slider_row(
			ui,
			"voice-attenuation-percent",
			Some("voice-attenuation-percent-desc"),
			&mut self.voice_attenuation.percent,
			0..=100,
			"%",
		);
		if self.voice_attenuation.percent > 0 {
			design::switch(
				ui,
				"voice-attenuation-when-i-speak",
				None,
				&mut self.voice_attenuation.when_i_speak,
			);
			design::switch(
				ui,
				"voice-attenuation-when-others-speak",
				None,
				&mut self.voice_attenuation.when_others_speak,
			);
		}
		design::switch(
			ui,
			"voice-attenuation-priority-speaker",
			Some("voice-attenuation-priority-speaker-desc"),
			&mut self.voice_attenuation.priority_speaker,
		);
	}

	/// Whether the local mute/deafen controls may emit commands for the active call.
	fn controls_enabled(&self, state: &State) -> bool {
		self.voice_available
			&& !state.demo
			&& state
				.voice
				.active
				.as_ref()
				.is_some_and(|call| call.phase != Phase::Failed)
	}

	fn queue_voice_toggle_cue(&mut self, deafen: bool, active: bool) {
		let cue = match (deafen, active) {
			(true, true) => model::notification_preferences::Sound::Deafen,
			(true, false) => model::notification_preferences::Sound::Undeafen,
			(false, true) => model::notification_preferences::Sound::Mute,
			(false, false) => model::notification_preferences::Sound::Unmute,
		};
		if self.notification_options.allows(cue) {
			self.notification_preview = Some(cue);
		}
	}

	/// Applies one mute (`deafen == false`) or deafen toggle to the newest local choice and
	/// queues its cue. Deafening implies muted; undeafening restores the earlier microphone.
	pub fn toggle_voice(&mut self, deafen: bool) -> (bool, bool) {
		// An explicit mic choice supersedes the temporary listen-muted join.
		if !deafen {
			self.watch_mute_restore = None;
		}
		let before = (self.voice_muted, self.voice_deafened);
		let after = client_core::voice::toggle_self_voice(before.0, before.1, deafen);
		(self.voice_muted, self.voice_deafened) = after;
		if after.1 != before.1 {
			self.queue_voice_toggle_cue(true, after.1);
		} else {
			self.queue_voice_toggle_cue(false, after.0);
		}
		after
	}

	/// Which glyph the mute/deafen toggle paints. `ptm_held` is a held push-to-mute
	/// on an otherwise live microphone: still slashed, but the caller paints it in
	/// the neutral tone rather than the red latched-mute tone. A toggled mute keeps
	/// red even while the key is held, and deafen never shows a microphone.
	fn mute_toggle_icon(deafen: bool, muted: bool, ptm_held: bool) -> crate::icons::Icon {
		match (deafen, muted) {
			(true, true) => crate::icons::Icon::HeadphonesSlash,
			(true, false) => crate::icons::Icon::Headphones,
			(false, _) if muted || ptm_held => crate::icons::Icon::MicrophoneSlash,
			(false, _) => crate::icons::Icon::Microphone,
		}
	}

	/// Mute or deafen toggle: red slashed glyph while active, like Discord's user area.
	/// A held push-to-mute on an otherwise live microphone shows the slashed
	/// microphone in the neutral tone instead, so a momentary hold reads
	/// differently from a latched mute.
	/// Presentation only; held Push to Mute must not change what the click will do.
	pub fn voice_temporarily_muted(&self, state: &State) -> bool {
		self.voice_ptm_active
			&& !self.voice_muted
			&& !self.voice_deafened
			&& state.voice.active.as_ref().is_some_and(|call| {
				!call.muted && !call.server_muted && !call.deafened && !call.server_deafened
			})
	}

	pub(super) fn mute_toggle(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
		deafen: bool,
		size: f32,
	) -> egui::Response {
		let colors = design::palette(ui);
		let Some(call) = state.voice.active.as_ref() else {
			let active = if deafen {
				self.voice_deafened
			} else {
				self.voice_muted || self.voice_deafened
			};
			let label = crate::i18n::translate_if_key(match (deafen, active) {
				(true, true) => "voice-mute-toggle-undeafen",
				(true, false) => "voice-mute-toggle-deafen",
				(false, true) => "voice-mute-toggle-unmute",
				(false, false) => "voice-mute-toggle-mute",
			});
			let (rect, response) =
				ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::click());
			if response.hovered() || response.has_focus() {
				ui.painter().rect_filled(rect, 6, colors.hover);
			}
			crate::icons::paint(
				ui.painter(),
				match (deafen, active) {
					(true, true) => crate::icons::Icon::HeadphonesSlash,
					(true, false) => crate::icons::Icon::Headphones,
					(false, true) => crate::icons::Icon::MicrophoneSlash,
					(false, false) => crate::icons::Icon::Microphone,
				},
				rect.shrink(size * 0.2),
				if active { colors.danger } else { colors.muted },
			);
			response.widget_info(|| {
				egui::WidgetInfo::selected(egui::Role::Button, true, active, &label)
			});
			if response.clicked() {
				self.toggle_voice(deafen);
			}
			return response.on_hover_text(format!(
				"{label}; {}",
				crate::i18n::translate("voice-mute-toggle-applies-to-your-next-call")
			));
		};
		let channel = call.channel;
		let can_speak = state.can_speak(channel);
		let active = if deafen {
			self.voice_deafened
		} else {
			self.voice_muted || self.voice_deafened || !can_speak
		};
		// A momentary push-to-mute stays neutral unless mute/deafen is latched.
		let ptm = !deafen && !active && self.voice_temporarily_muted(state);
		let enabled =
			(self.controls_enabled(state) || state.demo) && (deafen || can_speak || state.demo);
		let label = crate::i18n::translate_if_key(match (deafen, active) {
			(true, true) => "voice-mute-toggle-undeafen",
			(true, false) => "voice-mute-toggle-deafen",
			(false, true) => "voice-mute-toggle-unmute",
			(false, false) => "voice-mute-toggle-mute",
		});
		let response = ui
			.add_enabled_ui(enabled, |ui| {
				let (rect, response) =
					ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::click());
				if response.hovered() || response.has_focus() {
					ui.painter().rect_filled(rect, 6, colors.hover);
				}
				let icon = Self::mute_toggle_icon(deafen, active, ptm);
				let color = if !enabled {
					colors.muted.gamma_multiply(0.5)
				} else if active {
					colors.danger
				} else if ptm {
					colors.muted
				} else if response.hovered() || response.has_focus() {
					colors.text_strong
				} else {
					colors.muted
				};
				crate::icons::paint(ui.painter(), icon, rect.shrink(size * 0.2), color);
				response.widget_info(|| {
					egui::WidgetInfo::selected(egui::Role::Button, enabled, active, &label)
				});
				response
			})
			.inner
			.on_hover_text(crate::i18n::translate_if_key(
				&(if enabled {
					label.clone()
				} else if !can_speak && !deafen {
					crate::i18n::translate(
						"voice-mute-toggle-speaking-is-unavailable-in-this-channel",
					)
				} else {
					crate::i18n::translate(
						"voice-mute-toggle-controls-are-unavailable-in-this-build-or-preview",
					)
				}),
			));
		if response.clicked() {
			let (muted, deafened) = self.toggle_voice(deafen);
			if let Some(command) = state.set_call_mute(muted, deafened) {
				commands.push(command);
			}
		}
		response
	}

	/// Discord's call control bar: one media pill and the red hang-up button.
	fn call_controls(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		channel: Id,
		commands: &mut Vec<Command>,
	) {
		let colors = stage_palette();
		let Some(call) = state
			.voice
			.active
			.as_ref()
			.filter(|call| call.channel == channel)
		else {
			return;
		};
		let request = call.request;
		let phase = call.phase;
		let camera = call.camera;
		let can_camera = !self.disable_local_camera
			&& self.voice_camera_available
			&& state.can_camera(channel)
			&& matches!(phase, Phase::Connected | Phase::Waiting);
		let can_speak = state.can_speak(channel);
		let deafened = self.voice_deafened;
		let muted = self.voice_muted || deafened || !can_speak;
		let temporary_mute = self.voice_temporarily_muted(state);
		let controls = self.controls_enabled(state);
		let voice_toggles = controls || state.demo;
		let focused = self.voice_focus.is_some();
		let is_dm_call = call.guild.is_none();
		let current_region = state.voice.dm_call_region(channel).map(str::to_owned);
		// Discord's call bar: microphone and camera with their device menus, then share and
		// more, then the red action; unified stream/view controls sit at the right edge in two
		// responsive tiers so controls stay reachable in both focused and grid views.
		let watched_count = call.watched_streams.len();
		let watched = match self.voice_focus {
			Some(StageFocus::Stream(user)) if call.is_watching(user) => Some(user),
			_ if watched_count == 1 => call.primary_watched_stream(),
			_ => None,
		};
		let watched_scope = watched.and_then(|user| watched_stream_scope_for(state, user));
		let fullscreen_target = self
			.voice_focus
			.filter(|focus| self.fullscreen_scope(state, *focus).is_some())
			.or_else(|| {
				watched
					.map(StageFocus::Stream)
					.filter(|focus| self.fullscreen_scope(state, *focus).is_some())
			});
		let popout_target = if self.voice_popout_available {
			watched
				.filter(|user| PopoutTarget::Stream(*user).scope(state).is_some())
				.map(PopoutTarget::Stream)
				.or_else(|| PopoutTarget::Call.scope(state).map(|_| PopoutTarget::Call))
		} else {
			None
		};
		let bar = ui.max_rect();
		// Keep the hang-up button separate even when the action group moves into More.
		let compact = bar.width() < 2.0 * 48.0 + 32.0 + 2.0 * BAR_GAP + HANG_UP;
		let media_button = if compact { 36.0 } else { 48.0 };
		let hang_up_width = if compact { 48.0 } else { HANG_UP };
		let gap = if compact { 6.0 } else { BAR_GAP };
		let actions = 3.0 * 48.0;
		let essential = 2.0 * media_button + 2.0 * gap + hang_up_width;
		let margin = ((bar.width() - essential - 32.0) * 0.5).clamp(0.0, STAGE_MARGIN);
		// Tier 1 (core): Pause (36) + Audio (36) + Stop (36) + Fullscreen (40) for focused/sole
		// stream, or Stop All (36) when watching multiple streams in the spotlight grid.
		let core_side = match (
			watched_scope.is_some(),
			watched_count > 1,
			fullscreen_target.is_some(),
		) {
			(true, _, true) => 36.0 + 4.0 + 36.0 + 4.0 + 36.0 + 4.0 + 40.0,
			(true, _, false) => 36.0 + 4.0 + 36.0 + 4.0 + 36.0,
			(false, true, true) => 36.0 + 4.0 + 40.0,
			(false, true, false) => 36.0,
			(false, false, true) => 40.0,
			(false, false, false) => 0.0,
		};
		// Tier 2 (extra): People strip toggle (40) + Pop Out (36) with 4px spacing.
		let extra_inner = match (focused, popout_target.is_some()) {
			(true, true) => 40.0 + 4.0 + 36.0,
			(true, false) => 40.0,
			(false, true) => 36.0,
			(false, false) => 0.0,
		};
		let extra_side = if extra_inner > 0.0 {
			extra_inner + if core_side > 0.0 { 4.0 } else { 0.0 }
		} else {
			0.0
		};
		let avail = bar.width() - 2.0 * margin;
		let core_shown = core_side > 0.0 && avail >= essential + 32.0 + gap + core_side;
		let extra_shown = extra_side > 0.0
			&& (core_side == 0.0 || core_shown)
			&& avail
				>= essential + 32.0 + gap + if core_shown { core_side } else { 0.0 } + extra_side;
		let side =
			if core_shown { core_side } else { 0.0 } + if extra_shown { extra_side } else { 0.0 };
		let side_lane = if side > 0.0 { side + gap } else { 0.0 };
		let room = avail - side_lane;
		let actions_shown = room >= essential + actions;
		let chevrons = room >= essential + actions + 2.0 * 28.0;
		let media = 2.0 * (media_button + if chevrons { 28.0 } else { 0.0 });
		let width = essential
			+ if chevrons { 56.0 } else { 0.0 }
			+ if actions_shown { actions } else { 32.0 };
		let left = (bar.center().x - width * 0.5)
			.min(bar.right() - margin - side_lane - width)
			.max(bar.left() + margin);
		let more_scope = ("call-more", state.generation, channel, request);
		let show_more = |ui: &mut egui::Ui, width| {
			ui.push_id(more_scope, |ui| {
				control(
					ui,
					crate::icons::Icon::More,
					width,
					true,
					STAGE_TEXT,
					"voice-more-options",
					"voice-more-options-hint",
				)
			})
			.inner
		};
		let mut camera_clicked = false;
		let mut mute_clicked = false;
		let mut deafen_clicked = false;
		let mut leave = false;
		let mut region_change: Option<Option<String>> = None;

		let mut row = ui.new_child(
			egui::UiBuilder::new()
				.max_rect(egui::Rect::from_min_size(
					egui::pos2(left, bar.center().y - CONTROL_HEIGHT * 0.5),
					egui::vec2(width, CONTROL_HEIGHT),
				))
				.layout(egui::Layout::left_to_right(egui::Align::Center)),
		);
		row.spacing_mut().item_spacing.x = gap;
		pill(&mut row, media, |ui| {
			let mic = control(
				ui,
				if muted || temporary_mute {
					crate::icons::Icon::MicrophoneSlash
				} else {
					crate::icons::Icon::Microphone
				},
				media_button,
				voice_toggles && (can_speak || state.demo),
				if muted || temporary_mute {
					colors.danger
				} else {
					STAGE_TEXT
				},
				if muted {
					"voice-mute-toggle-unmute"
				} else {
					"voice-mute-toggle-mute"
				},
				if !can_speak {
					"voice-mute-toggle-speaking-is-unavailable-in-this-channel"
				} else if temporary_mute {
					"voice-mic-temporarily-muted"
				} else if muted {
					"voice-mic-on"
				} else {
					"voice-mic-off"
				},
			);
			mute_clicked = mic.clicked();
			if chevrons {
				let settings = control(
					ui,
					crate::icons::Icon::ChevronDown,
					28.0,
					true,
					STAGE_TEXT,
					"voice-settings-label",
					"voice-settings-hint",
				);
				self.voice_settings_popup(&settings, state.demo, true, true);
			}
			camera_clicked = control(
				ui,
				if camera {
					crate::icons::Icon::Video
				} else {
					crate::icons::Icon::VideoSlash
				},
				media_button,
				controls && (camera || can_camera),
				if camera { colors.positive } else { STAGE_TEXT },
				if camera {
					"voice-camera-off"
				} else {
					"voice-camera-on"
				},
				if camera {
					"voice-camera-stop-hint"
				} else if self.disable_local_camera {
					"voice-camera-disabled-hint"
				} else if state.demo {
					"voice-camera-preview-hint"
				} else if !cfg!(any(
					target_os = "macos",
					target_os = "windows",
					target_os = "linux"
				)) {
					"voice-camera-platform-hint"
				} else if !self.voice_camera_available {
					"voice-camera-codec-hint"
				} else if !state.can_camera(channel) {
					"voice-camera-permission-hint"
				} else {
					"voice-camera-share-hint"
				},
			)
			.clicked();
			if chevrons {
				let camera_settings = control(
					ui,
					crate::icons::Icon::ChevronDown,
					28.0,
					true,
					STAGE_TEXT,
					"voice-voice-card-section-camera-settings",
					"voice-camera-choose-hint",
				);
				self.camera_settings_popup(&camera_settings, state.demo);
			}
		});
		let more = if actions_shown {
			pill(&mut row, actions, |ui| {
				self.screen_share_control(ui, state);
				let soundboard = state.soundboard_call_channel().is_some();
				let board = control(
					ui,
					crate::icons::Icon::Soundboard,
					48.0,
					soundboard,
					STAGE_TEXT,
					"voice-soundboard-title",
					if soundboard {
						"voice-soundboard-open"
					} else {
						"voice-soundboard-server-only"
					},
				);
				egui::Popup::menu(&board)
					.width(design::clamped_popup_width(&board.ctx, 492.0))
					.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
					.frame(
						egui::Frame::popup(&board.ctx.style_of(board.ctx.theme()))
							.inner_margin(16)
							.corner_radius(design::RADIUS_OVERLAY)
							.stroke(egui::Stroke::new(
								1.0,
								design::palette_for(&board.ctx).border,
							))
							.shadow(ui.visuals().popup_shadow),
					)
					.show(|ui| self.soundboard_panel(ui, state, commands, true));
				show_more(ui, 48.0)
			})
		} else {
			show_more(&mut row, 32.0)
		};
		let soundboard_available = !actions_shown && state.soundboard_call_channel().is_some();
		let popup = more.id.with((
			self.voice_focus,
			watched,
			actions_shown,
			core_shown,
			extra_shown,
		));
		// Keep one popover state; its owner changes with the call and responsive layout.
		let compact_board = egui::Id::unique("compact-call-soundboard");
		let page = more
			.ctx
			.data(|data| data.get_temp::<(egui::Id, bool, bool)>(compact_board))
			.filter(|(owner, _, _)| *owner == popup && soundboard_available && !more.clicked());
		let board_open = page.is_some_and(|(_, open, _)| open);
		let board_focus = page.is_some_and(|(_, _, focus)| focus);
		let escape = egui::Popup::is_id_open(&more.ctx, popup)
			&& more.ctx.input(|input| input.key_pressed(egui::Key::Escape));
		let mut restore_focus = escape;
		let mut show_board = board_open;
		egui::Popup::menu(&more)
			.id(popup)
			.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
			.show(|ui| {
				if escape {
					return;
				}
				if board_open {
					let back = design::text_action(ui, "voice-soundboard-back-to-more");
					if board_focus {
						back.request_focus();
					}
					if back.clicked() {
						show_board = false;
					} else {
						self.soundboard_panel(ui, state, commands, true);
					}
					return;
				}
				if soundboard_available {
					let response = ui.button(crate::i18n::translate("voice-soundboard-title"));
					if board_focus {
						response.request_focus();
					}
					if response.clicked() {
						show_board = true;
					}
				}
				let mut item = |ui: &mut egui::Ui, label, enabled| {
					let clicked = ui
						.add_enabled(
							enabled,
							egui::Button::new(crate::i18n::translate_if_key(label)),
						)
						.clicked();
					if clicked {
						restore_focus = true;
						ui.close();
					}
					clicked
				};
				deafen_clicked = item(
					ui,
					if deafened {
						"voice-mute-toggle-undeafen"
					} else {
						"voice-mute-toggle-deafen"
					},
					voice_toggles,
				);
				if !actions_shown
					&& item(ui, self.screen.phase.label(), self.can_share_screen(state))
				{
					self.screen.launch(state);
				}
				if self.screen.phase == crate::screen::SharePhase::Live {
					if item(ui, "screen-change-windows", !state.demo) {
						self.screen.open_change_source(state);
					}
					if item(
						ui,
						if self.screen.hide_local_preview {
							"screen-show-local-preview"
						} else {
							"screen-hide-local-preview"
						},
						true,
					) {
						self.screen.hide_local_preview = !self.screen.hide_local_preview;
					}
				}
				if item(
					ui,
					if self.voice_hide_non_video {
						"voice-show-non-video"
					} else {
						"voice-hide-non-video"
					},
					true,
				) {
					self.voice_hide_non_video = !self.voice_hide_non_video;
				}
				if item(
					ui,
					if self.disable_incoming_cameras {
						"voice-enable-incoming-cameras"
					} else {
						"voice-disable-incoming-cameras"
					},
					true,
				) {
					self.disable_incoming_cameras = !self.disable_incoming_cameras;
				}
				if is_dm_call && !state.demo {
					ui.menu_button(crate::i18n::translate("voice-call-region"), |ui| {
						let auto_selected = current_region.is_none();
						if ui
							.selectable_label(
								auto_selected,
								crate::i18n::translate("voice-call-region-auto"),
							)
							.clicked()
						{
							region_change = Some(None);
							ui.close();
						}
						for &(region_id, region_label) in DM_CALL_REGIONS {
							let selected = current_region.as_deref() == Some(region_id);
							if ui.selectable_label(selected, region_label).clicked() {
								region_change = Some(Some(region_id.to_owned()));
								ui.close();
							}
						}
					});
				}
				if self.voice_popout_available && PopoutTarget::Call.scope(state).is_some() {
					let label = if self
						.voice_popout
						.as_ref()
						.is_some_and(|popout| popout.target == PopoutTarget::Call)
					{
						"voice-call-popout-show"
					} else {
						"voice-call-popout-open"
					};
					if item(ui, label, true) {
						self.open_voice_popout(state, PopoutTarget::Call, &more);
					}
				}
				if self.voice_popout_available
					&& let Some(streamer) = watched
					&& PopoutTarget::Stream(streamer).scope(state).is_some()
				{
					let label = if self
						.voice_popout
						.as_ref()
						.is_some_and(|popout| popout.target == PopoutTarget::Stream(streamer))
					{
						"voice-stream-popout-show"
					} else {
						"voice-stream-popout-open"
					};
					if item(ui, label, true) {
						self.open_voice_popout(state, PopoutTarget::Stream(streamer), &more);
					}
				}
				if !extra_shown
					&& focused && item(
					ui,
					participant_strip_label(self.voice_focus_participants),
					true,
				) {
					self.voice_focus_participants = !self.voice_focus_participants;
				}
				if !core_shown {
					if let Some(target) = fullscreen_target
						&& item(ui, "video-provider-fullscreen", true)
					{
						self.begin_voice_fullscreen_target(state, target, &more);
					}
					if let Some(scope) = watched_scope {
						let paused_local = self.voice_stream_paused_local_for(scope);
						if item(
							ui,
							if paused_local {
								"screen-resume-stream"
							} else {
								"screen-pause-stream"
							},
							true,
						) {
							self.set_voice_stream_paused_local_for(scope, !paused_local);
						}
						ui.separator();
						self.stream_audio_controls(ui, Some(scope.3));
					}
				}
				if let Some(scope) = watched_scope {
					if item(ui, "voice-stream-stop-watching", true) {
						self.stop_current_watch(state, scope);
					}
				} else if watched_count > 1 && item(ui, "voice-stream-stop-watching-all", true) {
					self.stop_all_watches(state);
				}
			});
		let board_changed = show_board != board_open;
		if (show_board || board_changed) && !escape && egui::Popup::is_id_open(&more.ctx, popup) {
			more.ctx.data_mut(|data| {
				data.insert_temp(compact_board, (popup, show_board, board_changed))
			});
			if board_changed {
				more.ctx.request_repaint();
			}
		} else {
			more.ctx
				.data_mut(|data| data.remove::<(egui::Id, bool, bool)>(compact_board));
		}
		if restore_focus {
			more.request_focus();
		}
		// The red call exit stays a call exit in grid and focused views.
		let hang_up = {
			let (rect, response) = row.allocate_exact_size(
				egui::vec2(hang_up_width, CONTROL_HEIGHT),
				egui::Sense::click(),
			);
			let enabled = !state.demo;
			let danger = colors.danger_fill();
			let fill = if !enabled {
				danger.gamma_multiply(0.45)
			} else if response.hovered() || response.has_focus() {
				danger.gamma_multiply(0.85)
			} else {
				danger
			};
			row.painter()
				.rect_filled(rect, design::RADIUS_OVERLAY, fill);
			design::focus_outline(&row, &response, design::RADIUS_OVERLAY);
			crate::icons::paint(
				row.painter(),
				crate::icons::Icon::HangUp,
				egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(22.0)),
				egui::Color32::WHITE,
			);
			let label = crate::i18n::translate(if phase == Phase::Failed {
				"voice-call-controls-dismiss-call"
			} else {
				"voice-call-controls-disconnect"
			});
			response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &label));
			response.on_hover_text(if enabled {
				label.clone()
			} else {
				crate::i18n::translate(
					"voice-call-controls-leaving-is-unavailable-in-the-offline-preview",
				)
			})
		};
		if hang_up.clicked() {
			leave = !state.demo;
		}
		if side > 0.0 {
			let mut view = ui.new_child(
				egui::UiBuilder::new()
					.max_rect(egui::Rect::from_min_max(
						egui::pos2(bar.right() - margin - side, bar.top()),
						egui::pos2(bar.right() - margin, bar.bottom()),
					))
					.layout(egui::Layout::right_to_left(egui::Align::Center)),
			);
			view.spacing_mut().item_spacing.x = 4.0;
			if core_shown && let Some(target) = fullscreen_target {
				let fullscreen = fullscreen_control(&mut view, STAGE_TEXT);
				if fullscreen.clicked() {
					self.begin_voice_fullscreen_target(state, target, &fullscreen);
				}
			}
			if extra_shown && let Some(target) = popout_target {
				let popout_btn = control(
					&mut view,
					crate::icons::Icon::External,
					36.0,
					true,
					STAGE_TEXT,
					"voice-stream-popout-button",
					"voice-stream-popout-hint",
				);
				if popout_btn.clicked() {
					self.open_voice_popout(state, target, &popout_btn);
				}
			}
			if extra_shown && focused {
				let shown = self.voice_focus_participants;
				if control(
					&mut view,
					crate::icons::Icon::People,
					40.0,
					true,
					if shown { colors.accent } else { STAGE_TEXT },
					participant_strip_label(shown),
					if shown {
						"voice-participants-hide-hint"
					} else {
						"voice-participants-show-hint"
					},
				)
				.clicked()
				{
					self.voice_focus_participants = !shown;
				}
			}
			if core_shown && let Some(scope) = watched_scope {
				let streamer = scope.3;
				if control(
					&mut view,
					crate::icons::Icon::Close,
					36.0,
					true,
					colors.danger,
					"voice-stream-stop-watching",
					"voice-stream-stop-watching",
				)
				.clicked()
				{
					self.stop_current_watch(state, scope);
				}
				let silenced = self.voice_stream_volume_for(streamer) == 0;
				let volume = control(
					&mut view,
					if silenced {
						crate::icons::Icon::SpeakerSlash
					} else {
						crate::icons::Icon::Speaker
					},
					36.0,
					true,
					if silenced { colors.danger } else { STAGE_TEXT },
					"voice-stream-audio-controls-stream-volume",
					"voice-stream-tile-stream-audio",
				);
				egui::Popup::menu(&volume)
					.width(design::clamped_popup_width(ui.ctx(), 240.0))
					.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
					.show(|ui| self.stream_audio_controls(ui, Some(streamer)));
				let paused_local = self.voice_stream_paused_local_for(scope);
				if control(
					&mut view,
					if paused_local {
						crate::icons::Icon::Play
					} else {
						crate::icons::Icon::Pause
					},
					36.0,
					true,
					if paused_local {
						colors.accent
					} else {
						STAGE_TEXT
					},
					if paused_local {
						"screen-resume-stream"
					} else {
						"screen-pause-stream"
					},
					if paused_local {
						"screen-resume-stream"
					} else {
						"screen-pause-stream"
					},
				)
				.clicked()
				{
					self.set_voice_stream_paused_local_for(scope, !paused_local);
				}
			} else if core_shown
				&& watched_count > 1
				&& control(
					&mut view,
					crate::icons::Icon::Close,
					36.0,
					true,
					colors.danger,
					"voice-stream-stop-watching-all",
					"voice-stream-stop-watching-all",
				)
				.clicked()
			{
				self.stop_all_watches(state);
			}
		}
		if let Some(next_region) = region_change
			&& let Some(command) = state.set_dm_call_region(channel, next_region)
		{
			commands.push(command);
		}
		if camera_clicked
			&& (camera || !self.disable_local_camera)
			&& let Some(command) = state.set_call_camera(!camera)
		{
			self.voice_camera_status = "";
			commands.push(command);
		}
		// Each toggle reads the newest choice, so two in one frame never undo each other.
		for (clicked, deafen) in [(mute_clicked, false), (deafen_clicked, true)] {
			if clicked {
				let (muted, deafened) = self.toggle_voice(deafen);
				if let Some(command) = state.set_call_mute(muted, deafened) {
					commands.push(command);
				}
			}
		}
		if leave && let Some(command) = state.leave_call() {
			commands.push(command);
		}
	}

	pub(super) fn open_voice_status_editor(&mut self, state: &mut State, channel: Id) {
		if !state.can_set_voice_channel_status(channel) {
			return;
		}
		state.clear_voice_status_edit_error(channel);
		let current = state
			.voice_channel_status(channel)
			.unwrap_or_default()
			.to_owned();
		self.voice_status_editor = Some((state.generation, channel, current, false));
	}

	pub(super) fn show_voice_status_dialog(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		let Some((generation, channel, mut draft, mut submitted)) = self.voice_status_editor.take()
		else {
			return;
		};
		if generation != state.generation || !state.can_set_voice_channel_status(channel) {
			return;
		}
		let pending = state.voice_status_edit_pending(channel);
		let error = state.voice_status_edit_error(channel);
		if submitted && !pending && error.is_none() {
			return;
		}
		let channel_name = state
			.channel(channel)
			.map(|c| c.name.clone())
			.unwrap_or_default();
		let mut keep_open = true;
		let mut submit_text: Option<String> = None;
		let response = crate::dialog::Dialog::new(
			("voice-channel-status", generation, channel),
			crate::i18n::translate("voice-status-dialog-title"),
		)
		.subtitle(channel_name)
		.width(440.0)
		.show(ctx, |d| {
			d.content(|ui| {
				let colors = design::palette(ui);
				ui.label(
					RichText::new(crate::i18n::translate("voice-status-dialog-hint"))
						.size(13.0)
						.color(colors.muted),
				);
				ui.add_space(8.0);
				let edit = ui.add_enabled(
					!pending,
					egui::TextEdit::singleline(&mut draft)
						.desired_width(f32::INFINITY)
						.hint_text(crate::i18n::translate("voice-status-dialog-placeholder"))
						.char_limit(client_core::voice::MAX_CHANNEL_STATUS_CHARS),
				);
				if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !pending {
					submit_text = Some(draft.clone());
				}
				ui.add_space(4.0);
				ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
					ui.label(
						RichText::new(format!(
							"{} / {}",
							draft.chars().count(),
							client_core::voice::MAX_CHANNEL_STATUS_CHARS
						))
						.font(design::numeric_font(design::FONT_CAPTION))
						.color(colors.muted),
					);
				});
				if let Some(failure) = error {
					ui.add_space(6.0);
					crate::dialog::notice(
						ui,
						crate::dialog::Level::Error,
						&crate::i18n::translate_if_key(failure.label()),
					);
				}
			});
			d.footer(|ui| {
				if ui
					.add_enabled_ui(!pending, |ui| {
						crate::dialog::action(
							ui,
							"voice-status-save",
							crate::dialog::Action::Primary,
						)
					})
					.inner
					.clicked()
				{
					submit_text = Some(draft.clone());
				}
				if state.voice_channel_status(channel).is_some()
					&& ui
						.add_enabled_ui(!pending, |ui| {
							crate::dialog::action(
								ui,
								"voice-status-clear",
								crate::dialog::Action::Outline,
							)
						})
						.inner
						.clicked()
				{
					submit_text = Some(String::new());
				}
				if crate::dialog::action(ui, "dialog-module-cancel", crate::dialog::Action::Neutral)
					.clicked()
				{
					keep_open = false;
				}
			});
		});
		if response.close || !keep_open {
			state.clear_voice_status_edit_error(channel);
			return;
		}
		if let Some(text) = submit_text
			&& let Some(command) = state.set_voice_channel_status(channel, &text)
		{
			draft = text;
			submitted = true;
			commands.push(command);
			ctx.request_repaint();
		}
		self.voice_status_editor = Some((generation, channel, draft, submitted));
	}

	/// Session-only soundboard playback level; unset is 100%.
	pub fn voice_soundboard_volume(&self) -> u16 {
		self.voice_soundboard_volume.unwrap_or(100).min(100)
	}

	#[cfg(feature = "demo")]
	pub fn preview_call_soundboard(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
	) -> Vec<Command> {
		let mut commands = Vec::new();
		if state.demo {
			let colors = design::palette(ui);
			egui::Frame::popup(ui.style())
				.corner_radius(design::RADIUS_OVERLAY)
				.stroke(egui::Stroke::new(1.0, colors.border))
				.shadow(ui.visuals().popup_shadow)
				.outer_margin(16)
				.inner_margin(16)
				.show(ui, |ui| {
					self.soundboard_panel(ui, state, &mut commands, true);
				});
		}
		commands
	}
	/// Floating soundboard dialog opened via the Toggle Soundboard keyboard shortcut.
	pub(super) fn show_soundboard_modal(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		if !self.soundboard_modal_open {
			return;
		}
		let own_layer = egui::LayerId::new(
			egui::Order::Foreground,
			egui::Id::unique("soundboard-shortcut-modal"),
		);
		if state.soundboard_call_channel().is_none()
			|| self.settings.open
			|| ctx.memory(|m| m.top_modal_layer().is_some_and(|layer| layer != own_layer))
		{
			self.soundboard_modal_open = false;
			return;
		}
		let toggle_chord = self.keybinds.chord(model::KeybindAction::ToggleSoundboard);
		let toggle_allowed = !toggle_chord.is_empty()
			&& (!ctx.egui_wants_keyboard_input()
				|| toggle_chord.modifiers
					& (model::keybinds::PRIMARY | model::keybinds::CTRL | model::keybinds::ALT)
					!= 0);
		if toggle_allowed
			&& ctx.input_mut(|input| crate::keybinds::pressed_exact(input, toggle_chord))
		{
			self.soundboard_modal_open = false;
			return;
		}
		let response = crate::dialog::Dialog::new(
			"soundboard-shortcut-modal",
			crate::i18n::translate("voice-soundboard-title"),
		)
		.width(520.0)
		.show(ctx, |dialog| {
			dialog.scroll(120.0, |ui| {
				self.soundboard_panel(ui, state, commands, false);
			});
		});
		if response.close {
			self.soundboard_modal_open = false;
		}
	}
	/// Sounds of the connected server voice channel (or defaults in DM calls). Loading starts
	/// only once this panel is shown; playing sends one explicit request per click.
	fn soundboard_panel(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
		show_title: bool,
	) {
		let colors = design::palette(ui);
		let viewport = ui.ctx().content_rect();
		let panel_width = if show_title {
			(design::clamped_popup_width(ui.ctx(), 492.0) - 32.0)
				.min((viewport.width() - 40.0).max(1.0))
				.max(1.0)
		} else {
			ui.available_width().max(1.0)
		};
		ui.set_width(panel_width);
		ui.spacing_mut().item_spacing.y = 8.0;
		use client_core::soundboard::SettingsAction;
		state.retire_soundboard_settings();
		commands.extend(state.request_soundboard().into_iter().flatten());
		if show_title {
			ui.label(
				design::semibold(
					ui,
					crate::i18n::translate("voice-soundboard-title"),
					design::FONT_TITLE,
				)
				.color(colors.text_strong),
			);
		}
		ui.add(
			egui::TextEdit::singleline(&mut self.voice_soundboard_search)
				.hint_text(crate::i18n::translate("soundboard-search-placeholder"))
				.char_limit(64)
				.desired_width(f32::INFINITY),
		);
		let search_query = self.voice_soundboard_search.trim().to_ascii_lowercase();
		if let Some(reason) = state.soundboard_unavailable() {
			design::hint(ui, &crate::i18n::translate_if_key(reason));
		}
		let external = state.external_soundboard();
		let source = external.map(|(guild, _)| guild);
		let mut source_choice = None;
		if let Some((_, destination)) = state.soundboard_channel() {
			let reason = state.external_soundboard_unavailable();
			let selected = source.and_then(|id| state.guild(id));
			let home = crate::i18n::translate("voice-soundboard-source-current");
			ui.add_enabled_ui(reason.is_none(), |ui| {
				egui::ComboBox::from_id_salt("soundboard-source")
					.width(ui.available_width())
					.height(200.0)
					.selected_text(selected.map_or(home.as_str(), |guild| guild.name.as_str()))
					.show_ui(ui, |ui| {
						if ui.selectable_label(source.is_none(), &home).clicked() {
							source_choice = Some(None);
						}
						for guild in state.guilds.iter().filter(|guild| guild.id != destination) {
							if ui
								.push_id(guild.id, |ui| {
									ui.selectable_label(source == Some(guild.id), &guild.name)
								})
								.inner
								.clicked()
							{
								source_choice = Some(Some(guild.id));
							}
						}
					});
			});
			if let Some(reason) = reason.filter(|_| state.soundboard_unavailable().is_none()) {
				design::hint(ui, &crate::i18n::translate_if_key(reason));
			}
		}
		let board = &state.soundboard;
		let guild = board.guild.as_ref().map(|(_, catalog)| catalog);
		let external_catalog = external.map(|(_, catalog)| catalog);
		let loading = external_catalog.map_or_else(
			|| board.default.loading || guild.is_some_and(|catalog| catalog.loading),
			|catalog| catalog.loading,
		);
		let stale = external_catalog.is_some_and(|catalog| !catalog.loading && !catalog.loaded);
		let catalog_error = external_catalog.map_or_else(
			|| {
				board
					.default
					.error
					.or(guild.and_then(|catalog| catalog.error))
			},
			|catalog| catalog.error,
		);
		let playback_error = board.error;
		let groups: &[(&str, &[model::soundboard::Sound])] = if let Some(catalog) = external_catalog
		{
			&[("voice-soundboard-source-other", &catalog.sounds)]
		} else {
			&[
				(
					"voice-soundboard-server-sounds",
					guild.map_or(&[][..], |catalog| &catalog.sounds[..]),
				),
				("voice-soundboard-default-sounds", &board.default.sounds),
			]
		};
		let settings = &board.settings;
		let settings_ready = state.can_read_soundboard_settings() && !settings.pending();
		let mut settings_action = None;
		let mode = egui::Id::unique("soundboard-favorites-source");
		let mut synced = !state.demo
			&& ui.ctx().data(|data| {
				data.get_temp::<(u64, bool)>(mode)
					.filter(|(generation, _)| *generation == state.generation)
					.is_none_or(|(_, synced)| synced)
			});
		if !state.demo {
			if let Some(index) = design::segmented(
				ui,
				&[
					"voice-soundboard-discord-favorites",
					"voice-soundboard-device-favorites",
				],
				usize::from(!synced),
			) {
				synced = index == 0;
			}
			ui.ctx()
				.data_mut(|data| data.insert_temp(mode, (state.generation, synced)));
		}
		let remote = settings.favorites();
		if synced {
			if design::compact_button_enabled(
				ui,
				settings_ready,
				&crate::i18n::translate(if remote.is_some() {
					"voice-soundboard-refresh-favorites"
				} else {
					"voice-soundboard-load-favorites"
				}),
				design::ButtonKind::Outline,
			)
			.clicked()
			{
				settings_action = Some(SettingsAction::LoadFavorites);
			}
			if let Some(error) = settings.favorites_error {
				crate::dialog::notice(ui, crate::dialog::Level::Warning, error);
			} else if !state.can_read_soundboard_settings() {
				design::hint(ui, "voice-soundboard-settings-offline");
			}
		}
		let filter_id = egui::Id::unique(("soundboard-favorites-filter", synced));
		let mut favorites_only = ui.ctx().data(|data| {
			data.get_temp::<(u64, bool)>(filter_id)
				.is_some_and(|(generation, value)| generation == state.generation && value)
		});
		ui.horizontal(|ui| {
			if design::choice_chip(
				ui,
				favorites_only,
				&crate::i18n::translate("voice-soundboard-favorites-filter"),
			)
			.clicked()
			{
				favorites_only = !favorites_only;
				ui.ctx().data_mut(|data| {
					data.insert_temp(filter_id, (state.generation, favorites_only))
				});
			}
			if settings.pending() {
				ui.add(design::Busy::new().size(14.0));
				ui.label(
					RichText::new(crate::i18n::translate("voice-soundboard-settings-working"))
						.size(design::FONT_CAPTION)
						.color(colors.muted),
				);
			}
		});
		let is_starred = |sound: &model::soundboard::Sound| {
			if synced {
				remote.is_some_and(|ids| ids.contains(&sound.id))
			} else {
				board.is_favorite(sound)
			}
		};
		let shown = |sound: &model::soundboard::Sound| {
			(!favorites_only || is_starred(sound))
				&& (search_query.is_empty()
					|| sound.name.to_ascii_lowercase().contains(&search_query))
		};
		let mut play = None;
		let mut preview_local = None;
		let mut favorite = None;
		let mut remove_saved = None;
		egui::ScrollArea::vertical()
			.max_height(232.0_f32.min((viewport.height() - 160.0).max(32.0)))
			.auto_shrink([false, true])
			.show(ui, |ui| {
				crate::scroll::claim_wheel_content(ui);
				const COL_GAP: f32 = 8.0;
				const PREVIEW_WIDTH: f32 = 28.0;
				const STAR_WIDTH: f32 = 28.0;
				const PAIR_GAP: f32 = 2.0;
				const EXTRA_SLOT: f32 = PREVIEW_WIDTH + PAIR_GAP + STAR_WIDTH + PAIR_GAP;
				const MIN_CHIP_WIDTH: f32 = 152.0;
				let avail = ui.available_width().min(panel_width).max(1.0);
				let cols = ((avail + COL_GAP) / (MIN_CHIP_WIDTH + EXTRA_SLOT + COL_GAP))
					.floor()
					.max(1.0) as usize;
				let slot_width =
					((avail - COL_GAP * (cols.saturating_sub(1) as f32)) / cols as f32).max(1.0);
				let button_width = (slot_width - EXTRA_SLOT).max(1.0);
				for &(title, sounds) in groups {
					let visible_sounds: Vec<_> =
						sounds.iter().filter(|sound| shown(sound)).collect();
					if visible_sounds.is_empty() {
						continue;
					}
					ui.add_space(4.0);
					ui.label(
						design::semibold(ui, crate::i18n::translate(title), design::FONT_CAPTION)
							.color(colors.muted),
					);
					for row_sounds in visible_sounds.chunks(cols) {
						ui.horizontal(|ui| {
							ui.spacing_mut().item_spacing.x = COL_GAP;
							for sound in row_sounds {
								ui.push_id((sound.guild, sound.id), |ui| {
									let slot_frame = egui::Frame::new()
										.fill(colors.raised)
										.corner_radius(design::RADIUS_CONTROL)
										.show(ui, |ui| {
											ui.horizontal(|ui| {
												ui.spacing_mut().item_spacing.x = PAIR_GAP;
												let sending = state.soundboard_sending(sound.id);
												if sound_button(
													ui,
													sound,
													(&mut self.avatars, state.demo),
													button_width,
													state.can_play_sound(sound),
													sending,
												)
												.clicked()
												{
													play = Some((*sound).clone());
												}
												let preview_label = crate::i18n::translate(
													"soundboard-preview-local",
												);
												let (preview_rect, preview_btn) = ui
													.allocate_exact_size(
														egui::vec2(PREVIEW_WIDTH, 36.0),
														egui::Sense::click(),
													);
												if preview_btn.hovered() || preview_btn.has_focus()
												{
													ui.painter().rect_filled(
														preview_rect,
														design::RADIUS_MICRO,
														colors.hover,
													);
												}
												crate::icons::paint(
													ui.painter(),
													crate::icons::Icon::Speaker,
													egui::Rect::from_center_size(
														preview_rect.center(),
														egui::Vec2::splat(16.0),
													),
													if preview_btn.hovered() {
														colors.text_strong
													} else {
														colors.muted
													},
												);
												design::focus_outline(
													ui,
													&preview_btn,
													design::RADIUS_MICRO,
												);
												preview_btn.widget_info(|| {
													egui::WidgetInfo::labeled(
														egui::Role::Button,
														true,
														&preview_label,
													)
												});
												if preview_btn
													.on_hover_text(preview_label)
													.clicked()
												{
													preview_local = Some((*sound).clone());
												}
												let starred = is_starred(sound);
												let available = if synced {
													state.can_change_synced_soundboard_favorite(
														(sound.guild, sound.id),
														!starred,
													)
												} else {
													(state.demo
														|| board.favorites_storage.is_some())
														&& (starred
															|| state
																.can_add_device_soundboard_favorite(
																	sound,
																))
												};
												let label = crate::i18n::translate_args(
													if starred {
														"voice-soundboard-unfavorite"
													} else {
														"voice-soundboard-favorite"
													},
													&[("sound", &sound.name)],
												);
												let (star_rect, star_btn) = ui.allocate_exact_size(
													egui::vec2(STAR_WIDTH, 36.0),
													if available {
														egui::Sense::click()
													} else {
														egui::Sense::hover()
													},
												);
												if available
													&& (star_btn.hovered() || star_btn.has_focus())
												{
													ui.painter().rect_filled(
														star_rect,
														design::RADIUS_MICRO,
														colors.hover,
													);
												}
												crate::icons::paint(
													ui.painter(),
													if starred {
														crate::icons::Icon::StarFill
													} else {
														crate::icons::Icon::Star
													},
													egui::Rect::from_center_size(
														star_rect.center(),
														egui::Vec2::splat(16.0),
													),
													if !available {
														colors.muted.gamma_multiply(0.45)
													} else if starred {
														colors.warning
													} else {
														colors.muted
													},
												);
												design::focus_outline(
													ui,
													&star_btn,
													design::RADIUS_MICRO,
												);
												star_btn.widget_info(|| {
													egui::WidgetInfo::labeled(
														egui::Role::Button,
														available,
														&label,
													)
												});
												let disabled_reason = if !synced
													&& board.favorites_storage.is_none()
												{
													"voice-soundboard-favorites-restoring"
												} else if !synced && board.favorites_full() {
													"voice-soundboard-favorites-full"
												} else {
													"voice-soundboard-favorite-unavailable"
												};
												let button = if available {
													star_btn.on_hover_text(label)
												} else {
													star_btn.on_hover_text(crate::i18n::translate(
														disabled_reason,
													))
												};
												if button.clicked() {
													if synced {
														settings_action =
															Some(SettingsAction::Favorite {
																key: (sound.guild, sound.id),
																enabled: !starred,
															});
													} else {
														favorite = Some((*sound).clone());
													}
												}
											});
										})
										.response;
									if ui.rect_contains_pointer(slot_frame.rect) {
										ui.painter().rect_stroke(
											slot_frame.rect,
											design::RADIUS_CONTROL,
											egui::Stroke::new(1.0, colors.border),
											egui::StrokeKind::Inside,
										);
									}
								});
							}
						});
					}
				}
			});
		if !synced
			&& (state.demo || board.favorites_storage.is_some())
			&& board.favorites().iter().any(|key| {
				!groups
					.iter()
					.any(|(_, sounds)| sounds.iter().any(|s| (s.guild, s.id) == *key))
			}) {
			egui::CollapsingHeader::new(crate::i18n::translate("voice-soundboard-saved-elsewhere"))
				.show(ui, |ui| {
					design::hint(ui, "voice-soundboard-saved-elsewhere-help");
					egui::ScrollArea::vertical()
						.id_salt("device-favorite-management")
						.max_height(124.0)
						.show(ui, |ui| {
							for &(source, id) in board.favorites() {
								if groups.iter().any(|(_, sounds)| {
									sounds.iter().any(|s| (s.guild, s.id) == (source, id))
								}) {
									continue;
								}
								let scope = source.map_or_else(
									|| crate::i18n::translate("voice-soundboard-default-sounds"),
									|guild| {
										state.guild(guild).map_or_else(
											|| guild.to_string(),
											|server| server.name.clone(),
										)
									},
								);
								let label = crate::i18n::translate_args(
									"voice-soundboard-saved-key",
									&[("source", &scope), ("id", &id.to_string())],
								);
								ui.push_id((source, id), |ui| {
									let bg_slot = ui.painter().add(egui::Shape::Noop);
									let row_resp = egui::Frame::new()
										.corner_radius(design::RADIUS_MICRO)
										.inner_margin(egui::Margin::symmetric(6, 2))
										.show(ui, |ui| {
											ui.horizontal_wrapped(|ui| {
												ui.label(&label);
												if design::compact_button(
													ui,
													&crate::i18n::translate(
														"voice-soundboard-remove-device-favorite",
													),
													design::ButtonKind::Outline,
												)
												.accessible_name(crate::i18n::translate_args(
													"voice-soundboard-unfavorite",
													&[("sound", &label)],
												))
												.clicked()
												{
													remove_saved = Some((source, id));
												}
											});
										})
										.response;
									if ui.rect_contains_pointer(row_resp.rect) {
										ui.painter().set(
											bg_slot,
											egui::Shape::rect_filled(
												row_resp.rect,
												design::RADIUS_MICRO,
												colors.hover.gamma_multiply(0.35),
											),
										);
									}
								});
							}
						});
				});
		}
		if loading {
			design::hint(ui, &crate::i18n::translate("voice-soundboard-loading"));
		} else if !stale
			&& (!synced || !favorites_only || remote.is_some())
			&& catalog_error.is_none()
			&& groups.iter().all(|(_, sounds)| !sounds.iter().any(&shown))
		{
			design::hint(
				ui,
				&crate::i18n::translate(if !search_query.is_empty() {
					"soundboard-search-empty"
				} else if favorites_only {
					"voice-soundboard-favorites-empty"
				} else {
					"voice-soundboard-empty"
				}),
			);
		}
		if !state.demo && !synced {
			match board.favorites_storage {
				None => design::hint(ui, "voice-soundboard-favorites-restoring"),
				Some(false) => design::hint(ui, "voice-soundboard-favorites-session"),
				Some(true) => {}
			}
		}
		if !synced && board.favorites_full() {
			design::hint(
				ui,
				&crate::i18n::translate("voice-soundboard-favorites-full"),
			);
		}
		if let Some(error) = catalog_error {
			design::notice(ui, design::Level::Error, error);
		} else if stale {
			design::hint(
				ui,
				&crate::i18n::translate("voice-soundboard-external-stale"),
			);
		}
		if !state.demo && settings_action.is_none() {
			settings_action = soundboard_entrance_setting(
				ui,
				state,
				groups,
				!loading && !stale && catalog_error.is_none(),
			);
		}
		let reload = (catalog_error.is_some() || stale)
			&& design::secondary_button(ui, &crate::i18n::translate("voice-soundboard-reload"))
				.clicked();
		let dismiss_playback = if let Some(error) = playback_error {
			crate::dialog::notice(ui, crate::dialog::Level::Warning, error);
			design::text_action(ui, "voice-soundboard-dismiss-playback").clicked()
		} else {
			false
		};
		let mut emoji_reaction: Option<(String, Option<Id>)> = None;
		if state.can_send_voice_emoji_effect() {
			let call_channel = state.soundboard_call_channel().map(|(ch, _)| ch);
			ui.separator();
			ui.label(
				RichText::new(crate::i18n::translate("voice-reactions-title"))
					.size(13.0)
					.color(colors.muted),
			);
			let mut more_trigger = None;
			ui.horizontal_wrapped(|ui| {
				for emoji in ["👍", "❤️", "😂", "🎉", "🔥", "👏"] {
					let button = match crate::emoji::image(ui.ctx(), emoji, 18.0) {
						Some(image) => egui::Button::image(image).min_size(egui::vec2(32.0, 28.0)),
						None => egui::Button::new(RichText::new(emoji).size(15.0))
							.min_size(egui::vec2(32.0, 28.0)),
					};
					if ui.add(button).clicked() {
						emoji_reaction = Some((emoji.to_owned(), None));
					}
				}
				let more_label = crate::i18n::translate("soundboard-more-emoji");
				let more_btn = crate::icons::button_with_radius(
					ui,
					crate::icons::Icon::Plus,
					28.0,
					design::RADIUS_MICRO,
					&more_label,
				)
				.on_hover_text(more_label);
				more_trigger = Some(more_btn);
			});
			if let Some(trigger) = more_trigger
				&& call_channel.is_some()
			{
				if trigger.clicked() {
					self.voice_reaction_picker_open = !self.voice_reaction_picker_open;
				}
				if self.voice_reaction_picker_open {
					ui.add_space(4.0);
					egui::Frame::new()
						.fill(colors.base)
						.corner_radius(design::RADIUS_CONTROL)
						.inner_margin(egui::Margin::same(6))
						.show(ui, |ui| {
							egui::ScrollArea::vertical()
								.id_salt("soundboard-inline-emoji")
								.max_height(136.0)
								.show(ui, |ui| {
									ui.horizontal_wrapped(|ui| {
										ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
										for &(emoji, name) in crate::emoji_picker::standard() {
											let button =
												match crate::emoji::image(ui.ctx(), emoji, 18.0) {
													Some(image) => egui::Button::image(image)
														.frame(false)
														.min_size(egui::vec2(28.0, 28.0)),
													None => egui::Button::new(
														RichText::new(emoji)
															.size(design::FONT_CHAT),
													)
													.frame(false)
													.min_size(egui::vec2(28.0, 28.0)),
												};
											if ui.add(button).on_hover_text(name).clicked() {
												emoji_reaction = Some((emoji.to_owned(), None));
												self.voice_reaction_picker_open = false;
											}
										}
									});
								});
						});
				}
			}
		}
		ui.separator();
		ui.scope(|ui| {
			ui.spacing_mut().item_spacing.y = 4.0;
			let label = ui.label(
				RichText::new(crate::i18n::translate("voice-soundboard-volume"))
					.size(13.0)
					.color(colors.muted),
			);
			design::slider(
				ui,
				self.voice_soundboard_volume.get_or_insert(100),
				0..=100,
				"%",
			)
			.labelled_by(label.id);
		});
		if let Some(sound) = preview_local {
			self.voice_soundboard_preview_request = Some(sound);
		}
		if let Some((emoji_name, emoji_id)) = emoji_reaction
			&& let Some(command) = state.send_voice_emoji_effect(emoji_name, emoji_id)
		{
			commands.push(command);
			ui.ctx().request_repaint();
		}
		if let Some(choice) = source_choice {
			commands.extend(state.choose_soundboard_source(choice));
			return;
		}
		if dismiss_playback {
			state.soundboard.error = None;
		}
		if reload {
			if source.is_some() {
				commands.extend(state.choose_soundboard_source(source));
			} else {
				state.retry_soundboard();
			}
		}
		if let Some(key) = remove_saved {
			state.remove_device_soundboard_favorite(key);
		} else if let Some(sound) = favorite {
			state.toggle_soundboard_favorite(&sound);
		}
		if let Some(action) = settings_action {
			commands.extend(state.request_soundboard_settings(action));
		}
		if let Some(sound) = play
			&& let Some(command) = state.play_sound(&sound)
		{
			commands.push(command);
		}
	}

	pub(crate) fn can_share_screen(&self, state: &State) -> bool {
		use crate::screen::SharePhase::*;
		match self.screen.phase {
			Stopping => false,
			Starting | Live => true,
			Idle => {
				state.demo
					|| (self.screen.supported
						&& state.voice.active.as_ref().is_some_and(|call| {
							matches!(call.phase, Phase::Connected | Phase::Waiting)
								&& state.can_stream(call.channel)
						}))
			}
		}
	}
	fn screen_share_control(&mut self, ui: &mut egui::Ui, state: &State) {
		let enabled = self.can_share_screen(state);
		let label = self.screen.phase.label();
		let color = if self.screen.busy() {
			egui::Color32::WHITE
		} else {
			STAGE_TEXT
		};
		// While sharing, the button sits on a filled accent plate like Discord's live state.
		let plate = ui.painter().add(egui::Shape::Noop);
		let hint = if enabled {
			crate::i18n::translate_if_key(self.screen.capture_status.unwrap_or(
				if self.screen.status.is_empty() {
					label
				} else {
					self.screen.status
				},
			))
		} else {
			"voice-share-unavailable".into()
		};
		let response = control(
			ui,
			crate::icons::Icon::ScreenShare,
			48.0,
			enabled,
			color,
			label,
			&hint,
		);
		if self.screen.busy() {
			let accent = design::palette(ui).accent;
			let fill = if response.hovered() || response.has_focus() {
				accent.gamma_multiply(1.15)
			} else {
				accent
			};
			ui.painter().set(
				plate,
				egui::Shape::rect_filled(response.rect.shrink(4.0), 8, fill),
			);
		}
		if response.clicked() {
			self.screen.launch(state);
		}
	}

	fn badge_opacity(&self) -> f32 {
		1.0 - self.voice_chrome_hidden
	}

	/// The DM call this conversation shows as a stage, if any.
	pub(super) fn dm_call_stage(&self, state: &State) -> Option<Id> {
		state
			.voice
			.active
			.as_ref()
			.filter(|call| call.guild.is_none() && Some(call.channel) == state.selected)
			.map(|call| call.channel)
	}

	/// DM call stage above the conversation, plus the incoming-call banner. `header` carries
	/// the conversation header's flags when the stage draws that header itself.
	pub(super) fn call_bar(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
		header: Option<(bool, bool, bool)>,
	) {
		let colors = design::palette(ui);
		let selected = state.selected;
		if let Some(channel) = state
			.voice
			.active
			.as_ref()
			.filter(|call| call.guild.is_none() && Some(call.channel) == selected)
			.map(|call| call.channel)
		{
			let stage = self.stage_shows_video(state, channel) || state.is_group_dm(channel);
			// The stage also carries the conversation header when it draws one.
			let height = if stage {
				(ui.available_height() * 0.74).clamp(320.0, 900.0)
			} else {
				(ui.available_height() * 0.36).clamp(240.0, 320.0)
					+ if header.is_some() { 48.0 } else { 0.0 }
			};
			// Dragging the bottom edge resizes the call; video and voice-only keep separate sizes.
			// The conversation and composer below always keep at least 160 points.
			let maximum = (ui.available_height() - 160.0).max(180.0);
			let id = if stage {
				"dm-call-video"
			} else {
				"dm-call-voice"
			};
			egui::Panel::top(id)
				.resizable(true)
				.default_size(height)
				.size_range(180.0..=maximum)
				.show_separator_line(false)
				.frame(egui::Frame::new().fill(STAGE_FILL))
				.show(ui, |ui| {
					let rect = ui.max_rect();
					// The children below do not grow this Ui; claim the whole panel so its
					// background follows a resize and egui keeps the dragged size.
					ui.expand_to_include_rect(rect);
					let top = rect.top() + if header.is_some() { 48.0 } else { 0.0 };
					let notices = self.stage_notices(state, channel, true);
					let error = state.voice.active.as_ref().and_then(|c| c.error);
					let bar_top = rect.bottom() - CONTROL_HEIGHT - STAGE_MARGIN - TILE_GAP;
					let bar = egui::Rect::from_min_max(
						egui::pos2(rect.left(), rect.bottom() - CONTROL_HEIGHT - STAGE_MARGIN),
						egui::pos2(rect.right(), rect.bottom() - STAGE_MARGIN),
					);
					let header_rect = egui::Rect::from_min_max(
						egui::pos2(rect.left() + 16.0, rect.top()),
						egui::pos2(rect.right() - 16.0, top),
					);
					let focused = self.voice_focus.is_some();
					let full = focused && !self.voice_focus_participants;
					let keep_visible = ui.rect_contains_pointer(bar)
						|| (header.is_some()
							&& (ui.rect_contains_pointer(header_rect)
								|| (self.search.open && self.search.pins())));
					let reveal =
						self.stage_chrome_reveal(ui, rect, keep_visible, "dm-call-chrome", focused);
					let notice_rect = egui::Rect::from_min_max(
						egui::pos2(rect.left() + STAGE_MARGIN, top + STAGE_MARGIN),
						egui::pos2(rect.right() - STAGE_MARGIN, bar_top.max(top + STAGE_MARGIN)),
					);
					let body_top = if focused {
						top + TILE_GAP
					} else {
						let mut notice_ui = ui.new_child(
							egui::UiBuilder::new()
								.max_rect(notice_rect)
								.layout(egui::Layout::top_down(egui::Align::Min)),
						);
						notice_ui.set_clip_rect(notice_rect.intersect(ui.clip_rect()));
						stage_notices(&mut notice_ui, &notices);
						call_failure(&mut notice_ui, error, STAGE_TEXT);
						// Without notices the avatars may use the whole height of a shrunken panel.
						if notices.is_empty() && error.is_none() {
							top + TILE_GAP
						} else {
							notice_ui.cursor().top() + TILE_GAP
						}
					};
					// An enlarged video fills the whole stage under the hover chrome, like
					// Discord; the grid keeps clear of the header and the call bar.
					let body = if focused {
						egui::Rect::from_min_max(
							rect.min,
							egui::pos2(
								rect.right(),
								if self.voice_focus_participants {
									bar_top
								} else {
									rect.bottom()
								},
							),
						)
					} else {
						egui::Rect::from_min_max(
							egui::pos2(rect.left() + STAGE_MARGIN, body_top),
							egui::pos2(rect.right() - STAGE_MARGIN, bar_top.max(body_top)),
						)
					};
					let mut body_ui = ui.new_child(
						egui::UiBuilder::new()
							.max_rect(body)
							.layout(egui::Layout::top_down(egui::Align::Min)),
					);
					body_ui.set_clip_rect(body.intersect(ui.clip_rect()));
					let focused_insets = StreamInsets {
						top: if focused && header.is_some() {
							56.0
						} else {
							8.0
						},
						bottom: if full { 80.0 } else { 8.0 },
						sharp_corners: full,
						overlay: false,
					};
					self.voice_chrome_hidden = 1.0 - reveal;
					self.participant_tiles(
						&mut body_ui,
						state,
						channel,
						&stage_participants(state, channel),
						true,
						focused_insets,
					);
					self.voice_chrome_hidden = 0.0;
					if focused {
						chrome_shade(ui, rect, 72.0, true, reveal);
						chrome_shade(ui, rect, 96.0, false, if full { reveal } else { 1.0 });
					}
					if let Some((selected_voice, show_members, wide_members)) = header
						&& (!focused || reveal > 0.0)
					{
						let mut header_ui = ui.new_child(
							egui::UiBuilder::new()
								.max_rect(header_rect)
								.layout(egui::Layout::left_to_right(egui::Align::Center)),
						);
						// The stage stays black in every theme, so its header reads as dark.
						header_ui.visuals_mut().dark_mode = true;
						header_ui.set_opacity(reveal);
						self.channel_header_row(
							&mut header_ui,
							state,
							selected_voice,
							show_members,
							wide_members,
							commands,
						);
					}
					if focused && (!notices.is_empty() || error.is_some()) {
						let mut notice_ui = ui.new_child(
							egui::UiBuilder::new()
								.max_rect(notice_rect)
								.layout(egui::Layout::top_down(egui::Align::Min)),
						);
						notice_ui.set_clip_rect(notice_rect.intersect(ui.clip_rect()));
						egui::Frame::new()
							.fill(egui::Color32::from_black_alpha(190))
							.corner_radius(6)
							.inner_margin(egui::Margin::symmetric(10, 6))
							.show(&mut notice_ui, |ui| {
								stage_notices(ui, &notices);
								call_failure(ui, error, STAGE_TEXT);
							});
					}
					if !full || reveal > 0.0 {
						let mut bar_ui = ui.new_child(
							egui::UiBuilder::new()
								.max_rect(bar)
								.layout(egui::Layout::left_to_right(egui::Align::Center)),
						);
						if full {
							bar_ui.set_opacity(reveal);
						}
						self.call_controls(&mut bar_ui, state, channel, commands);
					}
				});
			self.apply_watch_request(state);
		}
		let incoming_calls = state.voice.incoming_calls.clone();
		let has_incoming = !incoming_calls.is_empty();
		let existing = selected.filter(|channel| {
			state.voice.has_dm_call(*channel)
				&& !incoming_calls.contains(channel)
				&& state.can_view(*channel)
				&& state
					.voice
					.active
					.as_ref()
					.is_none_or(|call| call.channel != *channel)
		});
		let mut banners: Vec<(Id, bool)> =
			incoming_calls.into_iter().map(|ch| (ch, true)).collect();
		if let Some(ch) = existing {
			banners.push((ch, false));
		}
		if !banners.is_empty() {
			if has_incoming {
				self.incoming_calls_shown_inline = true;
			}
			egui::Panel::top("dm-incoming")
				.show_separator_line(false)
				.frame(
					egui::Frame::new()
						.fill(colors.raised)
						.inner_margin(egui::Margin::symmetric(16, 10)),
				)
				.show(ui, |ui| {
					self.incoming_call_rows(ui, state, &banners, commands);
				});
		}
	}

	/// Floating incoming-call overlay shown above Browse Channels, Server Guide, Settings,
	/// Server Settings, Compact Navigation, and Fullscreen views where the inline banner is absent.
	pub(super) fn show_incoming_call_overlay(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		if state.voice.incoming_calls.is_empty() {
			return;
		}
		let obscured = !self.incoming_calls_shown_inline
			|| self.settings.open
			|| self.server_settings.is_open()
			|| self.is_voice_fullscreen();
		if !obscured {
			return;
		}
		let banners: Vec<(Id, bool)> = state
			.voice
			.incoming_calls
			.iter()
			.copied()
			.map(|ch| (ch, true))
			.collect();
		let colors = design::palette_for(ctx);
		let shadow = ctx.style_of(ctx.theme()).visuals.window_shadow;
		let top = if self.is_voice_fullscreen() {
			16.0
		} else if self.shows_title_bar() {
			46.0
		} else {
			12.0
		};
		let width = 520.0_f32.min((ctx.content_rect().width() - 32.0).max(200.0));
		egui::Area::new(egui::Id::unique("incoming-call-overlay"))
			.anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, top))
			.order(egui::Order::Foreground)
			.show(ctx, |ui| {
				egui::Frame::new()
					.fill(colors.raised.to_opaque())
					.stroke(egui::Stroke::new(1.0, colors.border))
					.corner_radius(design::RADIUS_OVERLAY)
					.shadow(shadow)
					.inner_margin(egui::Margin::symmetric(16, 10))
					.show(ui, |ui| {
						ui.set_width(width);
						self.incoming_call_rows(ui, state, &banners, commands);
					});
			});
	}

	fn incoming_call_rows(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		banners: &[(Id, bool)],
		commands: &mut Vec<Command>,
	) {
		let colors = design::palette(ui);
		ui.spacing_mut().item_spacing.y = 8.0;
		for (index, &(channel, incoming)) in banners.iter().enumerate() {
			if index > 0 {
				ui.separator();
			}
			let conversation = state.channel(channel).cloned();
			let name = state.channels.iter().find(|c| c.id == channel).map_or_else(
				|| crate::i18n::translate("categories-paint-shelf-rule-direct-message"),
				|c| c.name.clone(),
			);
			let unavailable = self.call_unavailable(state, channel);
			ui.push_id(("dm-incoming-row", channel), |ui| {
				ui.horizontal(|ui| {
					ui.spacing_mut().item_spacing.x = 12.0;
					match conversation.as_ref() {
						Some(group) if group.kind == 3 => {
							self.avatars.show_group(ui, group, 40.0, state.demo);
						}
						Some(dm) if dm.kind == 1 && !dm.recipients.is_empty() => {
							let user = &dm.recipients[0];
							self.avatars.show(ui, user, 40.0, state.demo);
						}
						_ => {
							design::avatar(ui, &name, 40.0);
						}
					}
					ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
						ui.spacing_mut().item_spacing.x = 8.0;
						if incoming {
							let decline = round_action(
								ui,
								crate::icons::Icon::HangUp,
								colors.danger_fill(),
								!state.demo,
								"stage-decline",
							);
							if decline.clicked()
								&& let Some(command) = state.decline_incoming_call(channel)
							{
								commands.push(command);
							}
							let ignore = design::compact_button(
								ui,
								&crate::i18n::translate("voice-ignore-ring"),
								design::ButtonKind::Outline,
							)
							.on_hover_text(crate::i18n::translate("voice-ignore-ring-tooltip"));
							if ignore.clicked() {
								state.ignore_incoming_call(channel);
							}
						}
						let can_video = !self.disable_local_camera
							&& unavailable.is_none()
							&& self.voice_camera_available
							&& state.can_camera(channel);
						let video_label = crate::i18n::translate("voice-join-video-call");
						let (video_rect, video_resp) = ui.allocate_exact_size(
							egui::Vec2::splat(40.0),
							if can_video {
								egui::Sense::click()
							} else {
								egui::Sense::hover()
							},
						);
						let video_fill = if !can_video {
							colors.base.gamma_multiply(0.45)
						} else if video_resp.hovered() || video_resp.has_focus() {
							colors.hover
						} else {
							colors.base
						};
						let video_fg = if can_video {
							colors.text_strong
						} else {
							colors.muted
						};
						ui.painter()
							.circle_filled(video_rect.center(), 20.0, video_fill);
						crate::icons::paint(
							ui.painter(),
							crate::icons::Icon::Video,
							egui::Rect::from_center_size(
								video_rect.center(),
								egui::Vec2::splat(20.0),
							),
							video_fg,
						);
						video_resp.widget_info(|| {
							egui::WidgetInfo::labeled(egui::Role::Button, can_video, &video_label)
						});
						let answer_video = video_resp
							.on_hover_text(&video_label)
							.on_disabled_hover_text(if self.disable_local_camera {
								crate::i18n::translate("voice-camera-disabled-hint")
							} else {
								unavailable.map(call_error_message).unwrap_or_else(|| {
									crate::i18n::translate("voice-camera-codec-hint")
								})
							});
						if answer_video.clicked() && !self.disable_local_camera {
							self.voice_start_with_camera = true;
							self.request_call(state, channel, false, commands);
						}
						let answer = if incoming {
							round_action(
								ui,
								crate::icons::Icon::Phone,
								colors.positive_fill(),
								unavailable.is_none(),
								"voice-answer-call",
							)
						} else {
							design::compact_button_enabled(
								ui,
								unavailable.is_none(),
								&crate::i18n::translate("voice-call-bar-join-call"),
								design::ButtonKind::Positive,
							)
						}
						.on_disabled_hover_text(
							unavailable.map(call_error_message).unwrap_or_default(),
						);
						if answer.clicked() {
							self.voice_start_with_camera = false;
							self.request_call(state, channel, false, commands);
						}
						ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
							ui.vertical(|ui| {
								ui.spacing_mut().item_spacing.y = 2.0;
								design::truncated_label(
									ui,
									design::semibold(ui, &name, 15.0).color(colors.text_strong),
								);
								ui.label(
									RichText::new(crate::i18n::translate_if_key(if incoming {
										unavailable.unwrap_or("voice-call-bar-incoming-call")
									} else if !state.gateway_connected {
										"voice-call-bar-reconnect-to-refresh-call"
									} else {
										"voice-call-bar-call-in-progress"
									}))
									.size(13.0)
									.color(colors.muted),
								);
							});
						});
					});
				});
			});
		}
	}

	/// True only when the call actually has active video (watched stream, visible local screen
	/// share, local camera preview, or an unblocked remote camera). Unwatched Go Live invite
	/// tiles intentionally return false so browsing channels never spawns an empty PiP card.
	fn has_active_pip_video(&self, state: &State, call: &client_core::voice::Call) -> bool {
		let scope = (state.generation, call.channel, call.request);
		if !call.watched_streams.is_empty() {
			return true;
		}
		if self.screen.context == Some(scope)
			&& self.screen.busy()
			&& !self.screen.hide_local_preview
		{
			return true;
		}
		if call.camera && self.voice_camera_preview.is_some() {
			return true;
		}
		let own = state.user.as_ref().map(|u| u.id);
		stage_participants(state, call.channel).iter().any(|entry| {
			let participant = shown_participant(state, entry);
			own != Some(participant.user)
				&& participant.video
				&& !self.voice_remote_video_blocked(participant.user)
		})
	}

	/// Whether the in-app Picture-in-Picture mini-player should appear over non-call channels.
	pub(crate) fn should_show_voice_pip(&self, state: &State) -> bool {
		let Some(call) = state.voice.active.as_ref() else {
			return false;
		};
		let scope = (state.generation, call.channel, call.request);
		call.phase != Phase::Failed
			&& state.selected != Some(call.channel)
			&& self.voice_popout.is_none()
			&& self.voice_fullscreen.is_none()
			&& !self.settings.open
			&& self.voice_pip_dismissed != Some(scope)
			&& (self.voice_auto_pip || self.voice_pip_manual == Some(scope))
			&& self.has_active_pip_video(state, call)
	}

	/// Corner-docked draggable and resizable in-app Picture-in-Picture mini-player while browsing
	/// away from an active video or Go Live call (opt-in via Settings or manual Mini-Player trigger).
	pub(super) fn show_voice_pip(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		if let Some(call) = state.voice.active.as_ref()
			&& state.selected == Some(call.channel)
		{
			self.voice_pip_manual = None;
		}
		if !self.should_show_voice_pip(state) {
			return;
		}
		let Some(call) = state.voice.active.as_ref() else {
			return;
		};
		let channel_id = call.channel;
		let call_guild = call.guild;
		let call_request = call.request;
		let call_camera = call.camera;
		let scope = (state.generation, channel_id, call_request);
		let channel_name = state.channel(channel_id).map_or_else(
			|| crate::i18n::translate("voice-pip-live"),
			|c| c.name.clone(),
		);
		let watched = match self.voice_focus {
			Some(StageFocus::Stream(user)) => watched_stream_scope_for(state, user),
			_ => None,
		}
		.or_else(|| watched_stream_scope(state));
		let watched_name = watched.map(|stream| {
			participant_user(state, channel_id, stream.3).map_or_else(
				|| crate::i18n::translate("voice-stream-participant"),
				|user| user.name.clone(),
			)
		});
		let cameras_current = self.voice_call_picture_scope == Some(scope);
		// Tuple is (picture, mirrored, is_stream) where streams use fit_rect (never cropped).
		let mut preview: Option<(StreamPicture, bool, bool)> = None;
		if let Some(stream) = watched
			&& let Some(picture) = self.stream_picture(stream, state.demo)
		{
			preview = Some((picture, false, true));
		}
		if preview.is_none()
			&& self.screen.context == Some(scope)
			&& self.screen.busy()
			&& !self.screen.hide_local_preview
			&& let Some(texture) = self
				.screen
				.preview
				.as_ref()
				.map(egui::load::SizedTexture::from_handle)
		{
			self.screen.preview_painted(ctx);
			preview = Some((StreamPicture::Sdr(texture), false, true));
		}
		if preview.is_none() && cameras_current {
			let entries = stage_participants(state, channel_id);
			let mut fallback = None;
			for entry in &entries {
				let participant = shown_participant(state, entry);
				let own = state
					.user
					.as_ref()
					.is_some_and(|u| u.id == participant.user);
				if own || !participant.video || self.voice_remote_video_blocked(participant.user) {
					continue;
				}
				let picture = self
					.voice_remote_hdr
					.iter()
					.find(|(id, _)| *id == participant.user)
					.map(|(_, picture)| StreamPicture::Hdr(picture.clone()))
					.or_else(|| {
						self.remote_texture(participant.user)
							.copied()
							.map(StreamPicture::Sdr)
					});
				if let Some(picture) = picture {
					if self.is_speaking(state, channel_id, &participant) {
						preview = Some((picture, false, false));
						break;
					}
					if fallback.is_none() {
						fallback = Some((picture, false, false));
					}
				}
			}
			if preview.is_none() {
				preview = fallback;
			}
		}
		if preview.is_none()
			&& cameras_current
			&& call_camera
			&& let Some(handle) = self.voice_camera_preview.as_ref()
		{
			preview = Some((
				StreamPicture::Sdr(egui::load::SizedTexture::from_handle(handle)),
				self.voice_mirror_camera(),
				false,
			));
		}

		let viewport = ctx.content_rect();
		const MIN_PIP: egui::Vec2 = egui::vec2(220.0, 150.0);
		const MAX_PIP: egui::Vec2 = egui::vec2(560.0, 380.0);
		const DEFAULT_PIP: egui::Vec2 = egui::vec2(264.0, 198.0);
		let mut pip_size = self
			.voice_pip_size
			.unwrap_or(DEFAULT_PIP)
			.clamp(MIN_PIP, MAX_PIP);
		let default_pos = egui::pos2(
			(viewport.right() - pip_size.x - 16.0).max(viewport.left() + 8.0),
			(viewport.bottom() - pip_size.y - 16.0).max(viewport.top() + 8.0),
		);
		let current_pos = self.voice_pip_pos.unwrap_or(default_pos);
		let clamped = egui::pos2(
			current_pos.x.clamp(
				viewport.left() + 8.0,
				(viewport.right() - pip_size.x - 8.0).max(viewport.left() + 8.0),
			),
			current_pos.y.clamp(
				viewport.top() + 8.0,
				(viewport.bottom() - pip_size.y - 8.0).max(viewport.top() + 8.0),
			),
		);
		let mut return_to_call = false;
		let mut disconnect = false;
		let mut dismiss = false;
		let mut stop_watch = false;
		let mut open_popout: Option<(PopoutTarget, egui::Response)> = None;
		let mut drag_delta = egui::Vec2::ZERO;
		let mut resize_delta = egui::Vec2::ZERO;
		let area = egui::Area::new(egui::Id::unique("voice-pip-mini-player"))
			.order(egui::Order::Foreground)
			.current_pos(clamped)
			.movable(true)
			.constrain(true)
			.show(ctx, |ui| {
				let colors = design::palette(ui);
				egui::Frame::new()
					.fill(STAGE_FILL)
					.corner_radius(design::RADIUS_OVERLAY)
					.stroke(egui::Stroke::new(1.0, colors.border))
					.shadow(ui.visuals().popup_shadow)
					.inner_margin(egui::Margin::same(6))
					.show(ui, |ui| {
						let inner_w = (pip_size.x - 12.0).max(200.0);
						let chrome_h = if watched.is_some() { 76.0 } else { 44.0 };
						let video_h = (pip_size.y - 12.0 - chrome_h).max(72.0);
						ui.set_width(inner_w);
						ui.spacing_mut().item_spacing.y = 6.0;
						let (video_rect, video_resp) = ui.allocate_exact_size(
							egui::vec2(inner_w, video_h),
							egui::Sense::click_and_drag(),
						);
						let video_radius = design::inner_radius(design::RADIUS_OVERLAY, 6);
						ui.painter()
							.rect_filled(video_rect, video_radius, TILE_FILL);
						match preview {
							Some((StreamPicture::Hdr(picture), _, _)) => {
								picture.paint(ui, fit_rect_pixels(ui, video_rect, picture.size));
							}
							Some((StreamPicture::Sdr(picture), _, true)) => {
								let fitted = fit_rect_pixels(ui, video_rect, picture.size);
								ui.put(
									fitted,
									egui::Image::from_texture((picture.id, fitted.size()))
										.corner_radius(video_radius),
								);
							}
							Some((StreamPicture::Sdr(picture), mirrored, false)) => {
								cover_image(
									ui,
									video_rect,
									picture.id,
									picture.size,
									mirrored,
									video_radius,
								);
							}
							None => {
								crate::icons::paint(
									ui.painter(),
									crate::icons::Icon::Video,
									egui::Rect::from_center_size(
										video_rect.center(),
										egui::Vec2::splat(28.0),
									),
									STAGE_MUTED,
								);
							}
						}
						design::focus_outline(ui, &video_resp, design::RADIUS_CONTROL);
						if video_resp.dragged_by(egui::PointerButton::Primary) {
							drag_delta += video_resp.drag_delta();
						} else if video_resp.clicked() {
							return_to_call = true;
						}
						if let Some(stream) = watched {
							let streamer = stream.3;
							let silenced = self.voice_stream_volume_for(streamer) == 0;
							let paused_local = self.voice_stream_paused_local_for(stream);
							ui.horizontal(|ui| {
								ui.spacing_mut().item_spacing.x = 4.0;
								ui.with_layout(
									egui::Layout::right_to_left(egui::Align::Center),
									|ui| {
										ui.spacing_mut().item_spacing.x = 4.0;
										if crate::icons::button(
											ui,
											crate::icons::Icon::Close,
											24.0,
											&crate::i18n::translate("voice-stream-stop-watching"),
										)
										.clicked()
										{
											stop_watch = true;
										}
										if self.voice_popout_available
											&& PopoutTarget::Stream(streamer).scope(state).is_some()
										{
											let pop = crate::icons::button(
												ui,
												crate::icons::Icon::External,
												24.0,
												&crate::i18n::translate("voice-pip-popout"),
											);
											if pop.clicked() {
												open_popout =
													Some((PopoutTarget::Stream(streamer), pop));
											}
										}
										let muted = self.voice_stream_muted_for(streamer);
										if crate::icons::button(
											ui,
											if silenced {
												crate::icons::Icon::SpeakerSlash
											} else {
												crate::icons::Icon::Speaker
											},
											24.0,
											&crate::i18n::translate(if muted {
												"voice-stream-unmute-toggle"
											} else {
												"voice-stream-mute-toggle"
											}),
										)
										.clicked()
										{
											self.set_voice_stream_muted_for(streamer, !muted);
										}
										if crate::icons::button(
											ui,
											if paused_local {
												crate::icons::Icon::Play
											} else {
												crate::icons::Icon::Pause
											},
											24.0,
											&crate::i18n::translate(if paused_local {
												"screen-resume-stream"
											} else {
												"screen-pause-stream"
											}),
										)
										.clicked()
										{
											self.set_voice_stream_paused_local_for(
												stream,
												!paused_local,
											);
										}
										ui.with_layout(
											egui::Layout::left_to_right(egui::Align::Center),
											|ui| {
												if let Some(name) = watched_name.as_deref() {
													design::truncated_label(
														ui,
														RichText::new(name)
															.size(design::FONT_CAPTION)
															.color(STAGE_MUTED),
													);
												}
											},
										);
									},
								);
							});
						}
						ui.horizontal(|ui| {
							ui.spacing_mut().item_spacing.x = 4.0;
							ui.with_layout(
								egui::Layout::right_to_left(egui::Align::Center),
								|ui| {
									ui.spacing_mut().item_spacing.x = 4.0;
									if crate::icons::button(
										ui,
										crate::icons::Icon::Close,
										26.0,
										&crate::i18n::translate("voice-pip-dismiss"),
									)
									.clicked()
									{
										dismiss = true;
									}
									if crate::icons::button(
										ui,
										crate::icons::Icon::HangUp,
										26.0,
										&crate::i18n::translate(
											"voice-voice-card-section-disconnect",
										),
									)
									.clicked()
									{
										disconnect = true;
									}
									if crate::icons::button(
										ui,
										crate::icons::Icon::Fullscreen,
										26.0,
										&crate::i18n::translate("voice-pip-return"),
									)
									.clicked()
									{
										return_to_call = true;
									}
									if watched.is_none()
										&& self.voice_popout_available && PopoutTarget::Call
										.scope(state)
										.is_some()
									{
										let pop = crate::icons::button(
											ui,
											crate::icons::Icon::External,
											26.0,
											&crate::i18n::translate("voice-pip-popout"),
										);
										if pop.clicked() {
											open_popout = Some((PopoutTarget::Call, pop));
										}
									}
									self.mute_toggle(ui, state, commands, true, 26.0);
									self.mute_toggle(ui, state, commands, false, 26.0);
									ui.with_layout(
										egui::Layout::left_to_right(egui::Align::Center),
										|ui| {
											design::truncated_label(
												ui,
												RichText::new(&channel_name)
													.size(12.0)
													.color(STAGE_TEXT),
											);
										},
									);
								},
							);
						});
						// Corner resize grip at the bottom-right edge of the mini-player.
						let grip = egui::Rect::from_min_max(
							ui.max_rect().right_bottom() - egui::Vec2::splat(12.0),
							ui.max_rect().right_bottom() + egui::Vec2::splat(4.0),
						);
						let grip_resp = ui
							.interact(grip, ui.scope_id().with("pip-resize"), egui::Sense::drag())
							.on_hover_cursor(egui::CursorIcon::ResizeNwSe);
						if grip_resp.dragged_by(egui::PointerButton::Primary) {
							resize_delta += grip_resp.drag_delta();
						}
						let grip_color = egui::Color32::from_white_alpha(if grip_resp.hovered() {
							170
						} else {
							90
						});
						for offset in [4.0, 8.0] {
							ui.painter().line_segment(
								[
									grip.right_bottom() - egui::vec2(offset, 2.0),
									grip.right_bottom() - egui::vec2(2.0, offset),
								],
								egui::Stroke::new(1.2, grip_color),
							);
						}
					});
			});
		let next_pos = area.response.rect.min + drag_delta;
		self.voice_pip_pos = Some(next_pos);
		if resize_delta != egui::Vec2::ZERO {
			pip_size = (pip_size + resize_delta).clamp(MIN_PIP, MAX_PIP);
			self.voice_pip_size = Some(pip_size);
		}
		if stop_watch && let Some(stream) = watched {
			self.stop_current_watch(state, stream);
		}
		if let Some((target, trigger)) = open_popout {
			self.voice_pip_manual = None;
			self.open_voice_popout(state, target, &trigger);
		}
		if dismiss {
			self.voice_pip_dismissed = Some(scope);
			self.voice_pip_manual = None;
		}
		if disconnect && let Some(command) = state.leave_call() {
			commands.push(command);
		}
		if return_to_call {
			self.voice_pip_manual = None;
			self.guild = call_guild;
			self.voice_chat_open = false;
			if let Some(guild) = call_guild
				&& let Some(command) = state.select_guild(guild)
			{
				commands.push(command);
			}
			if let Some(command) = state.select(channel_id) {
				commands.push(command);
			}
			ctx.request_repaint();
		}
	}

	/// Call details drawn inside the account card while connected: Discord's "Voice
	/// Connected" header, then a row of quick actions above the identity row.
	pub(super) fn voice_card_section(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		let Some(call) = state.voice.active.as_ref() else {
			return;
		};
		let colors = design::palette(ui);
		let phase = call.phase;
		let channel_id = call.channel;
		let call_request = call.request;
		let camera = call.camera;
		let connected = matches!(phase, Phase::Connected | Phase::Waiting);
		let error = call.error;
		let reconnecting = call.reconnecting;
		let reconnecting_title =
			reconnecting.map(|_| crate::i18n::translate("voice-voice-card-section-reconnecting"));
		let channel = state.channel(call.channel).map_or_else(
			|| crate::i18n::translate("categories-paint-shelf-rule-direct-message"),
			|c| c.name.clone(),
		);
		let guild = call
			.guild
			.and_then(|id| state.guild(id))
			.map(|g| g.name.clone());
		let detail = match guild {
			Some(guild) => format!("{channel} / {guild}"),
			None => channel,
		};
		let signal = if connected {
			crate::voice_connection::signal_quality(
				self.voice_diagnostics.get(
					(state.generation, channel_id, call_request),
					model::voice_diagnostics::ConnectionKind::Call,
				),
				std::time::Instant::now(),
			)
		} else {
			None
		};
		let title = if state.demo && phase != Phase::Failed {
			"voice-card-preview"
		} else if phase == Phase::Failed {
			"voice-card-failed"
		} else if connected {
			"voice-card-connected"
		} else if let Some(title) = &reconnecting_title {
			title.as_str()
		} else {
			"voice-card-connecting"
		};
		let call_scope = (state.generation, channel_id, call_request);
		let has_pip_video = phase != Phase::Failed
			&& state.selected != Some(channel_id)
			&& self.has_active_pip_video(state, call);
		let title = crate::i18n::translate_if_key(title);
		let mut connection_rect = egui::Rect::NOTHING;
		let color = if phase == Phase::Failed {
			colors.danger
		} else if state.demo {
			colors.muted
		} else if connected {
			colors.positive
		} else {
			colors.warning
		};
		egui::Frame::new()
			.inner_margin(egui::Margin {
				left: 8,
				right: 8,
				top: 8,
				bottom: 8,
			})
			.show(ui, |ui| {
				ui.set_width(ui.available_width());
				ui.spacing_mut().item_spacing.y = 8.0;
				if self.voice_microphone_unavailable && !self.voice_microphone_notice_dismissed {
					if design::dismissible_notice(
						ui,
						design::Level::Warning,
						"voice-voice-card-section-microphone-unavailable-a-still-connected-choose-another-input-in-audio",
						"toasts-show-dismiss",
					) {
						self.voice_microphone_notice_dismissed = true;
					}
					if !self.voice_microphone_notice_dismissed
						&& self.voice_available
						&& design::text_action(ui, "voice-popout-choose-input").clicked()
					{
						self.open_voice_settings();
					}
				}
				ui.horizontal(|ui| {
					ui.spacing_mut().item_spacing.x = 10.0;
					// Square status tile like Discord's, tinted with the connection colour.
					let (tile, _) =
						ui.allocate_exact_size(egui::Vec2::splat(40.0), egui::Sense::hover());
					connection_rect = tile;
					ui.painter().rect_filled(
						tile,
						design::inner_radius(design::RADIUS_CONTROL, 8),
						colors.base,
					);
					crate::icons::paint(
						ui.painter(),
						crate::icons::Icon::InCall,
						tile.shrink(10.0),
						color,
					);
					ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
						ui.spacing_mut().item_spacing.x = 2.0;
						let leave = ui
							.add_enabled_ui(!state.demo, |ui| {
								crate::icons::button(
									ui,
									crate::icons::Icon::HangUp,
									32.0,
									&crate::i18n::translate_if_key(if phase == Phase::Failed {
										"voice-voice-card-section-dismiss-call"
									} else {
										"voice-voice-card-section-disconnect"
									}),
								)
							})
							.inner;
						if leave.clicked()
							&& let Some(command) = state.leave_call()
						{
							commands.push(command);
						}
						if has_pip_video {
							let pip_active = self.should_show_voice_pip(state);
							let pip_btn = crate::icons::button(
								ui,
								crate::icons::Icon::External,
								32.0,
								&crate::i18n::translate(if pip_active {
									"voice-pip-dismiss"
								} else {
									"voice-pip-show"
								}),
							);
							if pip_btn.clicked() {
								if pip_active {
									self.voice_pip_dismissed = Some(call_scope);
									self.voice_pip_manual = None;
								} else {
									self.voice_pip_dismissed = None;
									self.voice_pip_manual = Some(call_scope);
								}
							}
						}
						ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
							ui.vertical(|ui| {
								ui.spacing_mut().item_spacing.y = 0.0;
								ui.horizontal(|ui| {
									ui.spacing_mut().item_spacing.x = 5.0;
									let title_response = ui.add(
										egui::Label::new(
											design::semibold(ui, title, 15.0).color(color),
										)
										.truncate()
										.selectable(false),
									);
									connection_rect = connection_rect.union(title_response.rect);
									if let Some((bars, rtt)) = signal {
										let (bars_rect, bars_resp) = ui.allocate_exact_size(
											egui::vec2(14.0, 14.0),
											egui::Sense::hover(),
										);
										crate::voice_connection::paint_signal_bars(
											ui, bars_rect, bars, &colors,
										);
										let tip_key = match bars {
											3 => "voice-signal-good",
											2 => "voice-signal-degraded",
											_ => "voice-signal-poor",
										};
										let rtt_str = rtt.to_string();
										let _ = bars_resp.on_hover_text(
											crate::i18n::translate_args(
												tip_key,
												&[("rtt", rtt_str.as_str())],
											),
										);
										let ping_resp = ui.add(
											egui::Label::new(
												RichText::new(format!("{rtt} ms"))
													.font(design::numeric_font(
														design::FONT_CAPTION,
													))
													.color(colors.muted),
											)
											.selectable(false),
										);
										connection_rect = connection_rect
											.union(bars_rect)
											.union(ping_resp.rect);
									}
								});
								let detail_response = design::truncated_label(
									ui,
									RichText::new(detail)
										.size(design::FONT_CAPTION)
										.color(colors.muted),
								);
								connection_rect = connection_rect.union(detail_response.rect);
							});
						});
					});
				});
				self.voice_connection_trigger(ui, state, connection_rect);
				call_failure(ui, error, colors.text_strong);
				if let Some((attempt, reason)) = reconnecting {
					ui.add(
						egui::Label::new(
							RichText::new(reconnect_detail(reason, attempt))
								.size(design::FONT_CAPTION)
								.color(colors.muted),
						)
						.wrap()
						.selectable(true),
					);
				}
				let controls = self.controls_enabled(state);
				let can_camera = !self.disable_local_camera
					&& self.voice_camera_available
					&& state.can_camera(channel_id)
					&& matches!(phase, Phase::Connected | Phase::Waiting);
				let can_share = self.can_share_screen(state);
				let processing = !state.demo && self.voice_available;
				let mut camera_clicked = false;
				let mut share_clicked = false;
				let dock_inner_radius = design::inner_radius(design::RADIUS_CONTROL, 8);
				ui.horizontal(|ui| {
					ui.spacing_mut().item_spacing.x = 6.0;
					let chevron_width = 22.0;
					let slot = ((ui.available_width() - 2.0 * 6.0 - chevron_width) / 3.0).max(24.0);
					let camera_settings = ui
						.horizontal(|ui| {
							ui.spacing_mut().item_spacing.x = 0.0;
							let camera_left = card_action_shaped(
								ui,
								slot,
								egui::CornerRadius {
									nw: dock_inner_radius,
									sw: dock_inner_radius,
									ne: 0,
									se: 0,
								},
								if camera {
									crate::icons::Icon::Video
								} else {
									crate::icons::Icon::VideoSlash
								},
								controls && (camera || can_camera),
								camera,
								if camera {
									"voice-camera-off"
								} else {
									"voice-camera-on"
								},
								if camera {
									"voice-camera-stop-hint"
								} else if self.disable_local_camera {
									"voice-camera-disabled-hint"
								} else if state.demo {
									"voice-camera-preview-hint"
								} else if !self.voice_camera_available {
									"voice-camera-codec-hint"
								} else if !state.can_camera(channel_id) {
									"voice-camera-permission-hint"
								} else {
									"voice-camera-share-hint"
								},
							);
							camera_clicked = camera_left.clicked();
							let chevron = card_action_shaped(
								ui,
								chevron_width,
								egui::CornerRadius {
									nw: 0,
									sw: 0,
									ne: dock_inner_radius,
									se: dock_inner_radius,
								},
								crate::icons::Icon::ChevronDown,
								true,
								false,
								"voice-voice-card-section-camera-settings",
								"voice-voice-card-section-camera-settings",
							);
							ui.painter().vline(
								chevron.rect.left(),
								egui::Rangef::new(
									chevron.rect.top() + 7.0,
									chevron.rect.bottom() - 7.0,
								),
								egui::Stroke::new(1.0, colors.border),
							);
							chevron
						})
						.inner;
					self.camera_settings_popup(&camera_settings, state.demo);
					share_clicked = card_action(
						ui,
						slot,
						crate::icons::Icon::ScreenShare,
						can_share,
						self.screen.busy(),
						self.screen.phase.label(),
						if can_share {
							if let Some(status) = self.screen.capture_status {
								status
							} else if self.screen.busy() {
								"voice-share-stop-hint"
							} else {
								"voice-share-start-hint"
							}
						} else {
							"voice-share-unavailable"
						},
					)
					.clicked();
					if card_action(
						ui,
						slot,
						crate::icons::Icon::Sliders,
						processing,
						self.voice_processing.effective().suppression != NoiseSuppression::Off,
						if self.voice_processing.effective().suppression != NoiseSuppression::Off {
							"voice-noise-off"
						} else {
							"voice-noise-on"
						},
						if processing {
							"voice-noise-hint"
						} else {
							"voice-noise-unavailable"
						},
					)
					.clicked()
					{
						let enabled =
							self.voice_processing.effective().suppression != NoiseSuppression::Off;
						self.voice_processing.edit().suppression = if enabled {
							NoiseSuppression::Off
						} else {
							NoiseSuppression::default()
						};
					}
				});
				if can_share
					&& !self.screen.busy()
					&& let Some(game) = self
						.running_game
						.as_ref()
						.map(|g| g.name.clone())
						.or_else(|| self.own_game.clone())
						.filter(|g| !g.trim().is_empty())
				{
					let label = crate::i18n::translate_args(
						"screen-quick-stream-game",
						&[("game", game.as_str())],
					);
					if ui
						.add(
							egui::Button::new(
								design::medium(ui, label, 12.0).color(colors.text_strong),
							)
							.fill(colors.base)
							.min_size(egui::vec2(ui.available_width(), 28.0)),
						)
						.clicked()
					{
						self.screen.launch_for_game(state, &game);
					}
				}
				if camera_clicked
					&& (camera || !self.disable_local_camera)
					&& let Some(command) = state.set_call_camera(!camera)
				{
					self.voice_camera_status = "";
					commands.push(command);
				}
				if share_clicked {
					self.screen.launch(state);
				}
			});
		if connected && ui.is_rect_visible(ui.max_rect()) && ui.input(|input| input.focused) {
			ui.ctx()
				.request_repaint_after(std::time::Duration::from_secs(1));
		}
	}

	/// Mic or headphones toggle followed by Discord's small chevron opening voice settings.
	pub(super) fn mute_toggle_with_settings(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		commands: &mut Vec<Command>,
		deafen: bool,
	) {
		let chevron = crate::icons::button(
			ui,
			crate::icons::Icon::ChevronDown,
			20.0,
			&crate::i18n::translate_if_key(if deafen {
				"voice-mute-toggle-with-settings-output-settings"
			} else {
				"voice-mute-toggle-with-settings-input-settings"
			}),
		);
		self.voice_settings_popup(&chevron, state.demo, state.voice.active.is_some(), !deafen);
		self.mute_toggle(ui, state, commands, deafen, 32.0);
	}

	/// Zero-idle-wakeup hover auto-hide for stage and fullscreen chrome.
	///
	/// When `auto_hide` is true (focused video or fullscreen), pointer movement (> 1 px),
	/// clicks, scrolls, or `Tab` presses inside `stage` keep chrome visible for 2.5 s and
	/// schedule a single one-shot repaint at expiry. Once faded out (`0.0`), zero idle
	/// repaints are requested.
	fn stage_chrome_reveal(
		&mut self,
		ui: &egui::Ui,
		stage: egui::Rect,
		keep_visible: bool,
		id: &str,
		auto_hide: bool,
	) -> f32 {
		if !auto_hide {
			return 1.0;
		}
		let ctx = ui.ctx();
		let any_popup = egui::Popup::is_any_open(ctx);
		let control_focus =
			ctx.memory(|m| m.focused().is_some()) && !ctx.egui_wants_keyboard_input();
		let inside = ui.rect_contains_pointer(stage);
		let now = ui.input(|i| i.time);
		let tab_pressed = ui.input(|i| i.key_pressed(egui::Key::Tab));
		let shown = if any_popup || keep_visible || control_focus {
			if let Some(pos) = ui.input(|i| i.pointer.hover_pos()) {
				self.voice_stage_last_activity = Some((pos, now));
			} else if tab_pressed {
				self.voice_stage_last_activity = Some((stage.center(), now));
			}
			true
		} else if tab_pressed {
			self.voice_stage_last_activity = Some((stage.center(), now));
			ctx.request_repaint_after(std::time::Duration::from_secs_f64(2.5));
			true
		} else if inside {
			let pos = ui
				.input(|i| i.pointer.hover_pos())
				.unwrap_or_else(|| stage.center());
			let input_active = ui.input(|i| {
				i.pointer.any_pressed()
					|| i.pointer.any_released()
					|| i.smooth_scroll_delta.length_sq() > 0.01
					|| i.events
						.iter()
						.any(|event| matches!(event, egui::Event::MouseWheel { .. }))
			});
			let moved = match self.voice_stage_last_activity {
				None => true,
				Some((prev_pos, prev_time)) => {
					now < prev_time || (pos - prev_pos).length_sq() > 1.0
				}
			};
			if input_active || moved {
				self.voice_stage_last_activity = Some((pos, now));
			}
			let last_time = self.voice_stage_last_activity.map_or(now, |(_, t)| t);
			let elapsed = (now - last_time).max(0.0);
			if elapsed < 2.5 {
				ctx.request_repaint_after(std::time::Duration::from_secs_f64(
					(2.5 - elapsed).max(0.016),
				));
				true
			} else {
				false
			}
		} else {
			false
		};
		ctx.animate_bool_with_time(
			egui::Id::unique(id),
			shown,
			design::motion_duration(ui, 0.15),
		)
	}
}

/// Force dark visuals inside dark stage/popout surfaces so light mode preserves contrast.
fn apply_stage_visuals(ui: &mut egui::Ui) {
	*ui.visuals_mut() = ui.ctx().style_of(egui::Theme::Dark).visuals.clone();
	ui.visuals_mut().override_text_color = Some(STAGE_TEXT);
	ui.visuals_mut().panel_fill = STAGE_FILL;
}

/// Shared discrete input-level meter; uses neutral muted fill below `threshold_db`.
fn input_level_meter(ui: &mut egui::Ui, level_db: f32, threshold_db: Option<i16>) {
	let colors = design::palette(ui);
	let (rect, _) =
		ui.allocate_exact_size(egui::vec2(ui.available_width(), 16.0), egui::Sense::hover());
	let level = ((level_db + 80.0) / 80.0).clamp(0.0, 1.0);
	let below_threshold = threshold_db.is_some_and(|threshold| level_db < f32::from(threshold));
	let bars = (rect.width() / 9.0).floor().max(1.0) as usize;
	for index in 0..bars {
		let fraction = index as f32 / bars as f32;
		let color = if fraction < level {
			if below_threshold {
				colors.muted.gamma_multiply(0.55)
			} else if fraction > 0.9 {
				colors.danger
			} else if fraction > 0.7 {
				colors.warning
			} else {
				colors.positive
			}
		} else {
			colors.border
		};
		let left = rect.left() + index as f32 * rect.width() / bars as f32;
		ui.painter().rect_filled(
			egui::Rect::from_min_size(
				egui::pos2(left, rect.top()),
				egui::vec2((rect.width() / bars as f32 - 3.0).max(1.0), rect.height()),
			),
			2.0,
			color,
		);
	}
}

/// Quick action in the in-call account card: raised cell tinted accent while active.
fn card_action(
	ui: &mut egui::Ui,
	width: f32,
	icon: crate::icons::Icon,
	enabled: bool,
	active: bool,
	label: &str,
	hint: &str,
) -> egui::Response {
	card_action_shaped(
		ui,
		width,
		egui::CornerRadius::same(design::inner_radius(design::RADIUS_CONTROL, 8)),
		icon,
		enabled,
		active,
		label,
		hint,
	)
}

#[allow(clippy::too_many_arguments)]
fn card_action_shaped(
	ui: &mut egui::Ui,
	width: f32,
	radius: egui::CornerRadius,
	icon: crate::icons::Icon,
	enabled: bool,
	active: bool,
	label: &str,
	hint: &str,
) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let hint = crate::i18n::translate_if_key(hint);
	let colors = design::palette(ui);
	let (rect, response) = ui.allocate_exact_size(
		egui::vec2(width, 40.0),
		if enabled {
			egui::Sense::click()
		} else {
			egui::Sense::hover()
		},
	);
	let hot = enabled && (response.hovered() || response.has_focus());
	let fill = if active && enabled {
		if hot {
			design::mix(colors.hover, colors.accent, 0.24)
		} else {
			design::mix(colors.raised, colors.accent, 0.16)
		}
	} else if enabled && response.is_pointer_button_down_on() {
		colors.selected
	} else if hot {
		colors.hover
	} else {
		colors.raised
	};
	let stroke = if active && enabled {
		egui::Stroke::new(1.0, colors.accent.gamma_multiply(0.55))
	} else {
		egui::Stroke::NONE
	};
	ui.painter()
		.rect(rect, radius, fill, stroke, egui::StrokeKind::Inside);
	let icon_size = if width <= 26.0 { 14.0 } else { 20.0 };
	let color = if !enabled {
		colors.muted.gamma_multiply(0.5)
	} else if active {
		colors.link
	} else {
		colors.text_strong
	};
	crate::icons::paint(
		ui.painter(),
		icon,
		egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(icon_size)),
		color,
	);
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	response
		.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, active, &label));
	response.on_hover_text(hint)
}

/// Dark semantic palette for elements painted onto the always-dark call stage even in Light mode.
fn stage_palette() -> design::Palette {
	design::control_colors(true, design::variant())
}

/// Discord's call stage is black in every appearance; pills and tiles sit on it in fixed greys.
// Media owns a dark stage even in light mode; only the surrounding chrome is tinted.
const STAGE_FILL: egui::Color32 = egui::Color32::from_rgb(0x0c, 0x11, 0x1a);
const TILE_FILL: egui::Color32 = egui::Color32::from_rgb(0x20, 0x2c, 0x3d);
const PILL_FILL: egui::Color32 = egui::Color32::from_rgb(0x18, 0x23, 0x33);
const STAGE_TEXT: egui::Color32 = egui::Color32::from_rgb(0xdb, 0xde, 0xe1);
const STAGE_MUTED: egui::Color32 = egui::Color32::from_rgb(0x9a, 0x9b, 0xa1);
const STAGE_MARGIN: f32 = 16.0;
const TILE_GAP: f32 = 8.0;
/// Frameless DM tile height and the horizontal room beside each avatar for its name.
const FRAMELESS_HEIGHT: f32 = 132.0;
const FRAMELESS_MARGIN: f32 = 20.0;
/// Below these, the enlarged view hides its participant strip instead of overlapping it.
const MIN_STRIP: f32 = 64.0;
const MIN_FOCUS: f32 = 80.0;
/// Height shared by every control, pill and the hang-up button in the call bar.
const CONTROL_HEIGHT: f32 = 48.0;
const HANG_UP: f32 = 64.0;
const BAR_GAP: f32 = 12.0;

/// Green ring like Discord's speaking indicator; the accessible label still names the state.
/// Which stage tile is enlarged; cleared automatically when it stops showing video.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StageFocus {
	LocalScreen,
	Stream(Id),
	Participant(Id),
}

/// Chrome clearance and framing flags passed from stage/fullscreen layouts into `stream_tile`.
#[derive(Clone, Copy, Default)]
struct StreamInsets {
	top: f32,
	bottom: f32,
	sharp_corners: bool,
	overlay: bool,
}

impl StreamInsets {
	const TILE: Self = Self {
		top: 8.0,
		bottom: 8.0,
		sharp_corners: false,
		overlay: false,
	};
	const FULLSCREEN: Self = Self {
		top: 12.0,
		bottom: 56.0,
		sharp_corners: true,
		overlay: true,
	};
}

enum Tile<'a> {
	LocalScreen,
	Stream(Id),
	Participant(&'a RosterEntry),
}
impl Tile<'_> {
	fn focus(&self) -> StageFocus {
		match self {
			Self::LocalScreen => StageFocus::LocalScreen,
			Self::Stream(streamer) => StageFocus::Stream(*streamer),
			Self::Participant(entry) => StageFocus::Participant(entry.participant.user),
		}
	}
	/// Stable interaction identity, so a tile keeps its hover while the layout changes.
	fn key(&self) -> (u8, u64) {
		match self.focus() {
			StageFocus::LocalScreen => (0, 0),
			StageFocus::Stream(user) => (1, user.0),
			StageFocus::Participant(user) => (2, user.0),
		}
	}
}

/// Avatar diameter for a stage tile, never larger than the tile itself.
fn tile_avatar(size: egui::Vec2, frameless: bool) -> f32 {
	let avatar = if size.y < 132.0 {
		(size.y * 0.5).clamp(28.0, 48.0)
	} else if frameless {
		(size.y * 0.58).clamp(56.0, 112.0)
	} else {
		(size.y * 0.42).clamp(48.0, 128.0)
	};
	avatar.min(size.x - 8.0).min(size.y - 8.0).max(12.0)
}

/// Frameless DM avatars: Discord-tight columns (avatar plus a small name margin), wrapping
/// and shrinking so every row stays inside `area`.
fn frameless_fit(count: usize, area: egui::Vec2) -> (usize, egui::Vec2) {
	let count = count.max(1);
	let mut height = area.y.min(FRAMELESS_HEIGHT);
	loop {
		let width = tile_avatar(egui::vec2(f32::INFINITY, height), true) + FRAMELESS_MARGIN;
		let columns = (((area.x + TILE_GAP) / (width + TILE_GAP)).floor() as usize).clamp(1, count);
		let rows = count.div_ceil(columns);
		let needed = height * rows as f32 + TILE_GAP * (rows as f32 - 1.0);
		if needed <= area.y || height <= 24.0 {
			let fitted = ((area.y - TILE_GAP * (rows as f32 - 1.0)) / rows as f32).min(height);
			return (columns, egui::vec2(width.min(area.x), fitted));
		}
		height = (height - 8.0).max(24.0);
	}
}

/// Column count and tile size that make the tiles largest inside `area`, at 16:9.
fn best_fit(count: usize, area: egui::Vec2, cap: f32) -> (usize, egui::Vec2) {
	let mut best = (1, egui::Vec2::ZERO);
	for columns in 1..=count.max(1) {
		let rows = count.div_ceil(columns);
		let width = (area.x - TILE_GAP * (columns - 1) as f32) / columns as f32;
		let height = (area.y - TILE_GAP * (rows - 1) as f32) / rows as f32;
		if width <= 0.0 || height <= 0.0 {
			continue;
		}
		let width = width.min(height * 16.0 / 9.0).min(cap);
		// Prefer side-by-side tiles when the size cap makes multiple layouts tie.
		if width >= best.1.x {
			best = (columns, egui::vec2(width, width * 9.0 / 16.0));
		}
	}
	if best.1.x <= 0.0 {
		best = (count.max(1), egui::Vec2::ZERO);
	}
	best
}

/// The largest centred rectangle of the image's aspect ratio inside `rect`.
fn fit_rect(rect: egui::Rect, image: egui::Vec2) -> egui::Rect {
	if image.x <= 0.0 || image.y <= 0.0 {
		return rect;
	}
	let size = image * (rect.width() / image.x).min(rect.height() / image.y);
	egui::Rect::from_center_size(rect.center(), size)
}

/// Aspect-fitted rectangle snapped to physical pixels so screen-share desktop text stays sharp.
fn fit_rect_pixels(ui: &egui::Ui, rect: egui::Rect, image: egui::Vec2) -> egui::Rect {
	let fitted = fit_rect(rect, image);
	let ppp = ui.ctx().pixels_per_point().max(1.0);
	let snap = |v: f32| (v * ppp).round() / ppp;
	let min = egui::pos2(snap(fitted.min.x), snap(fitted.min.y));
	let max = egui::pos2(snap(fitted.max.x), snap(fitted.max.y));
	egui::Rect::from_min_max(min, max.max(min))
}

/// Fill the tile edge to edge, cropping the overflow (Discord's camera framing).
fn cover_image(
	ui: &mut egui::Ui,
	rect: egui::Rect,
	id: egui::TextureId,
	image: egui::Vec2,
	mirror: bool,
	radius: u8,
) {
	if image.x <= 0.0 || image.y <= 0.0 {
		return;
	}
	let scale = (rect.width() / image.x).max(rect.height() / image.y);
	let shown = egui::vec2(
		(rect.width() / (image.x * scale)).min(1.0),
		(rect.height() / (image.y * scale)).min(1.0),
	);
	let mut uv = egui::Rect::from_center_size(egui::pos2(0.5, 0.5), shown);
	if mirror {
		std::mem::swap(&mut uv.min.x, &mut uv.max.x);
	}
	ui.put(
		rect,
		egui::Image::from_texture((id, rect.size()))
			.uv(uv)
			.corner_radius(radius),
	);
}

/// Bottom-left translucent name plate, optionally with the mute glyph.
fn name_badge(
	ui: &mut egui::Ui,
	rect: egui::Rect,
	name: &str,
	icon: Option<crate::icons::Icon>,
	opacity: f32,
) {
	if opacity <= 0.0 {
		return;
	}
	let mut painter = ui.painter().clone();
	painter.multiply_opacity(opacity);
	let font = egui::FontId::new(13.0, design::medium_family(ui.ctx()));
	let icon_width = if icon.is_some() { 20.0 } else { 0.0 };
	// One line, truncated with an ellipsis; the tile hover text carries the full name.
	let mut job = egui::text::LayoutJob::simple_singleline(name.to_owned(), font, STAGE_TEXT);
	job.wrap.max_width = (rect.width() * 0.6 - icon_width).max(20.0);
	job.wrap.max_rows = 1;
	job.wrap.break_anywhere = true;
	let galley = ui.painter().layout_job(job);
	let badge = egui::Rect::from_min_size(
		rect.left_bottom() + egui::vec2(8.0, -8.0 - 24.0),
		egui::vec2(galley.size().x + 16.0 + icon_width, 24.0),
	);
	painter.rect_filled(badge, 6, egui::Color32::from_black_alpha(160));
	painter.galley(
		egui::pos2(badge.left() + 8.0, badge.center().y - galley.size().y * 0.5),
		galley,
		STAGE_TEXT,
	);
	if let Some(icon) = icon {
		crate::icons::paint(
			&painter,
			icon,
			egui::Rect::from_center_size(
				egui::pos2(badge.right() - 14.0, badge.center().y),
				egui::Vec2::splat(14.0),
			),
			stage_palette().danger,
		);
	}
}

/// A dark gradient behind the header (`top`) or the call bar over an enlarged video.
fn chrome_shade(ui: &egui::Ui, stage: egui::Rect, height: f32, top: bool, reveal: f32) {
	if reveal <= 0.0 {
		return;
	}
	let dark = egui::Color32::from_black_alpha((170.0 * reveal) as u8);
	let rect = if top {
		egui::Rect::from_min_size(stage.min, egui::vec2(stage.width(), height))
	} else {
		egui::Rect::from_min_max(egui::pos2(stage.left(), stage.bottom() - height), stage.max)
	};
	let (start, end) = if top {
		(dark, egui::Color32::TRANSPARENT)
	} else {
		(egui::Color32::TRANSPARENT, dark)
	};
	let mut mesh = egui::Mesh::default();
	mesh.colored_vertex(rect.left_top(), start);
	mesh.colored_vertex(rect.right_top(), start);
	mesh.colored_vertex(rect.left_bottom(), end);
	mesh.colored_vertex(rect.right_bottom(), end);
	mesh.add_triangle(0, 1, 2);
	mesh.add_triangle(1, 2, 3);
	ui.painter().add(mesh);
}

/// Discord's ringing seat: a grey ring breathing outward from the avatar.
fn ringing_pulse(ui: &egui::Ui, avatar: egui::Rect) {
	const PERIOD: f32 = 1.6;
	let period = f64::from(design::motion_duration(ui, PERIOD));
	let phase = if period > 0.0 && ui.is_rect_visible(avatar) && ui.input(|input| input.focused) {
		// The pulse only needs 30 fps while someone is being rung and the window is focused.
		ui.ctx()
			.request_repaint_after(std::time::Duration::from_millis(33));
		(ui.input(|input| input.time) % period / period) as f32
	} else {
		0.0
	};
	ui.painter().circle_stroke(
		avatar.center(),
		avatar.width() * 0.5 + 4.0 + phase * 14.0,
		egui::Stroke::new(3.0, STAGE_MUTED.gamma_multiply(0.9 * (1.0 - phase))),
	);
}

fn speaking_avatar(ui: &egui::Ui, avatar: &egui::Response, name: &str) {
	let colors = stage_palette();
	// Inset the centered stroke so the ring stays inside the avatar.
	ui.painter().circle_stroke(
		avatar.rect.center(),
		avatar.rect.width() * 0.5 - 1.5,
		egui::Stroke::new(3.0, colors.positive),
	);
	let label = crate::i18n::translate_args("voice-speaking-status", &[("name", name)]);
	// Callers own the avatar's tooltip; a second one here would stack under it.
	avatar.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &label));
}

/// Why media dropped and how far the automatic rejoin is; transport advice to rejoin by
/// hand does not apply while the client is already doing it.
fn reconnect_detail(reason: &str, attempt: u8) -> String {
	crate::i18n::translate_args(
		"voice-voice-card-section-reconnect-attempt",
		&[
			("reason", reason.trim_end_matches("; rejoin the call")),
			("attempt", &attempt.to_string()),
			(
				"total",
				&client_core::voice::MAX_REJOIN_ATTEMPTS.to_string(),
			),
		],
	)
}

fn call_failure(ui: &mut egui::Ui, error: Option<&str>, color: egui::Color32) {
	let Some(error) = error else { return };
	ui.horizontal_top(|ui| {
		ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
			if crate::icons::button(
				ui,
				crate::icons::Icon::Copy,
				28.0,
				&crate::i18n::translate("voice-call-failure-copy-failure-reason"),
			)
			.clicked()
			{
				ui.ctx()
					.copy_text(format!("NuSerein call failed\nReason: {error}"));
			}
			ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
				ui.add(
					egui::Label::new(RichText::new(error).size(12.0).color(color))
						.wrap()
						.selectable(true),
				);
			});
		});
	});
}

fn stage_notices(ui: &mut egui::Ui, notices: &[(String, bool)]) {
	ui.spacing_mut().item_spacing.y = 2.0;
	for (text, strong) in notices {
		design::truncated_label(
			ui,
			RichText::new(text)
				.size(if *strong { 13.0 } else { 12.0 })
				.color(if *strong { STAGE_TEXT } else { STAGE_MUTED }),
		);
	}
	if !notices.is_empty() {
		ui.add_space(6.0);
	}
	ui.spacing_mut().item_spacing.y = 8.0;
}

/// Rounded dark group holding several call controls. Every pill is exactly `CONTROL_HEIGHT`
/// tall and `width` wide so the groups and the hang-up button share one baseline.
fn pill<R>(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
	let (rect, _) = ui.allocate_exact_size(egui::vec2(width, CONTROL_HEIGHT), egui::Sense::hover());
	ui.painter()
		.rect_filled(rect, design::RADIUS_OVERLAY, PILL_FILL);
	ui.painter().rect_stroke(
		rect,
		design::RADIUS_OVERLAY,
		egui::Stroke::new(1.0, egui::Color32::from_white_alpha(18)),
		egui::StrokeKind::Inside,
	);
	let mut inner = ui.new_child(
		egui::UiBuilder::new()
			.max_rect(rect)
			.layout(egui::Layout::left_to_right(egui::Align::Center)),
	);
	inner.spacing_mut().item_spacing.x = 0.0;
	add(&mut inner)
}

const DM_CALL_REGIONS: &[(&str, &str)] = &[
	("us-east", "US East"),
	("us-west", "US West"),
	("us-central", "US Central"),
	("us-south", "US South"),
	("rotterdam", "Rotterdam"),
	("singapore", "Singapore"),
	("sydney", "Sydney"),
	("japan", "Japan"),
	("brazil", "Brazil"),
	("hongkong", "Hong Kong"),
	("india", "India"),
	("southafrica", "South Africa"),
];

/// Top-left live viewer count pill with hover/click viewer list on a Go Live stream tile.
fn stream_viewers_badge(
	ui: &mut egui::Ui,
	state: &State,
	channel: Id,
	content: egui::Rect,
	viewers: &[Id],
	id_salt: impl std::hash::Hash + std::fmt::Debug,
	opacity: f32,
) {
	if opacity <= 0.0 || viewers.is_empty() || content.width() < 120.0 || content.height() < 64.0 {
		return;
	}
	let count_str = viewers.len().to_string();
	let label =
		crate::i18n::translate_args("screen-viewers-count", &[("count", count_str.as_str())]);
	let galley = ui.painter().layout_no_wrap(
		label.clone(),
		design::numeric_font(design::FONT_CAPTION),
		STAGE_TEXT,
	);
	let badge = egui::Rect::from_min_size(
		content.left_top() + egui::vec2(8.0, 8.0),
		egui::vec2(
			(galley.size().x + 30.0).min((content.width() - 16.0).max(40.0)),
			24.0,
		),
	);
	let response = ui.interact(badge, ui.make_persistent_id(id_salt), egui::Sense::click());
	let fill = if response.hovered() {
		egui::Color32::from_black_alpha(200)
	} else {
		egui::Color32::from_black_alpha(160)
	};
	let mut painter = ui.painter().clone();
	painter.multiply_opacity(opacity);
	painter.rect_filled(badge, design::RADIUS_MICRO, fill);
	crate::icons::paint(
		&painter,
		crate::icons::Icon::People,
		egui::Rect::from_center_size(
			egui::pos2(badge.left() + 14.0, badge.center().y),
			egui::Vec2::splat(13.0),
		),
		STAGE_TEXT,
	);
	painter.galley(
		egui::pos2(
			badge.left() + 24.0,
			badge.center().y - galley.size().y * 0.5,
		),
		galley,
		STAGE_TEXT,
	);
	let paint_list = |ui: &mut egui::Ui| {
		ui.set_min_width(140.0);
		ui.label(design::semibold(
			ui,
			crate::i18n::translate("screen-viewers-title"),
			design::FONT_BODY,
		));
		for viewer_id in viewers.iter().take(32) {
			let name = participant_user(state, channel, *viewer_id)
				.map(|u| u.name.clone())
				.unwrap_or_else(|| format!("User {}", viewer_id.0));
			ui.label(RichText::new(name).size(design::FONT_CAPTION));
		}
		if viewers.len() > 32 {
			ui.label(
				RichText::new(format!("+{} more", viewers.len() - 32))
					.size(design::FONT_CAPTION)
					.color(design::palette(ui).muted),
			);
		}
	};
	let response = response.on_hover_ui(paint_list);
	egui::Popup::menu(&response)
		.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
		.show(paint_list);
}

/// One soundboard entry: its custom guild emoji, Unicode emoji (or a generic glyph), and an elided name.
fn sound_button(
	ui: &mut egui::Ui,
	sound: &model::soundboard::Sound,
	emoji_ctx: (&mut crate::avatars::Avatars, bool),
	width: f32,
	enabled: bool,
	sending: bool,
) -> egui::Response {
	let colors = design::palette(ui);
	let (rect, response) = ui.allocate_exact_size(
		egui::vec2(width, 36.0),
		if enabled {
			egui::Sense::click()
		} else {
			egui::Sense::hover()
		},
	);
	let fill = if sending {
		design::mix(colors.raised, colors.accent, 0.24)
	} else if enabled && response.is_pointer_button_down_on() {
		colors.selected
	} else if enabled && (response.hovered() || response.has_focus()) {
		colors.hover
	} else {
		egui::Color32::TRANSPARENT
	};
	let stroke = if sending {
		egui::Stroke::new(1.0, colors.accent)
	} else {
		egui::Stroke::NONE
	};
	ui.painter().rect(
		rect,
		design::RADIUS_CONTROL,
		fill,
		stroke,
		egui::StrokeKind::Inside,
	);
	let glyph = egui::Rect::from_center_size(
		egui::pos2(rect.left() + 19.0, rect.center().y),
		egui::Vec2::splat(18.0),
	);
	let text = if enabled || sending {
		colors.text_strong
	} else {
		colors.muted
	};
	let painted = match sound.emoji_id {
		Some(id) => emoji_ctx
			.0
			.custom_image(ui.ctx(), id, glyph.width(), emoji_ctx.1)
			.map(|image| image.paint_at(ui, glyph))
			.is_some(),
		None => sound
			.emoji_name
			.as_deref()
			.and_then(|name| {
				crate::emoji_picker::resolve_unicode_image(ui.ctx(), name, glyph.width())
			})
			.map(|image| image.paint_at(ui, glyph))
			.is_some(),
	};
	if !painted {
		crate::icons::paint(ui.painter(), crate::icons::Icon::Soundboard, glyph, text);
	}
	let mut job = egui::text::LayoutJob::simple_singleline(
		sound.name.clone(),
		egui::FontId::proportional(13.0),
		text,
	);
	job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 46.0).max(1.0));
	let galley = ui.painter().layout_job(job);
	ui.painter().galley(
		egui::pos2(rect.left() + 36.0, rect.center().y - galley.size().y / 2.0),
		galley,
		text,
	);
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &sound.name));
	if sound.available {
		response.on_hover_text(&sound.name)
	} else {
		response.on_hover_text(format!(
			"{}\n{}",
			sound.name,
			crate::i18n::translate("voice-soundboard-sound-unavailable")
		))
	}
}

/// One control inside a pill; disabled controls stay visible but inert, like Discord's.
fn control(
	ui: &mut egui::Ui,
	icon: crate::icons::Icon,
	width: f32,
	enabled: bool,
	color: egui::Color32,
	label: &str,
	hint: &str,
) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let hint = crate::i18n::translate_if_key(hint);
	let (rect, response) = ui.allocate_exact_size(
		egui::vec2(width, CONTROL_HEIGHT),
		if enabled {
			egui::Sense::click()
		} else {
			egui::Sense::hover()
		},
	);
	if enabled && (response.hovered() || response.has_focus()) {
		ui.painter().rect_filled(
			rect.shrink(4.0),
			design::RADIUS_CONTROL,
			egui::Color32::from_white_alpha(28),
		);
	}
	let size = if width < 40.0 { 14.0 } else { 22.0 };
	crate::icons::paint(
		ui.painter(),
		icon,
		egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(size)),
		if enabled {
			color
		} else {
			STAGE_MUTED.gamma_multiply(0.45)
		},
	);
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &label));
	response.on_hover_text(hint)
}

fn participant_strip_label(shown: bool) -> &'static str {
	if shown {
		"voice-participants-hide"
	} else {
		"voice-participants-show"
	}
}

fn fullscreen_control(ui: &mut egui::Ui, color: egui::Color32) -> egui::Response {
	let (rect, response) =
		ui.allocate_exact_size(egui::vec2(40.0, CONTROL_HEIGHT), egui::Sense::click());
	if response.hovered() || response.has_focus() {
		ui.painter().rect_filled(
			rect.shrink(4.0),
			design::RADIUS_CONTROL,
			egui::Color32::from_white_alpha(28),
		);
	}
	crate::icons::paint(
		ui.painter(),
		crate::icons::Icon::Fullscreen,
		egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(22.0)),
		color,
	);
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	response.widget_info(|| {
		egui::WidgetInfo::labeled(
			egui::Role::Button,
			true,
			crate::i18n::translate("video-provider-fullscreen"),
		)
	});
	response.on_hover_text(crate::i18n::translate("voice-stream-fullscreen-hint"))
}

/// Circular filled action (answer/decline) used by the incoming-call banner.
fn round_action(
	ui: &mut egui::Ui,
	icon: crate::icons::Icon,
	fill: egui::Color32,
	enabled: bool,
	label: &str,
) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let (rect, response) = ui.allocate_exact_size(
		egui::Vec2::splat(40.0),
		if enabled {
			egui::Sense::click()
		} else {
			egui::Sense::hover()
		},
	);
	let fill = if !enabled {
		fill.gamma_multiply(0.45)
	} else if response.hovered() || response.has_focus() {
		fill.gamma_multiply(0.85)
	} else {
		fill
	};
	ui.painter().circle_filled(rect.center(), 20.0, fill);
	crate::icons::paint(
		ui.painter(),
		icon,
		egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(20.0)),
		egui::Color32::WHITE,
	);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &label));
	response.on_hover_text(label)
}

/// Resolve the display name and user for a roster entry from the entry, member list or self.
/// Include the local call participant before its gateway roster update arrives.
fn stage_participants(state: &State, channel: Id) -> Vec<RosterEntry> {
	let call = state
		.voice
		.active
		.as_ref()
		.filter(|call| call.channel == channel);
	let mut entries: Vec<_> = if let Some(call) = call.filter(|call| call.guild.is_none()) {
		call.participants
			.iter()
			.map(|participant| RosterEntry {
				guild: Id(0),
				channel,
				participant: *participant,
				member: None,
			})
			.collect()
	} else {
		state
			.voice
			.roster
			.iter()
			.filter(|entry| {
				entry.channel == channel
					&& (!state.is_stage(channel)
						|| entry.participant.stage == model::community::StageParticipation::Speaker)
			})
			.take(client_core::voice::MAX_PARTICIPANTS)
			.cloned()
			.collect()
	};
	if call.is_some_and(|call| call.guild.is_none() && call.phase != Phase::Failed)
		&& let Some(conversation) = state.channel(channel)
	{
		for user in conversation
			.recipients
			.iter()
			.take(client_core::voice::MAX_PARTICIPANTS - 1)
		{
			if state.voice.ringing(channel).contains(&user.id)
				&& entries.len() < client_core::voice::MAX_PARTICIPANTS
				&& !entries
					.iter()
					.any(|entry| entry.participant.user == user.id)
			{
				entries.push(RosterEntry {
					guild: Id(0),
					channel,
					member: None,
					participant: Participant {
						user: user.id,
						muted: false,
						deafened: false,
						server_muted: false,
						server_deafened: false,
						stage: Default::default(),
						video: false,
						streaming: false,
					},
				});
			}
		}
	}
	if let Some(call) = call.filter(|call| {
		call.phase != Phase::Failed
			&& (!state.is_stage(channel)
				|| call.stage_role() == model::community::StageParticipation::Speaker)
	}) && let Some(user) = &state.user
	{
		if let Some(index) = entries
			.iter()
			.position(|entry| entry.participant.user == user.id)
		{
			entries.swap(0, index);
		} else {
			entries.insert(
				0,
				RosterEntry {
					guild: call.guild.unwrap_or(Id(0)),
					channel,
					participant: Participant {
						user: user.id,
						muted: call.muted,
						deafened: call.deafened,
						server_muted: call.server_muted,
						server_deafened: call.server_deafened,
						stage: call.stage,
						video: call.camera,
						streaming: false,
					},
					member: None,
				},
			);
		}
	}
	entries
}

/// The local participant follows this device's toggles at once instead of waiting for the
/// gateway echo, so a deafen shows the deafened glyph immediately (and in the offline preview).
fn shown_participant(state: &State, entry: &RosterEntry) -> Participant {
	let mut participant = entry.participant;
	if let Some(call) = state
		.voice
		.active
		.as_ref()
		.filter(|call| call.channel == entry.channel && call.phase != Phase::Failed)
		&& state
			.user
			.as_ref()
			.is_some_and(|own| own.id == participant.user)
	{
		participant.deafened = call.deafened;
		participant.muted = call.self_muted();
		participant.server_muted |= call.server_muted;
		participant.server_deafened |= call.server_deafened;
		participant.stage = call.stage_role();
	}
	participant
}

fn inactive_recipient(state: &State, channel: Id, user: Id) -> bool {
	state.voice.active.as_ref().is_some_and(|call| {
		call.channel == channel
			&& call.guild.is_none()
			&& state.user.as_ref().is_some_and(|own| own.id != user)
			&& !call
				.participants
				.iter()
				.any(|participant| participant.user == user)
	})
}

pub(super) fn resolve_member<'a>(
	state: &'a State,
	entry: &'a RosterEntry,
) -> (Option<&'a model::User>, &'a str) {
	let member = entry.member.as_ref().or_else(|| {
		state
			.members
			.as_ref()
			.filter(|list| list.guild == Some(entry.guild))
			.and_then(|list| {
				list.slots
					.iter()
					.flatten()
					.filter_map(|slot| match slot {
						model::MemberSlot::Person(m) => Some(m),
						_ => None,
					})
					.find(|m| m.user.id == entry.participant.user)
			})
	});
	let user = member
		.map(|m| &m.user)
		.or_else(|| participant_user(state, entry.channel, entry.participant.user));
	let name = member
		.and_then(|m| m.nick.as_deref())
		.or_else(|| user.map(|u| u.name.as_str()))
		.unwrap_or("Participant");
	(user, name)
}

/// Find a call participant's user from self, DM recipients or the roster.
pub(super) fn participant_user(state: &State, channel: Id, user: Id) -> Option<&model::User> {
	state
		.user
		.as_ref()
		.filter(|u| u.id == user)
		.or_else(|| {
			state
				.channels
				.iter()
				.find(|c| c.id == channel)
				.and_then(|c| c.recipients.iter().find(|u| u.id == user))
		})
		.or_else(|| {
			state
				.voice
				.roster
				.iter()
				.find(|e| e.channel == channel && e.participant.user == user)
				.and_then(|e| e.member.as_ref())
				.map(|m| &m.user)
		})
}

pub(super) fn global_entrance_settings(
	ui: &mut egui::Ui,
	state: &mut State,
	commands: &mut Vec<Command>,
) {
	use crate::i18n::{translate, translate_args};
	use client_core::soundboard::SettingsAction as A;
	state.retire_soundboard_settings();
	let intent = design::group(ui, &translate("voice-soundboard-global-entrance"), |ui| {
		if state.demo
			|| !state.gateway_connected
			|| state.auth != client_core::auth::AuthState::Authenticated
		{
			design::hint(ui, "voice-soundboard-settings-offline");
			return None;
		}
		if !state.global_entrance_sound_eligible() {
			design::hint(ui, "voice-soundboard-global-nitro");
			return None;
		}
		let settings = &state.soundboard.settings;
		let current = settings.global_entrance();
		let catalog = settings
			.catalog()
			.filter(|(source, _)| source.is_none_or(|guild| state.guild(guild).is_some()));
		let label = |source: Option<Id>| {
			source.map_or_else(
				|| translate("voice-soundboard-default-sounds"),
				|id| {
					state
						.guild(id)
						.map_or_else(|| id.to_string(), |guild| guild.name.clone())
				},
			)
		};
		let mut intent = None;
		if let Some(Some(key)) = current {
			let name = catalog
				.and_then(|(_, sounds)| sounds.iter().find(|sound| (sound.guild, sound.id) == key))
				.map_or_else(|| key.1.to_string(), |sound| sound.name.clone());
			ui.label(translate_args(
				"voice-soundboard-current-entrance",
				&[("sound", &name), ("source", &label(key.0))],
			))
			.on_hover_text(translate("voice-soundboard-global-scope"));
		} else if current == Some(None) {
			design::hint(ui, "voice-soundboard-no-global-entrance");
		}
		for error in [settings.global_error, settings.catalog_error]
			.into_iter()
			.flatten()
		{
			crate::dialog::notice(ui, crate::dialog::Level::Warning, error);
		}
		if settings.pending() {
			design::hint(ui, "voice-soundboard-settings-pending");
		}
		ui.add_enabled_ui(!settings.pending(), |ui| {
			ui.horizontal_wrapped(|ui| {
				if design::compact_button(
					ui,
					if current.is_none() {
						"voice-soundboard-load-global-entrance"
					} else {
						"voice-soundboard-refresh-global-entrance"
					},
					design::ButtonKind::Outline,
				)
				.on_hover_text(translate("voice-soundboard-global-scope"))
				.clicked()
				{
					intent = Some(A::LoadGlobalEntrance);
				}
				if let Some(Some(sound)) = current
					&& design::compact_button(
						ui,
						"voice-soundboard-clear-global",
						design::ButtonKind::Outline,
					)
					.clicked()
				{
					intent = Some(A::GlobalEntrance {
						before: Some(sound),
						after: None,
					});
				}
			});
			let Some(before) = current else { return };
			design::row(ui, "voice-soundboard-choose-catalog", None, |ui| {
				egui::ComboBox::from_id_salt(("entrance-sound-catalog", state.generation))
					.width(ui.available_width().min(design::CONTROL_DROPDOWN_WIDTH))
					.height(200.0)
					.selected_text(catalog.map_or_else(
						|| translate("voice-soundboard-choose-catalog"),
						|(source, _)| label(source),
					))
					.show_ui(ui, |ui| {
						if ui
							.selectable_label(matches!(catalog, Some((None, _))), label(None))
							.clicked()
						{
							intent = Some(A::EntranceCatalog(None));
						}
						for guild in &state.guilds {
							if ui
								.push_id(guild.id, |ui| {
									ui.selectable_label(
										catalog.is_some_and(|(source, _)| source == Some(guild.id)),
										&guild.name,
									)
								})
								.inner
								.clicked()
							{
								intent = Some(A::EntranceCatalog(Some(guild.id)));
							}
						}
					});
			});
			if let Some((_, sounds)) = catalog {
				if !sounds.iter().any(|sound| sound.available) {
					design::hint(ui, "voice-soundboard-entrance-empty-catalog");
					return;
				}
				let selected_sound = before
					.and_then(|key| {
						sounds
							.iter()
							.find(|sound| (sound.guild, sound.id) == key)
							.map(|sound| sound.name.clone())
					})
					.unwrap_or_else(|| translate("voice-soundboard-set-entrance"));
				design::row(ui, "voice-soundboard-set-entrance", None, |ui| {
					egui::ComboBox::from_id_salt(("entrance-global-sound", state.generation))
						.width(ui.available_width().min(design::CONTROL_DROPDOWN_WIDTH))
						.height(200.0)
						.selected_text(selected_sound)
						.show_ui(ui, |ui| {
							for sound in sounds.iter().filter(|sound| sound.available) {
								let key = (sound.guild, sound.id);
								if ui
									.push_id(key, |ui| {
										ui.selectable_label(before == Some(key), &sound.name)
									})
									.inner
									.clicked() && before != Some(key)
								{
									intent = Some(A::GlobalEntrance {
										before,
										after: Some(key),
									});
									ui.close();
								}
							}
						});
				});
			}
		});
		intent
	});
	if let Some(action) = intent
		&& let Some(command) = state.request_soundboard_settings(action)
	{
		commands.push(command);
	}
}

fn soundboard_entrance_setting(
	ui: &mut egui::Ui,
	state: &State,
	groups: &[(&str, &[model::soundboard::Sound])],
	catalogs_ready: bool,
) -> Option<client_core::soundboard::SettingsAction> {
	use crate::i18n::{translate, translate_args};
	use client_core::soundboard::SettingsAction;
	let (channel, guild) = state.soundboard_channel()?;
	let scope = (
		state.generation,
		guild,
		channel,
		state.voice.active.as_ref()?.request,
	);
	let settings = &state.soundboard.settings;
	let mut intent = None;
	egui::CollapsingHeader::new(translate("voice-soundboard-entrance-title"))
		.id_salt(scope)
		.show(ui, |ui| {
			if !state.can_read_soundboard_settings() {
				design::hint(ui, "voice-soundboard-settings-offline");
				return;
			}
			if !state.entrance_sound_eligible() {
				design::hint(ui, "voice-soundboard-entrance-ineligible");
				return;
			}
			if let Some(error) = settings.entrance_error {
				crate::dialog::notice(ui, crate::dialog::Level::Warning, error);
			}
			let current = settings.entrance(guild);
			let enabled = !settings.pending();
			let source_name = |key: model::soundboard::Favorite| {
				key.0.map_or_else(
					|| translate("voice-soundboard-default-sounds"),
					|guild| {
						state
							.guild(guild)
							.map_or_else(|| guild.to_string(), |guild| guild.name.clone())
					},
				)
			};
			let sounds = || groups.iter().flat_map(|(_, sounds)| sounds.iter());
			if let Some(Some(key)) = current {
				let name = sounds()
					.find(|sound| (sound.guild, sound.id) == key)
					.map_or_else(|| key.1.to_string(), |sound| sound.name.clone());
				ui.label(translate_args(
					"voice-soundboard-current-entrance",
					&[("sound", &name), ("source", &source_name(key))],
				));
			} else if current == Some(None) {
				match settings.global_entrance() {
					Some(Some(key)) => {
						let name = sounds()
							.find(|sound| (sound.guild, sound.id) == key)
							.map_or_else(|| key.1.to_string(), |sound| sound.name.clone());
						ui.label(translate_args(
							"voice-soundboard-inherited-entrance",
							&[("sound", &name), ("source", &source_name(key))],
						));
					}
					Some(None) => design::hint(ui, "voice-soundboard-no-server-entrance"),
					None => design::hint(ui, "voice-soundboard-unknown-global-entrance"),
				}
			}
			ui.horizontal_wrapped(|ui| {
				let load = if current.is_none() {
					"voice-soundboard-load-entrance"
				} else {
					"voice-soundboard-refresh-entrance"
				};
				if design::compact_button_enabled(
					ui,
					enabled,
					&translate(load),
					design::ButtonKind::Outline,
				)
				.clicked()
				{
					intent = Some(SettingsAction::LoadEntrance);
				}
				if let Some(Some(before)) = current
					&& design::compact_button_enabled(
						ui,
						enabled,
						&translate("voice-soundboard-clear-entrance"),
						design::ButtonKind::Outline,
					)
					.clicked()
				{
					intent = Some(SettingsAction::Entrance {
						before: Some(before),
						after: None,
					});
				}
			});
			if let Some(before) = current {
				let selected_label = before
					.and_then(|key| {
						sounds()
							.find(|sound| (sound.guild, sound.id) == key)
							.map(|sound| sound.name.clone())
					})
					.unwrap_or_else(|| translate("voice-soundboard-set-entrance"));
				ui.add_enabled_ui(
					enabled && catalogs_ready && sounds().any(|sound| sound.available),
					|ui| {
						egui::ComboBox::from_id_salt(("entrance-sound", scope))
							.width(ui.available_width().min(design::CONTROL_DROPDOWN_WIDTH))
							.height(180.0)
							.selected_text(selected_label)
							.show_ui(ui, |ui| {
								for sound in sounds().filter(|sound| sound.available) {
									let key = (sound.guild, sound.id);
									let label = translate_args(
										"voice-soundboard-entrance-choice",
										&[("sound", &sound.name), ("source", &source_name(key))],
									);
									if ui
										.push_id(key, |ui| {
											ui.selectable_label(before == Some(key), label)
										})
										.inner
										.clicked() && before != Some(key)
									{
										intent = Some(SettingsAction::Entrance {
											before,
											after: Some(key),
										});
										ui.close();
									}
								}
							});
					},
				);
			}
		});
	intent
}

/// Labelled percentage slider shared by the voice popout and the settings page.
fn gain_slider(ui: &mut egui::Ui, value: &mut u16, title: &str) -> egui::Response {
	let title = crate::i18n::translate_if_key(title);
	ui.scope(|ui| {
		let colors = design::palette(ui);
		ui.spacing_mut().item_spacing.y = 4.0;
		let label = ui.label(RichText::new(title).size(13.0).color(colors.muted));
		design::slider(ui, value, 0..=200, "%").labelled_by(label.id)
	})
	.inner
}

fn gain_controls(ui: &mut egui::Ui, gain: &mut crate::VoiceGain) -> [egui::Response; 2] {
	let slider = gain_slider;
	let responses = if ui.available_width() >= 480.0 {
		ui.columns(2, |columns| {
			[
				slider(
					&mut columns[0],
					&mut gain.input_percent,
					"voice-voice-popup-content-microphone-gain",
				),
				slider(
					&mut columns[1],
					&mut gain.output_percent,
					"voice-voice-popup-content-speaker-volume",
				),
			]
		})
	} else {
		[
			slider(
				ui,
				&mut gain.input_percent,
				"voice-voice-popup-content-microphone-gain",
			),
			slider(
				ui,
				&mut gain.output_percent,
				"voice-voice-popup-content-speaker-volume",
			),
		]
	};
	design::hint(
		ui,
		&crate::i18n::translate(
			"voice-gain-controls-100-is-the-original-level-higher-levels-may-distort",
		),
	);
	responses
}

fn elapsed_label(call: &client_core::voice::Call) -> Option<String> {
	if !matches!(call.phase, Phase::Waiting | Phase::Connected) {
		return None;
	}
	let seconds = call
		.channel_started_at
		.or(call.connected_at)?
		.elapsed()
		.as_secs();
	Some(call_duration(seconds))
}

pub(crate) fn call_duration(seconds: u64) -> String {
	if seconds < 3600 {
		format!("{}:{:02}", seconds / 60, seconds % 60)
	} else {
		format!(
			"{:02}:{:02}:{:02}",
			seconds / 3600,
			seconds / 60 % 60,
			seconds % 60
		)
	}
}

fn camera_denoising_status_key(
	status: model::voice_settings::CameraDenoisingStatus,
) -> &'static str {
	use model::voice_settings::CameraDenoisingStatus;
	match status {
		CameraDenoisingStatus::Starting => "voice-video-camera-denoising-status-starting",
		CameraDenoisingStatus::Off => "voice-video-camera-denoising-status-off",
		CameraDenoisingStatus::Active => "voice-video-camera-denoising-status-active",
		CameraDenoisingStatus::Unavailable => "voice-video-camera-denoising-status-unavailable",
		CameraDenoisingStatus::ResolutionUnsupported => {
			"voice-video-camera-denoising-status-resolution"
		}
		CameraDenoisingStatus::TooSlow => "voice-video-camera-denoising-status-slow",
	}
}

pub(super) fn video_codec_name(codec: model::voice_settings::VideoCodec) -> &'static str {
	use model::voice_settings::VideoCodec;
	match codec {
		VideoCodec::H264 => "H.264",
		VideoCodec::H265 => "H.265",
		VideoCodec::Av1 => "AV1",
	}
}

fn hardware_driver_label(
	capabilities: Option<&model::voice_settings::DriverCapabilities>,
	codec: model::voice_settings::VideoCodec,
	checking: bool,
) -> String {
	use model::voice_settings::{HardwareBackend, ProbeResult, VideoCodec};
	if checking {
		return crate::i18n::translate("voice-video-hardware-checking");
	}
	let Some(capabilities) = capabilities else {
		return crate::i18n::translate("voice-video-hardware-unknown");
	};
	let support = capabilities.codec(codec);
	let available: Vec<_> = HardwareBackend::ALL
		.into_iter()
		.filter(|backend| support[backend.index()] == ProbeResult::Available)
		.map(HardwareBackend::name)
		.collect();
	if !available.is_empty() {
		return available.join(", ");
	}
	if support[HardwareBackend::Amf.index()] == ProbeResult::RuntimeUnavailable {
		return crate::i18n::translate("voice-video-hardware-amf-runtime-unavailable");
	}
	if support
		.iter()
		.any(|result| *result != ProbeResult::Unavailable)
	{
		return crate::i18n::translate("voice-video-hardware-unknown");
	}
	crate::i18n::translate(if codec == VideoCodec::H264 {
		"voice-video-hardware-software-fallback"
	} else {
		"voice-video-hardware-unavailable"
	})
}

fn hardware_test_label(
	capabilities: Option<&model::voice_settings::VideoCapabilities>,
	codec: model::voice_settings::VideoCodec,
	screen: bool,
	checking: bool,
) -> String {
	use model::voice_settings::{HardwareBackend, ProbeResult};
	if checking {
		return crate::i18n::translate("voice-video-encoder-test-checking");
	}
	let Some(capabilities) = capabilities else {
		return crate::i18n::translate("voice-video-encoder-test-not-tested");
	};
	let support = capabilities.codec(codec);
	let profile = |index: usize| {
		if screen {
			support[index].screen
		} else {
			support[index].camera
		}
	};
	let available: Vec<_> = HardwareBackend::ALL
		.into_iter()
		.filter(|backend| profile(backend.index()) == ProbeResult::Available)
		.map(HardwareBackend::name)
		.collect();
	if !available.is_empty() {
		return available.join(", ");
	}
	if HardwareBackend::ALL
		.into_iter()
		.any(|backend| profile(backend.index()) == ProbeResult::TimedOut)
	{
		return "Timed out. Try again.".to_owned();
	}
	if HardwareBackend::ALL
		.into_iter()
		.any(|backend| profile(backend.index()) == ProbeResult::Failed)
	{
		return "Test failed. Try again.".to_owned();
	}
	if HardwareBackend::ALL
		.into_iter()
		.any(|backend| profile(backend.index()) != ProbeResult::Unavailable)
	{
		return crate::i18n::translate("voice-video-encoder-test-not-tested");
	}
	crate::i18n::translate("voice-video-encoder-test-no-success")
}

fn status_icon(ui: &mut egui::Ui, icon: crate::icons::Icon, color: egui::Color32, label: &str) {
	let label = crate::i18n::translate_if_key(label);
	let (rect, response) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
	crate::icons::paint(ui.painter(), icon, rect.shrink(1.0), color);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &label));
	response.on_hover_ui(|ui| crate::icons::wrapped_tooltip(ui, &label));
}

fn voice_popout_size(viewport: egui::Vec2) -> (f32, i8, f32) {
	let width = (viewport.x - 24.0).clamp(1.0, 340.0);
	let margin = ((width - 4.0) * 0.1).clamp(0.0, 16.0) as i8;
	let scroll_height = (viewport.y - 140.0).clamp(1.0, 460.0);
	(width, margin, scroll_height)
}

fn reset_popout_level(gain: &mut crate::VoiceGain, input: bool) {
	let defaults = crate::VoiceGain::default();
	if input {
		gain.input_percent = defaults.input_percent;
	} else {
		gain.output_percent = defaults.output_percent;
	}
}

fn device_combo(
	ui: &mut egui::Ui,
	id: &str,
	devices: &[(String, String)],
	selected: &mut Option<String>,
) -> egui::Response {
	let label = match selected.as_ref() {
		None => crate::i18n::translate("voice-device-default"),
		Some(id) => devices.iter().find(|(key, _)| key == id).map_or_else(
			|| crate::i18n::translate("voice-device-combo-device-unavailable"),
			|(_, label)| label.clone(),
		),
	};
	egui::ComboBox::from_id_salt(id)
		.selected_text(&label)
		.width(ui.available_width())
		.truncate()
		.height(220.0)
		.show_ui(ui, |ui| {
			ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
			ui.selectable_value(
				selected,
				None,
				crate::i18n::translate("voice-device-default"),
			);
			for (id, label) in devices.iter().take(32) {
				ui.selectable_value(selected, Some(id.clone()), label)
					.on_hover_text(label);
			}
		})
		.response
		.on_hover_text(&label)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn voice_popout_fits_short_windows_and_only_resets_its_own_level() {
		let (width, margin, scroll) = voice_popout_size(egui::vec2(280.0, 250.0));
		assert!(width <= 280.0 - 24.0 && width > 2.0 * f32::from(margin));
		assert!(scroll + 140.0 <= 250.0);
		let mut gain = crate::VoiceGain {
			input_percent: 19,
			output_percent: 45,
		};
		reset_popout_level(&mut gain, true);
		assert_eq!(
			gain.input_percent,
			crate::VoiceGain::default().input_percent
		);
		assert_eq!(gain.output_percent, 45);
		gain.input_percent = 29;
		reset_popout_level(&mut gain, false);
		assert_eq!(gain.input_percent, 29);
		assert_eq!(
			gain.output_percent,
			crate::VoiceGain::default().output_percent
		);
	}

	fn toast_text(view: &mut MessagingUi, ctx: &egui::Context, time: f64) -> String {
		fn append(shape: &egui::Shape, text: &mut String) {
			match shape {
				egui::Shape::Text(label) => text.push_str(&label.galley.job.text),
				egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| append(shape, text)),
				_ => {}
			}
		}
		ctx.global_style_mut(|style| style.animation_time = 0.0);
		let frame = |view: &mut MessagingUi| {
			ctx.run_ui(
				egui::RawInput {
					time: Some(time),
					..Default::default()
				},
				|ui| {
					view.toasts.show(ui.ctx(), 0.0);
				},
			)
		};
		// An egui Area starts with an invisible sizing pass. Let it settle before
		// inspecting the painted notice, without advancing its expiry deadline.
		frame(view).drop_without_applying_deltas();
		let output = frame(view);
		let mut text = String::new();
		output
			.shapes
			.iter()
			.for_each(|shape| append(&shape.shape, &mut text));
		output.drop_without_applying_deltas();
		text
	}

	#[test]
	fn failed_watch_is_visible_localized_and_not_repeated() {
		crate::i18n::set_current(crate::i18n::Language::Spanish);
		let mut state = test_support::voice_demo_state();
		let mut view = MessagingUi {
			stream_preview_watch: Some((Id(25), Id(999999))),
			..Default::default()
		};
		let mut commands = vec![];
		let ctx = egui::Context::default();
		view.apply_stream_preview_watch(&mut state, &mut commands);
		let expected = crate::i18n::translate("voice-watch-error-not-live");
		assert!(toast_text(&mut view, &ctx, 0.0).contains(&expected));
		assert!(view.stream_preview_watch.is_none());
		assert!(commands.is_empty());
		view.apply_stream_preview_watch(&mut state, &mut commands);
		assert!(
			!toast_text(&mut view, &ctx, 8.0).contains(&expected),
			"repainting must not extend the notice"
		);
		crate::i18n::set_current(crate::i18n::Language::English);
	}

	#[test]
	fn rejected_call_and_switch_timeout_show_feedback_without_changing_audio() {
		let mut state = test_support::call_demo_state();
		let mut view = MessagingUi::default();
		let before = (view.voice_muted, view.voice_deafened);
		let mut commands = vec![];
		let ctx = egui::Context::default();
		view.request_call(&mut state, Id(25), false, &mut commands);
		let reason = view.call_unavailable(&state, Id(25)).unwrap();
		assert!(toast_text(&mut view, &ctx, 0.0).contains(&call_error_message(reason)));
		assert!(commands.is_empty());
		assert_eq!((view.voice_muted, view.voice_deafened), before);

		state.demo = false;
		state.gateway_connected = true;
		view.voice_available = true;
		view.request_call_with_audio(&mut state, Id(25), false, true, true, &mut commands)
			.unwrap();
		assert!(state.leave_call().is_some());
		view.voice_switch.as_mut().unwrap().confirmed_at =
			Some(std::time::Instant::now() - std::time::Duration::from_secs(13));
		view.show_call_switch(&ctx, &mut state, &mut commands);
		let expected = crate::i18n::translate("voice-switch-error-timeout");
		assert!(toast_text(&mut view, &ctx, 1.0).contains(&expected));
		assert!(view.voice_switch.is_none());
		assert!(commands.is_empty());
		assert_eq!((view.voice_muted, view.voice_deafened), before);
		view.show_call_switch(&ctx, &mut state, &mut commands);
		assert!(!toast_text(&mut view, &ctx, 9.0).contains(&expected));
	}

	#[test]
	fn camera_denoising_failure_is_visible_in_the_call_only_while_camera_is_on() {
		use model::voice_settings::CameraDenoisingStatus;
		let mut state = test_support::voice_demo_state();
		let call = state.voice.active.as_mut().unwrap();
		let channel = call.channel;
		call.camera = true;
		let mut view = MessagingUi {
			call_camera_denoising_status: Some(CameraDenoisingStatus::TooSlow),
			preview_camera_denoising_status: Some(CameraDenoisingStatus::Active),
			..Default::default()
		};
		let expected =
			crate::i18n::translate(camera_denoising_status_key(CameraDenoisingStatus::TooSlow));
		assert!(
			view.stage_notices(&state, channel, true)
				.contains(&(expected.clone(), true))
		);
		view.call_camera_denoising_status = Some(CameraDenoisingStatus::Active);
		view.preview_camera_denoising_status = Some(CameraDenoisingStatus::TooSlow);
		assert!(
			!view
				.stage_notices(&state, channel, true)
				.iter()
				.any(|(text, _)| text == &expected),
			"A preview failure must not be attributed to the outgoing camera"
		);
		view.call_camera_denoising_status = Some(CameraDenoisingStatus::ResolutionUnsupported);
		let resolution = crate::i18n::translate(camera_denoising_status_key(
			CameraDenoisingStatus::ResolutionUnsupported,
		));
		assert!(
			view.stage_notices(&state, channel, true)
				.contains(&(resolution, true))
		);
		view.call_camera_denoising_status = Some(CameraDenoisingStatus::TooSlow);
		state.voice.active.as_mut().unwrap().camera = false;
		assert!(
			!view
				.stage_notices(&state, channel, true)
				.iter()
				.any(|(text, _)| text == &expected)
		);
	}

	#[test]
	fn stage_notices_translate_screen_status_and_preserve_backend_errors() {
		crate::i18n::set_current(crate::i18n::Language::Spanish);
		let state = test_support::voice_demo_state();
		let call = state.voice.active.as_ref().unwrap();
		let mut view = MessagingUi::default();
		view.screen.context = Some((state.generation, call.channel, call.request));
		view.screen.status = "screen-source-status-loading";
		let notices = view.stage_notices(&state, call.channel, true);
		assert!(
			notices
				.iter()
				.any(|(text, _)| text == &crate::i18n::translate("screen-source-status-loading"))
		);
		view.screen.capture_status = Some("native capture failed");
		let notices = view.stage_notices(&state, call.channel, true);
		assert!(
			notices
				.iter()
				.any(|(text, _)| text == "native capture failed")
		);
		crate::i18n::set_current(crate::i18n::Language::English);
	}

	#[test]
	fn call_button_and_switch_dialog_use_selected_language() {
		crate::i18n::set_current(crate::i18n::Language::Spanish);
		let mut state = test_support::voice_demo_state();
		let mut view = MessagingUi::default();
		let mut commands = vec![];
		let ctx = egui::Context::default();
		ctx.enable_accesskit();
		let output = ctx.run_ui(Default::default(), |ui| {
			view.call_button(ui, &mut state, Id(25), &mut commands);
		});
		let label = crate::i18n::translate("voice-join-guild");
		assert!(
			output
				.platform_output
				.accesskit_update
				.as_ref()
				.unwrap()
				.nodes
				.iter()
				.any(|(_, node)| node.label() == Some(label.as_str()))
		);
		assert_eq!(
			call_error_message(view.call_unavailable(&state, Id(25)).unwrap()),
			crate::i18n::translate("voice-call-error-preview")
		);
		assert!(commands.is_empty());
		output.drop_without_applying_deltas();

		let mut state = test_support::call_demo_state();
		state.demo = false;
		state.gateway_connected = true;
		view.voice_available = true;
		view.request_call_with_audio(&mut state, Id(25), false, true, true, &mut commands)
			.unwrap();
		let name = state.channel(Id(25)).unwrap().name.clone();
		for _ in 0..2 {
			ctx.run_ui(Default::default(), |ui| {
				view.show_call_switch(ui.ctx(), &mut state, &mut commands);
			})
			.drop_without_applying_deltas();
		}
		let output = ctx.run_ui(Default::default(), |ui| {
			view.show_call_switch(ui.ctx(), &mut state, &mut commands);
		});
		fn append(shape: &egui::Shape, text: &mut String) {
			match shape {
				egui::Shape::Text(label) => text.push_str(&label.galley.job.text),
				egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| append(shape, text)),
				_ => {}
			}
		}
		let mut text = String::new();
		output
			.shapes
			.iter()
			.for_each(|shape| append(&shape.shape, &mut text));
		assert!(text.contains(&crate::i18n::translate("voice-switch-title")));
		assert!(text.contains(&crate::i18n::translate_args(
			"voice-switch-body",
			&[("name", &name)]
		)));
		assert!(text.contains(&crate::i18n::translate("voice-switch-confirm")));
		assert!(commands.is_empty());
		output.drop_without_applying_deltas();
		crate::i18n::set_current(crate::i18n::Language::English);
	}

	#[test]
	fn stage_and_card_controls_have_localized_accessible_labels() {
		crate::i18n::set_current(crate::i18n::Language::Spanish);
		let mut state = test_support::voice_demo_state();
		let mut view = MessagingUi::default();
		view.screen.phase = crate::screen::SharePhase::Live;
		let mut commands = vec![];
		for card in [false, true] {
			let ctx = egui::Context::default();
			ctx.enable_accesskit();
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(900.0, 700.0),
					)),
					..Default::default()
				},
				|ui| {
					if card {
						view.voice_card_section(ui, &mut state, &mut commands);
					} else {
						view.call_controls(ui, &mut state, Id(25), &mut commands);
					}
				},
			);
			let nodes = &output
				.platform_output
				.accesskit_update
				.as_ref()
				.unwrap()
				.nodes;
			for key in ["voice-camera-on", "voice-share-stop"] {
				let label = crate::i18n::translate(key);
				assert!(
					nodes
						.iter()
						.any(|(_, node)| node.label() == Some(label.as_str())),
					"missing {key} on card={card}"
				);
			}
			output.drop_without_applying_deltas();
		}
		assert!(commands.is_empty());
		crate::i18n::set_current(crate::i18n::Language::English);
	}

	#[test]
	fn call_popout_retires_stale_cameras_and_disconnects_only_its_own_call() {
		let ctx = egui::Context::default();
		ctx.set_embed_viewports(false);
		let mut state = test_support::voice_demo_state();
		state.demo = false;
		state.auth = AuthState::Authenticated;
		state.gateway_connected = true;
		let (channel, guild) = (Id(25), Id(10));
		state.permissions.guilds.get_mut(&guild).unwrap().owner = Some(Id(1));
		state.permissions.channels.insert(
			channel,
			model::permissions::Channel {
				id: channel,
				guild,
				overwrites: Some(vec![]),
			},
		);
		state.permissions.clear_cache();
		let scope = connected_call_scope(&state).unwrap();
		let mut view = MessagingUi {
			voice_popout_available: true,
			..Default::default()
		};
		let camera = state.voice.roster[1].participant.user;
		state.voice.roster[1].participant.video = true;
		view.voice_remote_video.push((
			camera,
			egui::load::SizedTexture {
				id: egui::TextureId::Managed(1),
				size: egui::vec2(16.0, 9.0),
			},
		));
		let open = |view: &mut MessagingUi, state: &State| {
			ctx.run_ui(Default::default(), |ui| {
				let trigger = ui.button("Pop out call");
				view.open_voice_popout(state, PopoutTarget::Call, &trigger);
				view.show_voice_popout(ui.ctx(), state);
			})
			.drop_without_applying_deltas();
			view.voice_popout.as_ref().unwrap().display.clone()
		};
		let display = open(&mut view, &state);
		assert!(
			display
				.lock()
				.unwrap()
				.grid
				.as_ref()
				.unwrap()
				.tiles
				.iter()
				.all(|tile| tile.picture.is_none())
		);
		view.voice_call_picture_scope = Some(scope);
		ctx.run_ui(Default::default(), |ui| {
			view.show_voice_popout(ui.ctx(), &state)
		})
		.drop_without_applying_deltas();
		assert_eq!(
			display
				.lock()
				.unwrap()
				.grid
				.as_ref()
				.unwrap()
				.tiles
				.iter()
				.filter(|tile| tile.picture.is_some())
				.count(),
			1
		);
		display.lock().unwrap().control = Some(PopoutControl::Disconnect);
		state.voice.active.as_mut().unwrap().request += 1;
		assert!(view.apply_popout_control(&ctx, &mut state).is_none());
		assert!(display.lock().unwrap().closed);
		assert!(display.lock().unwrap().grid.is_none());
		let request = state.voice.active.as_ref().unwrap().request;
		let fresh = open(&mut view, &state);
		assert!(view.apply_popout_control(&ctx, &mut state).is_none());
		fresh.lock().unwrap().control = Some(PopoutControl::Disconnect);
		assert!(
			matches!(view.apply_popout_control(&ctx, &mut state), Some(Command::Voice(client_core::voice::Command::Leave { channel, request: actual })) if channel == scope.1 && actual == request)
		);
		assert!(state.voice.active.is_none());
		assert!(view.apply_popout_control(&ctx, &mut state).is_none());
	}

	#[test]
	fn stream_popout_only_displays_the_current_watch_and_releases_it_on_close() {
		let ctx = egui::Context::default();
		ctx.set_embed_viewports(false);
		let mut state = test_support::voice_demo_state();
		let streamer = Id(3);
		let mut view = MessagingUi {
			voice_popout_available: true,
			..Default::default()
		};
		let frame = |view: &mut MessagingUi, state: &State, input, open| {
			ctx.run_ui(input, |ui| {
				if open {
					let trigger = ui.button("Pop out stream");
					view.open_voice_popout(state, PopoutTarget::Stream(streamer), &trigger);
				}
				view.show_voice_popout(ui.ctx(), state);
			})
		};
		frame(&mut view, &state, Default::default(), true).drop_without_applying_deltas();
		assert!(view.voice_popout.is_none());
		state.voice.active.as_mut().unwrap().watched_streams =
			vec![client_core::voice::WatchedStream::new(streamer)];
		let scope = watched_stream_scope(&state).unwrap();
		let picture = egui::load::SizedTexture {
			id: egui::TextureId::Managed(1),
			size: egui::vec2(16.0, 9.0),
		};
		let entry = view.ensure_watched_stream_ui(scope).unwrap();
		entry.view = Some(picture);
		entry.picture_scope = Some((scope.0, scope.1, scope.2, Id(2)));
		let output = frame(&mut view, &state, Default::default(), true);
		let popout = view.voice_popout.as_ref().unwrap();
		let id = popout.id;
		let display = popout.display.clone();
		assert!(output.viewport_output.contains_key(&id));
		output.drop_without_applying_deltas();
		assert!(display.lock().unwrap().picture.is_none());
		view.watched_stream_ui_mut(scope).unwrap().picture_scope = Some(scope);
		frame(&mut view, &state, Default::default(), false).drop_without_applying_deltas();
		assert!(
			matches!(&display.lock().unwrap().picture, Some(StreamPicture::Sdr(value)) if *value == picture)
		);
		let mut input = egui::RawInput::default();
		input.viewports.insert(
			id,
			egui::ViewportInfo {
				events: vec![egui::ViewportEvent::Close],
				..Default::default()
			},
		);
		frame(&mut view, &state, input, false).drop_without_applying_deltas();
		assert!(view.voice_popout.is_none());
		assert!(display.lock().unwrap().closed);
		assert!(display.lock().unwrap().picture.is_none());
		assert_eq!(watched_stream_scope(&state), Some(scope));
		assert!(!state.voice.active.as_ref().unwrap().camera);
		assert!(!view.screen.busy());
		frame(&mut view, &state, Default::default(), true).drop_without_applying_deltas();
		let display = view.voice_popout.as_ref().unwrap().display.clone();
		state.generation += 1;
		frame(&mut view, &state, Default::default(), false).drop_without_applying_deltas();
		assert!(view.voice_popout.is_none());
		assert!(display.lock().unwrap().picture.is_none());
	}

	#[test]
	fn detached_watch_actions_cannot_stop_or_change_audio_for_a_replacement() {
		let ctx = egui::Context::default();
		ctx.set_embed_viewports(false);
		let mut state = test_support::voice_demo_state();
		let mut view = MessagingUi {
			voice_popout_available: true,
			..Default::default()
		};
		let previous = Id(500);
		let current = Id(501);
		state.voice.active.as_mut().unwrap().watched_streams =
			vec![client_core::voice::WatchedStream::new(previous)];
		let old = watched_stream_scope(&state).unwrap();
		ctx.run_ui(Default::default(), |ui| {
			let response = ui.button("Pop out call");
			view.open_voice_popout(&state, PopoutTarget::Call, &response);
		})
		.drop_without_applying_deltas();
		let display = view.voice_popout.as_ref().unwrap().display.clone();
		state.voice.active.as_mut().unwrap().watched_streams =
			vec![client_core::voice::WatchedStream::new(current)];
		display.lock().unwrap().control = Some(PopoutControl::StreamMute(old, true));
		assert!(view.apply_popout_control(&ctx, &mut state).is_none());
		assert!(!view.voice_stream_muted_for(previous));
		assert!(!view.voice_stream_muted_for(current));
		display.lock().unwrap().control = Some(PopoutControl::StopWatching(old));
		assert!(view.apply_popout_control(&ctx, &mut state).is_none());
		let scope = watched_stream_scope(&state).unwrap();
		assert_eq!(scope.3, current);
		display.lock().unwrap().control = Some(PopoutControl::StreamVolume(scope, 75));
		assert!(view.apply_popout_control(&ctx, &mut state).is_none());
		assert_eq!(view.voice_stream_volume_for(current), 75);
		assert_eq!(view.voice_stream_volume_for(previous), 100);
		display.lock().unwrap().control = Some(PopoutControl::StopWatching(scope));
		assert!(view.apply_popout_control(&ctx, &mut state).is_none());
		assert!(view.voice_popout.is_some());
		assert_eq!(state.voice.active.as_ref().unwrap().request, scope.2);
		assert!(watched_stream_scope(&state).is_none());
	}

	#[test]
	fn stale_stop_does_not_stop_a_replacement_stream_or_leave() {
		let mut state = test_support::voice_demo_state();
		let call = state.voice.active.as_mut().unwrap();
		let channel = call.channel;
		call.watched_streams = vec![client_core::voice::WatchedStream::new(Id(501))];
		let mut view = MessagingUi {
			stop_watch_scope: watched_stream_scope(&state),
			..Default::default()
		};
		assert!(view.stop_watch_scope.is_some());
		state.voice.active.as_mut().unwrap().watched_streams =
			vec![client_core::voice::WatchedStream::new(Id(502))];
		view.apply_watch_request(&mut state);
		assert_eq!(
			state
				.voice
				.active
				.as_ref()
				.unwrap()
				.primary_watched_stream(),
			Some(Id(502))
		);
		view.stop_watch_scope = watched_stream_scope(&state);
		view.apply_watch_request(&mut state);
		let call = state.voice.active.as_ref().unwrap();
		assert_eq!(call.channel, channel);
		assert!(call.watched_streams.is_empty());
	}

	#[test]
	fn reduced_motion_keeps_ringing_ring_still() {
		let ctx = egui::Context::default();
		let render = |time, motion| {
			let output = ctx.run_ui(
				egui::RawInput {
					time: Some(time),
					..Default::default()
				},
				|ui| {
					ui.style_mut().animation_time = if motion { 0.15 } else { 0.0 };
					let rect = egui::Rect::from_center_size(
						egui::pos2(100.0, 100.0),
						egui::Vec2::splat(40.0),
					);
					ringing_pulse(ui, rect);
				},
			);
			let radius = output
				.shapes
				.iter()
				.find_map(|shape| match &shape.shape {
					egui::Shape::Circle(circle) if circle.center == egui::pos2(100.0, 100.0) => {
						Some(circle.radius)
					}
					_ => None,
				})
				.unwrap();
			output.drop_without_applying_deltas();
			radius
		};
		assert_eq!(render(0.2, false), render(0.8, false));
		assert!(render(1.8, true) < render(2.4, true));
	}

	#[test]
	fn connected_call_controls_remain_painted_without_a_pointer() {
		for (mut state, direct) in [
			(test_support::voice_demo_state(), false),
			(test_support::community_state(true), false),
			(test_support::voice_demo_state(), true),
		] {
			if direct {
				let channel = state.channels.iter().find(|c| c.kind == 1).unwrap().id;
				let call = state.voice.active.as_mut().unwrap();
				call.channel = channel;
				call.guild = None;
				state.selected = Some(channel);
			}
			let channel = state.voice.active.as_ref().unwrap().channel;
			for width in [280.0, 900.0] {
				let load_stage = state.is_stage(channel) && !state.community.pending();
				let ctx = egui::Context::default();
				design::apply(&ctx);
				let mut view = MessagingUi::default();
				let mut commands = Vec::new();
				let mut leave_fill = egui::Color32::TRANSPARENT;
				for step in 0..4 {
					let output = ctx.run_ui(
						egui::RawInput {
							screen_rect: Some(egui::Rect::from_min_size(
								egui::Pos2::ZERO,
								egui::vec2(width, 580.0),
							)),
							time: Some(f64::from(step) * 0.25),
							focused: true,
							events: vec![
								egui::Event::PointerGone,
								egui::Event::Key {
									key: egui::Key::Tab,
									physical_key: None,
									pressed: step % 2 == 1,
									repeat: false,
									modifiers: egui::Modifiers::NONE,
								},
							],
							..Default::default()
						},
						|ui| {
							leave_fill = design::palette(ui).danger_fill().gamma_multiply(0.45);
							if direct {
								view.call_bar(ui, &mut state, &mut commands, None);
							} else {
								view.voice_channel(ui, &mut state, channel, &mut commands);
							}
						},
					);
					if step == 3 {
						assert!(
							output.shapes.iter().any(|shape| matches!(
								&shape.shape, egui::Shape::Rect(rect)
									if rect.fill == leave_fill
										&& (rect.rect.height() - CONTROL_HEIGHT).abs() < 0.5
										&& shape.clip_rect.contains(rect.rect.center())
							)),
							"call exit must be visible for {channel:?} at {width} points"
						);
					}
					output.drop_without_applying_deltas();
				}
				// Opening a Stage can load its metadata once; painting or tabbing never acts on the call.
				if load_stage {
					assert!(
						matches!(commands.as_slice(), [Command::Community { action, .. }]
						if matches!(action.as_ref(), model::community::Action::GetStage { channel: target, .. } if *target == channel))
					);
				} else {
					assert!(commands.is_empty());
				}
			}
		}
	}

	#[test]
	fn compact_call_more_closes_on_escape_or_call_replacement() {
		crate::i18n::set_current(crate::i18n::Language::English);
		let mut state = test_support::voice_demo_state();
		let channel = Id(25);
		let streamer = Id(3);
		state.voice.active.as_mut().unwrap().watched_streams =
			vec![client_core::voice::WatchedStream::new(streamer)];
		let mut view = MessagingUi {
			voice_focus: Some(StageFocus::Stream(streamer)),
			..Default::default()
		};
		let ctx = egui::Context::default();
		let frame = |view: &mut MessagingUi, state: &mut State, events| {
			let mut commands = vec![];
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(280.0, 360.0),
					)),
					events,
					..Default::default()
				},
				|ui| {
					let mut bar =
						ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
							egui::pos2(10.0, 240.0),
							egui::vec2(210.0, CONTROL_HEIGHT),
						)));
					view.call_controls(&mut bar, state, channel, &mut commands);
				},
			);
			assert!(commands.is_empty());
			let mut text = vec![];
			for shape in &output.shapes {
				crate::test_ui::logical_text(&shape.shape, &mut text);
			}
			output.drop_without_applying_deltas();
			text
		};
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
		let open = |view: &mut MessagingUi, state: &mut State| {
			let more = egui::pos2(127.0, 264.0);
			frame(view, state, vec![]);
			for pressed in [true, false] {
				frame(view, state, pointer(more, pressed));
			}
			assert!(egui::Popup::is_any_open(&ctx));
			frame(view, state, vec![])
		};
		let menu = open(&mut view, &mut state);
		for key in [
			"voice-soundboard-title",
			"voice-mute-toggle-deafen",
			"video-provider-fullscreen",
			participant_strip_label(view.voice_focus_participants),
			"voice-stream-stop-watching",
			"voice-stream-audio-controls-stream-volume",
		] {
			let label = crate::i18n::translate(key);
			assert!(
				menu.iter().any(|(text, _)| text.contains(&label)),
				"missing {key}"
			);
		}
		let board = crate::i18n::translate("voice-soundboard-title");
		let pos = menu
			.iter()
			.find(|(text, _)| text.contains(&board))
			.unwrap()
			.1
			.center();
		for pressed in [true, false] {
			frame(&mut view, &mut state, pointer(pos, pressed));
		}
		let panel = frame(&mut view, &mut state, vec![]);
		let back = crate::i18n::translate("voice-soundboard-back-to-more");
		assert!(panel.iter().any(|(text, _)| text.contains(&back)));
		for pressed in [true, false] {
			frame(
				&mut view,
				&mut state,
				vec![egui::Event::Key {
					key: egui::Key::Escape,
					physical_key: None,
					pressed,
					repeat: false,
					modifiers: egui::Modifiers::NONE,
				}],
			);
		}
		assert!(!egui::Popup::is_any_open(&ctx));
		assert_eq!(view.voice_focus, Some(StageFocus::Stream(streamer)));
		assert_eq!(
			state
				.voice
				.active
				.as_ref()
				.unwrap()
				.primary_watched_stream(),
			Some(streamer)
		);
		open(&mut view, &mut state);
		state.voice.active.as_mut().unwrap().request += 1;
		let text = frame(&mut view, &mut state, vec![]);
		let stop = crate::i18n::translate("voice-stream-stop-watching");
		assert!(!text.iter().any(|(text, _)| text.contains(&stop)));
		let menu = open(&mut view, &mut state);
		let pos = menu
			.iter()
			.find(|(text, _)| text.contains(&stop))
			.unwrap()
			.1
			.center();
		for pressed in [true, false] {
			frame(&mut view, &mut state, pointer(pos, pressed));
		}
		let call = state.voice.active.as_ref().unwrap();
		assert_eq!(call.channel, channel);
		assert_eq!(call.phase, Phase::Connected);
		assert!(call.watched_streams.is_empty());
		assert!(!call.camera);
		assert!(!view.screen.busy());
	}

	#[test]
	fn voice_channel_status_fits_a_second_line_and_respects_visibility() {
		fn labels(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
			match shape {
				egui::Shape::Text(text) => out.push((
					text.galley.job.text.clone(),
					text.galley.rect.translate(text.pos.to_vec2()),
				)),
				egui::Shape::Vec(values) => values.iter().for_each(|value| labels(value, out)),
				_ => {}
			}
		}
		for width in [180.0, 320.0] {
			for light in [false, true] {
				let mut state = test_support::demo_state();
				state.auth = client_core::auth::AuthState::Authenticated;
				state.gateway_connected = true;
				let status = "A long shared project status · 日本語 · العربية · 👋";
				state.apply_voice(client_core::voice::Event::ChannelStatus {
					guild: Id(10),
					channel: Id(25),
					status: Some(status.into()),
				});
				let ctx = egui::Context::default();
				ctx.set_visuals(if light {
					egui::Visuals::light()
				} else {
					egui::Visuals::dark()
				});
				let mut view = MessagingUi::default();
				for hidden in [false, true] {
					if hidden {
						state.permissions = Default::default();
					}
					let mut row = egui::Rect::NOTHING;
					let output = ctx.run_ui(
						egui::RawInput {
							screen_rect: Some(egui::Rect::from_min_size(
								egui::Pos2::ZERO,
								egui::vec2(width, 200.0),
							)),
							..Default::default()
						},
						|ui| {
							row = view
								.voice_channel_button(
									ui,
									&state,
									state.channel(Id(25)).unwrap(),
									false,
									false,
								)
								.rect;
						},
					);
					let mut painted = Vec::new();
					for shape in &output.shapes {
						labels(&shape.shape, &mut painted);
					}
					assert_eq!(row.height(), if hidden { 34.0 } else { 52.0 });
					let label = painted.iter().find(|(text, _)| text == status);
					if hidden {
						assert!(label.is_none());
					} else {
						let (_, rect) = label.expect("The server-provided status is painted");
						assert!(
							rect.height() <= 18.0
								&& row.contains(rect.min)
								&& row.contains(rect.max)
						);
					}
					output.drop_without_applying_deltas();
				}
			}
		}
	}

	fn video_controls_frame(
		ctx: &egui::Context,
		messaging: &mut MessagingUi,
		width: f32,
		events: Vec<egui::Event>,
	) -> Vec<(String, egui::Rect)> {
		fn labels(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
			match shape {
				egui::Shape::Text(text) => out.push((
					text.galley.job.text.replace(['\u{2068}', '\u{2069}'], ""),
					text.galley.rect.translate(text.pos.to_vec2()),
				)),
				egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| labels(shape, out)),
				_ => {}
			}
		}
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(width, 1800.0),
				)),
				events,
				..Default::default()
			},
			|ui| messaging.video_settings_controls(ui),
		);
		let mut text = Vec::new();
		for shape in &output.shapes {
			labels(&shape.shape, &mut text);
		}
		output.drop_without_applying_deltas();
		text
	}

	fn video_controls_click(
		ctx: &egui::Context,
		messaging: &mut MessagingUi,
		width: f32,
		label: &str,
	) {
		let text = video_controls_frame(ctx, messaging, width, vec![]);
		let pos = text
			.iter()
			.find(|(text, _)| text == label)
			.unwrap_or_else(|| panic!("Missing video settings control: {label}"))
			.1
			.center();
		for pressed in [true, false] {
			video_controls_frame(
				ctx,
				messaging,
				width,
				vec![
					egui::Event::PointerMoved(pos),
					egui::Event::PointerButton {
						pos,
						button: egui::PointerButton::Primary,
						pressed,
						modifiers: egui::Modifiers::NONE,
					},
				],
			);
		}
	}

	fn no_video_hardware() -> model::voice_settings::DriverCapabilities {
		use model::voice_settings::{DriverCapabilities, ProbeResult};
		DriverCapabilities {
			support: [[ProbeResult::Unavailable; 4]; 3],
			ten_bit: [[ProbeResult::Pending; 4]; 3],
			quality_presets: Default::default(),
		}
	}

	fn video_controls_key(ctx: &egui::Context, messaging: &mut MessagingUi, key: egui::Key) {
		for pressed in [true, false] {
			video_controls_frame(
				ctx,
				messaging,
				320.0,
				vec![egui::Event::Key {
					key,
					physical_key: None,
					pressed,
					repeat: false,
					modifiers: egui::Modifiers::NONE,
				}],
			);
		}
	}

	fn video_controls_focus(ctx: &egui::Context, messaging: &mut MessagingUi, label: &str) {
		for _ in 0..32 {
			video_controls_key(ctx, messaging, egui::Key::Tab);
			let text = video_controls_frame(ctx, messaging, 320.0, vec![]);
			if let Some(response) = ctx
				.memory(|memory| memory.focused())
				.and_then(|id| ctx.read_response(id))
			{
				assert!(
					!text.iter().any(|(text, rect)| text == "H.265"
						&& messaging.video_capabilities.is_some_and(
							|caps| !caps.available(model::voice_settings::VideoCodec::H265)
						) && response.rect.contains(rect.center())),
					"Unsupported codec must never receive keyboard focus"
				);
				if text
					.iter()
					.any(|(text, rect)| text == label && response.rect.contains(rect.center()))
				{
					return;
				}
			}
		}
		panic!("Video control not reachable by keyboard: {label}");
	}

	#[test]
	fn camera_denoising_controls_explain_and_update_the_requested_mode() {
		use model::voice_settings::{CameraDenoising, CameraDenoisingAvailability};
		let ctx = egui::Context::default();
		let mut messaging = MessagingUi {
			camera_denoising_availability: CameraDenoisingAvailability::Available,
			..Default::default()
		};
		assert_eq!(
			messaging.video_settings.camera_denoising,
			CameraDenoising::Off
		);
		let controls = video_controls_frame(&ctx, &mut messaging, 320.0, vec![]);
		assert_eq!(
			controls
				.iter()
				.filter(|(text, _)| text == "Camera denoising")
				.count(),
			1
		);
		assert!(!controls.iter().any(|(text, _)| text == "ATADenoise"));
		assert!(
			controls
				.iter()
				.any(|(text, _)| text.contains("reduce camera noise"))
		);
		for mode in [CameraDenoising::On, CameraDenoising::Off] {
			video_controls_click(&ctx, &mut messaging, 320.0, "Camera denoising");
			assert_eq!(messaging.video_settings.camera_denoising, mode);
		}
		for (mode, key) in [
			(CameraDenoising::On, egui::Key::Space),
			(CameraDenoising::Off, egui::Key::Enter),
		] {
			video_controls_focus(&ctx, &mut messaging, "Camera denoising");
			video_controls_key(&ctx, &mut messaging, key);
			assert_eq!(messaging.video_settings.camera_denoising, mode);
		}
	}

	#[test]
	fn camera_denoising_is_disabled_without_a_supported_gpu_or_resolution() {
		use model::voice_settings::{
			CameraDenoising, CameraDenoisingAvailability, VideoResolution,
		};
		let ctx = egui::Context::default();
		let mut messaging = MessagingUi::default();
		for (availability, explanation) in [
			(
				CameraDenoisingAvailability::Checking,
				"Checking GPU camera denoising",
			),
			(
				CameraDenoisingAvailability::Unavailable,
				"GPU camera denoising is unavailable",
			),
		] {
			messaging.camera_denoising_availability = availability;
			let text = video_controls_frame(&ctx, &mut messaging, 320.0, vec![]);
			assert!(text.iter().any(|(label, _)| label.contains(explanation)));
			video_controls_click(&ctx, &mut messaging, 320.0, "Camera denoising");
			assert_eq!(
				messaging.video_settings.camera_denoising,
				CameraDenoising::Off
			);
			let position = text
				.iter()
				.find(|(label, _)| label == "Camera denoising")
				.unwrap()
				.1
				.center();
			for _ in 0..32 {
				video_controls_key(&ctx, &mut messaging, egui::Key::Tab);
				if let Some(response) = ctx
					.memory(|memory| memory.focused())
					.and_then(|id| ctx.read_response(id))
				{
					assert!(
						!response.rect.contains(position),
						"unavailable filter received keyboard focus"
					);
				}
			}
		}
		messaging.camera_denoising_availability = CameraDenoisingAvailability::Available;
		messaging.video_settings.camera_resolution = VideoResolution::P1440;
		video_controls_click(&ctx, &mut messaging, 320.0, "Camera denoising");
		assert_eq!(
			messaging.video_settings.camera_denoising,
			CameraDenoising::Off
		);
		messaging.video_settings.camera_resolution = VideoResolution::P480;
		video_controls_click(&ctx, &mut messaging, 320.0, "Camera denoising");
		assert_eq!(
			messaging.video_settings.camera_denoising,
			CameraDenoising::On
		);
		messaging.camera_denoising_availability = CameraDenoisingAvailability::Unavailable;
		video_controls_click(&ctx, &mut messaging, 320.0, "Camera denoising");
		assert_eq!(
			messaging.video_settings.camera_denoising,
			CameraDenoising::On
		);
	}

	#[test]
	fn camera_denoising_runtime_status_reports_fallback_and_startup() {
		use model::voice_settings::CameraDenoisingStatus;
		let ctx = egui::Context::default();
		let mut messaging = MessagingUi::default();
		for status in [
			CameraDenoisingStatus::Starting,
			CameraDenoisingStatus::Off,
			CameraDenoisingStatus::Active,
			CameraDenoisingStatus::Unavailable,
			CameraDenoisingStatus::ResolutionUnsupported,
			CameraDenoisingStatus::TooSlow,
		] {
			messaging.preview_camera_denoising_status = Some(status);
			let expected = crate::i18n::translate(camera_denoising_status_key(status));
			assert!(
				video_controls_frame(&ctx, &mut messaging, 320.0, vec![])
					.iter()
					.any(|(text, _)| text == &expected)
			);
		}
	}

	#[test]
	fn camera_resolution_controls_are_selectable_through_8k() {
		use model::voice_settings::VideoResolution;
		let ctx = egui::Context::default();
		let mut messaging = MessagingUi::default();
		for resolution in VideoResolution::ALL {
			video_controls_click(&ctx, &mut messaging, 320.0, resolution.label());
			assert_eq!(messaging.video_settings.camera_resolution, resolution);
		}
	}

	#[test]
	fn camera_frame_rate_controls_are_selectable_through_60_fps() {
		use model::voice_settings::VideoFrameRate;
		let ctx = egui::Context::default();
		let mut messaging = MessagingUi::default();
		for rate in VideoFrameRate::ALL {
			video_controls_click(&ctx, &mut messaging, 320.0, rate.label());
			assert_eq!(messaging.video_settings.camera_frame_rate, rate);
		}
		let ctx = egui::Context::default();
		let mut messaging = MessagingUi::default();
		video_controls_focus(&ctx, &mut messaging, "30 fps");
		video_controls_key(&ctx, &mut messaging, egui::Key::Enter);
		assert_eq!(
			messaging.video_settings.camera_frame_rate,
			VideoFrameRate::Fps30
		);
		video_controls_key(&ctx, &mut messaging, egui::Key::Tab);
		video_controls_key(&ctx, &mut messaging, egui::Key::Enter);
		assert_eq!(
			messaging.video_settings.camera_frame_rate,
			VideoFrameRate::Fps60
		);
	}

	fn expand_advanced_video(ctx: &egui::Context, messaging: &mut MessagingUi, width: f32) {
		let prev = ctx.global_style().animation_time;
		ctx.global_style_mut(|style| style.animation_time = 0.0);
		video_controls_click(ctx, messaging, width, "Advanced Video Encoding");
		video_controls_frame(ctx, messaging, width, vec![]);
		ctx.global_style_mut(|style| style.animation_time = prev);
	}

	#[test]
	fn video_hardware_negative_results_disable_codecs_but_preserve_saved_selection() {
		use model::voice_settings::{VideoCodec, VideoSettings};
		let ctx = egui::Context::default();
		let mut messaging = MessagingUi {
			video_settings: VideoSettings {
				codec: VideoCodec::H265,
				..Default::default()
			},
			video_capabilities: Some(no_video_hardware()),
			..Default::default()
		};
		expand_advanced_video(&ctx, &mut messaging, 500.0);
		let text = video_controls_frame(&ctx, &mut messaging, 500.0, vec![]);
		assert_eq!(messaging.video_settings.codec, VideoCodec::H265);
		assert!(text.iter().any(|(label, _)| label
			== &crate::i18n::translate("voice-video-hardware-selection-unavailable")));
		assert!(
			text.iter()
				.any(|(label, _)| label.contains("Software fallback"))
		);
		video_controls_click(&ctx, &mut messaging, 500.0, "AV1");
		assert_eq!(messaging.video_settings.codec, VideoCodec::H265);
		video_controls_click(&ctx, &mut messaging, 500.0, "H.264");
		assert_eq!(messaging.video_settings.codec, VideoCodec::H265);
		video_controls_click(&ctx, &mut messaging, 500.0, "H.265");
		assert_eq!(messaging.video_settings.codec, VideoCodec::H265);
		video_controls_click(&ctx, &mut messaging, 500.0, "AV1");
		assert_eq!(messaging.video_settings.codec, VideoCodec::H265);
	}

	#[test]
	fn unsupported_saved_codec_can_restore_h264_without_resetting_other_settings() {
		use model::voice_settings::{
			EncoderPreset, ProbeResult, VideoBandwidth, VideoCodec, VideoFrameRate,
			VideoResolution, VideoSettings,
		};
		for codec in [VideoCodec::H265, VideoCodec::Av1] {
			for (result, loading) in [
				(None, false),
				(None, true),
				(Some(ProbeResult::Unavailable), false),
				(Some(ProbeResult::Failed), false),
				(Some(ProbeResult::TimedOut), false),
				(Some(ProbeResult::Available), true),
			] {
				for keyboard in [false, true] {
					let ctx = egui::Context::default();
					let saved = VideoSettings {
						codec,
						quality: EncoderPreset::AmfQuality,
						bandwidth: VideoBandwidth::High,
						camera_resolution: VideoResolution::P1080,
						camera_frame_rate: VideoFrameRate::Fps60,
						..Default::default()
					};
					let mut messaging = MessagingUi {
						video_settings: saved,
						video_capabilities_loading: loading,
						video_capabilities: result.map(|result| {
							let mut caps = no_video_hardware();
							caps.support = [[result; 4]; 3];
							caps
						}),
						..Default::default()
					};
					expand_advanced_video(&ctx, &mut messaging, 320.0);
					let label = "Restore H.264 default";
					let labels = video_controls_frame(&ctx, &mut messaging, 320.0, vec![]);
					assert!(labels.iter().any(|(text, _)| text == label));
					assert_eq!(messaging.video_settings, saved, "Recovery must be explicit");
					if keyboard {
						video_controls_focus(&ctx, &mut messaging, label);
						video_controls_key(&ctx, &mut messaging, egui::Key::Enter);
					} else {
						video_controls_click(&ctx, &mut messaging, 320.0, label);
					}
					assert_eq!(
						messaging.video_settings,
						VideoSettings {
							codec: VideoCodec::H264,
							quality: EncoderPreset::Automatic,
							..saved
						}
					);
					let labels = video_controls_frame(&ctx, &mut messaging, 320.0, vec![]);
					assert!(!labels.iter().any(|(text, _)| text == label));
					assert!(!messaging.camera_test_requested && !messaging.voice_refresh_devices);
				}
			}
		}
	}

	#[test]
	fn missing_amf_runtime_is_explained_without_enabling_untested_codecs() {
		use model::voice_settings::{HardwareBackend, ProbeResult, VideoCodec, VideoSettings};
		let ctx = egui::Context::default();
		let mut caps = no_video_hardware();
		for codec in [VideoCodec::H265, VideoCodec::Av1] {
			caps.support[codec.index()][HardwareBackend::Amf.index()] =
				ProbeResult::RuntimeUnavailable;
		}
		let mut messaging = MessagingUi {
			video_settings: VideoSettings::default(),
			video_capabilities: Some(caps),
			..Default::default()
		};
		expand_advanced_video(&ctx, &mut messaging, 320.0);
		let text = video_controls_frame(&ctx, &mut messaging, 320.0, vec![]);
		assert!(
			text.iter()
				.any(|(label, _)| label.contains("AMD AMF could not load"))
		);
		for (label, codec) in [("H.265", VideoCodec::H265), ("AV1", VideoCodec::Av1)] {
			video_controls_click(&ctx, &mut messaging, 320.0, label);
			assert_ne!(messaging.video_settings.codec, codec);
		}
	}

	#[test]
	fn video_hardware_only_positive_completed_checks_enable_codec_selection() {
		use model::voice_settings::{ProbeResult, VideoCodec, VideoSettings};
		for result in [
			ProbeResult::Available,
			ProbeResult::Pending,
			ProbeResult::Failed,
			ProbeResult::TimedOut,
		] {
			let ctx = egui::Context::default();
			let mut caps = no_video_hardware();
			caps.support[VideoCodec::H265.index()][0] = result;
			caps.support[VideoCodec::Av1.index()][0] = result;
			let mut messaging = MessagingUi {
				video_settings: VideoSettings {
					codec: VideoCodec::H264,
					..Default::default()
				},
				video_capabilities: Some(caps),
				..Default::default()
			};
			expand_advanced_video(&ctx, &mut messaging, 500.0);
			let text = video_controls_frame(&ctx, &mut messaging, 500.0, vec![]);
			assert!(text.iter().any(|(label, _)| label.contains(
				if result == ProbeResult::Available {
					"NVIDIA NVENC"
				} else {
					"Unknown"
				}
			)));
			video_controls_click(&ctx, &mut messaging, 500.0, "H.265");
			assert_eq!(
				messaging.video_settings.codec,
				if result == ProbeResult::Available {
					VideoCodec::H265
				} else {
					VideoCodec::H264
				},
				"{result:?}"
			);
			video_controls_click(&ctx, &mut messaging, 500.0, "AV1");
			assert_eq!(
				messaging.video_settings.codec,
				if result == ProbeResult::Available {
					VideoCodec::Av1
				} else {
					VideoCodec::H264
				},
				"{result:?}"
			);
		}
		for (loading, refresh) in [(true, false), (false, true)] {
			let ctx = egui::Context::default();
			let mut messaging = MessagingUi {
				video_settings: VideoSettings {
					codec: VideoCodec::H264,
					..Default::default()
				},
				video_capabilities: Some(no_video_hardware()),
				video_capabilities_loading: loading,
				video_capabilities_refresh: refresh,
				..Default::default()
			};
			expand_advanced_video(&ctx, &mut messaging, 500.0);
			video_controls_click(&ctx, &mut messaging, 500.0, "H.265");
			assert_eq!(messaging.video_settings.codec, VideoCodec::H264);
			video_controls_click(&ctx, &mut messaging, 500.0, "AV1");
			assert_eq!(messaging.video_settings.codec, VideoCodec::H264);
		}
	}

	#[test]
	fn video_hardware_scan_starts_by_default_and_recheck_waits_for_completion() {
		let ctx = egui::Context::default();
		let mut messaging = MessagingUi::default();
		expand_advanced_video(&ctx, &mut messaging, 500.0);
		let text = video_controls_frame(&ctx, &mut messaging, 500.0, vec![]);
		assert!(messaging.video_capabilities_refresh);
		assert!(
			text.iter()
				.any(|(label, _)| label == "Driver-reported hardware support")
		);

		let text = video_controls_frame(&ctx, &mut messaging, 500.0, vec![]);
		assert!(messaging.video_capabilities_refresh);
		assert!(messaging.video_encoder_tests_request.is_none());
		assert!(text.iter().any(|(label, _)| label == "Checking…"));
		assert!(text.iter().any(|(label, _)| label == "Camera: Not tested"));
		messaging.video_capabilities_refresh = false;
		messaging.video_capabilities_loading = true;
		video_controls_click(&ctx, &mut messaging, 500.0, "Test encoder");
		assert!(messaging.video_encoder_tests_request.is_none());
		video_controls_click(&ctx, &mut messaging, 500.0, "Recheck");
		assert!(!messaging.video_capabilities_refresh);
		messaging.video_capabilities_loading = false;
		messaging.video_capabilities = Some(no_video_hardware());
		video_controls_click(&ctx, &mut messaging, 500.0, "Recheck");
		assert!(messaging.video_capabilities_refresh);
	}

	#[test]
	fn video_encoder_test_is_explicit_and_keeps_requested_codec_when_selection_changes() {
		use model::voice_settings::{DriverCapabilities, ProbeResult, VideoCodec};
		let ctx = egui::Context::default();
		let mut messaging = MessagingUi {
			video_capabilities: Some(DriverCapabilities {
				support: [[ProbeResult::Available; 4]; 3],
				ten_bit: [[ProbeResult::Pending; 4]; 3],
				quality_presets: Default::default(),
			}),
			..Default::default()
		};

		messaging.video_settings.codec = VideoCodec::H265;
		expand_advanced_video(&ctx, &mut messaging, 500.0);
		let text = video_controls_frame(&ctx, &mut messaging, 500.0, vec![]);
		assert!(messaging.video_encoder_tests_request.is_none());
		assert!(!messaging.video_capabilities_refresh);
		assert!(
			text.iter()
				.any(|(label, _)| label == "Screen sharing: Not tested")
		);
		video_controls_click(&ctx, &mut messaging, 500.0, "Test encoder");
		assert_eq!(
			messaging.video_encoder_tests_request,
			Some(VideoCodec::H265)
		);
		video_controls_click(&ctx, &mut messaging, 500.0, "AV1");
		assert_eq!(messaging.video_settings.codec, VideoCodec::Av1);
		assert_eq!(
			messaging.video_encoder_tests_request,
			Some(VideoCodec::H265)
		);
		let text = video_controls_frame(&ctx, &mut messaging, 500.0, vec![]);
		assert!(text.iter().any(|(label, _)| label == "Testing H.265…"));
		assert!(text.iter().any(|(label, _)| label == "Encoder test: AV1"));
		assert!(text.iter().any(|(label, _)| label == "Camera: Not tested"));
		video_controls_click(&ctx, &mut messaging, 500.0, "Recheck");
		assert!(!messaging.video_capabilities_refresh);
		video_controls_click(&ctx, &mut messaging, 500.0, "Test encoder");
		assert_eq!(
			messaging.video_encoder_tests_request,
			Some(VideoCodec::H265)
		);
		messaging.video_encoder_tests_request = None;
		messaging.video_encoder_tests_loading = true;
		messaging.video_encoder_tests_codec = Some(VideoCodec::H265);
		video_controls_click(&ctx, &mut messaging, 500.0, "Recheck");
		assert!(!messaging.video_capabilities_refresh);
		video_controls_click(&ctx, &mut messaging, 500.0, "Test encoder");
		assert!(messaging.video_encoder_tests_request.is_none());
		messaging.video_settings.codec = VideoCodec::H265;
		let text = video_controls_frame(&ctx, &mut messaging, 500.0, vec![]);
		assert!(text.iter().any(|(label, _)| label == "Camera: Testing…"));
	}

	#[test]
	fn video_encoder_test_reports_are_per_codec_and_do_not_override_driver_support() {
		use model::voice_settings::{
			DriverCapabilities, HardwareBackend, HardwareSupport, ProbeResult, VideoCapabilities,
			VideoCodec,
		};
		let ctx = egui::Context::default();
		let mut driver = no_video_hardware();
		driver.set(
			HardwareBackend::Nvenc,
			VideoCodec::H265,
			ProbeResult::Available,
		);
		driver.set(
			HardwareBackend::Amf,
			VideoCodec::Av1,
			ProbeResult::Available,
		);
		let mut tests = VideoCapabilities::default();
		tests.support[VideoCodec::H265.index()] = [HardwareSupport {
			camera: ProbeResult::Unavailable,
			screen: ProbeResult::Unavailable,
		}; 4];
		tests.set(
			HardwareBackend::Amf,
			VideoCodec::Av1,
			HardwareSupport {
				camera: ProbeResult::Available,
				screen: ProbeResult::TimedOut,
			},
		);
		let mut messaging = MessagingUi {
			video_capabilities: Some(driver),
			video_encoder_tests: Some(tests),
			video_encoder_tests_codec: Some(VideoCodec::Av1),
			..Default::default()
		};

		expand_advanced_video(&ctx, &mut messaging, 500.0);
		video_controls_click(&ctx, &mut messaging, 500.0, "H.265");
		assert_eq!(messaging.video_settings.codec, VideoCodec::H265);
		let text = video_controls_frame(&ctx, &mut messaging, 500.0, vec![]);
		assert!(text.iter().any(|(label, _)| label == "H.265: NVIDIA NVENC"));
		assert!(
			text.iter()
				.any(|(label, _)| label == "Camera: No hardware encoder passed this test")
		);
		video_controls_click(&ctx, &mut messaging, 500.0, "AV1");
		assert_eq!(messaging.video_settings.codec, VideoCodec::Av1);
		let text = video_controls_frame(&ctx, &mut messaging, 500.0, vec![]);
		assert!(text.iter().any(|(label, _)| label == "Camera: AMD AMF"));
		assert!(
			text.iter()
				.any(|(label, _)| label == "Screen sharing: Timed out. Try again.")
		);
		assert_eq!(messaging.video_capabilities, Some(driver));
		assert_eq!(messaging.video_encoder_tests, Some(tests));
		// A successful synthetic test must not turn a negative driver report positive.
		messaging.video_settings.codec = VideoCodec::H264;
		messaging.video_capabilities = Some(DriverCapabilities {
			support: [[ProbeResult::Unavailable; 4]; 3],
			ten_bit: [[ProbeResult::Pending; 4]; 3],
			quality_presets: Default::default(),
		});
		video_controls_click(&ctx, &mut messaging, 500.0, "AV1");
		assert_eq!(messaging.video_settings.codec, VideoCodec::H264);
	}

	#[test]
	fn video_hardware_keyboard_skips_disabled_codecs_and_reaches_query_and_test_actions() {
		use model::voice_settings::{ProbeResult, VideoCodec, VideoSettings};
		for test_encoder in [false, true] {
			let ctx = egui::Context::default();
			let mut caps = no_video_hardware();
			caps.support[VideoCodec::H264.index()][0] = ProbeResult::Available;
			caps.support[VideoCodec::Av1.index()][0] = ProbeResult::Available;
			let mut messaging = MessagingUi {
				video_settings: VideoSettings {
					codec: VideoCodec::H264,
					..Default::default()
				},
				video_capabilities: Some(caps),
				..Default::default()
			};
			expand_advanced_video(&ctx, &mut messaging, 500.0);
			// Traverse actual focused responses; mouse clicks need not retain
			// keyboard focus in this egui revision. H.265 must always be skipped.
			video_controls_focus(&ctx, &mut messaging, "AV1");
			video_controls_key(&ctx, &mut messaging, egui::Key::Enter);
			assert_eq!(messaging.video_settings.codec, VideoCodec::Av1);
			assert!(!messaging.video_capabilities_refresh);
			assert!(messaging.video_encoder_tests_request.is_none());
			// Recheck and Test encoder are independently reachable before starting
			// either operation. Starting an operation disables both and releases focus.
			video_controls_focus(
				&ctx,
				&mut messaging,
				if test_encoder {
					"Test encoder"
				} else {
					"Recheck"
				},
			);
			video_controls_key(&ctx, &mut messaging, egui::Key::Enter);
			if test_encoder {
				assert_eq!(messaging.video_encoder_tests_request, Some(VideoCodec::Av1));
				assert!(!messaging.video_capabilities_refresh);
			} else {
				assert!(messaging.video_capabilities_refresh);
				assert!(messaging.video_encoder_tests_request.is_none());
			}
		}
	}

	#[test]
	fn video_hardware_support_wraps_and_recheck_remains_reachable_at_large_scale() {
		use model::voice_settings::{DriverCapabilities, ProbeResult};
		for scale in [1.0, 1.5] {
			for width in [220.0, 320.0, 600.0] {
				let ctx = egui::Context::default();
				ctx.set_pixels_per_point(scale);
				// A zoom change scales the previous viewport on its first pass. Apply it
				// before supplying the actual test viewport, as a native host does.
				ctx.run_ui(Default::default(), |_| {})
					.drop_without_applying_deltas();
				let mut messaging = MessagingUi {
					video_capabilities: Some(DriverCapabilities {
						support: [[ProbeResult::Available; 4]; 3],
						ten_bit: [[ProbeResult::Pending; 4]; 3],
						quality_presets: Default::default(),
					}),
					..Default::default()
				};

				expand_advanced_video(&ctx, &mut messaging, width);
				let text = video_controls_frame(&ctx, &mut messaging, width, vec![]);
				for (label, rect) in &text {
					assert!(
						rect.left() >= -0.1 && rect.right() <= width + 0.1,
						"scale={scale} width={width} label={label:?} rect={rect:?}"
					);
				}
				assert!(
					text.iter()
						.any(|(label, _)| label.contains("Apple VideoToolbox"))
				);
				video_controls_click(&ctx, &mut messaging, width, "Recheck");
				assert!(
					messaging.video_capabilities_refresh,
					"scale={scale} width={width}"
				);
			}
		}
	}

	#[test]
	fn ffmpeg_settings_select_codecs_without_a_backend_switch() {
		use model::voice_settings::VideoCodec;
		let ctx = egui::Context::default();
		let mut caps = no_video_hardware();
		caps.support = [[model::voice_settings::ProbeResult::Available; 4]; 3];
		let mut messaging = MessagingUi {
			video_capabilities: Some(caps),
			..Default::default()
		};
		expand_advanced_video(&ctx, &mut messaging, 500.0);
		for (label, codec) in [
			("H.265", VideoCodec::H265),
			("AV1", VideoCodec::Av1),
			("H.264", VideoCodec::H264),
		] {
			video_controls_click(&ctx, &mut messaging, 500.0, label);
			assert_eq!(messaging.video_settings.codec, codec);
			let labels = video_controls_frame(&ctx, &mut messaging, 500.0, vec![]);
			assert!(
				!labels
					.iter()
					.any(|(label, _)| label.contains("Experimental")
						|| label == "Stable"
						|| label == "Video backend")
			);
		}
		assert!(!messaging.voice_refresh_devices && !messaging.camera_test_requested);
	}

	#[test]
	fn bandwidth_choices_and_quality_menu_use_confirmed_codec_specific_presets() {
		use model::voice_settings::{
			EncoderPreset, EncoderPresets, HardwareBackend, ProbeResult, VideoBandwidth, VideoCodec,
		};
		let ctx = egui::Context::default();
		let mut caps = no_video_hardware();
		caps.set(
			HardwareBackend::Amf,
			VideoCodec::H265,
			ProbeResult::Available,
		);
		caps.quality_presets[VideoCodec::H265.index()][HardwareBackend::Amf.index()] =
			Some(EncoderPresets::from_bits(
				(1 << EncoderPreset::AmfSpeed as u32) | (1 << EncoderPreset::AmfQuality as u32),
			));
		let mut messaging = MessagingUi {
			video_capabilities: Some(caps),
			..Default::default()
		};
		expand_advanced_video(&ctx, &mut messaging, 500.0);
		video_controls_click(&ctx, &mut messaging, 500.0, "H.265");
		for (profile, label) in [
			(VideoBandwidth::Low, "Low"),
			(VideoBandwidth::Medium, "Medium (Recommended)"),
			(VideoBandwidth::High, "High"),
		] {
			video_controls_click(&ctx, &mut messaging, 500.0, label);
			assert_eq!(messaging.video_settings.bandwidth, profile);
		}
		video_controls_click(&ctx, &mut messaging, 500.0, "Automatic");
		let labels = video_controls_frame(&ctx, &mut messaging, 500.0, vec![]);
		assert!(labels.iter().any(|(label, _)| label == "Speed"));
		assert!(labels.iter().any(|(label, _)| label == "Quality"));
		for unavailable in ["Balanced", "High quality", "P5", "Very slow"] {
			assert!(!labels.iter().any(|(label, _)| label == unavailable));
		}
		video_controls_click(&ctx, &mut messaging, 500.0, "Quality");
		assert_eq!(messaging.video_settings.quality, EncoderPreset::AmfQuality);
		video_controls_click(&ctx, &mut messaging, 500.0, "Test encoder");
		assert_eq!(
			messaging.video_encoder_tests_preset,
			Some(EncoderPreset::AmfQuality)
		);
		messaging.video_encoder_tests_request = None;
		// An incomplete query preserves the saved choice, but exposes no new
		// unsupported choices. A complete negative resets only the preset.
		messaging
			.video_capabilities
			.as_mut()
			.unwrap()
			.quality_presets[VideoCodec::H265.index()][HardwareBackend::Amf.index()] = None;
		video_controls_frame(&ctx, &mut messaging, 500.0, vec![]);
		assert_eq!(messaging.video_settings.quality, EncoderPreset::AmfQuality);
		messaging
			.video_capabilities
			.as_mut()
			.unwrap()
			.quality_presets[VideoCodec::H265.index()][HardwareBackend::Amf.index()] =
			Some(EncoderPresets::default());
		video_controls_frame(&ctx, &mut messaging, 500.0, vec![]);
		assert_eq!(messaging.video_settings.quality, EncoderPreset::Automatic);
		assert_eq!(messaging.video_settings.bandwidth, VideoBandwidth::High);
	}

	#[test]
	fn collapsing_advanced_encoding_keeps_camera_controls_and_settings() {
		let ctx = egui::Context::default();
		ctx.global_style_mut(|style| style.animation_time = 0.0);
		let mut messaging = MessagingUi::default();
		video_controls_frame(&ctx, &mut messaging, 500.0, vec![]);
		assert!(!messaging.video_encoding_advanced_visible);
		expand_advanced_video(&ctx, &mut messaging, 500.0);
		assert!(messaging.video_encoding_advanced_visible);
		video_controls_click(&ctx, &mut messaging, 500.0, "Advanced Video Encoding");
		let labels = video_controls_frame(&ctx, &mut messaging, 500.0, vec![]);
		assert!(!messaging.video_encoding_advanced_visible);
		assert!(
			!labels
				.iter()
				.any(|(label, _)| label == "Medium (Recommended)")
		);
		video_controls_click(&ctx, &mut messaging, 500.0, "60 fps");
		assert_eq!(
			messaging.video_settings.camera_frame_rate,
			model::voice_settings::VideoFrameRate::Fps60
		);
	}

	#[test]
	fn held_push_to_mute_shows_a_slashed_microphone_without_toggling() {
		use crate::icons::Icon;
		assert_eq!(
			MessagingUi::mute_toggle_icon(false, false, false),
			Icon::Microphone
		);
		assert_eq!(
			MessagingUi::mute_toggle_icon(false, false, true),
			Icon::MicrophoneSlash
		);
		assert_eq!(
			MessagingUi::mute_toggle_icon(false, true, false),
			Icon::MicrophoneSlash
		);
		assert_eq!(
			MessagingUi::mute_toggle_icon(false, true, true),
			Icon::MicrophoneSlash
		);
		assert_eq!(
			MessagingUi::mute_toggle_icon(true, false, true),
			Icon::Headphones
		);
		assert_eq!(
			MessagingUi::mute_toggle_icon(true, true, false),
			Icon::HeadphonesSlash
		);
	}

	#[test]
	fn watch_join_mutes_only_the_new_call_and_never_rejoins_an_ended_call() {
		let mut state = test_support::call_demo_state();
		state.demo = false;
		state.gateway_connected = true;
		state.voice.active = None;
		let mut view = MessagingUi {
			voice_available: true,
			voice_muted: false,
			..Default::default()
		};
		let mut commands = vec![];
		assert!(view.join_stream_muted(&mut state, Id(25), Id(3), &mut commands));
		assert!(matches!(
			&commands[..],
			[Command::Voice(client_core::voice::Command::Join {
				channel: Id(25),
				mute: true,
				..
			})]
		));
		assert!(view.voice_muted && !view.saved_voice_muted());
		commands.clear();
		assert!(state.leave_call().is_some());
		view.retire_watch_mute(&state);
		view.apply_stream_preview_watch(&mut state, &mut commands);
		assert!(!view.voice_muted && view.watch_after_join.is_none() && commands.is_empty());
	}

	#[test]
	fn watch_mute_survives_media_rejoin_but_not_a_new_call_in_the_same_channel() {
		use client_core::voice::Command as Voice;

		let mut state = test_support::call_demo_state();
		state.demo = false;
		state.gateway_connected = true;
		assert!(state.leave_call().is_some());
		let mut view = MessagingUi {
			voice_muted: false,
			..Default::default()
		};
		let mut commands = Vec::new();
		assert!(view.join_stream_muted(&mut state, Id(22), Id(2), &mut commands));
		let first = state.voice.active.as_ref().unwrap().request;
		state.reconnect_call(first, 1, "synthetic media drop");
		let Some(Command::Voice(Voice::Join {
			request,
			mute: true,
			..
		})) = state.rejoin_call()
		else {
			panic!("recovery must rejoin muted");
		};
		assert_ne!(request, first);
		view.retire_watch_mute(&state);
		commands.clear();
		view.apply_stream_preview_watch(&mut state, &mut commands);
		assert!(view.watch_after_join.is_none() && commands.is_empty());
		assert!(view.voice_muted && !view.saved_voice_muted());
		assert_eq!(view.toggle_voice(true), (true, true));
		assert_eq!(view.toggle_voice(true), (true, false));
		let (mute, deaf) = view.toggle_voice(false);
		assert!(
			matches!(state.set_call_mute(mute, deaf), Some(Command::Voice(Voice::SetMute { request: current, mute: false, deaf: false, .. })) if current == request)
		);
		assert!(view.watch_mute_restore.is_none());

		// A leave followed by another join can occur between UI frames.
		assert!(state.leave_call().is_some());
		assert!(view.join_stream_muted(&mut state, Id(22), Id(2), &mut commands));
		assert!(state.leave_call().is_some());
		assert!(state.start_call(Id(22), false).is_some());
		view.retire_watch_mute(&state);
		assert!(!view.voice_muted && view.watch_mute_restore.is_none());
	}
	#[test]
	fn explicit_join_audio_waits_for_call_switch_and_survives_teardown() {
		let mut state = test_support::call_demo_state();
		state.demo = false;
		state.gateway_connected = true;
		let mut view = MessagingUi {
			voice_available: true,
			..Default::default()
		};
		let before = (view.voice_muted, view.voice_deafened);
		let mut commands = Vec::new();
		view.request_call_with_audio(&mut state, Id(25), false, true, true, &mut commands)
			.unwrap();
		assert_eq!((view.voice_muted, view.voice_deafened), before);
		assert!(commands.is_empty());
		let origin = view.voice_switch.as_ref().unwrap().from;
		assert!(state.leave_call().is_some());
		view.voice_switch.as_mut().unwrap().confirmed_at = Some(std::time::Instant::now());
		state.apply_voice(client_core::voice::Event::Departed {
			channel: origin.0,
			request: origin.1,
		});
		let ctx = egui::Context::default();
		view.show_call_switch(&ctx, &mut state, &mut commands);
		assert!(commands.is_empty());
		assert_eq!((view.voice_muted, view.voice_deafened), before);
		view.voice_switch_ready = true;
		view.show_call_switch(&ctx, &mut state, &mut commands);
		assert!(matches!(
			&commands[..],
			[Command::Voice(client_core::voice::Command::Join {
				channel: Id(25),
				mute: true,
				deaf: true,
				..
			})]
		));
		assert_eq!((view.voice_muted, view.voice_deafened), (true, true));
		commands.clear();
		assert!(
			view.request_call_with_audio(
				&mut state,
				Id(999999),
				false,
				false,
				false,
				&mut commands
			)
			.is_err()
		);
		assert_eq!((view.voice_muted, view.voice_deafened), (true, true));
		assert!(commands.is_empty());
	}

	#[test]
	fn frameless_avatars_stay_close_and_inside_short_or_narrow_stages() {
		// Two DM avatars: Discord-tight spacing instead of wide plates.
		let (columns, size) = frameless_fit(2, egui::vec2(800.0, 300.0));
		assert_eq!(columns, 2);
		assert!(size.x - tile_avatar(size, true) <= FRAMELESS_MARGIN + 0.5);
		for (count, area) in [
			(2, egui::vec2(800.0, 60.0)),
			(6, egui::vec2(220.0, 200.0)),
			(9, egui::vec2(150.0, 120.0)),
		] {
			let (columns, size) = frameless_fit(count, area);
			let rows = count.div_ceil(columns) as f32;
			assert!(
				size.y * rows + TILE_GAP * (rows - 1.0) <= area.y + 0.5,
				"{count} {area:?}"
			);
			assert!(size.x * columns as f32 <= area.x + 0.5);
			let avatar = tile_avatar(size, true);
			assert!(avatar <= size.x && avatar <= size.y.max(12.0));
		}
	}
	#[test]
	fn stream_audio_issue_follows_only_the_current_watch_scope() {
		let mut view = MessagingUi::default();
		let scope = (5, Id(11), 10, Id(12));
		view.ensure_watched_stream_ui(scope).unwrap().audio_issue = true;
		assert!(view.stream_audio_issue(Some(scope)));
		assert!(!view.stream_audio_issue(Some((6, scope.1, scope.2, scope.3))));
		assert!(!view.stream_audio_issue(Some((scope.0, scope.1, scope.2, Id(15)))));
		assert!(!view.stream_audio_issue(None));
	}

	#[test]
	fn local_preview_starts_from_visible_tiles_and_stays_live_in_fullscreen() {
		let mut state = test_support::voice_demo_state();
		let call = state.voice.active.as_ref().unwrap();
		let (channel, request) = (call.channel, call.request);
		let entries = state.voice.roster.clone();
		let ctx = egui::Context::default();
		let mut view = MessagingUi::default();
		view.screen.context = Some((state.generation, channel, request));
		view.screen.phase = crate::screen::SharePhase::Live;
		assert!(!view.screen.preview_requested(&ctx));
		assert!(view.screen.preview.is_none());
		let input = || egui::RawInput {
			screen_rect: Some(egui::Rect::from_min_size(
				egui::Pos2::ZERO,
				egui::vec2(640.0, 480.0),
			)),
			..Default::default()
		};
		ctx.run_ui(input(), |ui| {
			view.participant_tiles(
				ui,
				&state,
				channel,
				&entries,
				false,
				StreamInsets::default(),
			);
		})
		.drop_without_applying_deltas();
		assert!(view.screen.preview_requested(&ctx));
		for _ in 0..2 {
			ctx.run_ui(input(), |_| {}).drop_without_applying_deltas();
		}
		assert!(!view.screen.preview_requested(&ctx));
		view.screen.preview = Some(ctx.load_texture(
			"fullscreen-preview-test",
			egui::ColorImage::filled([16, 9], egui::Color32::BLACK),
			Default::default(),
		));
		view.voice_fullscreen = Some(Fullscreen {
			scope: (state.generation, channel, request),
			target: StageFocus::LocalScreen,
			ctx: ctx.clone(),
			previous: false,
			entered: false,
			trigger: egui::Id::unique("fullscreen-preview-test"),
		});
		// Native areas perform an initial sizing pass before they are visible.
		for _ in 0..2 {
			ctx.run_ui(input(), |ui| {
				assert!(view.show_fullscreen_voice(ui.ctx(), &mut state));
			})
			.drop_without_applying_deltas();
		}
		assert!(view.screen.preview_requested(&ctx));
		for _ in 0..2 {
			ctx.run_ui(input(), |ui| {
				view.screen_tile(
					ui,
					&state,
					egui::Rect::from_min_size(egui::pos2(2000.0, 2000.0), egui::vec2(320.0, 180.0)),
					false,
				);
			})
			.drop_without_applying_deltas();
		}
		assert!(!view.screen.preview_requested(&ctx));
	}

	#[test]
	fn focused_call_strip_scrolls_to_participants_beyond_the_first_visible_row() {
		let mut state = test_support::voice_demo_state();
		let template = state.voice.roster[1].clone();
		let entries: Vec<_> = (1..=32)
			.map(|id| {
				let mut entry = template.clone();
				entry.participant.user = Id(id);
				entry.participant.streaming = false;
				if let Some(member) = &mut entry.member {
					member.user.id = Id(id);
					member.user.name = format!("Strip {id:02}");
				}
				entry
			})
			.collect();
		state.voice.roster.clone_from(&entries);
		let call = state.voice.active.as_mut().unwrap();
		call.participants = entries.iter().map(|entry| entry.participant).collect();
		let (channel, request) = (call.channel, call.request);
		let ctx = egui::Context::default();
		let mut view = MessagingUi {
			voice_focus: Some(StageFocus::LocalScreen),
			voice_focus_participants: true,
			..Default::default()
		};
		view.screen.context = Some((state.generation, channel, request));
		view.screen.phase = crate::screen::SharePhase::Live;
		view.screen.preview = Some(ctx.load_texture(
			"strip-test",
			egui::ColorImage::filled([1, 1], egui::Color32::BLACK),
			egui::TextureOptions::LINEAR,
		));
		let mut seen_last = false;
		for index in 0..40 {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(480.0, 400.0),
					)),
					time: Some(f64::from(index) / 60.0),
					events: if index == 2 {
						vec![
							egui::Event::PointerMoved(egui::pos2(240.0, 365.0)),
							egui::Event::MouseWheel {
								phase: egui::TouchPhase::Move,
								source: egui::MouseWheelSource::Unknown,
								unit: egui::MouseWheelUnit::Point,
								delta: egui::vec2(-10_000.0, 0.0),
								modifiers: egui::Modifiers::NONE,
							},
						]
					} else {
						vec![]
					},
					..Default::default()
				},
				|ui| {
					view.participant_tiles(
						ui,
						&state,
						channel,
						&entries,
						false,
						StreamInsets::default(),
					)
				},
			);
			fn last_avatar(shape: &egui::Shape, last: egui::TextureId) -> bool {
				match shape {
					egui::Shape::Mesh(mesh) => mesh.texture_id == last,
					egui::Shape::Rect(rect) => rect.fill_texture_id() == last,
					egui::Shape::Vec(shapes) => shapes.iter().any(|shape| last_avatar(shape, last)),
					_ => false,
				}
			}
			let visible = view.avatars.texture_id("preview-32").is_some_and(|last| {
				output
					.shapes
					.iter()
					.any(|shape| last_avatar(&shape.shape, last))
			});
			if index < 2 {
				assert!(!visible);
			}
			seen_last |= visible;
			output.drop_without_applying_deltas();
		}
		assert!(
			seen_last,
			"later participants were unreachable from the focused strip"
		);
		assert_eq!(view.voice_focus, Some(StageFocus::LocalScreen));
	}

	#[test]
	fn deafening_mutes_and_undeafening_restores_the_microphone() {
		let mut view = MessagingUi::default();
		assert_eq!(view.toggle_voice(true), (false, true));
		assert_eq!(
			view.notification_preview,
			Some(model::notification_preferences::Sound::Deafen)
		);
		assert_eq!(view.toggle_voice(true), (false, false));
		view.toggle_voice(false);
		assert_eq!(view.toggle_voice(true), (true, true));
		assert_eq!(view.toggle_voice(true), (true, false));
		view.toggle_voice(true);
		// The microphone button while deafened clears both, with Discord's undeafen cue.
		assert_eq!(view.toggle_voice(false), (false, false));
		assert_eq!(
			view.notification_preview,
			Some(model::notification_preferences::Sound::Undeafen)
		);
	}

	#[test]
	fn local_mutes_zero_one_speaker_and_keep_their_stored_volume() {
		let mut view = MessagingUi::default();
		view.set_voice_user_volume_overrides(&[(7, 150)]);
		assert!(!view.voice_user_locally_muted(Id(7)));
		view.set_voice_user_locally_muted(Id(7), true);
		assert_eq!(view.voice_user_mutes(), [7]);
		assert!(view.voice_user_volumes().contains(&(7, 0)));
		// Muting is device-local and never rewrites the volume chosen for that speaker.
		assert_eq!(view.voice_user_volume_overrides(), vec![(7, 150)]);
		view.set_voice_user_locally_muted(Id(9), true);
		assert!(view.voice_user_volumes().contains(&(9, 0)));
		view.set_voice_user_locally_muted(Id(7), false);
		assert!(view.voice_user_volumes().contains(&(7, 150)));
		assert_eq!(view.voice_user_mutes(), [9]);
		view.set_voice_user_mutes(&(0..200).collect::<Vec<u64>>());
		assert_eq!(view.voice_user_mutes().len(), MAX_USER_MUTES);
		assert!(!view.voice_user_mutes().contains(&0));
	}

	#[test]
	fn voice_moderation_checks_permissions_source_and_reconciles_demo_actions() {
		use model::{
			permissions as p,
			server_admin::{Action, Result as Outcome},
		};
		let mut state = test_support::voice_demo_state();
		let guild = Id(10);
		let metadata = state.permissions.guilds.get_mut(&guild).unwrap();
		metadata.owner = Some(Id(99));
		metadata
			.roles
			.as_mut()
			.unwrap()
			.iter_mut()
			.find(|role| role.id == guild)
			.unwrap()
			.bits = p::VIEW_CHANNEL | p::CONNECT | p::MUTE_MEMBERS | p::DEAFEN_MEMBERS | p::MOVE_MEMBERS;
		for id in [Id(25), Id(26)] {
			state.permissions.channels.insert(
				id,
				p::Channel {
					id,
					guild,
					overwrites: Some(vec![]),
				},
			);
		}
		state.permissions.clear_cache();
		assert!(state.can_moderate_voice(guild, Id(25), Id(2), VoiceChange::Move(Some(Id(26)))));
		assert!(!state.can_moderate_voice(guild, Id(25), Id(1), VoiceChange::Mute(true)));
		assert!(!state.can_moderate_voice(guild, Id(25), Id(2), VoiceChange::Move(Some(Id(25)))));
		assert!(!state.can_moderate_voice(guild, Id(25), Id(2), VoiceChange::Move(Some(Id(20)))));
		state
			.permissions
			.channels
			.get_mut(&Id(26))
			.unwrap()
			.overwrites = Some(vec![p::Overwrite {
			id: guild,
			kind: 0,
			allow: 0,
			deny: p::CONNECT,
		}]);
		state.permissions.clear_cache();
		assert!(!state.can_moderate_voice(guild, Id(25), Id(2), VoiceChange::Move(Some(Id(26)))));
		state
			.permissions
			.channels
			.get_mut(&Id(26))
			.unwrap()
			.overwrites = Some(vec![]);
		state.permissions.clear_cache();
		for change in [
			VoiceChange::Mute(true),
			VoiceChange::Mute(false),
			VoiceChange::Deafen(true),
			VoiceChange::Deafen(false),
			VoiceChange::Move(Some(Id(26))),
			VoiceChange::Move(None),
		] {
			let channel = state
				.voice
				.roster
				.iter()
				.find(|entry| entry.participant.user == Id(2))
				.unwrap()
				.channel;
			let action = Action::Voice {
				user: Id(2),
				channel,
				change,
			};
			let Command::ServerAdmin { request, .. } =
				state.request_server_admin(guild, action.clone()).unwrap()
			else {
				panic!()
			};
			assert!(
				state.request_server_admin(guild, action.clone()).is_none(),
				"one outstanding mutation"
			);
			assert!(state.server_admin_command_allowed(guild, request, &action));
			state.apply(client_core::Envelope {
				generation: state.generation,
				event: client_core::Event::ServerAdmin(client_core::server_admin::Event {
					guild,
					request,
					result: Ok(Outcome::VoiceUpdated(Id(2))),
				}),
			});
			assert!(!state.server_admin.pending);
			match change {
				VoiceChange::Mute(muted) => assert_eq!(
					state
						.voice
						.roster
						.iter()
						.find(|entry| entry.participant.user == Id(2))
						.unwrap()
						.participant
						.server_muted,
					muted
				),
				VoiceChange::Deafen(deafened) => assert_eq!(
					state
						.voice
						.roster
						.iter()
						.find(|entry| entry.participant.user == Id(2))
						.unwrap()
						.participant
						.server_deafened,
					deafened
				),
				VoiceChange::Move(to) => assert_eq!(
					state
						.voice
						.roster
						.iter()
						.find(|entry| entry.participant.user == Id(2))
						.map(|entry| entry.channel),
					to
				),
			}
		}
		assert!(
			!state.can_moderate_voice(guild, Id(26), Id(2), VoiceChange::Mute(true)),
			"departed source cannot be moderated"
		);
	}

	#[test]
	fn voice_moderation_menu_click_records_server_action() {
		for (label, change) in [
			("Server mute", VoiceChange::Mute(true)),
			("Disconnect", VoiceChange::Move(None)),
		] {
			let mut state = test_support::voice_demo_state();
			state.permissions.guilds.get_mut(&Id(10)).unwrap().owner =
				Some(state.user.as_ref().unwrap().id);
			state.permissions.clear_cache();
			let entry = state
				.voice
				.roster
				.iter()
				.find(|entry| entry.participant.user == Id(2))
				.unwrap()
				.clone();
			let ctx = egui::Context::default();
			crate::design::apply(&ctx);
			let mut view = MessagingUi::default();
			let frame = |view: &mut MessagingUi, events| {
				let output = ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(600.0, 700.0),
						)),
						events,
						..Default::default()
					},
					|ui| {
						view.voice_participant(ui, &state, &entry);
					},
				);
				let button = output.shapes.iter().find_map(|shape| match &shape.shape {
					egui::Shape::Text(text) if text.galley.job.text == label => {
						Some(text.galley.rect.translate(text.pos.to_vec2()).center())
					}
					_ => None,
				});
				output.drop_without_applying_deltas();
				button
			};
			frame(&mut view, vec![]);
			let point = egui::pos2(100.0, 17.0);
			let click = |point, button, pressed| {
				vec![
					egui::Event::PointerMoved(point),
					egui::Event::PointerButton {
						pos: point,
						button,
						pressed,
						modifiers: egui::Modifiers::NONE,
					},
				]
			};
			for pressed in [true, false] {
				frame(
					&mut view,
					click(point, egui::PointerButton::Secondary, pressed),
				);
			}
			let point = frame(&mut view, vec![]).expect("moderation menu item");
			for pressed in [true, false] {
				frame(
					&mut view,
					click(point, egui::PointerButton::Primary, pressed),
				);
			}
			assert_eq!(view.voice_moderation, Some((Id(10), Id(25), Id(2), change)));
			assert!(
				view.voice_user_mutes().is_empty(),
				"server mute is distinct from local mute"
			);
		}
	}

	#[test]
	fn voice_move_controls_dispatch_and_reject_denied_destinations() {
		use model::{permissions as p, server_admin::Action};
		for dragging in [false, true] {
			for denied in [false, true] {
				let mut state = test_support::voice_demo_state();
				let guild = Id(10);
				let metadata = state.permissions.guilds.get_mut(&guild).unwrap();
				metadata.owner = Some(Id(99));
				metadata
					.roles
					.as_mut()
					.unwrap()
					.iter_mut()
					.find(|role| role.id == guild)
					.unwrap()
					.bits = p::VIEW_CHANNEL | p::CONNECT | p::MOVE_MEMBERS;
				for id in [Id(25), Id(26)] {
					state.permissions.channels.insert(
						id,
						p::Channel {
							id,
							guild,
							overwrites: Some(vec![]),
						},
					);
				}
				if denied {
					state
						.permissions
						.channels
						.get_mut(&Id(26))
						.unwrap()
						.overwrites = Some(vec![p::Overwrite {
						id: guild,
						kind: 0,
						allow: 0,
						deny: p::CONNECT,
					}]);
				}
				state.permissions.clear_cache();
				let entry = state
					.voice
					.roster
					.iter()
					.find(|e| e.participant.user == Id(2))
					.unwrap()
					.clone();
				let ctx = egui::Context::default();
				crate::design::apply(&ctx);
				let mut view = MessagingUi {
					guild: Some(guild),
					..Default::default()
				};
				let frame = |view: &mut MessagingUi, state: &mut State, events| {
					let output = ctx.run_ui(
						egui::RawInput {
							screen_rect: Some(egui::Rect::from_min_size(
								egui::Pos2::ZERO,
								egui::vec2(600.0, 900.0),
							)),
							events,
							..Default::default()
						},
						|ui| {
							if dragging {
								view.channel_list(ui, state);
							} else {
								view.voice_participant(ui, state, &entry);
							}
						},
					);
					let text: Vec<_> = output
						.shapes
						.iter()
						.filter_map(|shape| match &shape.shape {
							egui::Shape::Text(t) => Some((
								t.galley.job.text.clone(),
								t.galley.rect.translate(t.pos.to_vec2()).center(),
							)),
							_ => None,
						})
						.collect();
					output.drop_without_applying_deltas();
					text
				};
				let click = |pos, button, pressed| {
					vec![
						egui::Event::PointerMoved(pos),
						egui::Event::PointerButton {
							pos,
							button,
							pressed,
							modifiers: egui::Modifiers::NONE,
						},
					]
				};
				let text = frame(&mut view, &mut state, vec![]);
				if dragging {
					let source = text
						.iter()
						.find(|(text, _)| text.starts_with("Robin"))
						.expect("participant row")
						.1;
					let target = text
						.iter()
						.find(|(text, _)| text == "Quiet room")
						.expect("destination channel")
						.1;
					frame(
						&mut view,
						&mut state,
						click(source, egui::PointerButton::Primary, true),
					);
					frame(
						&mut view,
						&mut state,
						vec![egui::Event::PointerMoved(source + egui::vec2(16.0, 0.0))],
					);
					assert!(
						egui::DragAndDrop::has_payload_of_type::<super::VoiceDrag>(&ctx),
						"participant begins voice drag"
					);
					frame(
						&mut view,
						&mut state,
						vec![egui::Event::PointerMoved(target)],
					);
					frame(
						&mut view,
						&mut state,
						click(target, egui::PointerButton::Primary, false),
					);
				} else {
					for pressed in [true, false] {
						frame(
							&mut view,
							&mut state,
							click(
								egui::pos2(100.0, 17.0),
								egui::PointerButton::Secondary,
								pressed,
							),
						);
					}
					let text = frame(&mut view, &mut state, vec![]);
					let submenu = text.iter().find(|(text, _)| text == "Move to").map(|r| r.1);
					if denied {
						assert!(
							submenu.is_none(),
							"empty Move to submenu must be hidden when all destinations are denied"
						);
					} else {
						let submenu = submenu.expect("move submenu");
						for pressed in [true, false] {
							frame(
								&mut view,
								&mut state,
								click(submenu, egui::PointerButton::Primary, pressed),
							);
						}
						let text = frame(&mut view, &mut state, vec![]);
						let destination = text.iter().find(|(text, _)| text == "Quiet room");
						for pressed in [true, false] {
							frame(
								&mut view,
								&mut state,
								click(
									destination.unwrap().1,
									egui::PointerButton::Primary,
									pressed,
								),
							);
						}
					}
				}
				let expected =
					(!denied).then_some((guild, Id(25), Id(2), VoiceChange::Move(Some(Id(26)))));
				assert_eq!(
					view.voice_moderation, expected,
					"dragging={dragging}, denied={denied}"
				);
				let mut commands = Vec::new();
				ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(1000.0, 900.0),
						)),
						..Default::default()
					},
					|ui| commands = view.show(ui, &mut state),
				)
				.drop_without_applying_deltas();
				let actions: Vec<_> = commands
					.into_iter()
					.filter_map(|command| match command {
						client_core::Command::ServerAdmin { action, .. } => match *action {
							Action::Voice {
								user,
								channel,
								change,
							} => Some((user, channel, change)),
							_ => None,
						},
						_ => None,
					})
					.collect();
				assert_eq!(
					actions,
					if denied {
						vec![]
					} else {
						vec![(Id(2), Id(25), VoiceChange::Move(Some(Id(26))))]
					}
				);
			}
		}
	}

	#[test]
	fn voice_toggle_cues_follow_the_resulting_state_and_preferences() {
		use model::notification_preferences::Sound;

		let mut view = MessagingUi::default();
		for (deafen, active, expected) in [
			(false, true, Sound::Mute),
			(false, false, Sound::Unmute),
			(true, true, Sound::Deafen),
			(true, false, Sound::Undeafen),
		] {
			view.notification_preview = None;
			view.queue_voice_toggle_cue(deafen, active);
			assert_eq!(view.notification_preview, Some(expected));
		}
		view.notification_options.mute = false;
		view.notification_preview = None;
		view.queue_voice_toggle_cue(false, true);
		assert_eq!(view.notification_preview, None);
	}

	#[test]
	fn camera_settings_bound_layout_and_only_request_discovery_once() {
		let mut disabled = MessagingUi::default();
		egui::Context::default()
			.run_ui(Default::default(), |ui| {
				ui.add_enabled_ui(false, |ui| disabled.camera_settings_content(ui, false));
			})
			.drop_without_applying_deltas();
		assert!(!disabled.voice_refresh_cameras);
		assert!(disabled.voice_camera_device_status.is_empty());
		for demo in [false, true] {
			for theme in [egui::Theme::Dark, egui::Theme::Light] {
				let ctx = egui::Context::default();
				ctx.set_theme(theme);
				let mut messaging = MessagingUi {
					voice_cameras: vec![(
						"synthetic-camera".into(),
						"Long synthetic camera name ".repeat(20),
					)],
					voice_camera_device: Some("synthetic-camera".into()),
					..Default::default()
				};
				for width in [240.0, 640.0] {
					for frame in 0..2 {
						let mut output = ctx.run_ui(
							egui::RawInput {
								screen_rect: Some(egui::Rect::from_min_size(
									egui::Pos2::ZERO,
									egui::vec2(width, 600.0),
								)),
								..Default::default()
							},
							|ui| {
								let available = ui.available_width();
								let content =
									ui.scope(|ui| messaging.camera_settings_content(ui, demo));
								assert!(content.response.rect.width() <= available + 1.0);
							},
						);
						output.textures_delta.clear();
						assert_eq!(
							messaging.voice_camera_device.as_deref(),
							Some("synthetic-camera")
						);
						assert_eq!(
							messaging.voice_refresh_cameras,
							!demo
								&& cfg!(any(
									target_os = "windows",
									target_os = "macos",
									target_os = "linux"
								)) && width == 240.0 && frame == 0
						);
						assert!(messaging.voice_camera_preview.is_none());
						messaging.voice_refresh_cameras = false;
					}
				}
			}
		}
	}

	#[test]
	fn camera_popup_selects_second_device_without_starting_capture() {
		use crate::test_ui::logical_text as labels;
		let ctx = egui::Context::default();
		let frame = |messaging: &mut MessagingUi, events: Vec<egui::Event>| {
			let mut output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(640.0, 600.0),
					)),
					events,
					..Default::default()
				},
				|ui| {
					let trigger = ui.button(crate::i18n::translate("voice-labels-choose-camera"));
					messaging.camera_settings_popup(&trigger, true);
				},
			);
			output.textures_delta.clear();
			let mut text = vec![];
			for shape in output.shapes {
				labels(&shape.shape, &mut text);
			}
			text
		};
		let click = |messaging: &mut MessagingUi, pos: egui::Pos2| {
			for pressed in [true, false] {
				frame(
					messaging,
					vec![
						egui::Event::PointerMoved(pos),
						egui::Event::PointerButton {
							pos,
							button: egui::PointerButton::Primary,
							pressed,
							modifiers: egui::Modifiers::NONE,
						},
					],
				);
			}
		};
		let mut messaging = MessagingUi::default();
		for label in ["Choose camera", "System default", "USB Camera (preview)"] {
			frame(&mut messaging, vec![]);
			let text = frame(&mut messaging, vec![]);
			let pos = text
				.iter()
				.find(|(text, _)| text == label)
				.unwrap_or_else(|| panic!("Missing control: {label}"))
				.1
				.center();
			click(&mut messaging, pos);
		}
		assert_eq!(
			messaging.voice_camera_device.as_deref(),
			Some("synthetic-usb")
		);
		assert!(!messaging.voice_refresh_cameras);
		assert!(messaging.voice_camera_preview.is_none());
		assert!(
			frame(&mut messaging, vec![])
				.iter()
				.any(|(text, _)| text == "Camera device"),
			"Selecting a device keeps the parent camera popup open"
		);
	}

	#[test]
	fn existing_call_can_offer_recipient_action_after_prejoin_metadata_and_confirmation() {
		let mut state = test_support::existing_call_demo_state();
		state.demo = false;
		state.apply_voice(client_core::voice::Event::Call {
			channel: Id(22),
			ringing: Some(vec![]),
			participants: Some(vec![]),
			region: None,
			unavailable: false,
		});
		assert!(state.start_call(Id(22), false).is_some());
		let call = state.voice.active.as_mut().unwrap();
		let request = call.request;
		// Synthetic confirmed media phase; this test never starts a transport/device.
		call.phase = Phase::Waiting;
		let mut view = MessagingUi {
			voice_available: true,
			..Default::default()
		};
		view.ring_request = Some((Id(22), request, Id(2), false));
		let mut commands = vec![];
		view.apply_ring_request(&mut state, &mut commands);
		assert!(matches!(
			commands.as_slice(),
			[Command::Voice(client_core::voice::Command::RingRecipient {
				channel: Id(22),
				recipient: Id(2),
				stop: false,
				..
			})]
		));
		assert!(inactive_recipient(&state, Id(22), Id(2)));
	}

	#[test]
	fn dm_stage_includes_only_ringing_absent_recipients_without_speaking_or_mute_state() {
		let mut state = test_support::call_demo_state();
		let call = state.voice.active.as_mut().unwrap();
		let channel = call.channel;
		let request = call.request;
		call.participants.retain(|p| p.user == Id(1));
		assert_eq!(stage_participants(&state, channel).len(), 1);
		state.demo = false;
		state.apply_voice(client_core::voice::Event::Call {
			channel,
			ringing: Some(vec![Id(2)]),
			participants: None,
			region: None,
			unavailable: false,
		});
		let entries = stage_participants(&state, channel);
		assert_eq!(entries.len(), 2);
		assert_eq!(entries[0].participant.user, Id(1));
		let peer = entries
			.iter()
			.find(|entry| entry.participant.user == Id(2))
			.unwrap();
		assert!(inactive_recipient(&state, channel, Id(2)));
		assert!(!peer.participant.muted);
		let mut view = MessagingUi::default();
		view.voice_speaking.push(Id(2));
		assert!(!view.is_speaking(&state, channel, &peer.participant));
		state.voice.ring_error = Some((channel, request, "Synthetic recipient error"));
		assert!(
			view.stage_notices(&state, channel, true)
				.contains(&("Synthetic recipient error".into(), true))
		);
		state.voice.ring_error = Some((channel, request + 1, "Stale recipient error"));
		assert!(
			!view
				.stage_notices(&state, channel, true)
				.iter()
				.any(|(text, _)| text == "Stale recipient error")
		);
		view.ring_request = Some((channel, request + 1, Id(2), false));
		let mut commands = vec![];
		view.apply_ring_request(&mut state, &mut commands);
		assert!(commands.is_empty());
		assert!(view.ring_request.is_none());
	}
	#[test]
	fn hdr_camera_tiles_keep_the_same_overlays_as_sdr_and_ignore_stale_frames() {
		use std::sync::{Arc, Mutex};
		for dark in [false, true] {
			for frameless in [false, true] {
				for muted in [false, true] {
					let mut state = test_support::voice_demo_state();
					let mut entry = state.voice.roster[1].clone();
					entry.participant.video = true;
					entry.participant.muted = muted;
					entry.participant.deafened = false;
					state.voice.active.as_mut().unwrap().participants[1] = entry.participant;
					let ctx = egui::Context::default();
					ctx.set_visuals(if dark {
						egui::Visuals::dark()
					} else {
						egui::Visuals::light()
					});
					let texture = ctx.load_texture(
						"synthetic-camera",
						egui::ColorImage::filled([16, 9], egui::Color32::BLUE),
						Default::default(),
					);
					let media = crate::video::MediaView {
						size: egui::vec2(16.0, 9.0),
						resource: Arc::new(()),
						failure: Arc::new(Mutex::new(None)),
						callback: Arc::new(|rect| egui::PaintCallback {
							rect,
							callback: Arc::new(()),
						}),
					};
					let mut messaging = MessagingUi::default();
					let render = |messaging: &mut MessagingUi, entry: &RosterEntry| {
						let mut output = ctx.run_ui(
							egui::RawInput {
								screen_rect: Some(egui::Rect::from_min_size(
									egui::Pos2::ZERO,
									egui::vec2(640.0, 480.0),
								)),
								..Default::default()
							},
							|ui| {
								messaging.participant_tile(
									ui,
									&state,
									entry,
									egui::Rect::from_min_size(
										egui::pos2(20.0, 20.0),
										egui::vec2(320.0, 180.0),
									),
									frameless,
									false,
								);
							},
						);
						let callbacks = output
							.shapes
							.iter()
							.filter(|shape| matches!(shape.shape, egui::Shape::Callback(_)))
							.count();
						let overlays: Vec<_> = output
							.shapes
							.iter()
							.filter(|shape| match &shape.shape {
								egui::Shape::Callback(_) | egui::Shape::Noop => false,
								egui::Shape::Mesh(mesh) => mesh.texture_id != texture.id(),
								egui::Shape::Rect(rect) => rect
									.brush
									.as_ref()
									.is_none_or(|brush| brush.fill_texture_id != texture.id()),
								_ => true,
							})
							.map(|shape| shape.shape.clone())
							.collect();
						output.textures_delta.clear();
						(overlays, callbacks)
					};
					messaging.voice_remote_video.push((
						entry.participant.user,
						egui::load::SizedTexture::from_handle(&texture),
					));
					let (sdr, _) = render(&mut messaging, &entry);
					messaging.voice_remote_video.clear();
					messaging
						.voice_remote_hdr
						.push((entry.participant.user, media.clone()));
					let (hdr, callbacks) = render(&mut messaging, &entry);
					assert_eq!(callbacks, 1);
					assert_eq!(
						hdr, sdr,
						"dark={dark}, frameless={frameless}, muted={muted}"
					);
					entry.participant.video = false;
					let (stale, callbacks) = render(&mut messaging, &entry);
					assert_eq!(callbacks, 0);
					messaging.voice_remote_hdr.clear();
					let (without_video, _) = render(&mut messaging, &entry);
					assert_eq!(stale, without_video);
					entry.participant.video = true;
					messaging.voice_remote_hdr.push((Id(999), media));
					let (other_user, callbacks) = render(&mut messaging, &entry);
					assert_eq!(callbacks, 0);
					assert_eq!(other_user, without_video);
					assert_ne!(
						hdr, without_video,
						"A missing camera must retain its avatar"
					);
				}
			}
		}
	}
	#[test]
	fn solo_call_stages_show_both_local_previews_without_a_roster() {
		fn textures(shape: &egui::Shape, ids: &mut Vec<egui::TextureId>) {
			match shape {
				egui::Shape::Mesh(mesh) => ids.push(mesh.texture_id),
				egui::Shape::Rect(rect) => {
					if let Some(brush) = &rect.brush {
						ids.push(brush.fill_texture_id);
					}
				}
				egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| textures(shape, ids)),
				_ => {}
			}
		}
		for guild in [false, true] {
			for width in [320.0, 900.0] {
				for dark in [false, true] {
					let mut state = if guild {
						test_support::voice_demo_state()
					} else {
						test_support::call_demo_state()
					};
					state.voice.roster.clear();
					let call = state.voice.active.as_mut().unwrap();
					call.participants.clear();
					call.phase = Phase::Waiting;
					call.camera = true;
					let (channel, request) = (call.channel, call.request);
					let ctx = egui::Context::default();
					ctx.set_visuals(if dark {
						egui::Visuals::dark()
					} else {
						egui::Visuals::light()
					});
					let mut messaging = MessagingUi::default();
					let camera = ctx.load_texture(
						"synthetic-camera",
						egui::ColorImage::filled([4, 3], egui::Color32::RED),
						Default::default(),
					);
					let screen = ctx.load_texture(
						"synthetic-screen",
						egui::ColorImage::filled([16, 9], egui::Color32::BLUE),
						Default::default(),
					);
					let expected = [camera.id(), screen.id()];
					messaging.voice_camera_preview = Some(camera);
					messaging.screen.preview = Some(screen);
					messaging.screen.phase = crate::screen::SharePhase::Live;
					messaging.screen.context = Some((state.generation, channel, request));
					assert_eq!(stage_participants(&state, channel).len(), 1);
					let mut commands = vec![];
					for phase in [Phase::Waiting, Phase::Connected, Phase::Failed] {
						state.voice.active.as_mut().unwrap().phase = phase;
						let mut output = ctx.run_ui(
							egui::RawInput {
								screen_rect: Some(egui::Rect::from_min_size(
									egui::Pos2::ZERO,
									egui::vec2(width, 800.0),
								)),
								..Default::default()
							},
							|ui| {
								if guild {
									messaging.voice_channel(ui, &mut state, channel, &mut commands);
								} else {
									messaging.call_bar(ui, &mut state, &mut commands, None);
								}
							},
						);
						let mut rendered = vec![];
						for shape in &output.shapes {
							textures(&shape.shape, &mut rendered);
						}
						output.textures_delta.clear();
						for id in expected {
							assert_eq!(
								rendered.contains(&id),
								phase != Phase::Failed,
								"guild={guild}, width={width}, phase={phase:?}, texture={id:?}"
							);
						}
					}
					assert!(
						commands.is_empty(),
						"Synthetic previews must never start media"
					);
					state.voice.active = None;
					assert!(stage_participants(&state, channel).is_empty());
				}
			}
		}
	}

	#[test]
	fn existing_dm_call_banner_joins_without_ringing_and_disables_unavailable_actions() {
		fn frame(
			ctx: &egui::Context,
			messaging: &mut MessagingUi,
			state: &mut State,
			width: f32,
			events: Vec<egui::Event>,
		) -> (Vec<(String, egui::Rect)>, Vec<Command>) {
			use crate::test_ui::logical_text as labels;
			let mut commands = vec![];
			let mut output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(width, 480.0),
					)),
					events,
					..Default::default()
				},
				|ui| messaging.call_bar(ui, state, &mut commands, None),
			);
			output.textures_delta.clear();
			let mut text = vec![];
			for shape in output.shapes {
				labels(&shape.shape, &mut text);
			}
			(text, commands)
		}
		for width in [320.0, 900.0] {
			for dark in [false, true] {
				for mode in 0..5 {
					let mut state = test_support::existing_call_demo_state();
					state.demo = mode == 1;
					state.gateway_connected = mode != 2;
					if mode == 4 {
						assert!(state.start_call(Id(25), false).is_some());
					}
					state
						.channels
						.iter_mut()
						.find(|c| c.id == Id(22))
						.unwrap()
						.name = "A long synthetic caller name ".repeat(8);
					let mut messaging = MessagingUi {
						voice_available: mode != 3,
						..Default::default()
					};
					let ctx = egui::Context::default();
					ctx.set_visuals(if dark {
						egui::Visuals::dark()
					} else {
						egui::Visuals::light()
					});
					frame(&ctx, &mut messaging, &mut state, width, vec![]);
					let (text, commands) = frame(&ctx, &mut messaging, &mut state, width, vec![]);
					assert!(
						commands.is_empty(),
						"Showing an ongoing call must never join"
					);
					let join = text
						.iter()
						.find(|(label, _)| label == "Join call")
						.expect("Visible Join call button")
						.1;
					assert!(
						join.left() >= 0.0 && join.right() <= width,
						"Join must fit narrow layouts"
					);
					assert!(text.iter().any(|(label, _)| label
						== if mode == 2 {
							"Reconnect to refresh call"
						} else {
							"Call in progress"
						}));
					let mut sent = vec![];
					for pressed in [true, false] {
						let (_, commands) = frame(
							&ctx,
							&mut messaging,
							&mut state,
							width,
							vec![
								egui::Event::PointerMoved(join.center()),
								egui::Event::PointerButton {
									pos: join.center(),
									button: egui::PointerButton::Primary,
									pressed,
									modifiers: egui::Modifiers::NONE,
								},
							],
						);
						sent.extend(commands);
					}
					if mode == 0 {
						assert!(matches!(
							sent.as_slice(),
							[Command::Voice(client_core::voice::Command::Join {
								channel: Id(22),
								ring: false,
								..
							})]
						));
					} else {
						assert!(
							sent.is_empty(),
							"Demo, offline, voice-unavailable and busy states cannot join"
						);
					}
					state.apply_voice(client_core::voice::Event::Deleted { channel: Id(22) });
					let (text, _) = frame(&ctx, &mut messaging, &mut state, width, vec![]);
					assert!(
						!text
							.iter()
							.any(|(label, _)| label == "Join call" || label == "Call in progress")
					);
				}
			}
		}
	}

	#[test]
	fn voice_popup_keeps_device_selection_open_and_demo_controls_inert() {
		use crate::test_ui::logical_text as labels;
		fn frame(
			ctx: &egui::Context,
			messaging: &mut MessagingUi,
			demo: bool,
			events: Vec<egui::Event>,
		) -> Vec<(String, egui::Rect)> {
			let mut output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(800.0, 800.0),
					)),
					events,
					..Default::default()
				},
				|ui| {
					let trigger = ui.button(crate::i18n::translate("voice-frame-open-voice"));
					messaging.voice_settings_popup(&trigger, demo, false, true);
				},
			);
			output.textures_delta.clear();
			let mut text = vec![];
			for shape in output.shapes {
				labels(&shape.shape, &mut text);
			}
			text
		}
		fn click(ctx: &egui::Context, messaging: &mut MessagingUi, demo: bool, pos: egui::Pos2) {
			for pressed in [true, false] {
				frame(
					ctx,
					messaging,
					demo,
					vec![
						egui::Event::PointerMoved(pos),
						egui::Event::PointerButton {
							pos,
							button: egui::PointerButton::Primary,
							pressed,
							modifiers: egui::Modifiers::NONE,
						},
					],
				);
			}
		}
		let position = |text: &[(String, egui::Rect)], label: &str| {
			text.iter()
				.find(|(value, _)| value == label)
				.unwrap_or_else(|| panic!("Missing visible control: {label}"))
				.1
				.center()
		};
		for demo in [false, true] {
			let ctx = egui::Context::default();
			let mut messaging = MessagingUi {
				voice_available: true,
				voice_inputs: vec![("synthetic-input".into(), "Synthetic headset".into())],
				voice_gain: crate::VoiceGain {
					input_percent: 140,
					output_percent: 80,
				},
				..Default::default()
			};
			frame(&ctx, &mut messaging, demo, vec![]);
			let text = frame(&ctx, &mut messaging, demo, vec![]);
			click(&ctx, &mut messaging, demo, position(&text, "Open voice"));
			let text = frame(&ctx, &mut messaging, demo, vec![]);
			click(
				&ctx,
				&mut messaging,
				demo,
				position(&text, "System default"),
			);
			let text = frame(&ctx, &mut messaging, demo, vec![]);
			if demo {
				assert!(
					!egui::Popup::is_any_open(&ctx),
					"Disabled devices must not open a picker"
				);
				click(
					&ctx,
					&mut messaging,
					demo,
					position(&text, "Refresh devices"),
				);
				let text = frame(&ctx, &mut messaging, demo, vec![]);
				click(
					&ctx,
					&mut messaging,
					demo,
					position(&text, "Reset microphone gain"),
				);
				assert_eq!(messaging.voice_input, None);
				assert!(!messaging.voice_refresh_devices);
				assert_eq!(messaging.voice_gain.input_percent, 140);
				assert_eq!(messaging.voice_gain.output_percent, 80);
			} else {
				assert!(
					egui::Popup::is_any_open(&ctx),
					"The device picker must survive its opening frame"
				);
				click(
					&ctx,
					&mut messaging,
					demo,
					position(&text, "Synthetic headset"),
				);
				assert_eq!(messaging.voice_input.as_deref(), Some("synthetic-input"));
				assert!(!egui::Popup::is_any_open(&ctx));
			}
			let text = frame(&ctx, &mut messaging, demo, vec![]);
			assert!(
				text.iter().any(|(value, _)| value == "All voice settings"),
				"Changing settings must keep the voice popup open"
			);
			click(&ctx, &mut messaging, demo, egui::pos2(760.0, 760.0));
			let text = frame(&ctx, &mut messaging, demo, vec![]);
			assert!(
				!text.iter().any(|(value, _)| value == "All voice settings"),
				"Clicking outside must close the popup"
			);
		}
	}

	#[test]
	fn gain_sliders_accept_keyboard_input_and_reset_with_the_session() {
		let mut messaging = MessagingUi::default();
		assert_eq!(messaging.voice_gain.input_percent, 100);
		assert_eq!(messaging.voice_gain.output_percent, 100);
		let ctx = egui::Context::default();
		let raw = || egui::RawInput {
			screen_rect: Some(egui::Rect::from_min_size(
				egui::Pos2::ZERO,
				egui::vec2(240.0, 260.0),
			)),
			..Default::default()
		};
		ctx.run_ui(raw(), |ui| {
			gain_controls(ui, &mut messaging.voice_gain)[0].request_focus();
		})
		.drop_without_applying_deltas();
		let mut input = raw();
		input.events.push(egui::Event::Key {
			key: egui::Key::ArrowRight,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: egui::Modifiers::NONE,
		});
		ctx.run_ui(input, |ui| {
			let controls = gain_controls(ui, &mut messaging.voice_gain);
			assert!(
				controls
					.iter()
					.all(|r| r.rect.right() <= ui.max_rect().right() + 1.0)
			);
		})
		.drop_without_applying_deltas();
		assert_eq!(messaging.voice_gain.input_percent, 101);
		assert_eq!(messaging.voice_gain.output_percent, 100);
		assert!(
			!messaging.voice_refresh_devices,
			"Gain does not enumerate devices"
		);
		messaging.voice_gain.input_percent = u16::MAX;
		messaging.voice_gain.output_percent = 0;
		ctx.run_ui(raw(), |ui| {
			gain_controls(ui, &mut messaging.voice_gain);
		})
		.drop_without_applying_deltas();
		assert_eq!(messaging.voice_gain.input_percent, 200);
		assert_eq!(messaging.voice_gain.output_percent, 0);
		messaging.clear();
		assert_eq!(messaging.voice_gain.input_percent, 100);
		assert_eq!(messaging.voice_gain.output_percent, 100);
	}

	#[test]
	fn guild_voice_requires_explicit_keyboard_join_and_demo_never_emits_media() {
		let mut state = test_support::demo_state();
		state.demo = false;
		assert!(matches!(
			state.select(Id(25)),
			Some(client_core::Command::History {
				channel: Id(25),
				..
			})
		));
		assert_eq!(state.selected, Some(Id(25)));
		assert!(state.voice.active.is_none());
		let mut messaging = MessagingUi {
			voice_available: true,
			..Default::default()
		};
		let context = egui::Context::default();
		let mut commands = vec![];
		context
			.run_ui(Default::default(), |ui| {
				messaging
					.call_button(ui, &mut state, Id(25), &mut commands)
					.request_focus();
			})
			.drop_without_applying_deltas();
		assert!(commands.is_empty());
		assert!(state.voice.active.is_none());
		let enter = egui::RawInput {
			events: vec![egui::Event::Key {
				key: egui::Key::Enter,
				physical_key: None,
				pressed: true,
				repeat: false,
				modifiers: egui::Modifiers::NONE,
			}],
			..Default::default()
		};
		context
			.run_ui(enter, |ui| {
				messaging.call_button(ui, &mut state, Id(25), &mut commands);
			})
			.drop_without_applying_deltas();
		assert!(matches!(
			commands.as_slice(),
			[Command::Voice(client_core::voice::Command::Join {
				channel: Id(25),
				ring: false,
				..
			})]
		));
		let call = state.voice.active.as_mut().unwrap();
		assert!(elapsed_label(call).is_none());
		call.connected_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(3663));
		call.phase = Phase::Waiting;
		assert_eq!(elapsed_label(call).as_deref(), Some("01:01:03"));
		assert_eq!(call_duration(0), "0:00");
		assert_eq!(call_duration(3599), "59:59");
		assert_eq!(call_duration(3600), "01:00:00");
		call.channel_started_at =
			Some(std::time::Instant::now() - std::time::Duration::from_secs(7540));
		assert_eq!(elapsed_label(call).as_deref(), Some("02:05:40"));
		call.phase = Phase::Failed;
		assert!(elapsed_label(call).is_none());
		state.demo = true;
		for width in [640.0, 1120.0] {
			let mut output = context.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(width, 480.0),
					)),
					..Default::default()
				},
				|ui| {
					assert!(
						messaging
							.show(ui, &mut state)
							.iter()
							.all(|c| !matches!(c, Command::Voice(_) | Command::History { .. }))
					);
				},
			);
			output.textures_delta.clear();
		}
		assert!(messaging.take_avatar_requests().is_empty());
		state.voice.active = None;
		assert!(messaging.call_unavailable(&state, Id(25)).is_some());
		state.demo = false;
		messaging.voice_available = false;
		assert!(
			messaging
				.call_unavailable(&state, Id(25))
				.unwrap()
				.contains("Voice is unavailable")
		);
	}

	#[test]
	fn stream_preview_watch_state_explains_why_the_action_is_disabled() {
		let mut state = test_support::voice_demo_state();
		let own = state.user.as_ref().unwrap().id;
		let peer = Id(3);
		assert_eq!(stream_preview_watch_state(&state, Id(25), peer), (true, ""));
		assert_eq!(
			stream_preview_watch_state(&state, Id(25), own),
			(false, "voice-stream-preview-own")
		);
		state.voice.active.as_mut().unwrap().watched_streams =
			vec![client_core::voice::WatchedStream::new(peer)];
		assert_eq!(
			stream_preview_watch_state(&state, Id(25), peer),
			(false, "voice-stream-preview-already-watching")
		);
		let call = state.voice.active.as_mut().unwrap();
		call.watched_streams.clear();
		call.channel = Id(26);
		assert_eq!(
			stream_preview_watch_state(&state, Id(25), peer),
			(false, "voice-stream-preview-unavailable-join")
		);
		let call = state.voice.active.as_mut().unwrap();
		call.channel = Id(25);
		call.phase = Phase::Connecting;
		assert_eq!(
			stream_preview_watch_state(&state, Id(25), peer),
			(false, "voice-stream-preview-wait-call")
		);
		state.voice.active.as_mut().unwrap().phase = Phase::Failed;
		assert_eq!(
			stream_preview_watch_state(&state, Id(25), peer),
			(false, "voice-stream-preview-call-failed")
		);
		state.voice.active = None;
		assert_eq!(
			stream_preview_watch_state(&state, Id(25), peer),
			(false, "voice-stream-preview-unavailable-join")
		);
	}

	#[test]
	fn stream_preview_stays_usable_in_a_small_scaled_viewport() {
		crate::i18n::set_current(crate::i18n::Language::English);
		for scale in [1.0, 2.0] {
			for loading in [false, true] {
				let mut state = test_support::voice_demo_state();
				// Exercise the unavailable-preview branch without fetching any media.
				state.demo = false;
				state.voice.preview = loading.then_some(client_core::voice::StreamPreview {
					guild: Id(10),
					channel: Id(25),
					user: Id(3),
					request: 1,
					loading: true,
					url: None,
					error: None,
				});
				let mut messaging = MessagingUi::default();
				let ctx = egui::Context::default();
				ctx.enable_accesskit();
				ctx.set_pixels_per_point(scale);
				ctx.memory_mut(|memory| memory.set_everything_is_visible(true));
				let viewport =
					egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(220.0, 200.0));
				let frame = |messaging: &mut MessagingUi| {
					ctx.run_ui(
						egui::RawInput {
							screen_rect: Some(viewport),
							focused: true,
							..Default::default()
						},
						|ui| {
							ui.set_width(110.0);
							messaging.voice_participant(ui, &state, &state.voice.roster[2]);
						},
					)
				};
				frame(&mut messaging).drop_without_applying_deltas();
				let mut output = frame(&mut messaging);
				// No renderer in this fixture. A layout assertion must not double-panic on drop.
				output.textures_delta.clear();
				fn collect_text(shape: &egui::Shape, label: &str, bounds: &mut Vec<egui::Rect>) {
					match shape {
						egui::Shape::Text(text) if text.galley.job.text == label => {
							bounds.push(text.galley.rect.translate(text.pos.to_vec2()));
						}
						egui::Shape::Vec(shapes) => {
							for shape in shapes {
								collect_text(shape, label, bounds);
							}
						}
						_ => {}
					}
				}
				let label = watch_label(
					&state,
					Id(25),
					resolve_member(&state, &state.voice.roster[2]).1,
				);
				let mut watch = Vec::new();
				for shape in &output.shapes {
					collect_text(&shape.shape, &label, &mut watch);
				}
				assert!(!watch.is_empty(), "watch action is visible");
				let expected = if loading {
					"Loading stream preview"
				} else {
					"Preview hidden or unavailable"
				};
				assert!(
					watch.iter().all(|rect| viewport.contains_rect(*rect)),
					"watch action escaped {viewport:?}: {watch:?}"
				);
				assert!(
					output
						.platform_output
						.accesskit_update
						.as_ref()
						.unwrap()
						.nodes
						.iter()
						.any(|(_, node)| node.label() == Some(expected)
							|| node.value() == Some(expected)),
					"the preview status must be accessible: {expected}"
				);
				output.drop_without_applying_deltas();
			}
		}
	}

	#[test]
	fn streaming_roster_hover_has_preview_and_watch_action() {
		let mut state = test_support::demo_state();
		state.voice.roster = vec![RosterEntry {
			guild: Id(10),
			channel: Id(25),
			participant: client_core::voice::Participant {
				user: Id(2),
				muted: false,
				deafened: false,
				server_muted: false,
				server_deafened: false,
				stage: Default::default(),
				video: false,
				streaming: true,
			},
			member: None,
		}];
		let mut messaging = MessagingUi::default();
		let ctx = egui::Context::default();
		ctx.memory_mut(|memory| memory.set_everything_is_visible(true));
		let first = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(640.0, 420.0),
				)),
				..Default::default()
			},
			|ui| {
				ui.set_width(190.0);
				messaging.voice_participant(ui, &state, &state.voice.roster[0]);
			},
		);
		first.drop_without_applying_deltas();
		let mut output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(640.0, 420.0),
				)),
				..Default::default()
			},
			|ui| {
				ui.set_width(190.0);
				messaging.voice_participant(ui, &state, &state.voice.roster[0]);
			},
		);
		fn labels(shape: &egui::Shape, text: &mut String) {
			match shape {
				egui::Shape::Text(label) => text.push_str(&label.galley.job.text),
				egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| labels(shape, text)),
				_ => {}
			}
		}
		let mut text = String::new();
		output
			.shapes
			.iter()
			.for_each(|shape| labels(&shape.shape, &mut text));
		output.textures_delta.clear();
		assert!(
			text.contains("Streaming Now") && text.to_lowercase().contains("watch"),
			"{text}"
		);
		assert_eq!(
			messaging.stream_preview_request,
			Some((Id(10), Id(25), Id(2)))
		);
		messaging.stream_preview_request = None;
		for render_row in [true, false, true] {
			ctx.run_ui(Default::default(), |ui| {
				if render_row {
					messaging.voice_participant(ui, &state, &state.voice.roster[0]);
				}
			})
			.drop_without_applying_deltas();
			if !render_row {
				assert!(messaging.stream_preview_request.is_none());
			}
		}
		assert_eq!(
			messaging.stream_preview_request.take(),
			Some((Id(10), Id(25), Id(2))),
			"Reopening after the row disappears must refresh the still"
		);
		ctx.run_ui(Default::default(), |ui| {
			messaging.voice_participant(ui, &state, &state.voice.roster[0]);
		})
		.drop_without_applying_deltas();
		assert!(
			messaging.stream_preview_request.is_none(),
			"An uninterrupted hover requests only once"
		);
	}

	#[test]
	fn camera_and_share_icons_expose_separate_actions_without_opening_devices() {
		crate::i18n::set_current(crate::i18n::Language::English);
		for camera_ready in [false, true] {
			let state = test_support::voice_demo_state();
			let mut entry = state.voice.roster[2].clone();
			entry.participant.video = true;
			let user = entry.participant.user;
			let name = resolve_member(&state, &entry).1;
			let watch = watch_label(&state, entry.channel, name);
			let camera = crate::i18n::translate_args(
				if camera_ready {
					"watch-camera-focus"
				} else {
					"watch-camera-on"
				},
				&[("name", name)],
			);
			let mut view = MessagingUi::default();
			let ctx = egui::Context::default();
			ctx.enable_accesskit();
			let texture = ctx.load_texture(
				"fixture",
				egui::ColorImage::filled([2, 2], egui::Color32::BLUE),
				Default::default(),
			);
			if camera_ready {
				view.voice_remote_video
					.push((user, egui::load::SizedTexture::from_handle(&texture)));
			}
			let mut selected = false;
			let mut frame = |events| {
				ctx.run_ui(
					egui::RawInput {
						events,
						..Default::default()
					},
					|ui| {
						ui.set_width(200.0);
						selected |= view.voice_participant(ui, &state, &entry);
					},
				)
			};
			let mut output = frame(vec![]);
			output.textures_delta.clear();
			let nodes = &output
				.platform_output
				.accesskit_update
				.as_ref()
				.unwrap()
				.nodes;
			let node = |s: &str| {
				&nodes
					.iter()
					.find(|(_, n)| n.label() == Some(s) || n.value() == Some(s))
					.expect("named media control")
					.1
			};
			assert_eq!(node(&watch).role(), egui::Role::Button);
			let target = if camera_ready {
				assert_eq!(node(&camera).role(), egui::Role::Button);
				node(&camera)
			} else {
				assert_ne!(node(&camera).role(), egui::Role::Button);
				node(&watch)
			};
			let rect = target.bounds().unwrap();
			let pos = egui::pos2(
				((rect.x0 + rect.x1) * 0.5) as f32,
				((rect.y0 + rect.y1) * 0.5) as f32,
			);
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
			assert_eq!(selected, camera_ready);
			assert_eq!(
				view.voice_focus,
				camera_ready.then_some(StageFocus::Participant(user))
			);
			assert_eq!(
				view.stream_preview_watch,
				(!camera_ready).then_some((entry.channel, user))
			);
			assert!(view.profile.open_user().is_none());
		}
	}

	#[test]
	fn streaming_roster_click_still_opens_profile() {
		let state = test_support::voice_demo_state();
		let entry = &state.voice.roster[2];
		assert!(entry.participant.streaming);
		let mut messaging = MessagingUi::default();
		let ctx = egui::Context::default();
		let mut rect = egui::Rect::NOTHING;
		ctx.run_ui(Default::default(), |ui| {
			rect = ui
				.scope(|ui| messaging.voice_participant(ui, &state, entry))
				.response
				.rect;
		})
		.drop_without_applying_deltas();
		let pos = rect.left_center() + egui::vec2(40.0, 0.0);
		for pressed in [true, false] {
			ctx.run_ui(
				egui::RawInput {
					events: vec![
						egui::Event::PointerMoved(pos),
						egui::Event::PointerButton {
							pos,
							button: egui::PointerButton::Primary,
							pressed,
							modifiers: egui::Modifiers::NONE,
						},
					],
					..Default::default()
				},
				|ui| {
					ui.scope(|ui| messaging.voice_participant(ui, &state, entry));
				},
			)
			.drop_without_applying_deltas();
		}
		assert_eq!(
			messaging.profile.open_user().map(|user| user.id),
			Some(entry.participant.user)
		);
	}

	#[test]
	fn stream_preview_watch_clears_rejected_and_completed_intents() {
		for phase in [Phase::Connected, Phase::Waiting] {
			for present in [false, true] {
				let mut state = test_support::voice_demo_state();
				let call = state.voice.active.as_mut().unwrap();
				call.phase = phase;
				if !present {
					call.participants
						.retain(|participant| participant.user != Id(3));
				}
				let mut messaging = MessagingUi {
					stream_preview_watch: Some((Id(25), Id(3))),
					..Default::default()
				};
				let mut commands = vec![];
				messaging.apply_stream_preview_watch(&mut state, &mut commands);
				assert!(messaging.stream_preview_watch.is_none());
				assert_eq!(
					state
						.voice
						.active
						.as_ref()
						.unwrap()
						.primary_watched_stream(),
					present.then_some(Id(3))
				);
				assert!(commands.is_empty());
				if !present {
					assert_eq!(
						state.status,
						"This stream is not available in the connected voice channel"
					);
				} else {
					state.status = "";
					messaging.stream_preview_watch = Some((Id(25), Id(3)));
					messaging.apply_stream_preview_watch(&mut state, &mut commands);
					assert!(messaging.stream_preview_watch.is_none());
					assert!(state.status.is_empty());
				}
			}
		}
	}

	#[test]
	fn viewing_an_incoming_call_never_answers_and_preview_cannot_call() {
		let mut state = State {
			demo: true,
			selected: Some(Id(1)),
			auth: AuthState::Authenticated,
			gateway_connected: true,
			channels: vec![model::Channel {
				nsfw: false,
				last_pin_timestamp: None,
				topic: None,
				rate_limit_per_user: 0,
				user_limit: 0,
				last_message: None,
				id: Id(1),
				guild: None,
				parent_id: None,
				position: 0,
				name: "Synthetic DM".into(),
				kind: 1,
				recipients: vec![model::User {
					member_avatar: None,
					username: None,
					id: Id(2),
					name: "Synthetic peer".into(),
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
			}],
			..Default::default()
		};
		state.voice.incoming = Some(Id(1));
		let mut messaging = MessagingUi {
			voice_available: true,
			..Default::default()
		};
		let context = egui::Context::default();
		let output = context.run_ui(Default::default(), |ui| {
			let commands = messaging.show(ui, &mut state);
			assert!(
				commands
					.iter()
					.all(|command| !matches!(command, Command::Voice(_)))
			);
		});
		output.drop_without_applying_deltas();
		assert!(state.voice.active.is_none());
		assert_eq!(state.voice.incoming, Some(Id(1)));
		assert!(messaging.call_unavailable(&state, Id(1)).is_some());
		state.demo = false;
		let output = context.run_ui(Default::default(), |ui| {
			let commands = messaging.show(ui, &mut state);
			assert!(
				commands
					.iter()
					.all(|command| !matches!(command, Command::Voice(_)))
			);
		});
		output.drop_without_applying_deltas();
		assert!(
			state.voice.active.is_none(),
			"Incoming calls require an explicit answer"
		);
		messaging.voice_available = false;
		assert!(
			messaging
				.call_unavailable(&state, Id(1))
				.unwrap()
				.contains("Voice is unavailable")
		);
		messaging.voice_available = true;
		assert!(messaging.call_unavailable(&state, Id(1)).is_none());
	}
	#[test]
	fn soundboard_panel_plays_one_available_sound_per_click_and_respects_gates() {
		use crate::test_ui::logical_text as labels;
		fn frame(
			ctx: &egui::Context,
			messaging: &mut MessagingUi,
			state: &mut State,
			commands: &mut Vec<Command>,
			events: Vec<egui::Event>,
		) -> Vec<(String, egui::Rect)> {
			let mut output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(800.0, 800.0),
					)),
					events,
					..Default::default()
				},
				|ui| messaging.soundboard_panel(ui, state, commands, true),
			);
			output.textures_delta.clear();
			let mut text = vec![];
			for shape in output.shapes {
				labels(&shape.shape, &mut text);
			}
			text
		}
		fn click(
			ctx: &egui::Context,
			messaging: &mut MessagingUi,
			state: &mut State,
			commands: &mut Vec<Command>,
			label: &str,
		) {
			let text = frame(ctx, messaging, state, commands, vec![]);
			let pos = text
				.iter()
				.find(|(value, _)| value == label)
				.unwrap_or_else(|| panic!("Missing visible sound: {label}"))
				.1
				.center();
			for pressed in [true, false] {
				frame(
					ctx,
					messaging,
					state,
					commands,
					vec![
						egui::Event::PointerMoved(pos),
						egui::Event::PointerButton {
							pos,
							button: egui::PointerButton::Primary,
							pressed,
							modifiers: egui::Modifiers::NONE,
						},
					],
				);
			}
		}
		use client_core::soundboard::{Event, Request};
		let mut state = test_support::voice_demo_state();
		assert!(state.soundboard_unavailable().is_none());
		let ctx = egui::Context::default();
		let mut messaging = MessagingUi::default();
		let mut commands = vec![];
		let text = frame(&ctx, &mut messaging, &mut state, &mut commands, vec![]);
		for label in ["Soundboard", "Server sounds", "Default sounds", "quack"] {
			assert!(
				text.iter().any(|(value, _)| value == label),
				"Missing {label}"
			);
		}
		// The seeded preview catalogs are already loaded: showing the panel reads nothing.
		assert!(commands.is_empty());

		click(
			&ctx,
			&mut messaging,
			&mut state,
			&mut commands,
			"Unavailable sound",
		);
		assert!(commands.is_empty());
		click(&ctx, &mut messaging, &mut state, &mut commands, "quack");
		assert!(matches!(
			commands.as_slice(),
			[Command::Soundboard(Request::Send {
				channel: Id(25),
				sound: Id(9200),
				source_guild: None,
				..
			})]
		));
		// One request at a time: another click waits for the outcome.
		click(&ctx, &mut messaging, &mut state, &mut commands, "airhorn");
		assert_eq!(commands.len(), 1);
		let Some(Command::Soundboard(Request::Send { request, .. })) = commands.first() else {
			panic!()
		};
		let request = *request;
		state.apply(client_core::Envelope {
			generation: state.generation,
			event: client_core::Event::Soundboard(Event::Sent {
				request,
				channel: Id(25),
				sound: Id(9200),
				result: Err(client_core::auth::Failure::Forbidden),
			}),
		});
		let text = frame(&ctx, &mut messaging, &mut state, &mut commands, vec![]);
		assert!(
			text.iter()
				.any(|(value, _)| value.contains("did not allow this sound")),
			"A rejected sound must be reported"
		);
		let reload = crate::i18n::translate("voice-soundboard-reload");
		assert!(!text.iter().any(|(value, _)| value == &reload));
		click(
			&ctx,
			&mut messaging,
			&mut state,
			&mut commands,
			&crate::i18n::translate("voice-soundboard-dismiss-playback"),
		);
		assert!(state.soundboard.error.is_none());
		assert_eq!(commands.len(), 1, "dismissing must not send or reload");
		click(
			&ctx,
			&mut messaging,
			&mut state,
			&mut commands,
			"Synthetic fanfare",
		);
		assert!(matches!(
			commands.as_slice(),
			[
				_,
				Command::Soundboard(Request::Send {
					sound: Id(9100),
					source_guild: None,
					..
				})
			]
		));

		// Deafened listeners cannot play, and the panel says why.
		state.soundboard.sending = None;
		state.voice.active.as_mut().unwrap().deafened = true;
		click(&ctx, &mut messaging, &mut state, &mut commands, "airhorn");
		assert_eq!(commands.len(), 2);
		let text = frame(&ctx, &mut messaging, &mut state, &mut commands, vec![]);
		assert!(text.iter().any(|(value, _)| value.contains("Undeafen")));
		assert_eq!(messaging.voice_soundboard_volume(), 100);
	}

	#[test]
	fn wave_c_pip_multipin_pagination_disable_video_mirror_and_stream_controls() {
		let mut state = test_support::voice_demo_state();
		let mut ui = MessagingUi::default();

		// Per-streamer volume/mute persistence is bounded to 128 entries.
		let many_vols: Vec<(u64, u16)> = (1..=140).map(|i| (i, 140)).collect();
		ui.set_voice_stream_volume_overrides(&many_vols);
		assert_eq!(ui.voice_stream_volume_overrides().len(), 128);
		assert_eq!(ui.voice_stream_volume_for(Id(1)), 140);
		ui.set_voice_stream_mutes(&[1, 2]);
		assert_eq!(ui.voice_stream_volume_for(Id(1)), 0);
		assert!(ui.voice_stream_muted_for(Id(1)));

		// Soundboard volume clamps to 0..=100; Mirror Camera toggles cleanly.
		ui.set_voice_soundboard_volume(150);
		assert_eq!(ui.voice_soundboard_volume(), 100);
		assert!(ui.voice_mirror_camera());
		ui.set_voice_mirror_camera(false);
		assert!(!ui.voice_mirror_camera());

		// Per-user Disable Video updates array for discord-voice Controls.
		assert!(!ui.voice_video_disabled(Id(2)));
		ui.set_voice_video_disabled(Id(2), true);
		assert!(ui.voice_video_disabled(Id(2)));
		assert_eq!(ui.voice_disabled_video_array()[0], 2);
		ui.set_voice_video_disabled(Id(2), false);
		assert!(!ui.voice_video_disabled(Id(2)));

		// Multi-pin supports audio-only tiles and caps at 8 pinned entries (FIFO eviction).
		for i in 1..=10 {
			ui.toggle_tile_pin(StageFocus::Participant(Id(i)));
		}
		assert_eq!(ui.voice_pinned_tiles.len(), 8);
		assert!(
			!ui.voice_pinned_tiles
				.contains(&StageFocus::Participant(Id(1)))
		);
		assert!(
			ui.voice_pinned_tiles
				.contains(&StageFocus::Participant(Id(10)))
		);
		ui.toggle_tile_pin(StageFocus::Participant(Id(10)));
		assert_eq!(ui.voice_pinned_tiles.len(), 7);

		// PiP is OFF by default when switching channels, ignores unwatched stream invite tiles,
		// and opens only when opted in (`voice_auto_pip`) or explicitly requested (`voice_pip_manual`).
		let call_channel = state.voice.active.as_ref().unwrap().channel;
		let call_request = state.voice.active.as_ref().unwrap().request;
		let call_scope = (state.generation, call_channel, call_request);
		state.selected = Some(call_channel);
		assert!(!ui.voice_auto_pip);
		assert!(!ui.should_show_voice_pip(&state));
		state.selected = Some(Id(20)); // switch away to text channel
		assert!(
			!ui.should_show_voice_pip(&state),
			"floating PiP must remain off by default on channel switch"
		);
		// Opt-in auto PiP still ignores unwatched stream invite tiles when no video is active.
		ui.voice_auto_pip = true;
		let saved_watching =
			std::mem::take(&mut state.voice.active.as_mut().unwrap().watched_streams);
		for entry in &mut state.voice.roster {
			entry.participant.video = false;
		}
		assert!(
			!ui.should_show_voice_pip(&state),
			"unwatched stream invite tile must not trigger floating PiP"
		);
		// Restoring an actively watched stream opens PiP when opted in, except while Settings is open.
		state.voice.active.as_mut().unwrap().watched_streams = if saved_watching.is_empty() {
			vec![client_core::voice::WatchedStream::new(Id(2))]
		} else {
			saved_watching
		};
		assert!(ui.should_show_voice_pip(&state));
		ui.settings.open = true;
		assert!(!ui.should_show_voice_pip(&state));
		ui.settings.open = false;
		assert!(ui.should_show_voice_pip(&state));
		// With auto PiP back off, manual Mini-Player trigger opens PiP for the active call scope.
		ui.voice_auto_pip = false;
		assert!(!ui.should_show_voice_pip(&state));
		ui.voice_pip_manual = Some(call_scope);
		assert!(ui.should_show_voice_pip(&state));
		ui.voice_pip_manual = None;

		// Grid pagination bounds visible page size to <= 24 tiles when >24 participants join.
		let call_guild = state.voice.active.as_ref().unwrap().guild.unwrap_or(Id(10));
		for i in 100..130 {
			state.voice.roster.push(client_core::voice::RosterEntry {
				guild: call_guild,
				channel: call_channel,
				participant: client_core::voice::Participant {
					user: Id(i),
					muted: false,
					deafened: false,
					server_muted: false,
					server_deafened: false,
					stage: Default::default(),
					video: false,
					streaming: false,
				},
				member: None,
			});
		}
		let entries = stage_participants(&state, call_channel);
		let tiles = ui.stage_tiles(&state, call_channel, &entries);
		assert!(tiles.len() > 24);
		assert_eq!(tiles.chunks(24).next().unwrap().len(), 24);

		// ScreenUi change source and quick Stream [Game] pre-selection.
		ui.screen.launch_for_game(&state, "Celeste");
		assert!(ui.screen.open);
		ui.screen.replace_sources(vec![client_core::screen::Source {
			id: client_core::screen::SourceId::Window(7),
			name: "Celeste".into(),
			dimensions: Some((1920, 1080)),
		}]);
		assert_eq!(
			ui.screen.selected,
			Some(client_core::screen::SourceId::Window(7))
		);
	}

	#[test]
	fn microphone_unavailable_warning_can_be_dismissed_and_resets_after_recovery() {
		use crate::test_ui::logical_text as labels;
		let mut state = test_support::voice_demo_state();
		let mut view = MessagingUi {
			voice_available: true,
			voice_microphone_unavailable: true,
			..MessagingUi::default()
		};
		let ctx = egui::Context::default();
		ctx.enable_accesskit();
		crate::design::apply(&ctx);
		let warning_text = crate::i18n::translate(
			"voice-voice-card-section-microphone-unavailable-a-still-connected-choose-another-input-in-audio",
		);
		let dismiss_label = crate::i18n::translate("toasts-show-dismiss");
		let choose_input = crate::i18n::translate("voice-popout-choose-input");
		let render = |view: &mut MessagingUi, state: &mut State, events: Vec<egui::Event>| {
			let mut commands = Vec::new();
			let mut output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(260.0, 260.0),
					)),
					events,
					..Default::default()
				},
				|ui| {
					egui::CentralPanel::default().show(ui, |ui| {
						view.voice_card_section(ui, state, &mut commands);
					});
				},
			);
			output.textures_delta.clear();
			let mut text = Vec::new();
			for shape in &output.shapes {
				labels(&shape.shape, &mut text);
			}
			let dismiss_rect = output
				.platform_output
				.accesskit_update
				.as_ref()
				.and_then(|update| {
					update.nodes.iter().find_map(|(_, node)| {
						(node.label() == Some(dismiss_label.as_str()))
							.then(|| node.bounds())
							.flatten()
					})
				})
				.map(|bounds| {
					egui::Rect::from_min_max(
						egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
						egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
					)
				});
			(text, dismiss_rect)
		};

		let (text, dismiss_rect) = render(&mut view, &mut state, vec![]);
		assert!(
			text.iter()
				.any(|(value, _)| value.contains(warning_text.as_str())),
			"microphone unavailable warning should initially be visible: {text:?}"
		);
		assert!(
			text.iter().any(|(value, _)| value == &choose_input),
			"choose input action should accompany the warning"
		);
		let center = dismiss_rect
			.expect("dismiss button should be exposed with accessible label")
			.center();
		for pressed in [true, false] {
			let _ = render(
				&mut view,
				&mut state,
				vec![
					egui::Event::PointerMoved(center),
					egui::Event::PointerButton {
						pos: center,
						button: egui::PointerButton::Primary,
						pressed,
						modifiers: egui::Modifiers::NONE,
					},
				],
			);
		}
		assert!(view.voice_microphone_notice_dismissed);

		let (after_text, after_dismiss) = render(&mut view, &mut state, vec![]);
		assert!(
			!after_text
				.iter()
				.any(|(value, _)| value.contains(warning_text.as_str())),
			"dismissed warning should stay hidden while outage continues"
		);
		assert!(
			!after_text.iter().any(|(value, _)| value == &choose_input),
			"choose input action should also hide when warning is dismissed"
		);
		assert!(
			after_dismiss.is_none(),
			"dismiss button should disappear along with the banner"
		);

		// Recovery (or ending the call) resets the dismissal so a future outage alerts again.
		view.voice_microphone_unavailable = false;
		ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(1120.0, 760.0),
				)),
				..Default::default()
			},
			|ui| {
				let _ = view.show(ui, &mut state);
			},
		)
		.drop_without_applying_deltas();
		assert!(!view.voice_microphone_notice_dismissed);

		view.voice_microphone_unavailable = true;
		let (reappeared_text, reappeared_dismiss) = render(&mut view, &mut state, vec![]);
		assert!(
			reappeared_text
				.iter()
				.any(|(value, _)| value.contains(warning_text.as_str())),
			"warning should reappear on a subsequent microphone outage"
		);
		assert!(reappeared_dismiss.is_some());
	}

	#[test]
	fn voice_audio_controls_omit_separate_media_output_selector() {
		use crate::test_ui::logical_text as labels;
		let ctx = egui::Context::default();
		crate::fonts::install(&ctx);
		crate::design::apply(&ctx);
		let mut view = crate::MessagingUi {
			voice_available: true,
			voice_device_status: "Audio devices loaded",
			voice_inputs: vec![("mic-1".into(), "Synthetic Mic".into())],
			voice_outputs: vec![("spk-1".into(), "Synthetic Speakers".into())],
			..Default::default()
		};
		let mut output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(720.0, 480.0),
				)),
				..Default::default()
			},
			|ui| {
				egui::CentralPanel::default().show(ui, |ui| {
					view.voice_audio_controls(ui);
				});
			},
		);
		output.textures_delta.clear();
		let mut texts = Vec::new();
		for shape in &output.shapes {
			labels(&shape.shape, &mut texts);
		}
		let mic_label = crate::i18n::translate("voice-voice-audio-controls-microphone");
		let speakers_label = crate::i18n::translate("voice-voice-audio-controls-speakers");
		assert!(
			texts.iter().any(|(text, _)| text == &mic_label),
			"Microphone label should be rendered: {texts:?}"
		);
		assert!(
			texts.iter().any(|(text, _)| text == &speakers_label),
			"Speakers label should be rendered: {texts:?}"
		);
		assert!(
			!texts.iter().any(|(text, _)| text == "Media output"),
			"Separate Media output control must not be rendered: {texts:?}"
		);
	}

	#[test]
	fn focused_stream_stage_has_zero_overlapping_bottom_right_buttons() {
		let mut state = test_support::voice_demo_state();
		let channel = state.voice.active.as_ref().unwrap().channel;
		let streamer = state
			.voice
			.roster
			.iter()
			.find(|e| e.channel == channel && e.participant.streaming)
			.map(|e| e.participant.user)
			.unwrap_or(Id(2));
		state.voice.active.as_mut().unwrap().watched_streams =
			vec![client_core::voice::WatchedStream::new(streamer)];
		let mut view = MessagingUi {
			voice_focus: Some(StageFocus::Stream(streamer)),
			voice_popout_available: true,
			..MessagingUi::default()
		};
		let ctx = egui::Context::default();
		ctx.enable_accesskit();
		crate::design::apply(&ctx);
		let mut commands = Vec::new();
		let mut button_rects = Vec::new();
		for step in 0..2 {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(960.0, 620.0),
					)),
					time: Some(f64::from(step) * 0.1),
					focused: true,
					events: vec![egui::Event::PointerMoved(egui::pos2(480.0, 310.0))],
					..Default::default()
				},
				|ui| {
					egui::CentralPanel::default().show(ui, |ui| {
						view.voice_channel(ui, &mut state, channel, &mut commands);
					});
				},
			);
			if step == 1
				&& let Some(update) = output.platform_output.accesskit_update.as_ref()
			{
				for (_, node) in &update.nodes {
					if node.role() == egui::accesskit::Role::Button
						&& let Some(bounds) = node.bounds()
					{
						let rect = egui::Rect::from_min_max(
							egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
							egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
						);
						// Collect bottom-bar buttons (excluding the full-stage video tile itself).
						if rect.top() >= 520.0 && rect.width() < 200.0 {
							button_rects.push((node.label().unwrap_or_default().to_owned(), rect));
						}
					}
				}
			}
			output.drop_without_applying_deltas();
		}
		assert!(
			button_rects.len() >= 6,
			"expected unified bottom call/stream buttons to render: {button_rects:?}"
		);
		for i in 0..button_rects.len() {
			for j in (i + 1)..button_rects.len() {
				let a = button_rects[i].1.shrink(1.0);
				let b = button_rects[j].1.shrink(1.0);
				assert!(
					!a.intersects(b),
					"bottom controls overlap: {:?} vs {:?}",
					button_rects[i],
					button_rects[j]
				);
			}
		}
	}

	#[test]
	fn per_streamer_volume_and_mute_never_bleed_globally() {
		let mut ui = MessagingUi::default();
		let streamer_a = Id(101);
		let streamer_b = Id(202);
		ui.set_voice_stream_volume_for(streamer_a, 40);
		ui.set_voice_stream_muted_for(streamer_a, true);
		assert_eq!(ui.voice_stream_level_for(streamer_a), 40);
		assert!(ui.voice_stream_muted_for(streamer_a));
		assert_eq!(ui.voice_stream_volume_for(streamer_a), 0);
		assert_eq!(
			ui.voice_stream_level_for(streamer_b),
			100,
			"other streamer volume must stay at 100"
		);
		assert!(
			!ui.voice_stream_muted_for(streamer_b),
			"other streamer mute state must stay false"
		);
		assert_eq!(ui.voice_stream_volume_for(streamer_b), 100);
	}

	#[test]
	fn disable_incoming_cameras_blocks_cameras_without_blocking_watched_streams() {
		let mut state = test_support::voice_demo_state();
		let channel = state.voice.active.as_ref().unwrap().channel;
		let remote = state
			.voice
			.roster
			.iter()
			.find(|e| {
				e.channel == channel
					&& state
						.user
						.as_ref()
						.is_none_or(|u| u.id != e.participant.user)
			})
			.map(|e| e.participant.user)
			.unwrap();
		state.voice.active.as_mut().unwrap().watched_streams =
			vec![client_core::voice::WatchedStream::new(remote)];
		let mut ui = MessagingUi::default();
		ui.set_voice_video_disabled(Id(999), true);
		assert!(!ui.voice_remote_video_blocked(remote));
		ui.disable_incoming_cameras = true;
		assert!(ui.voice_remote_video_blocked(remote));
		// Watched Go Live stream stays active even while incoming cameras are globally disabled.
		assert!(ui.tile_has_video(&state, channel, &Tile::Stream(remote)));
		// Toggling global disable back off preserves per-user overrides.
		ui.disable_incoming_cameras = false;
		assert!(!ui.voice_remote_video_blocked(remote));
		assert!(ui.voice_video_disabled(Id(999)));
	}

	#[test]
	fn stage_chrome_reveal_auto_hides_after_idle_with_zero_repaints() {
		let ctx = egui::Context::default();
		let mut view = MessagingUi::default();
		let stage = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
		let mut reveal = 0.0;
		// Let egui finish its initial two-frame context warm-up before checking repaint delays.
		for t in [0.0, 0.1] {
			let warm = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(stage),
					time: Some(t),
					..Default::default()
				},
				|ui| {
					reveal = view.stage_chrome_reveal(ui, stage, false, "auto-hide-test", true);
				},
			);
			warm.drop_without_applying_deltas();
		}
		// Pointer moves inside focused stage at t = 1.0 -> chrome becomes visible.
		let out1 = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(stage),
				time: Some(1.0),
				events: vec![egui::Event::PointerMoved(egui::pos2(300.0, 200.0))],
				..Default::default()
			},
			|ui| {
				reveal = view.stage_chrome_reveal(ui, stage, false, "auto-hide-test", true);
			},
		);
		out1.drop_without_applying_deltas();
		// Let the 0.15 s fade-in and pointer-event passes settle before measuring the hide timer.
		for t in [1.2, 1.3] {
			let settle = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(stage),
					time: Some(t),
					..Default::default()
				},
				|ui| {
					reveal = view.stage_chrome_reveal(ui, stage, false, "auto-hide-test", true);
				},
			);
			settle.drop_without_applying_deltas();
		}
		assert_eq!(reveal, 1.0);
		// Settled visible frame schedules a single one-shot wake-up (~2.1 s), not a 60 Hz spin.
		let out_vis = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(stage),
				time: Some(1.4),
				..Default::default()
			},
			|ui| {
				reveal = view.stage_chrome_reveal(ui, stage, false, "auto-hide-test", true);
			},
		);
		assert_eq!(reveal, 1.0);
		let vis_repaint = out_vis
			.viewport_output
			.get(&egui::ViewportId::ROOT)
			.map(|vp| vp.repaint_delay)
			.unwrap_or(std::time::Duration::MAX);
		assert!(
			vis_repaint >= std::time::Duration::from_millis(1800)
				&& vis_repaint <= std::time::Duration::from_millis(2300),
			"visible chrome must schedule a one-shot ~2.1 s hide timer, got {vis_repaint:?}"
		);
		out_vis.drop_without_applying_deltas();
		// Same pointer position at t = 4.0 (> 2.5 s idle) initiates and finishes the 0.15 s fade-out.
		for t in [4.0, 4.3] {
			let out_fade = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(stage),
					time: Some(t),
					..Default::default()
				},
				|ui| {
					reveal = view.stage_chrome_reveal(ui, stage, false, "auto-hide-test", true);
				},
			);
			out_fade.drop_without_applying_deltas();
		}
		// After the 0.15 s fade settles (t = 4.5), chrome is hidden with zero scheduled repaints.
		let out3 = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(stage),
				time: Some(4.5),
				..Default::default()
			},
			|ui| {
				reveal = view.stage_chrome_reveal(ui, stage, false, "auto-hide-test", true);
			},
		);
		assert_eq!(reveal, 0.0);
		let repaint = out3
			.viewport_output
			.get(&egui::ViewportId::ROOT)
			.map(|vp| vp.repaint_delay)
			.unwrap_or(std::time::Duration::MAX);
		assert_eq!(
			repaint,
			std::time::Duration::MAX,
			"hidden focused chrome must not schedule idle repaints"
		);
		out3.drop_without_applying_deltas();
	}

	#[test]
	fn multi_stream_stage_supports_four_independent_streams_with_non_overlapping_hover_controls() {
		crate::i18n::set_current(crate::i18n::Language::English);
		let mut state = test_support::voice_demo_state();
		let channel = state.voice.active.as_ref().unwrap().channel;
		let guild = state.voice.active.as_ref().unwrap().guild.unwrap_or(Id(10));
		let request = state.voice.active.as_ref().unwrap().request;
		for id in [Id(2), Id(3), Id(4), Id(5), Id(6)] {
			if let Some(entry) = state
				.voice
				.roster
				.iter_mut()
				.find(|e| e.channel == channel && e.participant.user == id)
			{
				entry.participant.streaming = true;
			} else {
				state.voice.roster.push(RosterEntry {
					guild,
					channel,
					participant: Participant {
						user: id,
						muted: false,
						deafened: false,
						server_muted: false,
						server_deafened: false,
						stage: Default::default(),
						video: false,
						streaming: true,
					},
					member: Some(model::Member {
						roles: Vec::new(),
						user: model::User {
							member_avatar: None,
							username: None,
							id,
							name: format!("Streamer {}", id.0),
							avatar: None,
							webhook: false,
							kind: Default::default(),
							discriminator: 0,
							primary_guild: None,
							cosmetics: None,
						},
						nick: None,
						status: None,
						custom_status: None,
						custom_status_emoji: None,
						activities: Vec::new(),
						clients: model::ClientPlatforms::default(),
					}),
				});
			}
			let call = state.voice.active.as_mut().unwrap();
			if let Some(p) = call.participants.iter_mut().find(|p| p.user == id) {
				p.streaming = true;
			} else {
				call.participants.push(Participant {
					user: id,
					muted: false,
					deafened: false,
					server_muted: false,
					server_deafened: false,
					stage: Default::default(),
					video: false,
					streaming: true,
				});
			}
		}
		let mut view = MessagingUi {
			voice_popout_available: true,
			..MessagingUi::default()
		};
		// 1st watched stream enlarges to single focus.
		view.watch_request = Some((state.generation, channel, request, Id(2)));
		view.apply_watch_request(&mut state);
		assert_eq!(view.voice_focus, Some(StageFocus::Stream(Id(2))));
		// 2nd..4th watched streams switch into multi-pin spotlight grid with all 4 pinned.
		for id in [Id(3), Id(4), Id(5)] {
			view.watch_request = Some((state.generation, channel, request, id));
			view.apply_watch_request(&mut state);
		}
		assert_eq!(
			state.voice.active.as_ref().unwrap().watched_streams.len(),
			4
		);
		assert!(view.voice_focus.is_none());
		assert_eq!(view.voice_pinned_tiles.len(), 4);
		// 5th stream reports the 4-stream limit cleanly.
		assert_eq!(
			stream_preview_watch_state(&state, channel, Id(6)),
			(false, "voice-stream-limit-reached")
		);
		// Per-stream pause and volume stay independent across the 4 streams.
		let scope2 = (state.generation, channel, request, Id(2));
		let scope3 = (state.generation, channel, request, Id(3));
		view.set_voice_stream_paused_local_for(scope2, true);
		view.set_voice_stream_volume_for(Id(3), 45);
		assert!(view.voice_stream_paused_local_for(scope2));
		assert!(!view.voice_stream_paused_local_for(scope3));
		assert_eq!(view.voice_stream_volume_for(Id(2)), 100);
		assert_eq!(view.voice_stream_volume_for(Id(3)), 45);
		// Render the 4-stream grid with pointer hovered over the top-left tile and verify compact hover buttons never overlap.
		let ctx = egui::Context::default();
		ctx.enable_accesskit();
		crate::design::apply(&ctx);
		let mut commands = Vec::new();
		let mut hover_buttons = Vec::new();
		for step in 0..2 {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(1040.0, 680.0),
					)),
					time: Some(f64::from(step) * 0.1),
					focused: true,
					events: vec![egui::Event::PointerMoved(egui::pos2(260.0, 170.0))],
					..Default::default()
				},
				|ui| {
					egui::CentralPanel::default().show(ui, |ui| {
						view.voice_channel(ui, &mut state, channel, &mut commands);
					});
				},
			);
			if step == 1
				&& let Some(update) = output.platform_output.accesskit_update.as_ref()
			{
				for (_, node) in &update.nodes {
					if node.role() == egui::accesskit::Role::Button
						&& let Some(bounds) = node.bounds()
					{
						let rect = egui::Rect::from_min_max(
							egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
							egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
						);
						if rect.width() <= 32.0 && rect.height() <= 32.0 && rect.top() < 320.0 {
							hover_buttons.push((node.label().unwrap_or_default().to_owned(), rect));
						}
					}
				}
			}
			output.drop_without_applying_deltas();
		}
		assert_eq!(
			hover_buttons.len(),
			4,
			"expected 4 compact tile hover buttons on hovered multi-stream tile: {hover_buttons:?}"
		);
		for i in 0..hover_buttons.len() {
			for j in (i + 1)..hover_buttons.len() {
				assert!(
					!hover_buttons[i]
						.1
						.shrink(0.5)
						.intersects(hover_buttons[j].1.shrink(0.5)),
					"tile hover buttons overlap: {:?} vs {:?}",
					hover_buttons[i],
					hover_buttons[j]
				);
			}
		}
		// Stopping only streamer 3 leaves the other 3 watched streams intact.
		view.stop_watch_scope = Some(scope3);
		view.apply_watch_request(&mut state);
		let call = state.voice.active.as_ref().unwrap();
		assert_eq!(call.watched_streams.len(), 3);
		assert!(!call.is_watching(Id(3)));
		assert!(call.is_watching(Id(2)) && call.is_watching(Id(4)) && call.is_watching(Id(5)));
	}
}
