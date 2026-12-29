//! Shared modal chrome.
//!
//! Every dialog in the app — confirmations, channel editors, invite pickers, the settings
//! shells — uses the same surface, header, section padding, footer strip and action buttons
//! from this module. Colours and type come from [`crate::design`]; nothing here introduces a
//! second theme.
//!
//! ```ignore
//! let response = dialog::Dialog::new("delete-channel", &crate::i18n::translate("dialog-module-delete-channel"))
//!     .danger()
//!     .show(ctx, |d| {
//!         d.content(|ui| { ui.label(&crate::i18n::translate("dialog-module-this-cannot-be-undone")); });
//!         d.footer(|ui| {
//!             confirmed = dialog::action(ui, "dialog-module-delete", dialog::Action::Danger).clicked();
//!             cancelled = dialog::action(ui, "dialog-module-cancel", dialog::Action::Neutral).clicked();
//!         });
//!     });
//! ```
use crate::{design, icons};
use egui::{Color32, RichText, Stroke};

// Dialog-flavoured names for the shared primitives, so call sites read as dialog chrome.
pub use crate::design::{ButtonKind as Action, button as action};
pub use crate::design::{Level, hint, input, label, notice};

/// Corner radius of a dialog surface.
pub const RADIUS: u8 = 16;
/// Horizontal padding of dialog content. The footer strip bleeds back over it.
pub const PAD: f32 = 20.0;
/// Standard width for confirmations and compact forms.
pub const WIDTH_STANDARD: f32 = 440.0;
/// Wide width for editors, directories, and multi-column dialogs.
pub const WIDTH_WIDE: f32 = 600.0;

/// Whether a dialog's confirming action is destructive.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Tone {
	#[default]
	Neutral,
	Danger,
}

/// The standard dialog surface: raised fill, hairline border, shadow and no inner margin so
/// the footer can run the full width.
pub fn frame(ctx: &egui::Context) -> egui::Frame {
	let colors = design::palette_for(ctx);
	egui::Frame::new()
		.fill(colors.chat.to_opaque())
		.stroke(Stroke::new(1.0, colors.border))
		.corner_radius(RADIUS)
		.shadow(ctx.style_of(ctx.theme()).visuals.window_shadow)
		.inner_margin(0)
}

/// Backdrop that dims the app behind a dialog.
pub fn backdrop(ctx: &egui::Context) -> Color32 {
	if design::palette_for(ctx).is_dark() {
		Color32::from_black_alpha(150)
	} else {
		Color32::from_black_alpha(92)
	}
}

/// A modal dialog with the shared header, body and footer chrome.
pub struct Dialog {
	id: egui::Id,
	title: String,
	subtitle: Option<String>,
	tone: Tone,
	icon: Option<icons::Icon>,
	width: f32,
	dismissable: bool,
}

/// Outcome of [`Dialog::show`].
pub struct Response<R> {
	pub inner: R,
	/// The close button, the Escape key or a backdrop click asked to dismiss the dialog.
	pub close: bool,
}

