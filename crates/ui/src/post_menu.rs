//! Forum post menus share the bounded channel action worker and account favorites.
const FAVORITES_SYNCED_HINT: &str = "channel-favorites-synced-description";
use crate::{design, dialog, icons, server_menu, shortcuts::ShortcutView, user_menu};
use client_core::{
	Command, State,
	channel_actions::{Action, Mute},
};
use model::{Channel, Id, Shortcut};

enum Intent {
	Read,
	Write(Box<Action>),
	Edit,
	Tags,
	Members,
	Delete,
}

struct Editor {
	channel: Id,
	name: String,
	delete: bool,
	submitted: bool,
}
struct TagEditor {
	channel: Id,
	tags: Vec<Id>,
	before: Vec<Id>,
	submitted: Option<u64>,
}

#[derive(Default)]
pub(super) struct PostMenu {
	pub shortcut_requested: Option<crate::shortcuts::Intent>,
	pub device_shortcut_requested: Option<crate::shortcuts::Intent>,
	requested: Option<(Id, Intent)>,
	load: Option<Id>,
	opened: Option<egui::Id>,
	editor: Option<Editor>,
	tags: Option<TagEditor>,
	members: crate::thread_members::Dialog,
	feedback: Option<Id>,
	failure: Option<Id>,
	generation: u64,
}

fn post_row(
	ui: &mut egui::Ui,
	icon: icons::Icon,
	label: &str,
	enabled: bool,
	danger: bool,
) -> egui::Response {
	let colors = design::palette(ui);
	let tint = if danger { colors.danger } else { colors.text };
	ui.add_enabled_ui(enabled, |ui| server_menu::menu_row(ui, icon, label, tint))
		.inner
}

