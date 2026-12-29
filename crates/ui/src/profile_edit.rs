//! One bounded, session-only draft for the account's global profile.
use crate::{avatars::Avatars, design, icons};
use client_core::{Command, State};
use model::{Id, ProfileEdit, UserProfile};

#[derive(Clone, PartialEq, Eq)]
struct Draft {
	name: String,
	bio: String,
	pronouns: String,
	color: Option<u32>,
	/// `Some(Some(uri))` uploads a new picture, `Some(None)` removes the current one.
	avatar: Option<Option<String>>,
	banner: Option<Option<String>>,
	theme: Option<[u32; 2]>,
	name_style: Option<model::ProfileNameStyle>,
}
impl Draft {
	fn from_profile(profile: &UserProfile) -> Self {
		Self {
			name: profile.global_name.clone().unwrap_or_default(),
			bio: profile.bio.clone(),
			pronouns: profile.pronouns.clone(),
			color: profile.accent_color,
			avatar: None,
			banner: None,
			theme: profile.theme_colors,
			name_style: model::ProfileNameStyle::from_user(&profile.user),
		}
	}
	fn changes(&self, profile: &UserProfile) -> ProfileEdit {
		let name = (!self.name.is_empty()).then(|| self.name.clone());
		ProfileEdit {
			global_name: (name != profile.global_name).then_some(name),
			bio: (self.bio != profile.bio).then(|| self.bio.clone()),
			pronouns: (self.pronouns != profile.pronouns).then(|| self.pronouns.clone()),
			accent_color: (self.color != profile.accent_color).then_some(self.color),
			avatar: match &self.avatar {
				// Removing a picture the account does not have is not a change.
				Some(None) if profile.user.avatar.is_none() => None,
				other => other.clone(),
			},
			banner: match &self.banner {
				Some(None) if profile.banner.is_none() => None,
				other => other.clone(),
			},
			theme_colors: (self.theme != profile.theme_colors).then_some(self.theme),
			name_style: (self.name_style != model::ProfileNameStyle::from_user(&profile.user))
				.then(|| self.name_style.clone()),
		}
	}
	fn rebase(&mut self, before: &Self, fresh: &Self) {
		if self.name == before.name {
			self.name = fresh.name.clone();
		}
		if self.bio == before.bio {
			self.bio = fresh.bio.clone();
		}
		if self.pronouns == before.pronouns {
			self.pronouns = fresh.pronouns.clone();
		}
		if self.color == before.color {
			self.color = fresh.color;
		}
		if self.theme == before.theme {
			self.theme = fresh.theme;
		}
		if self.name_style == before.name_style {
			self.name_style.clone_from(&fresh.name_style);
		}
	}
}