impl Dialog {
	/// `id` only needs to be unique among dialogs; `title` is the header text.
	pub fn new(id: impl std::hash::Hash + std::fmt::Debug, title: impl Into<String>) -> Self {
		Self {
			id: egui::Id::unique(id),
			title: title.into(),
			subtitle: None,
			tone: Tone::Neutral,
			icon: None,
			width: WIDTH_STANDARD,
			dismissable: true,
		}
	}
	/// Supporting line under the title. Keep it to one sentence.
	pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
		self.subtitle = Some(subtitle.into());
		self
	}
	/// Muted glyph shown before the title, naming what the dialog is about.
	pub fn icon(mut self, icon: icons::Icon) -> Self {
		self.icon = Some(icon);
		self
	}
	/// Marks the dialog destructive: the header gains a tinted warning glyph.
	pub fn danger(mut self) -> Self {
		self.tone = Tone::Danger;
		self
	}
	/// Preferred width; always clamped to the viewport.
	pub fn width(mut self, width: f32) -> Self {
		self.width = width;
		self
	}
	pub fn show<R>(self, ctx: &egui::Context, add: impl FnOnce(&mut Body<'_>) -> R) -> Response<R> {
		self.show_inner(ctx, None::<fn(&mut egui::Ui)>, add)
	}
	/// Places search or action controls in their own row below the title.
	pub fn show_with_toolbar<R>(
		self,
		ctx: &egui::Context,
		add: impl FnOnce(&mut Body<'_>) -> R,
		toolbar: impl FnOnce(&mut egui::Ui),
	) -> Response<R> {
		self.show_inner(ctx, Some(toolbar), add)
	}
	fn show_inner<R, T>(
		self,
		ctx: &egui::Context,
		toolbar: Option<T>,
		add: impl FnOnce(&mut Body<'_>) -> R,
	) -> Response<R>
	where
		T: FnOnce(&mut egui::Ui),
	{
		let Self {
			id,
			title,
			subtitle,
			tone,
			icon,
			width,
			dismissable,
		} = self;
		let available = ctx.content_rect().size();
		let width = width.min((available.x - 32.0).max(0.0));
		let mut close = false;
		let mut toolbar = toolbar;
		let modal = egui::Modal::new(id)
			.backdrop_color(backdrop(ctx))
			.frame(frame(ctx))
			.show(ctx, |ui| {
				ui.set_width(width);
				ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
				ui.spacing_mut().item_spacing.y = 8.0;
				close |= if let Some(toolbar) = toolbar.take() {
					toolbar_header(ui, &title, tone, icon, dismissable, toolbar)
				} else {
					header(ui, &title, subtitle.as_deref(), tone, icon, dismissable)
				};
				let mut body = Body {
					ui,
					available_height: available.y,
					footer_drawn: false,
				};
				let inner = add(&mut body);
				if !body.footer_drawn {
					body.ui.add_space(PAD);
				}
				inner
			});
		// A centred modal positions itself from the previous pass's size, so the first pass
		// after opening would paint the dialog off-centre. Re-run instead of showing the jump.
		let size = modal.response.rect.size();
		let key = id.with("dialog-size");
		let settled = ctx
			.data(|data| data.get_temp::<egui::Vec2>(key))
			.is_some_and(|previous| (previous - size).length() < 0.5);
		if !settled {
			ctx.data_mut(|data| data.insert_temp(key, size));
			if !ctx.will_discard() {
				ctx.request_discard("dialog layout settling");
			}
		}
		let close = close || modal.should_close();
		Response {
			inner: modal.inner,
			close,
		}
	}
}

/// Cursor inside an open [`Dialog`]: content sections first, then at most one footer.
pub struct Body<'a> {
	ui: &'a mut egui::Ui,
	available_height: f32,
	footer_drawn: bool,
}

impl Body<'_> {
	pub fn available_height(&self) -> f32 {
		self.available_height
	}
	/// Padded content block. Call once per logical section.
	pub fn content<R>(&mut self, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
		egui::Frame::new()
			.inner_margin(egui::Margin {
				left: PAD as i8,
				right: PAD as i8,
				top: 0,
				bottom: 0,
			})
			.show(self.ui, |ui| {
				ui.set_width(ui.available_width());
				add(ui)
			})
			.inner
	}
	/// Padded content that scrolls once it outgrows the viewport. `reserved` is the vertical
	/// space the header and footer need.
	pub fn scroll<R>(&mut self, reserved: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
		let max = (self.available_height - reserved).clamp(120.0, 620.0);
		self.content(|ui| {
			egui::ScrollArea::vertical()
				.max_height(max)
				.auto_shrink([false, true])
				.animated(false)
				.show(ui, |ui| {
					ui.set_width(ui.available_width());
					add(ui)
				})
				.inner
		})
	}
	/// Full-bleed action strip pinned under the content. Add the confirming action first: the
	/// strip lays its children out from the right edge.
	pub fn footer<R>(&mut self, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
		self.footer_drawn = true;
		let colors = design::palette(self.ui);
		self.ui.add_space(PAD - 8.0);
		let resp = egui::Frame::new()
			.fill(colors.sidebar.to_opaque())
			.corner_radius(egui::CornerRadius {
				nw: 0,
				ne: 0,
				sw: RADIUS,
				se: RADIUS,
			})
			.inner_margin(egui::Margin {
				left: PAD as i8,
				right: PAD as i8,
				top: 16,
				bottom: 16,
			})
			.show(self.ui, |ui| {
				ui.set_width(ui.available_width());
				ui.spacing_mut().item_spacing.x = 8.0;
				// A right-to-left row with centred children fills all the height it is offered.
				// Inside a modal that is the previous frame's size, so a plain `with_layout`
				// made the strip keep the height of the tallest page shown so far. Offer one
				// button row instead; taller children still grow it.
				let size = egui::vec2(ui.available_width(), design::BUTTON_HEIGHT);
				ui.allocate_ui_with_layout(
					size,
					egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true),
					add,
				)
				.inner
			});
		self.ui.painter().hline(
			resp.response.rect.x_range(),
			resp.response.rect.top() + 0.5,
			Stroke::new(1.0, colors.border),
		);
		resp.inner
	}
}