impl PostMenu {
	pub fn context(
		&mut self,
		response: &egui::Response,
		state: &State,
		post: &Channel,
		view: ShortcutView<'_>,
	) {
		if self.generation != state.generation {
			*self = Self {
				generation: state.generation,
				..Self::default()
			};
		}
		let id = response.id.with(("post-menu", state.generation));
		let colors = design::palette_for(&response.ctx);
		let shown = user_menu::popup(response, id)
			.frame(server_menu::popup_frame(&response.ctx))
			.show(|ui| {
				if self.opened != Some(id) {
					self.opened = Some(id);
					self.load = Some(post.id);
				}
				server_menu::menu_body(ui, |ui| {
					// Forum posts and text-channel threads share this menu; only the noun differs.
					let noun = noun(state, post.id);
					let available =
						(state.demo || state.gateway_connected) && !state.channel_action_pending();
					let details = state.post_details(post.id);
					let ready = available && details.is_some() && self.load.is_none();
					let mut intent = None;
					if post_row(
						ui,
						icons::Icon::Check,
						"post-menu-context-mark-as-read",
						state.can_mark_channel_read(post.id),
						false,
					)
					.clicked()
					{
						intent = Some(Intent::Read);
					}
					server_menu::menu_separator(ui);
					let favorite = state.channel_account_favorite(post.id);
					if post_row(
						ui,
						if favorite {
							icons::Icon::StarFill
						} else {
							icons::Icon::Star
						},
						if favorite {
							"post-menu-context-remove-from-favorites"
						} else {
							"post-menu-context-add-to-favorites"
						},
						state.personal_channel_controls_available(post.guild.unwrap())
							&& state.channel(post.id).is_some(),
						false,
					)
					.on_hover_text(crate::i18n::translate(FAVORITES_SYNCED_HINT))
					.clicked()
					{
						self.shortcut_requested = Some(crate::shortcuts::Intent {
							channel: post.id,
							kind: Shortcut::Favorite,
							on: !favorite,
						});
						ui.close();
					}
					if view.contains(Shortcut::Favorite, post.id)
						&& post_row(
							ui,
							icons::Icon::DeviceMobile,
							"channel-menu-context-remove-from-device-favorites",
							view.available(),
							false,
						)
						.clicked()
					{
						self.device_shortcut_requested =
							Some(view.toggle(Shortcut::Favorite, post.id));
						ui.close();
					}
					server_menu::menu_separator(ui);
					let followed = details.is_some_and(|d| d.followed);
					if post_row(
						ui,
						if followed {
							icons::Icon::EyeSlash
						} else {
							icons::Icon::Inbox
						},
						&if followed {
							noun_action(
								noun,
								"post-menu-context-unfollow-post",
								"post-menu-context-unfollow-thread",
							)
						} else {
							noun_action(
								noun,
								"post-menu-context-follow-post",
								"post-menu-context-follow-thread",
							)
						},
						ready && details.is_some_and(|d| !d.archived),
						false,
					)
					.clicked()
					{
						intent = Some(Intent::Write(Box::new(Action::PostFollow(!followed))));
					}
					let archived = details.is_some_and(|d| d.archived);
					let locked = details.is_some_and(|d| d.locked);
					if state.can_edit_post(post.id)
						&& post_row(
							ui,
							icons::Icon::Folder,
							&if archived {
								noun_action(
									noun,
									"post-menu-context-open-post",
									"post-menu-context-open-thread",
								)
							} else {
								noun_action(
									noun,
									"post-menu-context-close-post",
									"post-menu-context-close-thread",
								)
							},
							ready && (!archived || !locked || state.can_manage_post(post.id)),
							false,
						)
						.clicked()
					{
						intent = Some(Intent::Write(Box::new(Action::PostArchive(!archived))));
					}
					if state.can_manage_post(post.id)
						&& post_row(
							ui,
							icons::Icon::Lock,
							&if locked {
								noun_action(
									noun,
									"post-menu-context-unlock-post",
									"post-menu-context-unlock-thread",
								)
							} else {
								noun_action(
									noun,
									"post-menu-context-lock-post",
									"post-menu-context-lock-thread",
								)
							},
							ready,
							false,
						)
						.clicked()
					{
						intent = Some(Intent::Write(Box::new(Action::PostLock(!locked))));
					}
					if state.can_edit_post(post.id)
						&& post_row(
							ui,
							icons::Icon::Pencil,
							&noun_action(
								noun,
								"post-menu-context-edit-post",
								"post-menu-context-edit-thread",
							),
							ready,
							false,
						)
						.clicked()
					{
						intent = Some(Intent::Edit);
					}
					if state.is_forum_post(post.id)
						&& state.can_edit_post(post.id)
						&& post_row(ui, icons::Icon::Hash, "post-tags-title", ready, false)
							.clicked()
					{
						intent = Some(Intent::Tags);
					}
					if post_row(
						ui,
						icons::Icon::People,
						"thread-members-title",
						ready,
						false,
					)
					.clicked()
					{
						intent = Some(Intent::Members);
					}
					if post_row(
						ui,
						icons::Icon::Link,
						"post-menu-context-copy-link",
						true,
						false,
					)
					.clicked()
					{
						if let Some(guild) = post.guild {
							ui.ctx().copy_text(format!(
								"https://discord.com/channels/{guild}/{}",
								post.id
							));
						}
						ui.close();
					}
					server_menu::menu_separator(ui);
					ui.add_enabled_ui(ready && followed, |ui| {
						let unmute = noun_action(
							noun,
							"post-menu-context-unmute-post",
							"post-menu-context-unmute-thread",
						);
						if details.is_some_and(|d| d.muted)
							&& post_row(ui, icons::Icon::Bell, &unmute, true, false).clicked()
						{
							intent = Some(Intent::Write(Box::new(Action::PostMute(Mute::Unmute))));
						}
						let mute = noun_action(
							noun,
							"post-menu-context-mute-post",
							"post-menu-context-mute-thread",
						);
						if let Some(mute) = server_menu::mute_submenu_row(ui, &mute) {
							intent = Some(Intent::Write(Box::new(Action::PostMute(mute))));
						}
						server_menu::menu_submenu_row(
							ui,
							icons::Icon::Sliders,
							"post-menu-context-notification-settings",
							colors.text,
							|ui| {
								ui.set_min_width(176.0);
								ui.spacing_mut().item_spacing.y = 1.0;
								for (level, label) in [
									(0, "channel-menu-report-capacity-all-messages"),
									(1, "channel-menu-report-capacity-only-mentions"),
									(2, "channel-menu-report-capacity-nothing"),
									(3, "profile-edit-form-use-default"),
								] {
									if server_menu::plain_menu_row(
										ui,
										label,
										details.is_some_and(|d| d.level == level),
									)
									.clicked()
									{
										intent = Some(Intent::Write(Box::new(
											Action::PostNotifications(level),
										)));
									}
								}
							},
						);
					})
					.response
					.on_disabled_hover_text(noun_action(
						noun,
						"post-menu-context-follow-this-post-to-change-its-notifications",
						"post-menu-context-follow-this-thread-to-change-its-notifications",
					));
					if state.can_manage_post(post.id) {
						server_menu::menu_separator(ui);
						let pinned = details.is_some_and(|d| d.pinned);
						if post_row(
							ui,
							icons::Icon::Pin,
							&if pinned {
								noun_action(
									noun,
									"post-menu-context-unpin-post",
									"post-menu-context-unpin-thread",
								)
							} else {
								noun_action(
									noun,
									"post-menu-context-pin-post",
									"post-menu-context-pin-thread",
								)
							},
							ready,
							false,
						)
						.clicked()
						{
							intent = Some(Intent::Write(Box::new(Action::PostPin(!pinned))));
						}
						if post_row(
							ui,
							icons::Icon::Trash,
							&noun_action(
								noun,
								"post-menu-context-delete-post",
								"post-menu-context-delete-thread",
							),
							ready,
							true,
						)
						.clicked()
						{
							intent = Some(Intent::Delete);
						}
					}
					server_menu::menu_separator(ui);
					if post_row(
						ui,
						icons::Icon::Copy,
						"post-menu-context-copy-thread-id",
						true,
						false,
					)
					.clicked()
					{
						ui.ctx().copy_text(post.id.to_string());
						ui.close();
					}
					if self.load.is_some() || state.channel_action_pending() {
						ui.add_space(4.0);
						ui.label(
							egui::RichText::new(format!(
								"{} {} {}…",
								crate::i18n::translate("post-menu-context-loading"),
								crate::i18n::translate_if_key(noun).to_lowercase(),
								crate::i18n::translate("post-menu-context-settings")
							))
							.size(12.0)
							.color(colors.muted),
						);
					} else if let Some(error) = state
						.channel_action_status(post.id)
						.filter(|_| !state.channel_action_succeeded(post.id))
					{
						ui.add_space(4.0);
						ui.colored_label(colors.danger, error);
						if design::compact_button(
							ui,
							"post-menu-context-retry",
							design::ButtonKind::Outline,
						)
						.clicked()
						{
							self.load = Some(post.id);
						}
					}
					if let Some(intent) = intent {
						self.requested = Some((post.id, intent));
						ui.close();
					}
				});
			});
		if shown.is_none() && self.opened == Some(id) {
			self.opened = None;
		}
	}