/// What the preview card paints inside the avatar circle.
enum Picture<'a> {
	/// The account's current picture, fetched like any other avatar.
	Remote,
	/// A locally chosen image that has not been saved yet.
	Pending(&'a egui::TextureHandle),
	/// A locally chosen image that was just saved; shown until the CDN copy is fetched.
	Saved(&'a egui::TextureHandle),
	/// Removal is pending, so the initial placeholder is shown.
	Removed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AvatarAction {
	Pick,
	Remove,
	Undo,
	PickBanner,
	RemoveBanner,
	UndoBanner,
}

struct CropSession {
	banner: bool,
	source: egui::ColorImage,
	texture: egui::TextureHandle,
	zoom: f32,
	/// Normalized pan offset in `[-1.0, 1.0]` across the zoomed excess.
	pan: egui::Vec2,
	error: Option<&'static str>,
}

impl CropSession {
	fn new(ctx: &egui::Context, banner: bool, source: egui::ColorImage) -> Self {
		let texture = ctx.load_texture(
			if banner {
				"profile-banner-crop-source"
			} else {
				"profile-avatar-crop-source"
			},
			source.clone(),
			egui::TextureOptions::LINEAR,
		);
		Self {
			banner,
			source,
			texture,
			zoom: 1.0,
			pan: egui::Vec2::ZERO,
			error: None,
		}
	}
}

#[derive(Default)]
pub(super) struct Editor {
	generation: Option<u64>,
	draft: Option<Draft>,
	baseline: Option<Draft>,
	submitted: Option<u64>,
	saved: bool,
	preview_link: Option<String>,
	/// Set when the picture button is pressed; the desktop shell opens the native picker.
	pub avatar_request: Option<(u64, Id, u64)>,
	pub banner_picker: bool,
	revision: u64,
	choosing: bool,
	crop: Option<CropSession>,
	pending_picture: Option<egui::TextureHandle>,
	pending_banner: Option<egui::TextureHandle>,
	/// Local copy of the last saved picture, keyed by the avatar hash the service returned.
	saved_picture: Option<(Option<String>, egui::TextureHandle)>,
	saved_banner: Option<(Option<String>, egui::TextureHandle)>,
}
impl Editor {
	/// Result of the native picker. Animated GIFs preserve raw bytes intact; static images open
	/// the interactive crop/zoom dialog. Errors are returned so the caller can toast them.
	pub fn accept_avatar(
		&mut self,
		ctx: &egui::Context,
		request: (u64, Id, u64),
		result: Result<Option<(String, egui::ColorImage)>, &'static str>,
	) -> Result<(), &'static str> {
		if !self.choosing
			|| request
				!= (
					self.generation.unwrap_or_default(),
					request.1,
					self.revision,
				) {
			return Ok(());
		}
		self.choosing = false;
		match result {
			Ok(Some((uri, image))) => {
				if !model::valid_avatar_uri(&uri)
					|| image.size[0] > 1024
					|| image.size[1] > 1024
					|| image.size.contains(&0)
				{
					return Err("That picture is too large; choose a simpler image");
				}
				if self.draft.is_none() {
					return Ok(());
				}
				if uri.starts_with("data:image/gif;base64,") {
					// Preserve animated GIF bytes untouched instead of flattening through static crop.
					let texture = ctx.load_texture(
						if self.banner_picker {
							"profile-banner-preview"
						} else {
							"profile-avatar-preview"
						},
						image,
						egui::TextureOptions::LINEAR,
					);
					if let Some(draft) = self.draft.as_mut() {
						if self.banner_picker {
							draft.banner = Some(Some(uri));
							self.pending_banner = Some(texture);
						} else {
							draft.avatar = Some(Some(uri));
							self.pending_picture = Some(texture);
						}
					}
					self.crop = None;
					self.saved = false;
				} else {
					self.crop = Some(CropSession::new(ctx, self.banner_picker, image));
				}
				Ok(())
			}
			Ok(None) => Ok(()),
			Err(error) => Err(error),
		}
	}

	fn show_crop_dialog(&mut self, ctx: &egui::Context) {
		let Some(mut crop) = self.crop.take() else {
			return;
		};
		let subtitle = if crop.banner {
			"profile-crop-banner-subtitle"
		} else {
			"profile-crop-avatar-subtitle"
		};
		let mut keep = true;
		let mut applied: Option<(String, egui::ColorImage)> = None;
		let response = crate::dialog::Dialog::new("profile-image-crop", "profile-crop-title")
			.subtitle(subtitle)
			.width(440.0)
			.show(ctx, |dialog| {
				dialog.content(|ui| {
					let colors = design::palette(ui);
					let viewport_size = if crop.banner {
						egui::vec2(350.0_f32.min(ui.available_width()), 140.0)
					} else {
						let edge = 240.0_f32.min(ui.available_width());
						egui::vec2(edge, edge)
					};
					ui.vertical_centered(|ui| {
						let (rect, response) =
							ui.allocate_exact_size(viewport_size, egui::Sense::click_and_drag());
						let src_w = crop.source.size[0].max(1) as f32;
						let src_h = crop.source.size[1].max(1) as f32;
						let cover_scale =
							(rect.width() / src_w).max(rect.height() / src_h) * crop.zoom;
						let disp_w = src_w * cover_scale;
						let disp_h = src_h * cover_scale;
						let max_dx = ((disp_w - rect.width()) * 0.5).max(0.0);
						let max_dy = ((disp_h - rect.height()) * 0.5).max(0.0);
						if response.dragged() {
							let delta = response.drag_delta();
							if max_dx > 0.5 {
								crop.pan.x = (crop.pan.x + delta.x / max_dx).clamp(-1.0, 1.0);
							}
							if max_dy > 0.5 {
								crop.pan.y = (crop.pan.y + delta.y / max_dy).clamp(-1.0, 1.0);
							}
						}
						let offset = egui::vec2(crop.pan.x * max_dx, crop.pan.y * max_dy);
						let img_rect = egui::Rect::from_center_size(
							rect.center() + offset,
							egui::vec2(disp_w, disp_h),
						);
						let painter = ui.painter().with_clip_rect(rect);
						painter.rect_filled(rect, 8, colors.base);
						painter.image(
							crop.texture.id(),
							img_rect,
							egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
							egui::Color32::WHITE,
						);
						if crop.banner {
							painter.rect_stroke(
								rect,
								8,
								egui::Stroke::new(2.0, egui::Color32::WHITE),
								egui::StrokeKind::Inside,
							);
						} else {
							let radius = rect.width().min(rect.height()) * 0.5 - 2.0;
							painter.circle_stroke(
								rect.center(),
								radius,
								egui::Stroke::new(2.0, egui::Color32::WHITE),
							);
						}
					});
					ui.add_space(12.0);
					let mut zoom_percent = (crop.zoom * 100.0).round().clamp(100.0, 300.0) as u16;
					design::slider_row(
						ui,
						"profile-crop-zoom",
						None,
						&mut zoom_percent,
						100..=300,
						"%",
					);
					crop.zoom = f32::from(zoom_percent) / 100.0;
					if let Some(error) = crop.error {
						design::notice(ui, design::Level::Error, error);
					}
				});
				dialog.footer(|ui| {
					if crate::dialog::action(
						ui,
						"profile-crop-apply",
						crate::dialog::Action::Primary,
					)
					.clicked()
					{
						match render_crop_png(&crop.source, crop.banner, crop.zoom, crop.pan) {
							Ok(result) => {
								applied = Some(result);
								keep = false;
							}
							Err(err) => crop.error = Some(err),
						}
					}
					if crate::dialog::action(
						ui,
						"profile-crop-reset",
						crate::dialog::Action::Outline,
					)
					.clicked()
					{
						crop.zoom = 1.0;
						crop.pan = egui::Vec2::ZERO;
						crop.error = None;
					}
					if crate::dialog::action(
						ui,
						"profile-crop-cancel",
						crate::dialog::Action::Neutral,
					)
					.clicked()
					{
						keep = false;
					}
				});
			});
		if response.close {
			keep = false;
		}
		if let Some((uri, preview)) = applied {
			let texture = ctx.load_texture(
				if crop.banner {
					"profile-banner-preview"
				} else {
					"profile-avatar-preview"
				},
				preview,
				egui::TextureOptions::LINEAR,
			);
			if let Some(draft) = self.draft.as_mut() {
				if crop.banner {
					draft.banner = Some(Some(uri));
					self.pending_banner = Some(texture);
				} else {
					draft.avatar = Some(Some(uri));
					self.pending_picture = Some(texture);
				}
			}
			self.saved = false;
		} else if keep {
			self.crop = Some(crop);
		}
	}

	pub fn show(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		avatars: &mut Avatars,
		commands: &mut Vec<Command>,
	) {
		if self.generation != Some(state.generation) {
			*self = Self {
				generation: Some(state.generation),
				..Self::default()
			};
		}
		if state.own_profile.data.is_none()
			&& !state.own_profile.loading
			&& state.own_profile.error.is_none()
			&& let Some(command) = state.load_own_profile()
		{
			commands.push(command);
		}
		if self.submitted == Some(state.own_profile.request) && !state.own_profile.saving {
			self.submitted = None;
			if state.own_profile.error.is_none()
				&& let Some(profile) = &state.own_profile.data
			{
				let uploaded = self
					.draft
					.as_ref()
					.is_some_and(|draft| matches!(draft.avatar, Some(Some(_))));
				self.saved_picture = match (uploaded, self.pending_picture.take()) {
					(true, Some(texture)) => Some((profile.user.avatar.clone(), texture)),
					_ => None,
				};
				self.saved_banner = self
					.pending_banner
					.take()
					.map(|texture| (profile.banner.clone(), texture));
				self.draft = Some(Draft::from_profile(profile));
				self.saved = true;
			}
		}
		let colors = design::palette(ui);
		if state.own_profile.loading {
			ui.horizontal(|ui| {
				ui.add(crate::design::Busy::new().size(14.0));
				ui.label(
					egui::RichText::new(crate::i18n::translate(
						"profile-edit-show-loading-your-profile",
					))
					.size(13.0)
					.color(colors.muted),
				);
			});
		}
		if let Some(error) = state.own_profile.error {
			design::notice(ui, design::Level::Error, error);
			if !state.own_profile.loading
				&& !state.own_profile.saving
				&& design::text_action(
					ui,
					&crate::i18n::translate("profile-edit-show-reload-profile"),
				)
				.clicked() && let Some(command) = state.load_own_profile()
			{
				commands.push(command);
			}
		}
		let Some(profile) = state.own_profile.data.as_ref() else {
			return;
		};
		let fresh = Draft::from_profile(profile);
		if let (Some(draft), Some(before)) = (&mut self.draft, &self.baseline) {
			draft.rebase(before, &fresh);
		}
		self.baseline = Some(fresh);
		let draft = self
			.draft
			.get_or_insert_with(|| Draft::from_profile(profile));
		let before = draft.clone();
		let editable = !state.own_profile.loading && !state.own_profile.saving;
		let picture = match &draft.avatar {
			Some(Some(_)) => self
				.pending_picture
				.as_ref()
				.map_or(Picture::Remote, Picture::Pending),
			Some(None) => Picture::Removed,
			None => match &self.saved_picture {
				Some((hash, texture)) if hash.is_some() && *hash == profile.user.avatar => {
					Picture::Saved(texture)
				}
				_ => Picture::Remote,
			},
		};
		let mut action = None;
		let banner_picture = self
			.pending_banner
			.as_ref()
			.filter(|_| matches!(draft.banner, Some(Some(_))))
			.or_else(|| {
				self.saved_banner
					.as_ref()
					.filter(|(hash, _)| {
						hash.is_some() && *hash == profile.banner && draft.banner.is_none()
					})
					.map(|(_, texture)| texture)
			});
		let width = ui.available_width();
		if width >= 620.0 {
			ui.horizontal_top(|ui| {
				ui.spacing_mut().item_spacing.x = 24.0;
				ui.allocate_ui_with_layout(
					egui::vec2(width - 324.0, 0.0),
					egui::Layout::top_down(egui::Align::Min),
					|ui| {
						ui.add_enabled_ui(editable, |ui| {
							action =
								form(ui, draft, profile, self.choosing, state.premium_type == 2);
						});
					},
				);
				ui.vertical(|ui| {
					ui.set_width(300.0);
					if let Some(picked) = preview(
						ui,
						draft,
						profile,
						avatars,
						(state.demo, &state.guilds),
						&mut self.preview_link,
						(picture, banner_picture),
						editable && !self.choosing,
					) {
						action = Some(picked);
					}
				});
			});
		} else {
			ui.add_enabled_ui(editable, |ui| {
				action = form(ui, draft, profile, self.choosing, state.premium_type == 2);
			});
		}
		match action {
			Some(AvatarAction::Pick) if editable && !self.choosing => {
				self.revision = self.revision.wrapping_add(1);
				self.choosing = true;
				self.banner_picker = false;
				self.avatar_request = Some((state.generation, profile.user.id, self.revision));
			}
			Some(AvatarAction::Remove) => {
				draft.avatar = Some(None);
				self.pending_picture = None;
			}
			Some(AvatarAction::Undo) => {
				draft.avatar = None;
				self.pending_picture = None;
			}
			Some(AvatarAction::PickBanner)
				if editable && !self.choosing && state.premium_type == 2 =>
			{
				self.revision = self.revision.wrapping_add(1);
				self.choosing = true;
				self.banner_picker = true;
				self.avatar_request = Some((state.generation, profile.user.id, self.revision));
			}
			Some(AvatarAction::RemoveBanner) => {
				draft.banner = Some(None);
				self.pending_banner = None;
			}
			Some(AvatarAction::UndoBanner) => {
				draft.banner = None;
				self.pending_banner = None;
			}
			_ => {}
		}
		if *draft != before {
			self.saved = false;
		}
		let changes = draft.changes(profile);
		let changed = changes != ProfileEdit::default();
		if !changes.valid() {
			design::notice(
				ui,
				design::Level::Error,
				&crate::i18n::translate(
					"profile-edit-show-check-character-limits-and-remove-control-characters-a-display-name",
				),
			);
		}
		ui.add_space(16.0);
		egui::Frame::new()
			.fill(colors.base)
			.stroke(egui::Stroke::new(1.0, colors.border))
			.corner_radius(design::RADIUS_CONTROL)
			.inner_margin(egui::Margin::symmetric(12, 10))
			.show(ui, |ui| {
				ui.set_width(ui.available_width());
				ui.vertical(|ui| {
					ui.spacing_mut().item_spacing = egui::vec2(12.0, 8.0);
					if state.own_profile.saving {
						ui.horizontal(|ui| {
							ui.spacing_mut().item_spacing.x = 8.0;
							ui.add(crate::design::Busy::new().size(14.0));
							ui.label(
								egui::RichText::new(crate::i18n::translate(
									"profile-edit-show-saving-profile",
								))
								.size(13.0)
								.color(colors.muted),
							);
						});
					} else if self.saved {
						ui.horizontal_wrapped(|ui| {
							crate::icons::inline(
								ui,
								crate::icons::Icon::Check,
								14.0,
								colors.text_strong,
							);
							ui.label(
								egui::RichText::new(crate::i18n::translate_if_key(if state.demo {
									"profile-edit-show-saved-in-preview"
								} else {
									"profile-edit-show-profile-saved"
								}))
								.size(13.0)
								.color(colors.text_strong),
							);
						});
					} else if changed {
						ui.label(
							egui::RichText::new(crate::i18n::translate(
								"profile-edit-show-you-have-unsaved-changes",
							))
							.size(13.0)
							.color(colors.text),
						);
					}
					ui.horizontal_wrapped(|ui| {
						ui.add_enabled_ui(
							changed
								&& changes.valid() && (!changes.needs_nitro()
								|| state.premium_type == 2)
								&& state.can_save_own_profile(),
							|ui| {
								if design::button(
									ui,
									&crate::i18n::translate("profile-edit-show-save-changes"),
									design::ButtonKind::Primary,
								)
								.clicked() && let Some(command) = state.save_own_profile(changes)
								{
									self.submitted = Some(state.own_profile.request);
									self.saved = false;
									commands.push(command);
								}
							},
						);
						ui.add_enabled_ui(changed && editable, |ui| {
							if design::button(
								ui,
								&crate::i18n::translate("profile-edit-show-cancel"),
								design::ButtonKind::Neutral,
							)
							.clicked()
							{
								self.draft =
									state.own_profile.data.as_ref().map(Draft::from_profile);
								self.pending_picture = None;
								self.pending_banner = None;
								self.revision = self.revision.wrapping_add(1);
								self.choosing = false;
								self.saved = false;
							}
						});
					});
				});
			});
		if width < 620.0
			&& let (Some(draft), Some(profile)) = (&self.draft, &state.own_profile.data)
		{
			ui.add_space(16.0);
			let picture = match &draft.avatar {
				Some(Some(_)) => self
					.pending_picture
					.as_ref()
					.map_or(Picture::Remote, Picture::Pending),
				Some(None) => Picture::Removed,
				None => Picture::Remote,
			};
			preview(
				ui,
				draft,
				profile,
				avatars,
				(state.demo, &state.guilds),
				&mut self.preview_link,
				(
					picture,
					self.pending_banner
						.as_ref()
						.filter(|_| matches!(draft.banner, Some(Some(_)))),
				),
				false,
			);
		}
		self.server_tag_selector(ui, state, avatars, commands);
		self.show_crop_dialog(ui.ctx());
		crate::markdown::confirm_external_link(ui.ctx(), &mut self.preview_link, true);
		if !state.demo && !state.gateway_connected {
			design::hint(
				ui,
				&crate::i18n::translate("profile-edit-show-reconnect-to-save-your-profile"),
			);
		}
	}

	fn server_tag_selector(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		avatars: &mut Avatars,
		commands: &mut Vec<Command>,
	) {
		let current = state
			.own_profile
			.data
			.as_ref()
			.and_then(|profile| profile.user.primary_guild.as_deref())
			.or_else(|| {
				state
					.user
					.as_ref()
					.and_then(|user| user.primary_guild.as_deref())
			})
			.cloned();
		let eligible: Vec<_> = state
			.eligible_server_tags()
			.into_iter()
			.map(|(id, name, tag)| (id, name.to_owned(), tag.clone()))
			.collect();
		let saving = state.own_profile.primary_guild_saving;
		let error = state.own_profile.primary_guild_error;
		ui.add_space(12.0);
		design::group(
			ui,
			&crate::i18n::translate("profile-server-tag-heading"),
			|ui| {
				design::hint(ui, &crate::i18n::translate("profile-server-tag-desc"));
				if saving {
					ui.horizontal(|ui| {
						ui.add(design::Busy::new().size(14.0));
						ui.label(crate::i18n::translate("profile-server-tag-saving"));
					});
				}
				if let Some(error) = error {
					design::notice(ui, design::Level::Error, error);
				}
				let mut selected = current.as_ref().map(|tag| tag.guild);
				let selected_label = current.as_ref().map_or_else(
					|| crate::i18n::translate("profile-server-tag-none"),
					|tag| {
						let name = state
							.guild(tag.guild)
							.map(|g| g.name.as_str())
							.unwrap_or("Server");
						format!("{} · {name}", tag.tag)
					},
				);
				ui.add_enabled_ui(!saving, |ui| {
					ui.horizontal_wrapped(|ui| {
						if let Some(tag) = &current {
							crate::profiles::server_tag_with_state(
								ui,
								tag,
								Some(state),
								avatars,
								state.demo,
							);
						}
						egui::ComboBox::from_id_salt("profile-primary-guild")
							.width(ui.available_width().min(280.0))
							.selected_text(selected_label)
							.show_ui(ui, |ui| {
								ui.selectable_value(
									&mut selected,
									None,
									crate::i18n::translate("profile-server-tag-none"),
								);
								for (guild_id, guild_name, tag) in &eligible {
									ui.selectable_value(
										&mut selected,
										Some(*guild_id),
										format!("{} · {guild_name}", tag.tag),
									);
								}
							});
					});
				});
				if eligible.is_empty() && current.is_none() {
					design::hint(ui, &crate::i18n::translate("profile-server-tag-empty"));
				}
				if selected != current.as_ref().map(|tag| tag.guild)
					&& let Some(command) = state.set_primary_guild(selected)
				{
					commands.push(command);
				}
			},
		);
	}
}

pub(crate) fn render_crop_png(
	source: &egui::ColorImage,
	banner: bool,
	zoom: f32,
	pan: egui::Vec2,
) -> Result<(String, egui::ColorImage), &'static str> {
	let [w, h] = source.size;
	if w == 0 || h == 0 || w > 1024 || h > 1024 {
		return Err("Invalid source image dimensions");
	}
	let mut raw = Vec::with_capacity(w * h * 4);
	for pixel in &source.pixels {
		raw.extend_from_slice(&pixel.to_srgba_unmultiplied());
	}
	let rgba = image::RgbaImage::from_raw(w as u32, h as u32, raw)
		.ok_or("Could not read source pixels")?;
	let src_w = w as f32;
	let src_h = h as f32;
	let zoom = zoom.clamp(1.0, 3.0);
	let aspect = if banner { 2.5 } else { 1.0 };
	let (base_w, base_h) = if src_w / src_h >= aspect {
		(src_h * aspect, src_h)
	} else {
		(src_w, src_w / aspect)
	};
	let crop_w = (base_w / zoom).clamp(1.0, src_w);
	let crop_h = (base_h / zoom).clamp(1.0, src_h);
	let max_shift_x = (src_w - crop_w).max(0.0) * 0.5;
	let max_shift_y = (src_h - crop_h).max(0.0) * 0.5;
	let center_x = src_w * 0.5 - pan.x.clamp(-1.0, 1.0) * max_shift_x;
	let center_y = src_h * 0.5 - pan.y.clamp(-1.0, 1.0) * max_shift_y;
	let x0 = (center_x - crop_w * 0.5)
		.round()
		.clamp(0.0, (src_w - crop_w).max(0.0)) as u32;
	let y0 = (center_y - crop_h * 0.5)
		.round()
		.clamp(0.0, (src_h - crop_h).max(0.0)) as u32;
	let cw = (crop_w.round() as u32).clamp(1, (w as u32).saturating_sub(x0).max(1));
	let ch = (crop_h.round() as u32).clamp(1, (h as u32).saturating_sub(y0).max(1));
	let cropped = image::imageops::crop_imm(&rgba, x0, y0, cw, ch).to_image();
	let targets: &[(u32, u32)] = if banner {
		&[(600, 240), (512, 205), (384, 154)]
	} else {
		&[(256, 256), (192, 192), (128, 128)]
	};
	for &(tw, th) in targets {
		let resized =
			image::imageops::resize(&cropped, tw, th, image::imageops::FilterType::Triangle);
		let mut png = std::io::Cursor::new(Vec::new());
		image::DynamicImage::ImageRgba8(resized.clone())
			.write_to(&mut png, image::ImageFormat::Png)
			.map_err(|_| "Could not encode cropped PNG")?;
		let bytes = png.into_inner();
		let uri = format!("data:image/png;base64,{}", encode_base64(&bytes));
		if model::valid_avatar_uri(&uri) {
			let preview = egui::ColorImage::from_rgba_unmultiplied(
				[resized.width() as usize, resized.height() as usize],
				resized.as_raw(),
			);
			return Ok((uri, preview));
		}
	}
	Err("Cropped image exceeds 256 KB; choose a simpler image")
}