/// Where a [`SettingsShell`] asks its caller to draw.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShellRegion {
	/// The page list. `compact` when the window is too narrow for a sidebar: draw the pages
	/// inline above the body instead.
	Navigation { compact: bool },
	/// Unsaved-change bars pinned under the page. Requested only while
	/// [`SettingsShell::save_bar`] is on; frame each bar with [`save_bar_frame`].
	SaveBar,
	/// The selected page. Use [`settings_page`] unless the page scrolls itself.
	Body,
}

/// Full-window settings layer shared by server and channel settings: a sidebar of pages, the
/// round ESC close control, the page body and a Discord-style floating save bar. Its size
/// depends only on the viewport, so switching pages never resizes it.
pub struct SettingsShell {
	id: egui::Id,
	save_bar: bool,
	allow_escape: bool,
}

impl SettingsShell {
	pub fn new(id: impl std::hash::Hash + std::fmt::Debug) -> Self {
		Self {
			id: egui::Id::unique(id),
			save_bar: false,
			allow_escape: true,
		}
	}
	/// Show the save bar region under the page this frame.
	pub fn save_bar(mut self, visible: bool) -> Self {
		self.save_bar = visible;
		self
	}
	/// Allow Escape to dismiss this shell when no foreground overlay owns it.
	pub fn allow_escape(mut self, allow: bool) -> Self {
		self.allow_escape = allow;
		self
	}
	/// Draws the layer, calling `add` once per region. Returns whether the close control, the
	/// Escape key or a backdrop click asked to dismiss it.
	pub fn show(
		self,
		ctx: &egui::Context,
		mut add: impl FnMut(&mut egui::Ui, ShellRegion),
	) -> bool {
		let Self {
			id,
			save_bar,
			allow_escape,
		} = self;
		let colors = design::palette_for(ctx);
		let screen = ctx.content_rect();
		let wide = screen.width() >= 720.0;
		let mut close = false;
		// Full-window opaque workspace sheet (matching Discord desktop's settings layer) so
		// an unavoidable dialog over Settings never stacks two dark modal backdrops.
		// Still registers its layer as the modal layer so workspace shortcuts stay blocked.
		let area_builder = egui::Area::new(id)
			.kind(egui::UiKind::Modal)
			.order(egui::Order::Foreground)
			.fixed_pos(screen.min)
			.sense(egui::Sense::hover())
			.interactable(true);
		let is_top_modal = ctx.memory_mut(|mem| {
			mem.set_modal_layer(area_builder.layer());
			mem.top_modal_layer() == Some(area_builder.layer())
		});
		let any_popup_open = egui::Popup::is_any_open(ctx);
		let area = area_builder.show(ctx, |ui| {
			ui.set_min_size(screen.size());
			ui.set_max_size(screen.size());
			let mut blocker = ui.new_child(
				egui::UiBuilder::new()
					.sense(egui::Sense::CLICK | egui::Sense::DRAG)
					.max_rect(screen),
			);
			blocker.set_min_size(screen.size());
			let _ = blocker.response();
			ui.painter().rect_filled(screen, 0, colors.chat.to_opaque());
			let inner_width = screen.width().min(1160.0);
			let inner_rect = egui::Rect::from_center_size(
				screen.center(),
				egui::vec2(inner_width, screen.height()),
			);
			if wide {
				let sidebar_right = inner_rect.left() + 232.0;
				let sidebar_bg = egui::Rect::from_min_max(
					screen.left_top(),
					egui::pos2(sidebar_right, screen.bottom()),
				);
				ui.painter()
					.rect_filled(sidebar_bg, 0, colors.sidebar.to_opaque());
				ui.painter().vline(
					sidebar_right - 0.5,
					screen.y_range(),
					Stroke::new(1.0, colors.border),
				);
			}
			ui.scope_builder(egui::UiBuilder::new().max_rect(inner_rect), |ui| {
				ui.set_width(inner_width);
				ui.set_height(screen.height());
				ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
				ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
				if wide {
					egui::Panel::left(id.with("navigation"))
						.exact_size(232.0)
						.resizable(false)
						.show_separator_line(false)
						.frame(
							egui::Frame::new()
								.fill(colors.sidebar.to_opaque())
								.inner_margin(egui::Margin::symmetric(12, 24)),
						)
						.show(ui, |ui| {
							// Long page lists (and short windows) scroll instead of clipping
							// the destructive entry at the bottom.
							egui::ScrollArea::vertical()
								.id_salt(id.with("navigation-scroll"))
								.auto_shrink([false, false])
								.show(ui, |ui| add(ui, ShellRegion::Navigation { compact: false }));
						});
				}
				egui::CentralPanel::default()
					.frame(
						egui::Frame::new()
							.fill(colors.chat.to_opaque())
							.inner_margin(egui::Margin {
								left: if wide { 32 } else { 16 },
								right: if wide { 64 } else { 16 },
								top: if wide { 36 } else { 16 },
								bottom: 24,
							}),
					)
					.show(ui, |ui| {
						if wide {
							let rect = egui::Rect::from_min_size(
								ui.max_rect().right_top() + egui::vec2(16.0, 0.0),
								egui::vec2(40.0, 64.0),
							);
							let mut close_ui = ui.new_child(
								egui::UiBuilder::new()
									.id_salt("settings-close")
									.max_rect(rect),
							);
							close = crate::settings::close_control(&mut close_ui).clicked();
						} else {
							ui.horizontal_top(|ui| {
								let width = (ui.available_width() - 48.0).max(0.0);
								ui.allocate_ui_with_layout(
									egui::vec2(width, 0.0),
									egui::Layout::top_down(egui::Align::Min),
									|ui| {
										ui.set_width(width);
										add(ui, ShellRegion::Navigation { compact: true });
									},
								);
								close = crate::settings::close_control(ui).clicked();
							});
							ui.add_space(8.0);
						}
						if save_bar {
							egui::Panel::bottom(id.with("save-bar"))
								.frame(egui::Frame::NONE)
								.show_separator_line(false)
								.resizable(false)
								.show(ui, |ui| {
									let width =
										ui.available_width().min(design::SETTINGS_CONTENT_WIDTH);
									ui.set_max_width(width);
									add(ui, ShellRegion::SaveBar);
								});
						}
						let body_width = ui.available_width().min(design::SETTINGS_CONTENT_WIDTH);
						ui.scope(|ui| {
							ui.set_max_width(body_width);
							add(ui, ShellRegion::Body);
						});
					});
			});
		});
		let escape_close = allow_escape
			&& is_top_modal
			&& !any_popup_open
			&& ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
		close || area.response.should_close() || escape_close
	}
}