	pub fn show(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		guild: Option<Id>,
		commands: &mut Vec<Command>,
	) {
		if self.generation != state.generation {
			*self = Self {
				generation: state.generation,
				..Self::default()
			};
			return;
		}
		self.show_tags(ctx, state, guild, commands);
		self.members.show(ctx, state, commands);
		if let Some(id) = self.load
			&& !state.channel_action_pending()
		{
			self.load = None;
			if state.channel(id).is_none() {
				let _ = state.admit_archived_thread(id);
			}
			if state.channel(id).is_some_and(|c| c.guild == guild)
				&& let Some(command) = state.request_channel_action(id, Action::PostLoad)
			{
				commands.push(command);
			}
		}
		if let Some((id, intent)) = self.requested.take()
			&& let Some(post) = state.channel(id).filter(|c| c.guild == guild)
		{
			match intent {
				Intent::Tags => {
					let tags = post
						.tags
						.as_ref()
						.map_or_else(Vec::new, |tags| tags.applied.clone());
					self.tags = Some(TagEditor {
						channel: id,
						before: tags.clone(),
						tags,
						submitted: None,
					});
					state.clear_channel_action_result(id);
				}
				Intent::Members => {
					if state.selected != Some(id)
						&& let Some(command) = state.select(id)
					{
						commands.push(command);
					}
					self.members.open(state, id);
				}
				Intent::Read => {
					if let Some(command) = state.prepare_mark_channel_read(id) {
						commands.push(command);
					}
				}
				Intent::Write(action) => {
					let action = *action;
					let on_fail =
						matches!(action, Action::PostMute(_) | Action::PostNotifications(_));
					if let Some(command) = state.request_channel_action(id, action) {
						commands.push(command);
						if on_fail {
							self.failure = Some(id);
						} else {
							self.feedback = Some(id);
						}
					} else {
						self.feedback = Some(id);
					}
				}
				Intent::Edit | Intent::Delete => {
					self.editor = Some(Editor {
						channel: id,
						name: post.name.chars().take(100).collect(),
						delete: matches!(intent, Intent::Delete),
						submitted: false,
					});
					state.clear_channel_action_result(id);
				}
			}
		}
		if let Some(id) = self.failure.take() {
			if state.channel_action_pending() {
				self.failure = Some(id);
			} else if !state.channel_action_succeeded(id)
				&& state.channel_action_status(id).is_some()
			{
				self.feedback = Some(id);
			}
		}
		if let Some(id) = self.feedback {
			if state.channel_action_succeeded(id)
				|| state.channel(id).is_none_or(|c| c.guild != guild)
			{
				self.feedback = None;
			} else if !state.channel_action_pending() {
				let title = noun_action(
					noun(state, id),
					"post-menu-post-action-failed",
					"post-menu-thread-action-failed",
				);
				let result = dialog::Dialog::new("post-action-error", &title)
					.width(380.0)
					.show(ctx, |d| {
						d.content(|ui| {
							dialog::notice(
								ui,
								dialog::Level::Error,
								state
									.channel_action_status(id)
									.unwrap_or("post-menu-show-the-action-could-not-be-started"),
							)
						});
						let mut close = false;
						d.footer(|ui| {
							close = dialog::action(
								ui,
								"post-menu-show-dismiss",
								dialog::Action::Primary,
							)
							.clicked();
						});
						close
					});
				if result.inner || result.close {
					self.feedback = None;
				}
			}
		}
		let Some(editor) = &mut self.editor else {
			return;
		};
		if state
			.channel(editor.channel)
			.is_none_or(|c| c.guild != guild)
			|| (editor.submitted && state.channel_action_succeeded(editor.channel))
		{
			self.editor = None;
			return;
		}
		let allowed = if editor.delete {
			state.can_manage_post(editor.channel)
		} else {
			state.can_edit_post(editor.channel)
		};
		let mut close = false;
		let noun = noun(state, editor.channel);
		let title = if editor.delete {
			format!(
				"{} {}?",
				crate::i18n::translate("post-menu-show-delete"),
				crate::i18n::translate_if_key(noun)
			)
		} else {
			format!(
				"{} {}",
				crate::i18n::translate("post-menu-show-edit"),
				crate::i18n::translate_if_key(noun)
			)
		};
		let mut builder =
			dialog::Dialog::new(("post-editor", self.generation), &title).width(420.0);
		if editor.delete {
			builder = builder.danger();
		}
		let delete_label = format!(
			"{} {}",
			crate::i18n::translate("post-menu-show-delete"),
			crate::i18n::translate_if_key(noun)
		);
		let result = builder.show(ctx, |d| {
			d.content(|ui| {
				if editor.delete {
					ui.label(format!(
						"{} {}? {}",
						crate::i18n::translate("post-menu-show-delete"),
						editor.name,
						crate::i18n::translate(
							"post-menu-show-its-messages-will-be-permanently-deleted-this-cannot-be-undone"
						)
					));
				} else {
					let label = dialog::label(
						ui,
						&format!(
							"{} {}",
							crate::i18n::translate_if_key(noun),
							crate::i18n::translate("post-menu-show-title")
						),
					);
					dialog::input(
						ui,
						egui::TextEdit::singleline(&mut editor.name)
							.align(egui::Align2::LEFT_CENTER)
							.char_limit(100),
					)
					.labelled_by(label.id);
					editor.name.shrink_to_fit();
				}
				if !allowed {
					dialog::notice(
						ui,
						dialog::Level::Warning,
						"post-menu-show-you-no-longer-have-permission-to-change-this-conversation",
					);
				}
				if let Some(error) = state
					.channel_action_status(editor.channel)
					.filter(|_| !state.channel_action_succeeded(editor.channel))
				{
					dialog::notice(ui, dialog::Level::Error, error);
				}
			});
			d.footer(|ui| {
				ui.add_enabled_ui(
					allowed
						&& !state.channel_action_pending()
						&& (state.demo || state.gateway_connected)
						&& (editor.delete
							|| client_core::channel_actions::valid_name(&editor.name)),
					|ui| {
						if dialog::action(
							ui,
							if editor.delete {
								delete_label.as_str()
							} else {
								"post-menu-show-save-changes"
							},
							if editor.delete {
								dialog::Action::Danger
							} else {
								dialog::Action::Primary
							},
						)
						.clicked()
						{
							let action = if editor.delete {
								Action::Delete
							} else {
								Action::PostRename(editor.name.clone())
							};
							if let Some(command) =
								state.request_channel_action(editor.channel, action)
							{
								commands.push(command);
								editor.submitted = true;
							}
						}
					},
				);
				close =
					dialog::action(ui, "post-menu-show-cancel", dialog::Action::Neutral).clicked();
			});
		});
		if close || result.close {
			if editor.submitted {
				self.feedback = Some(editor.channel);
			}
			self.editor = None;
		}
	}
	fn show_tags(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		guild: Option<Id>,
		commands: &mut Vec<Command>,
	) {
		let Some(editor) = &mut self.tags else {
			return;
		};
		let Some(post) = state
			.channel(editor.channel)
			.filter(|post| post.guild == guild && state.can_view(post.id))
		else {
			self.tags = None;
			return;
		};
		let channel = post.id;
		let Some(parent) = post.parent_id else {
			self.tags = None;
			return;
		};
		if editor
			.submitted
			.is_some_and(|request| state.channel_action_completed(channel, request) == Some(true))
		{
			self.tags = None;
			return;
		}
		if editor
			.submitted
			.is_some_and(|request| state.channel_action_completed(channel, request) == Some(false))
		{
			editor.submitted = None;
		}
		let current = post
			.tags
			.as_ref()
			.map(|tags| tags.applied.clone())
			.unwrap_or_default();
		let stale = current != editor.before;
		let busy = state.channel_action_pending() || editor.submitted.is_some();
		let connected = state.demo
			|| (state.gateway_connected
				&& state.auth == client_core::auth::AuthState::Authenticated);
		let mut close = false;
		let response = dialog::Dialog::new("post-tags", crate::i18n::translate("post-tags-title"))
			.width(420.0)
			.show(ctx, |dialog| {
				dialog.scroll(160.0, |ui| {
					if state.post_details(channel).is_none()
						&& ui
							.add_enabled(
								!busy && connected,
								egui::Button::new(crate::i18n::translate("group-members-refresh")),
							)
							.clicked() && let Some(command) =
						state.request_channel_action(channel, Action::PostLoad)
					{
						commands.push(command);
					}
					if stale {
						ui.weak(crate::i18n::translate("post-tags-changed"));
						if ui
							.button(crate::i18n::translate("post-tags-reload"))
							.clicked()
						{
							editor.tags = current.to_vec();
							editor.before = current.to_vec();
						}
					}
					ui.weak(crate::i18n::translate("post-tags-limit"));
					for tag in state.forum_tags(parent) {
						let mut checked = editor.tags.contains(&tag.id);
						let may_change = state.can_apply_tag(parent, tag)
							&& (!busy && !stale) && (checked || editor.tags.len() < 5);
						if ui
							.add_enabled(may_change, egui::Checkbox::new(&mut checked, &tag.name))
							.changed()
						{
							if checked {
								editor.tags.push(tag.id);
							} else {
								editor.tags.retain(|id| *id != tag.id);
							}
						}
					}
					if let Some(status) = state.channel_action_status(channel) {
						ui.weak(crate::i18n::translate_if_key(status));
					}
				});
				dialog.footer(|ui| {
					if ui
						.add_enabled(
							!busy
								&& connected && !stale && editor.tags != editor.before
								&& state.can_change_post_tags(channel, &editor.tags),
							egui::Button::new(crate::i18n::translate("post-tags-save")),
						)
						.clicked() && let Some(command) =
						state.request_channel_action(channel, Action::PostTags(editor.tags.clone()))
					{
						if let Command::ChannelAction { request, .. } = &command {
							editor.submitted = Some(*request);
						}
						commands.push(command);
					}
					close = ui
						.button(crate::i18n::translate("group-members-cancel"))
						.clicked();
				});
			});
		if close || response.close {
			self.tags = None;
		}
	}
}

/// "Post" inside a forum, "Thread" anywhere else; both use the same bounded channel actions.
fn noun(state: &State, channel: Id) -> &'static str {
	if state.is_forum_post(channel) {
		"post-menu-noun-post"
	} else {
		"post-menu-noun-thread"
	}
}

fn noun_action(noun: &str, post: &str, thread: &str) -> String {
	crate::i18n::translate_if_key(if noun == "post-menu-noun-post" {
		post
	} else {
		thread
	})
}

#[cfg(test)]
mod tests {
	use super::FAVORITES_SYNCED_HINT;
	use crate::i18n::Language;

	#[test]
	fn account_favorite_hint_is_valid_in_each_interface_language() {
		assert_eq!(
			Language::English.text(FAVORITES_SYNCED_HINT),
			"Favorites are synchronized with your Discord account"
		);
		for language in Language::ALL {
			let text = language.text(FAVORITES_SYNCED_HINT);
			assert!(
				!text.starts_with("Unknown localization key:"),
				"{language:?}: {text}"
			);
		}
	}
}