fn encode_base64(input: &[u8]) -> String {
	const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
	let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
	let (chunks, remainder) = input.as_chunks::<3>();
	for chunk in chunks {
		let n = (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]);
		out.push(TABLE[((n >> 18) & 63) as usize] as char);
		out.push(TABLE[((n >> 12) & 63) as usize] as char);
		out.push(TABLE[((n >> 6) & 63) as usize] as char);
		out.push(TABLE[(n & 63) as usize] as char);
	}
	match remainder {
		[a] => {
			let n = u32::from(*a) << 16;
			out.push(TABLE[((n >> 18) & 63) as usize] as char);
			out.push(TABLE[((n >> 12) & 63) as usize] as char);
			out.push('=');
			out.push('=');
		}
		[a, b] => {
			let n = (u32::from(*a) << 16) | (u32::from(*b) << 8);
			out.push(TABLE[((n >> 18) & 63) as usize] as char);
			out.push(TABLE[((n >> 12) & 63) as usize] as char);
			out.push(TABLE[((n >> 6) & 63) as usize] as char);
			out.push('=');
		}
		_ => {}
	}
	out
}

fn form(
	ui: &mut egui::Ui,
	draft: &mut Draft,
	profile: &UserProfile,
	choosing: bool,
	nitro: bool,
) -> Option<AvatarAction> {
	let colors = design::palette(ui);
	ui.spacing_mut().item_spacing.y = 6.0;
	let mut action = None;
	let has_picture = match &draft.avatar {
		Some(value) => value.is_some(),
		None => profile.user.avatar.is_some(),
	};
	design::row(
		ui,
		"profile-edit-form-profile-picture",
		Some(match &draft.avatar {
			Some(Some(_)) => "profile-edit-form-new-picture-chosen-save-to-upload-it",
			Some(None) => "profile-edit-form-your-picture-will-be-removed-when-you-save",
			None => "profile-edit-form-png-jpeg-gif-or-webp-up-to-8-mb-cropped",
		}),
		|ui| {
			ui.add_enabled_ui(!choosing, |ui| {
				if design::button(
					ui,
					&crate::i18n::translate("profile-edit-form-change"),
					design::ButtonKind::Outline,
				)
				.clicked()
				{
					action = Some(AvatarAction::Pick);
				}
			});
			if draft.avatar.is_some() {
				if design::text_action(ui, &crate::i18n::translate("profile-edit-form-undo"))
					.clicked()
				{
					action = Some(AvatarAction::Undo);
				}
			} else if has_picture
				&& design::text_action(ui, &crate::i18n::translate("profile-edit-form-remove"))
					.clicked()
			{
				action = Some(AvatarAction::Remove);
			}
			if choosing {
				ui.add(crate::design::Busy::new().size(14.0));
			}
		},
	);
	ui.add_space(10.0);
	field(
		ui,
		"profile-edit-form-display-name",
		"profile-display-name",
		&mut draft.name,
		model::MAX_PROFILE_NAME_CHARS,
		false,
	);
	ui.label(
		egui::RichText::new(crate::i18n::translate(
			"profile-edit-form-leave-blank-to-use-your-username",
		))
		.size(12.0)
		.color(colors.muted),
	);
	ui.add_space(8.0);
	field(
		ui,
		"profile-edit-form-pronouns",
		"profile-pronouns",
		&mut draft.pronouns,
		model::MAX_PROFILE_PRONOUNS_CHARS,
		false,
	);
	ui.add_space(8.0);
	field(
		ui,
		"profile-edit-form-about-me",
		"profile-about-me",
		&mut draft.bio,
		model::MAX_PROFILE_BIO_CHARS,
		true,
	);
	ui.add_space(8.0);
	let mut enabled = draft.color.is_some();
	design::section(
		ui,
		&crate::i18n::translate("profile-edit-form-profile-color"),
		Some(&crate::i18n::translate(
			"profile-edit-form-tints-your-banner-when-you-have-not-set-a-banner",
		)),
	);
	ui.horizontal_wrapped(|ui| {
		if let Some(color) = &mut draft.color {
			let mut rgb = [(*color >> 16) as u8, (*color >> 8) as u8, *color as u8];
			if design::color_edit(ui, &mut rgb)
				.on_hover_text(crate::i18n::translate(
					"profile-edit-form-choose-profile-color",
				))
				.changed()
			{
				*color = (u32::from(rgb[0]) << 16) | (u32::from(rgb[1]) << 8) | u32::from(rgb[2]);
			}
			if design::text_action(ui, &crate::i18n::translate("profile-edit-form-use-default"))
				.clicked()
			{
				enabled = false;
			}
		} else if design::text_action(
			ui,
			&crate::i18n::translate("profile-edit-form-custom-color"),
		)
		.clicked()
		{
			enabled = true;
		}
	});
	if enabled != draft.color.is_some() {
		// Start from the profile's own colors rather than the app accent.
		draft.color = enabled.then(|| {
			profile
				.accent_color
				.or(profile.theme_colors.map(|[top, _]| top))
				.unwrap_or(design::DEFAULT_PRIMARY_RGB)
		});
	}
	ui.add_space(12.0);
	design::row(
		ui,
		"profile-edit-banner-title",
		Some(&crate::i18n::translate("profile-banner-hint")),
		|ui| {
			ui.horizontal_wrapped(|ui| {
				if design::button_enabled(
					ui,
					nitro && !choosing,
					&crate::i18n::translate("profile-edit-banner-change"),
					design::ButtonKind::Outline,
				)
				.clicked()
				{
					action = Some(AvatarAction::PickBanner);
				}
				if draft.banner.is_some()
					&& design::text_action(ui, &crate::i18n::translate("profile-edit-banner-undo"))
						.clicked()
				{
					action = Some(AvatarAction::UndoBanner);
				}
				if (profile.banner.is_some() || matches!(draft.banner, Some(Some(_))))
					&& design::text_action(
						ui,
						&crate::i18n::translate("profile-edit-banner-remove"),
					)
					.clicked()
				{
					action = Some(AvatarAction::RemoveBanner);
				}
			});
		},
	);
	let mut custom_theme = draft.theme.is_some();
	ui.add_enabled_ui(nitro || custom_theme, |ui| {
		if design::switch(ui, "profile-edit-theme-title", None, &mut custom_theme).changed() {
			draft.theme =
				custom_theme.then_some(profile.theme_colors.unwrap_or([0x5865f2, 0x232428]));
		}
	});
	if let Some(colors) = &mut draft.theme {
		ui.add_enabled_ui(nitro, |ui| crate::server_profile::theme_colors(ui, colors));
	}
	if !nitro {
		design::hint(
			ui,
			&crate::i18n::translate("profile-edit-nitro-banner-note"),
		);
	}
	crate::server_profile::name_style_controls(
		ui,
		&mut draft.name_style,
		nitro,
		"profile-edit-display-name-title",
	);
	action
}