/// Floating card around one unsaved-changes bar inside a [`SettingsShell`].
pub fn save_bar_frame(ctx: &egui::Context) -> egui::Frame {
	let colors = design::palette_for(ctx);
	egui::Frame::new()
		.fill(colors.base.to_opaque())
		.stroke(Stroke::new(1.0, colors.border))
		.corner_radius(design::RADIUS_OVERLAY)
		.shadow(ctx.style_of(ctx.theme()).visuals.window_shadow)
		.inner_margin(egui::Margin::symmetric(12, 8))
		.outer_margin(egui::Margin {
			left: 0,
			right: 0,
			top: 8,
			bottom: 8,
		})
}

/// Scrolling body of one settings page at a fixed width, so the page cannot widen the shell.
pub fn settings_page<R>(
	ui: &mut egui::Ui,
	id_salt: impl std::hash::Hash + std::fmt::Debug,
	add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
	let lane = ui.scope_id();
	settings_signal(ui, lane, egui::Id::unique(&id_salt));
	egui::ScrollArea::vertical()
		.id_salt(id_salt)
		.auto_shrink([false, false])
		.show(ui, |ui| {
			let width = ui.available_width().min(design::SETTINGS_CONTENT_WIDTH);
			ui.set_max_width(width);
			fixed_width(ui, |ui| {
				let inner = add(ui);
				ui.add_space(24.0);
				inner
			})
		})
		.inner
}

/// Fixed gap before the settings content. Only the accent line moves; form text,
/// focus rings and mounted controls paint at full strength from the first frame.
pub fn settings_signal(ui: &mut egui::Ui, lane: egui::Id, page: egui::Id) {
	let (rect, _) =
		ui.allocate_exact_size(egui::vec2(ui.available_width(), 4.0), egui::Sense::hover());
	design::destination_signal(ui, lane, page, rect.translate(egui::vec2(0.0, -2.0)));
}

/// Destructive entry at the bottom of a settings sidebar, such as "Delete Server".
pub fn danger_nav_item(ui: &mut egui::Ui, label: &str) -> egui::Response {
	danger_nav_item_with_icon(ui, label, Some(icons::Icon::Trash))
}

/// Destructive sidebar row with an optional trailing glyph (for example "Delete Server" or "Log Out").
pub fn danger_nav_item_with_icon(
	ui: &mut egui::Ui,
	label: &str,
	icon: Option<icons::Icon>,
) -> egui::Response {
	let label = crate::i18n::translate_if_key(label);
	let colors = design::palette(ui);
	let enabled = ui.is_enabled();
	let (rect, response) = ui.allocate_exact_size(
		egui::vec2(ui.available_width(), design::ROW_HEIGHT),
		egui::Sense::click(),
	);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &label));
	let tint = if enabled {
		colors.danger
	} else {
		colors.danger.gamma_multiply(0.45)
	};
	if enabled && (response.hovered() || response.has_focus()) {
		ui.painter().rect_filled(
			rect,
			design::RADIUS_CONTROL,
			colors.danger.gamma_multiply(0.16),
		);
	}
	design::focus_outline(ui, &response, design::RADIUS_CONTROL);
	let trailing = if icon.is_some() { 46.0 } else { 24.0 };
	let mut job = egui::text::LayoutJob::simple_singleline(
		label.clone(),
		egui::FontId::new(design::FONT_CHAT, design::medium_family(ui.ctx())),
		tint,
	);
	job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - trailing).max(0.0));
	let galley = ui.painter().layout_job(job);
	let elided = galley.elided;
	ui.painter().galley(
		egui::pos2(rect.left() + 12.0, rect.center().y - galley.size().y * 0.5),
		galley,
		tint,
	);
	if let Some(icon) = icon {
		icons::paint(
			ui.painter(),
			icon,
			egui::Rect::from_center_size(
				egui::pos2(rect.right() - 17.0, rect.center().y),
				egui::Vec2::splat(18.0),
			),
			tint,
		);
	}
	if elided {
		response.on_hover_text(label)
	} else {
		response
	}
}

/// Lays `add` out at exactly the available width and reports only that width to the parent,
/// so a child that overflows cannot widen the surrounding dialog from one page to the next.
pub fn fixed_width<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
	let available = ui.available_rect_before_wrap();
	let width = available.width();
	let top_left = available.min;
	let mut child = ui.new_child(
		egui::UiBuilder::new()
			.id_salt("fixed-width")
			.max_rect(available)
			.layout(*ui.layout()),
	);
	child.set_width(width);
	let inner = add(&mut child);
	let height = child.min_rect().height();
	ui.advance_cursor_after_rect(egui::Rect::from_min_size(
		top_left,
		egui::vec2(width, height),
	));
	inner
}

fn toolbar_header(
	ui: &mut egui::Ui,
	title: &str,
	tone: Tone,
	icon: Option<icons::Icon>,
	dismissable: bool,
	toolbar: impl FnOnce(&mut egui::Ui),
) -> bool {
	let close = header(ui, title, None, tone, icon, dismissable);
	egui::Frame::new()
		.inner_margin(egui::Margin::symmetric(PAD as i8, 0))
		.show(ui, toolbar);
	ui.add_space(8.0);
	close
}

fn header_icon(ui: &mut egui::Ui, tone: Tone, icon: Option<icons::Icon>, colors: &design::Palette) {
	if tone == Tone::Danger {
		let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(32.0), egui::Sense::hover());
		ui.painter().rect_filled(
			rect,
			design::RADIUS_CONTROL,
			colors.danger.gamma_multiply(0.16),
		);
		icons::paint(
			ui.painter(),
			icons::Icon::ShieldWarning,
			rect.shrink(7.0),
			colors.danger,
		);
		ui.add_space(4.0);
	}
	if let Some(icon) = icon.filter(|_| tone != Tone::Danger) {
		let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(30.0), egui::Sense::hover());
		icons::paint(ui.painter(), icon, rect.shrink(3.0), colors.muted);
		ui.add_space(6.0);
	}
}