fn field(
	ui: &mut egui::Ui,
	label: &str,
	id: &str,
	value: &mut String,
	limit: usize,
	multiline: bool,
) {
	let colors = design::palette(ui);
	let label = crate::i18n::translate_if_key(label);
	let label_id = ui
		.horizontal(|ui| {
			let label = ui.label(design::eyebrow(ui, &label, colors.muted));
			if multiline {
				ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
					ui.label(
						egui::RichText::new(format!("{} / {limit}", value.chars().count()))
							.size(design::FONT_CAPTION)
							.color(colors.muted),
					);
				});
			}
			label.id
		})
		.inner;
	let edit = if multiline {
		egui::TextEdit::multiline(value).desired_rows(4)
	} else {
		egui::TextEdit::singleline(value).align(egui::Align2::LEFT_CENTER)
	};
	design::input(
		ui,
		edit.id(egui::Id::unique(id))
			.char_limit(limit)
			.font(egui::FontId::proportional(15.0))
			.text_color(colors.text),
	)
	.labelled_by(label_id);
}

#[allow(clippy::too_many_arguments)]
fn preview(
	ui: &mut egui::Ui,
	draft: &Draft,
	profile: &UserProfile,
	avatars: &mut Avatars,
	media: (bool, &[model::Guild]),
	opening: &mut Option<String>,
	pictures: (Picture<'_>, Option<&egui::TextureHandle>),
	clickable: bool,
) -> Option<AvatarAction> {
	let (demo, guilds) = media;
	let (picture, banner_picture) = pictures;
	let colors = design::palette(ui);
	let mut action = None;
	ui.label(design::eyebrow(
		ui,
		crate::i18n::translate("profile-edit-preview-preview"),
		colors.muted,
	));
	ui.add_space(4.0);
	// Paint with the profile's own colors, as other people see the card, not the app theme.
	let theme = crate::profiles::Theme::new(&colors, draft.theme);
	let rgb = |c: u32| egui::Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
	ui.scope(|ui| {
		let background = ui.painter().add(egui::Shape::Noop);
		ui.visuals_mut().override_text_color = Some(theme.text);
		ui.visuals_mut().hyperlink_color = theme.link;
		ui.set_width(ui.available_width());
		ui.spacing_mut().item_spacing.y = 0.0;
		{
			let (banner, _) = ui
				.allocate_exact_size(egui::vec2(ui.available_width(), 90.0), egui::Sense::hover());
			let corner = egui::CornerRadius {
				nw: 12,
				ne: 12,
				sw: 0,
				se: 0,
			};
			if let Some(texture) = banner_picture {
				egui::Image::new(texture)
					.fit_to_exact_size(banner.size())
					.corner_radius(corner)
					.paint_at(ui, banner);
			} else if profile.banner.is_some() && !matches!(draft.banner, Some(None)) {
				// The banner image covers its color, so the saved profile paints it as is.
				avatars.paint_banner(ui, profile, banner, corner, demo);
			} else {
				let color = draft
					.theme
					.map(crate::profiles::Theme::banner)
					.or_else(|| draft.color.map(rgb))
					.unwrap_or(colors.raised);
				ui.painter().rect_filled(banner, corner, color);
			}
			let avatar = egui::Rect::from_min_size(
				banner.left_bottom() + egui::vec2(16.0, -40.0),
				egui::Vec2::splat(80.0),
			);
			ui.painter()
				.circle_filled(avatar.center(), 46.0, theme.card);
			let response =
				ui.scope_builder(
					egui::UiBuilder::new().max_rect(avatar),
					|ui| match picture {
						Picture::Pending(texture) | Picture::Saved(texture) => ui.add(
							egui::Image::new(texture)
								.fit_to_exact_size(egui::Vec2::splat(80.0))
								.corner_radius(40.0),
						),
						Picture::Removed => design::avatar(ui, &profile.user.name, 80.0),
						Picture::Remote => avatars.with_avatar_animation(true, |avatars| {
							avatars.show_plain(ui, &profile.user, 80.0, demo)
						}),
					},
				);
			if clickable {
				let hit = ui.interact(
					avatar,
					ui.scope_id().with("change-avatar"),
					egui::Sense::click(),
				);
				let hit = hit.on_hover_text(crate::i18n::translate(
					"profile-edit-preview-change-profile-picture",
				));
				if hit.hovered() || hit.has_focus() {
					ui.painter().circle_filled(
						avatar.center(),
						40.0,
						egui::Color32::from_black_alpha(120),
					);
					icons::paint(
						ui.painter(),
						icons::Icon::Pencil,
						egui::Rect::from_center_size(avatar.center(), egui::Vec2::splat(22.0)),
						egui::Color32::WHITE,
					);
				}
				if hit.clicked() {
					action = Some(AvatarAction::Pick);
				}
			}
			drop(response);
			ui.add_space((avatar.bottom() + 12.0 - ui.cursor().top()).max(0.0));
			egui::Frame::new()
				.inner_margin(egui::Margin {
					left: 12,
					right: 12,
					top: 0,
					bottom: 12,
				})
				.show(ui, |ui| {
					egui::Frame::new()
						.fill(theme.panel)
						.corner_radius(8)
						.inner_margin(12)
						.show(ui, |ui| {
							ui.set_width(ui.available_width());
							ui.set_min_height(138.0);
							ui.spacing_mut().item_spacing.y = 4.0;
							let name = if draft.name.is_empty() {
								&profile.username
							} else {
								&draft.name
							};
							let style = draft
								.name_style
								.clone()
								.map(model::ProfileNameStyle::into_display);
							crate::name_styles::label(
								ui,
								style.as_ref(),
								name,
								egui::FontId::proportional(20.0),
								None,
								theme.panel,
								theme.text,
								egui::Sense::hover(),
								true,
							);
							ui.label(
								egui::RichText::new(&profile.username)
									.size(13.0)
									.color(theme.text),
							);
							if !draft.pronouns.is_empty() {
								ui.label(
									egui::RichText::new(&draft.pronouns)
										.size(12.0)
										.color(theme.muted),
								);
							}
							if !draft.bio.is_empty() {
								ui.add_space(8.0);
								ui.separator();
								ui.add_space(8.0);
								ui.label(design::eyebrow(
									ui,
									crate::i18n::translate("profile-edit-preview-about-me"),
									theme.text,
								));
								let mut mentions = crate::profiles::ProfileSession::default();
								crate::markdown::Formatted::parse(&draft.bio).show_with_images(
									ui,
									opening,
									&[],
									None,
									&mut mentions,
									(avatars, demo, guilds),
									crate::design::MessageCardSurface::Opaque,
								);
							}
						});
				});
		}
		let rect = ui.min_rect();
		ui.painter().set(background, theme.background(rect));
	});
	action
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn preview_banner_matches_profile_theme_and_uses_accent_only_as_fallback() {
		let state = test_support::demo_state();
		let mut profile = crate::profiles::synthetic(state.user.as_ref().unwrap(), None);
		profile.banner = None;
		let ctx = egui::Context::default();
		let mut avatars = Avatars::default();
		for theme in [Some([0x515153, 0x373738]), Some([0xffffff, 0x010101]), None] {
			profile.theme_colors = theme;
			for accent in [Some(0x123456), None] {
				let mut draft = Draft::from_profile(&profile);
				draft.color = accent;
				let mut expected = None;
				let output = ctx.run_ui(egui::RawInput::default(), |ui| {
					ui.set_width(300.0);
					expected = Some(
						theme
							.map(crate::profiles::Theme::banner)
							.or_else(|| {
								accent.map(|c| {
									egui::Color32::from_rgb(
										(c >> 16) as u8,
										(c >> 8) as u8,
										c as u8,
									)
								})
							})
							.unwrap_or(design::palette(ui).raised),
					);
					preview(
						ui,
						&draft,
						&profile,
						&mut avatars,
						(true, &[]),
						&mut None,
						(Picture::Remote, None),
						false,
					);
				});
				assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
					egui::Shape::Rect(rect) if (rect.rect.height() - 90.0).abs() < 0.01 && Some(rect.fill) == expected)));
				output.drop_without_applying_deltas();
			}
		}
		assert!(avatars.take_requests().is_empty());
	}
	#[test]
	fn draft_only_sends_changed_fields_and_can_clear_values() {
		let user = model::User {
			member_avatar: None,
			username: None,
			id: model::Id(1),
			name: "Synthetic".into(),
			avatar: None,
			webhook: false,
			kind: Default::default(),
			discriminator: 0,
			primary_guild: None,
			cosmetics: None,
		};
		let mut profile = crate::profiles::synthetic(&user, None);
		profile.global_name = Some("Before".into());
		profile.accent_color = Some(0x123456);
		let mut draft = Draft::from_profile(&profile);
		assert!(draft.changes(&profile) == ProfileEdit::default());
		draft.name.clear();
		draft.bio.clear();
		draft.color = None;
		let changes = draft.changes(&profile);
		assert_eq!(changes.global_name, Some(None));
		assert_eq!(changes.bio, Some(String::new()));
		assert_eq!(changes.accent_color, Some(None));
		assert_eq!(changes.pronouns, None);
		assert!(changes.valid());
		// A reload retains edited values but adopts remote changes to untouched fields.
		let before = Draft::from_profile(&profile);
		profile.pronouns = "she/her".into();
		draft.rebase(&before, &Draft::from_profile(&profile));
		assert_eq!(draft.pronouns, "she/her");
		assert!(draft.name.is_empty() && draft.bio.is_empty());
		assert_eq!(draft.changes(&profile).pronouns, None);
	}
	#[test]
	fn editor_saves_once_preserves_failed_draft_and_cancels_in_both_themes() {
		fn frame(
			ctx: &egui::Context,
			editor: &mut Editor,
			state: &mut State,
			avatars: &mut Avatars,
			width: f32,
			events: Vec<egui::Event>,
		) -> (Vec<Command>, Vec<(String, egui::Rect)>) {
			let mut commands = vec![];
			let mut output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(width, 1100.0),
					)),
					events,
					..Default::default()
				},
				|ui| editor.show(ui, state, avatars, &mut commands),
			);
			output.textures_delta.clear();
			fn text(shape: &egui::Shape, labels: &mut Vec<(String, egui::Rect)>) {
				match shape {
					egui::Shape::Text(text) => labels.push((
						text.galley.job.text.clone(),
						text.galley.rect.translate(text.pos.to_vec2()),
					)),
					egui::Shape::Vec(shapes) => {
						for shape in shapes {
							text(shape, labels);
						}
					}
					_ => {}
				}
			}
			let mut labels = vec![];
			for shape in output.shapes {
				text(&shape.shape, &mut labels);
			}
			(commands, labels)
		}
		for theme in [egui::ThemePreference::Dark, egui::ThemePreference::Light] {
			for width in [320.0, 720.0] {
				let ctx = egui::Context::default();
				ctx.set_theme(theme);
				let mut editor = Editor::default();
				let mut avatars = Avatars::default();
				let mut state = test_support::demo_state();
				let (commands, _) =
					frame(&ctx, &mut editor, &mut state, &mut avatars, width, vec![]);
				assert_eq!(commands.len(), 1);
				let Command::EditProfile {
					user,
					request,
					changes: None,
				} = commands.into_iter().next().unwrap()
				else {
					panic!("load expected")
				};
				state.apply(client_core::Envelope {
					generation: state.generation,
					event: client_core::Event::ProfileEdited {
						user,
						request,
						result: Ok(Box::new(crate::profiles::synthetic(
							state.user.as_ref().unwrap(),
							None,
						))),
					},
				});
				frame(&ctx, &mut editor, &mut state, &mut avatars, width, vec![]);
				ctx.memory_mut(|memory| {
					memory.request_focus(egui::Id::unique("profile-display-name"))
				});
				frame(
					&ctx,
					&mut editor,
					&mut state,
					&mut avatars,
					width,
					vec![egui::Event::Text(" Edited".into())],
				);
				let draft = editor.draft.as_ref().unwrap().clone();
				assert!(draft.name.contains("Edited"));
				let (_, labels) = frame(&ctx, &mut editor, &mut state, &mut avatars, width, vec![]);
				let save = labels
					.iter()
					.find(|(text, _)| text == "Save changes")
					.unwrap()
					.1;
				assert!(save.left() >= 0.0 && save.right() <= width);
				let mut sent = vec![];
				for pressed in [true, false] {
					let pos = save.center();
					let (commands, _) = frame(
						&ctx,
						&mut editor,
						&mut state,
						&mut avatars,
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
					sent.extend(commands);
				}
				assert_eq!(sent.len(), 1);
				assert!(
					frame(&ctx, &mut editor, &mut state, &mut avatars, width, vec![])
						.0
						.is_empty()
				);
				let Command::EditProfile {
					user,
					request,
					changes: Some(changes),
				} = sent.pop().unwrap()
				else {
					panic!("save expected")
				};
				assert_eq!(changes.global_name, Some(Some(draft.name.clone())));
				state.apply(client_core::Envelope {
					generation: state.generation,
					event: client_core::Event::ProfileEdited {
						user,
						request,
						result: Err(client_core::auth::Failure::Ambiguous),
					},
				});
				let (_, labels) = frame(&ctx, &mut editor, &mut state, &mut avatars, width, vec![]);
				assert!(editor.draft.as_ref() == Some(&draft));
				assert!(!state.can_save_own_profile());
				let cancel = labels
					.iter()
					.find(|(text, _)| text == "Cancel")
					.unwrap()
					.1
					.center();
				for pressed in [true, false] {
					assert!(
						frame(
							&ctx,
							&mut editor,
							&mut state,
							&mut avatars,
							width,
							vec![
								egui::Event::PointerMoved(cancel),
								egui::Event::PointerButton {
									pos: cancel,
									button: egui::PointerButton::Primary,
									pressed,
									modifiers: egui::Modifiers::NONE
								}
							]
						)
						.0
						.is_empty()
					);
				}
				assert!(
					editor.draft.as_ref()
						== Some(&Draft::from_profile(
							state.own_profile.data.as_ref().unwrap()
						))
				);
			}
		}
	}

	#[test]
	fn static_crop_produces_bounded_png_for_avatar_and_banner_while_gif_preserves_bytes() {
		let source = egui::ColorImage::new(
			[400, 200],
			vec![egui::Color32::from_rgb(40, 120, 200); 80_000],
		);
		let (avatar_uri, avatar_preview) =
			render_crop_png(&source, false, 1.5, egui::vec2(0.25, -0.25))
				.expect("static avatar crop");
		assert!(avatar_uri.starts_with("data:image/png;base64,"));
		assert_eq!(avatar_preview.size, [256, 256]);

		let (banner_uri, banner_preview) =
			render_crop_png(&source, true, 1.25, egui::vec2(-0.1, 0.1))
				.expect("static banner crop");
		assert!(banner_uri.starts_with("data:image/png;base64,"));
		assert_eq!(banner_preview.size, [600, 240]);

		// Animated GIF bytes must bypass static crop and survive verbatim for both avatar and banner.
		let state = test_support::demo_state();
		let profile = crate::profiles::synthetic(state.user.as_ref().unwrap(), None);
		let ctx = egui::Context::default();
		let mut editor = Editor {
			generation: Some(1),
			revision: 7,
			choosing: true,
			draft: Some(Draft::from_profile(&profile)),
			..Default::default()
		};
		let gif_uri =
			"data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7"
				.to_owned();
		let scope = (1, profile.user.id, 7);
		editor
			.accept_avatar(
				&ctx,
				scope,
				Ok(Some((
					gif_uri.clone(),
					egui::ColorImage::new([1, 1], vec![egui::Color32::WHITE]),
				))),
			)
			.expect("animated GIF avatar accepted");
		assert!(
			editor.crop.is_none(),
			"animated GIF avatar must bypass static crop dialog"
		);
		assert_eq!(
			editor
				.draft
				.as_ref()
				.and_then(|d| d.avatar.as_ref())
				.and_then(|a| a.as_deref()),
			Some(gif_uri.as_str())
		);

		editor.choosing = true;
		editor.banner_picker = true;
		editor
			.accept_avatar(
				&ctx,
				scope,
				Ok(Some((
					gif_uri.clone(),
					egui::ColorImage::new([1, 1], vec![egui::Color32::WHITE]),
				))),
			)
			.expect("animated GIF banner accepted");
		assert!(
			editor.crop.is_none(),
			"animated GIF banner must bypass static crop dialog"
		);
		assert_eq!(
			editor
				.draft
				.as_ref()
				.and_then(|d| d.banner.as_ref())
				.and_then(|b| b.as_deref()),
			Some(gif_uri.as_str())
		);

		// 300-character bio must be accepted (bumped from 190 -> 300).
		let mut draft = Draft::from_profile(&profile);
		draft.bio = "a".repeat(model::MAX_PROFILE_BIO_CHARS);
		assert_eq!(model::MAX_PROFILE_BIO_CHARS, 300);
		let changes = draft.changes(&profile);
		assert!(changes.valid());
	}
}