/// Title, optional subtitle and the round close control. Returns whether close was clicked.
fn header(
	ui: &mut egui::Ui,
	title: &str,
	subtitle: Option<&str>,
	tone: Tone,
	icon: Option<icons::Icon>,
	dismissable: bool,
) -> bool {
	let title = crate::i18n::translate_if_key(title);
	let subtitle = subtitle.map(crate::i18n::translate_if_key);
	let colors = design::palette(ui);
	let mut close = false;
	egui::Frame::new()
		.inner_margin(egui::Margin {
			left: PAD as i8,
			right: PAD as i8 - 4,
			top: PAD as i8,
			bottom: 4,
		})
		.show(ui, |ui| {
			ui.set_width(ui.available_width());
			ui.horizontal_top(|ui| {
				header_icon(ui, tone, icon, &colors);
				let close_width = if dismissable {
					30.0 + ui.spacing().item_spacing.x
				} else {
					0.0
				};
				let text_width = (ui.available_width() - close_width).max(1.0);
				ui.allocate_ui_with_layout(
					egui::vec2(text_width, 0.0),
					egui::Layout::top_down(egui::Align::Min),
					|ui| {
						ui.set_width(text_width);
						ui.spacing_mut().item_spacing.y = design::HEADING_GAP;
						ui.add(
							egui::Label::new(design::page_heading(ui, title, text_width < 360.0))
								.wrap(),
						);
						if let Some(subtitle) = subtitle {
							ui.add(egui::Label::new(design::supporting_text(ui, subtitle)).wrap());
						}
					},
				);
				if dismissable {
					ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
						close = icons::button(
							ui,
							icons::Icon::Close,
							30.0,
							&crate::i18n::translate("dialog-header-close-dialog-esc"),
						)
						.clicked();
					});
				}
			});
		});
	ui.add_space(8.0);
	close
}

/// Small confirmation dialog: one message and one confirming action.
pub struct Confirm {
	dialog: Dialog,
	message: String,
	confirm: String,
	cancel: String,
	tone: Tone,
	enabled: bool,
	note: Option<(Level, String)>,
}

/// What the user chose in a [`Confirm`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Choice {
	Confirmed,
	Cancelled,
}

impl Confirm {
	pub fn new(
		id: impl std::hash::Hash + std::fmt::Debug,
		title: impl Into<String>,
		message: impl Into<String>,
	) -> Self {
		Self::with_action(id, title, message, "components-field-confirm")
	}
	/// Constructs a confirmation dialog with an explicit verb+object confirming button label.
	pub fn with_action(
		id: impl std::hash::Hash + std::fmt::Debug,
		title: impl Into<String>,
		message: impl Into<String>,
		confirm_label: impl Into<String>,
	) -> Self {
		Self {
			dialog: Dialog::new(id, title).width(WIDTH_STANDARD),
			message: message.into(),
			confirm: confirm_label.into(),
			cancel: "dialog-module-cancel".to_owned(),
			tone: Tone::Neutral,
			enabled: true,
			note: None,
		}
	}
	/// Label of the confirming action.
	pub fn confirm_label(mut self, label: impl Into<String>) -> Self {
		self.confirm = label.into();
		self
	}
	pub fn cancel_label(mut self, label: impl Into<String>) -> Self {
		self.cancel = label.into();
		self
	}
	/// Style the confirming action as destructive.
	pub fn danger(mut self) -> Self {
		self.tone = Tone::Danger;
		self.dialog = self.dialog.danger();
		self
	}
	/// Disable the confirming action, e.g. while a save is still in flight.
	pub fn enabled(mut self, enabled: bool) -> Self {
		self.enabled = enabled;
		self
	}
	/// Extra callout under the message.
	pub fn note(mut self, level: Level, text: impl Into<String>) -> Self {
		self.note = Some((level, text.into()));
		self
	}
	/// Returns the choice once the user makes one, otherwise `None`.
	pub fn show(self, ctx: &egui::Context) -> Option<Choice> {
		let Self {
			dialog,
			message,
			confirm,
			cancel,
			tone,
			enabled,
			note,
		} = self;
		let message = crate::i18n::translate_if_key(&message);
		let dialog_id = dialog.id;
		let mut choice = None;
		let response = dialog.show(ctx, |d| {
			d.content(|ui| {
				let colors = design::palette(ui);
				ui.add(
					egui::Label::new(
						RichText::new(&message)
							.size(design::FONT_BODY)
							.color(colors.text),
					)
					.wrap(),
				);
				if let Some((level, text)) = &note {
					ui.add_space(12.0);
					notice(ui, *level, text);
				}
			});
			d.footer(|ui| {
				let kind = if tone == Tone::Danger {
					Action::Danger
				} else {
					Action::Primary
				};
				ui.add_enabled_ui(enabled, |ui| {
					if action(ui, &confirm, kind).clicked() {
						choice = Some(Choice::Confirmed);
					}
				});
				if action(ui, &cancel, Action::Neutral).clicked() {
					choice = Some(Choice::Cancelled);
				}
			});
		});
		if response.close {
			choice.get_or_insert(Choice::Cancelled);
		}
		enter_after_shown_frame(ctx, dialog_id, enabled, &mut choice);
		choice
	}
}

fn enter_after_shown_frame(
	ctx: &egui::Context,
	dialog_id: egui::Id,
	enabled: bool,
	choice: &mut Option<Choice>,
) {
	let key = dialog_id.with("shown-committed-frame");
	let frame = ctx.cumulative_frame_nr();
	let shown_committed_frame = ctx
		.data(|data| data.get_temp::<u64>(key))
		.is_some_and(|previous| previous + 1 == frame);
	if enabled
		&& shown_committed_frame
		&& choice.is_none()
		&& ctx.input_mut(|input| {
			let pressed = input.events.iter().any(|event| {
				matches!(
					event,
					egui::Event::Key {
						key: egui::Key::Enter,
						pressed: true,
						repeat: false,
						modifiers,
						..
					} if *modifiers == egui::Modifiers::NONE
				)
			});
			pressed && input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
		}) {
		*choice = Some(Choice::Confirmed);
	}
	if choice.is_some() {
		ctx.data_mut(|data| data.remove_temp::<u64>(key));
	} else if !ctx.will_discard() {
		ctx.data_mut(|data| data.insert_temp(key, frame));
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn long_toolbar_title_leaves_room_for_filter_below() {
		let ctx = egui::Context::default();
		let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 440.0));
		let mut filter = String::new();
		let mut field = egui::Rect::NOTHING;
		let mut content = egui::Rect::NOTHING;
		for _ in 0..3 {
			ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(screen),
					focused: true,
					..Default::default()
				},
				|_| {
					Dialog::new(
						"toolbar-layout",
						"Bereits archivierte Unterhaltungen durchsuchen",
					)
					.icon(icons::Icon::Thread)
					.show_with_toolbar(
						&ctx,
						|body| body.content(|ui| content = ui.label("Results").rect),
						|ui| field = input(ui, egui::TextEdit::singleline(&mut filter)).rect,
					);
				},
			)
			.drop_without_applying_deltas();
		}
		let modal = ctx
			.memory(|m| m.area_rect(egui::Id::unique("toolbar-layout")))
			.unwrap();
		assert!(
			modal.width() <= screen.width(),
			"dialog must not expand to fit its title"
		);
		assert!(modal.contains_rect(field) && field.width() >= 180.0);
		assert!(field.bottom() < content.top());
	}

	#[test]
	fn dialog_and_settings_shell_fit_small_viewports() {
		for size in [egui::vec2(180.0, 200.0), egui::vec2(640.0, 480.0)] {
			for shell in [false, true] {
				let ctx = egui::Context::default();
				let id = if shell {
					"small-settings"
				} else {
					"small-dialog"
				};
				for _ in 0..4 {
					let output = ctx.run_ui(
						egui::RawInput {
							screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
							focused: true,
							..Default::default()
						},
						|_| {
							if shell {
								SettingsShell::new(id).show(&ctx, |ui, region| match region {
									ShellRegion::Navigation { .. } => {
										ui.label("Menu");
									}
									ShellRegion::Body => {
										ui.label("Content");
									}
									ShellRegion::SaveBar => {}
								});
							} else {
								Dialog::new(id, "Title").show(&ctx, |body| {
									body.content(|ui| {
										ui.label("Content");
									});
								});
							}
						},
					);
					output.drop_without_applying_deltas();
				}
				let rect = ctx
					.memory(|memory| memory.area_rect(egui::Id::unique(id)))
					.unwrap();
				assert!(
					rect.width() <= size.x + 1.0,
					"{id}: {rect:?} exceeds {size:?}"
				);
				assert!(
					rect.height() <= size.y + 1.0,
					"{id}: {rect:?} exceeds {size:?}"
				);
			}
		}
	}
}
