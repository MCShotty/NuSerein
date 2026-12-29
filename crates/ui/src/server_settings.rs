//! One permission-checked, session-only server settings draft.
use crate::{MessagingUi, avatars::Avatars, design, dialog, server_integrations::ServerTab};
use client_core::{Command, State};
use egui::Color32;
use model::{
	Id, Patch,
	server_settings::{Edit, Settings, Trait},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
	#[default]
	Profile,
	Engagement,
	Safety,
	Emoji,
	Stickers,
	Soundboard,
	Members,
	Roles,
	Invites,
	Integrations,
	AuditLog,
	AutoMod,
	Moderation,
	Onboarding,
	ChannelsRoles,
	Screening,
	Guide,
	Applications,
	Access,
	VanityUrl,
	Widget,
	Templates,
	Bans,
	Events,
}
impl Page {
	fn allowed(self, state: &State, guild: Id) -> bool {
		match self {
			Self::Applications => crate::server_access::AccessUi::allowed(
				state,
				guild,
				crate::server_access::Page::Applications,
			),
			Self::Access => crate::server_access::AccessUi::allowed(
				state,
				guild,
				crate::server_access::Page::Access,
			),
			Self::Bans => state.can_view_guild_bans(guild),
			Self::Events => state.can_browse_events(guild),
			Self::Onboarding | Self::ChannelsRoles | Self::Screening | Self::Guide => {
				state.can_open_community_settings(guild)
			}
			Self::AutoMod => state.can_manage_guild(guild),
			Self::Moderation => state.can_open_moderation(guild),
			Self::Profile
			| Self::Engagement
			| Self::Safety
			| Self::VanityUrl
			| Self::Widget
			| Self::Templates => state.can_manage_guild(guild),
			Self::Emoji => state.can_open_emoji_settings(guild),
			Self::Stickers => state.can_open_sticker_settings(guild),
			Self::Soundboard => state.can_open_sound_settings(guild),
			Self::Members => state.can_open_member_settings(guild),
			Self::Roles => state.can_open_role_settings(guild),
			Self::Invites => state.can_open_invite_settings(guild),
			Self::Integrations => state.can_open_integration_settings(guild),
			Self::AuditLog => state.can_open_audit_log_settings(guild),
		}
	}
	fn label(self) -> &'static str {
		match self {
			Self::Applications => "server-settings-page-applications",
			Self::Access => "server-settings-page-access",
			Self::VanityUrl => "server-settings-page-vanity",
			Self::Widget => "server-settings-page-widget",
			Self::Templates => "server-settings-page-templates",
			Self::Bans => "server-settings-page-bans",
			Self::Events => "server-settings-page-events",
			Self::Onboarding => "community-onboarding",
			Self::ChannelsRoles => "community-channels-roles",
			Self::Screening => "community-screening",
			Self::Guide => "community-guide",
			Self::AutoMod => "automod-title",
			Self::Moderation => "moderation-title",
			Self::Profile => "server-settings-page-profile",
			Self::Engagement => "server-settings-page-engagement",
			Self::Safety => "server-settings-page-safety",
			Self::Emoji => "server-settings-page-emoji",
			Self::Stickers => "server-settings-page-stickers",
			Self::Soundboard => "server-settings-page-soundboard",
			Self::Members => "server-settings-page-members",
			Self::Roles => "server-settings-page-roles",
			Self::Invites => "server-settings-page-invites",
			Self::Integrations => "server-settings-page-integrations",
			Self::AuditLog => "server-settings-page-audit-log",
		}
	}
	fn activity_label(self, state: &State, guild: Id, label: &str) -> Option<String> {
		let count = state.guild_application_count(guild);
		if self == Self::Applications
			&& let Some(count) = count.filter(|count| *count > 0)
		{
			return Some(format!(
				"{} ({})",
				crate::i18n::translate_if_key(label),
				if count > 99 {
					"99+".into()
				} else {
					count.to_string()
				}
			));
		}
		(matches!(self, Self::Members | Self::Applications)
			&& count.is_none()
			&& state.server_admin.guild == Some(guild)
			&& state.server_admin.access.applications_changed
			&& state.can_review_guild_applications(guild))
		.then(|| format!("{} •", crate::i18n::translate_if_key(label)))
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
	Server,
	People,
	Moderation,
	Community,
	Apps,
	Expressions,
}
impl Section {
	fn label(self) -> &'static str {
		match self {
			Self::Server => "server-settings-section-server",
			Self::People => "server-settings-show-people",
			Self::Moderation => "server-settings-show-moderation",
			Self::Community => "server-settings-section-community",
			Self::Apps => "server-settings-show-apps",
			Self::Expressions => "server-settings-show-expression",
		}
	}
}
const PAGES: [Page; 24] = [
	Page::Profile,
	Page::Engagement,
	Page::Access,
	Page::VanityUrl,
	Page::Widget,
	Page::Templates,
	Page::Members,
	Page::Applications,
	Page::Roles,
	Page::Invites,
	Page::Safety,
	Page::AutoMod,
	Page::Moderation,
	Page::Bans,
	Page::AuditLog,
	Page::Onboarding,
	Page::ChannelsRoles,
	Page::Screening,
	Page::Guide,
	Page::Events,
	Page::Integrations,
	Page::Emoji,
	Page::Stickers,
	Page::Soundboard,
];
impl Page {
	fn landing(state: &State, guild: Id) -> Option<Self> {
		// Event browsing has its own entry point and doesn't grant access to settings.
		PAGES
			.into_iter()
			.find(|page| *page != Self::Events && page.allowed(state, guild))
	}
	fn shares_draft(self) -> bool {
		matches!(self, Self::Profile | Self::Engagement | Self::Safety)
	}
	fn section(self) -> Section {
		match self {
			Self::Profile
			| Self::Engagement
			| Self::Access
			| Self::VanityUrl
			| Self::Widget
			| Self::Templates => Section::Server,
			Self::Members | Self::Applications | Self::Roles | Self::Invites => Section::People,
			Self::Safety | Self::AutoMod | Self::Moderation | Self::Bans | Self::AuditLog => {
				Section::Moderation
			}
			Self::Onboarding
			| Self::ChannelsRoles
			| Self::Screening
			| Self::Guide
			| Self::Events => Section::Community,
			Self::Integrations => Section::Apps,
			Self::Emoji | Self::Stickers | Self::Soundboard => Section::Expressions,
		}
	}
	fn keywords(self) -> &'static str {
		match self {
			Self::Applications => "members join requests pending approve reject interview answers",
			Self::Access => "community owner ownership transfer rules updates channels access",
			Self::VanityUrl => "vanity custom invite url link slug",
			Self::Widget => "widget embed iframe json channel online",
			Self::Templates => "template clone layout channels sync copy",
			Self::Bans => "ban unban search reason history",
			Self::Events => "schedule recurring events stage interested RSVP",
			Self::Profile => "name icon banner splash traits description appearance",
			Self::Engagement => {
				"defaults notification system welcome boost progress bar locale inactivity afk timeout activity"
			}
			Self::Safety => "verification filter explicit content phone email security raid alerts",
			Self::Members => "people nickname username joined account age roles prune",
			Self::Roles => "permissions hierarchy access reorder icon member",
			Self::Invites => "links inviter uses expiry revoke pause access",
			Self::AutoMod => "rules keywords spam mention exemptions alert",
			Self::Moderation => "bans unban timeout kick member reason",
			Self::AuditLog => "history changes actor actions reasons",
			Self::Onboarding => "questions defaults join welcome",
			Self::ChannelsRoles => "customize questions channels roles",
			Self::Screening => "rules screening membership verification terms",
			Self::Guide => "server guide resources tasks welcome",
			Self::Integrations => "apps bots commands permissions",
			Self::Emoji => "expressions custom emotes upload",
			Self::Stickers => "expressions stickers upload",
			Self::Soundboard => "expressions sounds upload volume",
		}
	}
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Detail {
	Field(&'static str),
	Integrations(ServerTab),
}
#[derive(Clone, Copy)]
struct Destination {
	page: Page,
	label: &'static str,
	detail: Option<Detail>,
}
impl Destination {
	fn allowed(self, state: &State, guild: Id) -> bool {
		self.page.allowed(state, guild)
			&& match self.detail {
				Some(Detail::Integrations(tab)) => tab.allowed(state, guild),
				_ => true,
			}
	}
}
const SETTINGS: [Destination; 14] = [
	Destination {
		page: Page::Profile,
		label: "server-settings-profile-form-name",
		detail: Some(Detail::Field("name")),
	},
	Destination {
		page: Page::Profile,
		label: "server-settings-profile-form-icon",
		detail: Some(Detail::Field("icon")),
	},
	Destination {
		page: Page::Profile,
		label: "server-settings-profile-form-banner",
		detail: Some(Detail::Field("banner")),
	},
	Destination {
		page: Page::Profile,
		label: "server-settings-profile-form-traits",
		detail: Some(Detail::Field("traits")),
	},
	Destination {
		page: Page::Profile,
		label: "server-settings-profile-form-description",
		detail: Some(Detail::Field("description")),
	},
	Destination {
		page: Page::Engagement,
		label: "server-settings-engagement-system-messages",
		detail: Some(Detail::Field("system")),
	},
	Destination {
		page: Page::Engagement,
		label: "server-settings-engagement-activity-feed-settings",
		detail: Some(Detail::Field("activity")),
	},
	Destination {
		page: Page::Engagement,
		label: "server-settings-engagement-default-notification-settings",
		detail: Some(Detail::Field("notifications")),
	},
	Destination {
		page: Page::Engagement,
		label: "server-settings-engagement-inactive-channel",
		detail: Some(Detail::Field("inactive")),
	},
	Destination {
		page: Page::Engagement,
		label: "server-settings-engagement-inactive-timeout",
		detail: Some(Detail::Field("timeout")),
	},
	Destination {
		page: Page::Safety,
		label: "server-settings-safety-verification",
		detail: Some(Detail::Field("verification")),
	},
	Destination {
		page: Page::Safety,
		label: "server-settings-safety-filter",
		detail: Some(Detail::Field("filter")),
	},
	Destination {
		page: Page::Integrations,
		label: "server-integrations-show-webhooks",
		detail: Some(Detail::Integrations(ServerTab::Webhooks)),
	},
	Destination {
		page: Page::Integrations,
		label: "server-integrations-show-channels-followed",
		detail: Some(Detail::Integrations(ServerTab::Follows)),
	},
];
fn destinations(state: &State, guild: Id, query: &str) -> Vec<Destination> {
	let query = query.trim().to_lowercase();
	if query.is_empty() {
		return PAGES
			.into_iter()
			.filter(|page| page.allowed(state, guild))
			.map(|page| Destination {
				page,
				label: page.label(),
				detail: None,
			})
			.collect();
	}
	let words: Vec<_> = query.split_whitespace().collect();
	let mut results = Vec::with_capacity(PAGES.len() + SETTINGS.len());
	for page in PAGES.into_iter().filter(|page| page.allowed(state, guild)) {
		let label = crate::i18n::translate_if_key(page.label());
		let section = crate::i18n::translate_if_key(page.section().label());
		let searchable = format!("{label} {section} {}", page.keywords()).to_lowercase();
		if words.iter().all(|word| searchable.contains(word)) {
			results.push(Destination {
				page,
				label: page.label(),
				detail: None,
			});
		}
	}
	for target in SETTINGS
		.into_iter()
		.filter(|target| target.allowed(state, guild))
	{
		let label = crate::i18n::translate_if_key(target.label);
		let page = crate::i18n::translate_if_key(target.page.label());
		let searchable = format!("{page} {label}").to_lowercase();
		if words.iter().all(|word| searchable.contains(word)) {
			results.push(target);
		}
	}
	results.sort_by_key(|target| {
		(
			PAGES
				.iter()
				.position(|page| *page == target.page)
				.unwrap_or(usize::MAX),
			target.detail.is_some(),
		)
	});
	results
}
fn search_anchor(ui: &mut egui::Ui, pending: &mut Option<&'static str>, name: &'static str) {
	if *pending == Some(name) {
		*pending = None;
		ui.scroll_to_rect(
			egui::Rect::from_min_size(ui.cursor().min, egui::vec2(1.0, 72.0)),
			Some(egui::Align::Min),
		);
	}
}

#[derive(Default)]
pub(super) struct Editor {
	community: crate::community_admin::CommunityUi,
	access: crate::server_access::AccessUi,
	pub events_requested: Option<Id>,
	access_safety_detour: bool,
	automod: crate::server_automod::AutoModUi,
	moderation: crate::server_moderation::ModerationUi,
	scope: Option<(u64, Id)>,
	page: Page,
	navigation_search: String,
	navigation_cursor: usize,
	field_anchor: Option<&'static str>,
	navigation_ime: bool,
	navigation_error: Option<&'static str>,
	refresh_conflict: bool,
	show_all_pages: bool,
	draft: Option<Settings>,
	baseline: Option<Settings>,
	revision: u64,
	submitted: bool,
	discard: bool,
	icon: Patch<String>,
	icon_preview: Option<egui::TextureHandle>,
	banner: Patch<String>,
	banner_preview: Option<egui::TextureHandle>,
	splash: Patch<String>,
	splash_preview: Option<egui::TextureHandle>,
	icon_kind: u8,
	icon_request: u64,
	icon_requested: bool,
	icon_pending: bool,
	icon_error: Option<&'static str>,
	form_error: Option<&'static str>,
	delete: bool,
	delete_name: String,
	emoji_picker: crate::emoji_picker::Picker,
	pub(super) admin: crate::server_admin::Admin,
	stickers: crate::server_stickers::StickersUi,
	sounds: crate::server_sounds::SoundsUi,
	roles: crate::server_roles::RolesUi,
	invites: crate::server_invites::InvitesUi,
	extras: crate::server_extras::ExtrasUi,
	integrations: crate::server_integrations::IntegrationsUi,
	audit_log: crate::server_audit_log::AuditLogUi,
}

impl MessagingUi {
	pub fn take_community_artwork_request(&mut self) -> Option<(u64, Id, Option<Id>, bool, u64)> {
		let (generation, guild) = self.server_settings.scope?;
		let (channel, resource, request) = self.server_settings.community.take_artwork_request()?;
		Some((generation, guild, channel, resource, request))
	}
	pub fn community_artwork_active(&self, scope: (u64, Id, Option<Id>, bool, u64)) -> bool {
		self.server_settings.scope == Some((scope.0, scope.1))
			&& self
				.server_settings
				.community
				.artwork_active((scope.2, scope.3, scope.4))
	}
	pub fn accept_community_artwork(
		&mut self,
		ctx: &egui::Context,
		scope: (u64, Id, Option<Id>, bool, u64),
		result: Result<Option<(String, egui::ColorImage)>, &'static str>,
	) {
		if self.server_settings.scope == Some((scope.0, scope.1)) {
			self.server_settings
				.community
				.accept_artwork(ctx, (scope.2, scope.3, scope.4), result);
		}
	}
	pub fn preview_server_moderation(
		&mut self,
		state: &mut State,
		guild: Id,
		user: Option<Id>,
	) -> Option<Command> {
		if !state.can_open_moderation(guild)
			|| self.has_server_settings_changes()
			|| self.server_settings.write_pending(state)
		{
			if self.has_server_settings_changes() || self.server_settings.write_pending(state) {
				self.server_settings.navigation_error =
					Some("server-settings-save-before-navigation");
			}
			return None;
		}
		self.settings.open = false;
		self.server_settings = Editor {
			scope: Some((state.generation, guild)),
			page: Page::Moderation,
			..Default::default()
		};
		if let Some(user) = user {
			self.server_settings
				.moderation
				.select(state.generation, guild, user);
			state.request_server_admin(
				guild,
				model::server_admin::Action::Moderation(model::moderation::Action::Member(user)),
			)
		} else {
			None
		}
	}
	pub fn preview_server_automod(&mut self, state: &mut State, guild: Id) -> Option<Command> {
		if !state.can_manage_guild(guild)
			|| self.has_server_settings_changes()
			|| self.server_settings.write_pending(state)
		{
			if self.has_server_settings_changes() || self.server_settings.write_pending(state) {
				self.server_settings.navigation_error =
					Some("server-settings-save-before-navigation");
			}
			return None;
		}
		self.settings.open = false;
		self.server_settings = Editor {
			scope: Some((state.generation, guild)),
			page: Page::AutoMod,
			..Default::default()
		};
		state.request_server_admin(
			guild,
			model::server_admin::Action::AutoMod(model::automod::Action::Load),
		)
	}
	/// Show a settled search query in the offline preview harness.
	#[cfg(feature = "demo")]
	pub fn preview_server_settings_search(&mut self) {
		self.server_settings.navigation_search = "channels followed".into();
	}
	/// Select the engagement page in the offline preview harness.
	pub fn preview_server_engagement(&mut self) {
		self.server_settings.page = Page::Engagement;
	}
	/// Select the safety page in the offline preview harness.
	pub fn preview_server_safety(&mut self) {
		self.server_settings.page = Page::Safety;
	}
	pub fn preview_server_roles(
		&mut self,
		state: &mut State,
		guild: Id,
		role: Option<Id>,
	) -> Option<Command> {
		if !state.can_open_role_settings(guild)
			|| self.has_server_settings_changes()
			|| self.server_settings.write_pending(state)
		{
			if self.has_server_settings_changes() || self.server_settings.write_pending(state) {
				self.server_settings.navigation_error =
					Some("server-settings-save-before-navigation");
			}
			return None;
		}
		self.settings.open = false;
		self.server_settings = Editor {
			scope: Some((state.generation, guild)),
			page: Page::Roles,
			..Editor::default()
		};
		self.server_settings.roles.select(role, guild);
		self.server_settings.roles.load(state, guild)
	}
	pub fn open_server_applications(&mut self, state: &mut State, guild: Id) -> Option<Command> {
		self.preview_server_admin(state, guild, "applications")
	}

	pub fn take_webhook_avatar_request(&mut self) -> Option<(u64, Id, Option<Id>, u64)> {
		if let Some(scope) = self.channel_menu.take_webhook_avatar_request() {
			return Some(scope);
		}
		let (generation, guild) = self.server_settings.scope?;
		let (webhook, request) = self.server_settings.integrations.take_avatar_request()?;
		Some((generation, guild, webhook, request))
	}
	pub fn webhook_avatar_active(&self, scope: (u64, Id, Option<Id>, u64)) -> bool {
		self.channel_menu.webhook_avatar_active(scope)
			|| (self.server_settings.scope == Some((scope.0, scope.1))
				&& self
					.server_settings
					.integrations
					.avatar_active(scope.2, scope.3))
	}
	pub fn accept_webhook_avatar(
		&mut self,
		ctx: &egui::Context,
		scope: (u64, Id, Option<Id>, u64),
		result: Result<Option<(String, egui::ColorImage)>, &'static str>,
	) {
		if self.channel_menu.webhook_avatar_active(scope) {
			self.channel_menu.accept_webhook_avatar(ctx, scope, result);
		} else if self.server_settings.scope == Some((scope.0, scope.1)) {
			self.server_settings
				.integrations
				.accept_avatar(ctx, scope.2, scope.3, result);
		}
	}

	pub fn take_server_role_icon_request(&mut self) -> Option<(u64, Id, Id, u64)> {
		let (generation, guild) = self.server_settings.scope?;
		let role = self.server_settings.roles.take_icon_request()?;
		self.server_role_icon_sequence = self.server_role_icon_sequence.wrapping_add(1);
		self.server_settings.roles.icon_request = self.server_role_icon_sequence;
		Some((generation, guild, role, self.server_role_icon_sequence))
	}
	pub fn accept_server_role_icon(
		&mut self,
		ctx: &egui::Context,
		scope: (u64, Id, Id, u64),
		result: Result<Option<(String, egui::ColorImage)>, &'static str>,
	) {
		if self.server_settings.scope == Some((scope.0, scope.1)) {
			self.server_settings
				.roles
				.accept_icon(ctx, scope.2, scope.3, result);
		}
	}
	pub fn preview_server_admin(
		&mut self,
		state: &mut State,
		guild: Id,
		page: &str,
	) -> Option<Command> {
		if self.has_server_settings_changes() || self.server_settings.write_pending(state) {
			self.server_settings.navigation_error = Some("server-settings-save-before-navigation");
			return None;
		}
		if matches!(page, "roles" | "role-editor" | "role-permissions") {
			if !state.can_open_role_settings(guild) {
				return None;
			}
			let command = self.preview_server_roles(state, guild, None);
			if page != "roles" {
				self.server_settings
					.roles
					.preview_editor(page == "role-permissions");
			}
			return command;
		}
		if page == "automod" {
			return self.preview_server_automod(state, guild);
		}
		if matches!(page, "applications" | "access" | "bans" | "events") {
			let destination = match page {
				"applications" => Page::Applications,
				"access" => Page::Access,
				"bans" => Page::Bans,
				_ => Page::Events,
			};
			if !destination.allowed(state, guild) {
				return None;
			}
			self.settings.open = false;
			self.server_settings = Editor {
				scope: Some((state.generation, guild)),
				page: destination,
				..Default::default()
			};
			return match destination {
				Page::Applications => self.server_settings.access.load(
					state,
					guild,
					crate::server_access::Page::Applications,
				),
				Page::Access => self.server_settings.access.load(
					state,
					guild,
					crate::server_access::Page::Access,
				),
				_ => None,
			};
		}
		if page == "moderation" {
			return self.preview_server_moderation(state, guild, None);
		}
		let webhooks = page == "webhooks";
		let expand_audit = page == "audit-log-expanded";
		let page = if page == "onboarding" {
			Page::Onboarding
		} else if page == "channels-roles" {
			Page::ChannelsRoles
		} else if page == "screening" {
			Page::Screening
		} else if page == "guide" {
			Page::Guide
		} else if matches!(page, "audit-log" | "audit-log-expanded") {
			Page::AuditLog
		} else if matches!(page, "integrations" | "webhooks") {
			Page::Integrations
		} else if page == "invites" {
			Page::Invites
		} else if page == "members" {
			Page::Members
		} else if page == "stickers" {
			Page::Stickers
		} else if page == "soundboard" {
			Page::Soundboard
		} else if page == "vanity" {
			Page::VanityUrl
		} else if page == "widget" {
			Page::Widget
		} else if page == "templates" {
			Page::Templates
		} else {
			Page::Emoji
		};
		if !page.allowed(state, guild) {
			return None;
		}
		self.settings.open = false;
		self.server_settings = Editor {
			scope: Some((state.generation, guild)),
			page,
			..Editor::default()
		};
		if matches!(
			page,
			Page::Onboarding | Page::ChannelsRoles | Page::Screening | Page::Guide
		) {
			state.request_server_admin(
				guild,
				model::server_admin::Action::Community(model::community_admin::Action::Load(
					match page {
						Page::Screening => model::community_admin::Section::Screening,
						Page::Guide => model::community_admin::Section::Guide,
						_ => model::community_admin::Section::Onboarding,
					},
				)),
			)
		} else if page == Page::AuditLog {
			self.server_settings.audit_log.preview(expand_audit);
			self.server_settings.audit_log.load(state, guild)
		} else if page == Page::Integrations {
			self.server_settings.integrations.preview(webhooks);
			self.server_settings.integrations.load(state, guild)
		} else if page == Page::Invites {
			self.server_settings.invites.load(state, guild)
		} else if page == Page::Stickers {
			self.server_settings.stickers.load(state, guild)
		} else if page == Page::Soundboard {
			self.server_settings.sounds.load(state, guild)
		} else if page == Page::VanityUrl {
			if state.guild_has_feature(guild, model::GUILD_FEATURE_VANITY_URL) {
				self.server_settings.extras.load_vanity(state, guild)
			} else {
				None
			}
		} else if page == Page::Widget {
			self.server_settings.extras.load_widget(state, guild)
		} else if page == Page::Templates {
			self.server_settings.extras.load_templates(state, guild)
		} else {
			self.server_settings
				.admin
				.load(state, guild, page == Page::Members)
		}
	}
	pub(super) fn navigate_away_from_server_settings(&mut self, state: &mut State) -> bool {
		if self.server_settings.navigate_away(state) {
			true
		} else {
			self.toasts.push(
				design::Level::Warning,
				crate::i18n::translate("server-settings-save-before-leaving"),
			);
			false
		}
	}

	pub(super) fn open_member_audit(
		&mut self,
		state: &mut State,
		guild: Id,
		user: Id,
	) -> Option<Command> {
		if !state.can_open_audit_log_settings(guild) || user.0 == 0 {
			return None;
		}
		if self.has_server_settings_changes() {
			state.status = "Save or reset server settings before opening the member audit log.";
			self.toasts.push(
				design::Level::Warning,
				crate::i18n::translate("admin-member-audit-save"),
			);
			return None;
		}
		let command = state.request_server_admin(
			guild,
			model::server_admin::Action::AuditLog(Default::default()),
		)?;
		self.mod_view.close(state);
		self.settings.open = false;
		self.server_settings = Editor {
			scope: Some((state.generation, guild)),
			page: Page::AuditLog,
			..Default::default()
		};
		self.server_settings.audit_log.filter_member(user);
		Some(command)
	}
	pub(super) fn open_member_sidebar(&mut self, state: &mut State, guild: Id) -> Option<Command> {
		if self.guild != Some(guild) || !state.server_members_shortcut(guild) {
			return None;
		}
		self.open_server_page(state, guild, Page::Members)
	}
	pub(super) fn review_activity_members(
		&mut self,
		state: &mut State,
		guild: Id,
		filters: model::server_admin::MemberFilters,
	) -> Option<Command> {
		if !state.can_open_member_settings(guild) {
			return None;
		}
		if self.has_server_settings_changes() {
			state.status = "Save or discard server settings changes before opening member review.";
			self.toasts.push(
				design::Level::Warning,
				crate::i18n::translate("admin-member-review-save"),
			);
			return None;
		}
		if state.server_admin.saving {
			state.status = "Finish the current server action before opening member review.";
			self.toasts.push(
				design::Level::Warning,
				crate::i18n::translate("admin-member-review-pending"),
			);
			return None;
		}
		let query = model::server_admin::Query {
			filters,
			..Default::default()
		};
		let command = state.request_server_admin(
			guild,
			model::server_admin::Action::LoadMembers(query.clone()),
		)?;
		self.settings.open = false;
		self.server_settings = Editor {
			scope: Some((state.generation, guild)),
			page: Page::Members,
			admin: crate::server_admin::Admin::with_member_query(query),
			..Default::default()
		};
		Some(command)
	}
	pub fn accepts_server_emoji_drops(&self) -> bool {
		self.server_settings.is_open() && self.server_settings.page == Page::Emoji
	}
	pub fn take_server_sticker_request(&mut self) -> Option<(u64, Id, u64)> {
		let (generation, guild) = self.server_settings.scope?;
		if !self.server_settings.stickers.take_request() {
			return None;
		}
		self.server_sticker_sequence = self.server_sticker_sequence.wrapping_add(1);
		self.server_settings.stickers.request = self.server_sticker_sequence;
		Some((generation, guild, self.server_sticker_sequence))
	}
	pub fn accept_server_sticker(
		&mut self,
		ctx: &egui::Context,
		scope: (u64, Id, u64),
		result: Result<Option<crate::server_stickers::PreparedSticker>, &'static str>,
	) {
		if self.server_settings.scope == Some((scope.0, scope.1))
			&& self.server_settings.stickers.request == scope.2
		{
			self.server_settings.stickers.accept(ctx, result);
		}
	}
	pub fn take_server_sound_request(&mut self) -> Option<(u64, Id, u64)> {
		let (generation, guild) = self.server_settings.scope?;
		if !self.server_settings.sounds.take_request() {
			return None;
		}
		self.server_sticker_sequence = self.server_sticker_sequence.wrapping_add(1);
		self.server_settings.sounds.request = self.server_sticker_sequence;
		Some((generation, guild, self.server_sticker_sequence))
	}
	pub fn accept_server_sound(
		&mut self,
		scope: (u64, Id, u64),
		result: Result<Option<crate::server_sounds::PreparedSound>, &'static str>,
	) {
		if self.server_settings.scope == Some((scope.0, scope.1))
			&& self.server_settings.sounds.request == scope.2
		{
			self.server_settings.sounds.accept(result);
		}
	}
	/// The reviewed sound's scope while its dialog is open.
	fn server_sound_scope(&self) -> Option<(u64, Id, u64)> {
		let (generation, guild) = self.server_settings.scope?;
		Some((generation, guild, self.server_settings.sounds.request))
	}
	/// A selection of the reviewed sound to encode for upload.
	pub fn take_server_sound_trim(&mut self) -> Option<((u64, Id, u64), u32, u32)> {
		let scope = self.server_sound_scope()?;
		let (start, end) = self.server_settings.sounds.take_trim()?;
		Some((scope, start, end))
	}
	pub fn accept_server_sound_trim(
		&mut self,
		scope: (u64, Id, u64),
		result: Result<Vec<u8>, &'static str>,
	) {
		if self.server_sound_scope() == Some(scope) {
			self.server_settings.sounds.accept_trim(result);
		}
	}
	/// A request to play (`Some`) or stop (`None`) the reviewed selection locally.
	#[allow(clippy::type_complexity)]
	pub fn take_server_sound_preview(
		&mut self,
	) -> Option<((u64, Id, u64), Option<(u32, u32, u8)>)> {
		let scope = self.server_sound_scope()?;
		Some((scope, self.server_settings.sounds.take_preview()?))
	}
	/// A request to audition an existing guild sound locally from Server Settings.
	pub fn take_server_sound_catalog_preview(&mut self) -> Option<model::soundboard::Sound> {
		self.server_settings.sounds.take_catalog_preview()
	}
	/// The scope of the sound being chosen or reviewed. Decoded audio for any other scope,
	/// including a review that was reset without closing, can be released.
	pub fn server_sound_review(&self) -> Option<(u64, Id, u64)> {
		self.server_settings
			.sounds
			.reviewing()
			.then(|| self.server_sound_scope())
			.flatten()
	}
	/// True once after the sound review closed; its decoded audio can be released.
	pub fn take_server_sound_closed(&mut self) -> bool {
		self.server_settings.sounds.take_closed()
	}
	/// Offline preview: open the upload review with a synthetic sound.
	#[cfg(feature = "demo")]
	pub fn preview_server_sound_upload(&mut self, prepared: crate::server_sounds::PreparedSound) {
		self.server_settings.sounds.preview_upload(prepared);
	}
	pub fn queue_server_emoji_drop(&mut self, paths: Vec<std::path::PathBuf>) {
		if self.accepts_server_emoji_drops() {
			self.server_settings.admin.queue_files(paths);
		}
	}
	pub fn take_server_emoji_request(&mut self) -> Option<(u64, Id, u64, Vec<std::path::PathBuf>)> {
		let (generation, guild) = self.server_settings.scope?;
		let paths = self.server_settings.admin.take_files()?;
		self.server_emoji_sequence = self.server_emoji_sequence.wrapping_add(1);
		self.server_settings.admin.request = self.server_emoji_sequence;
		Some((generation, guild, self.server_emoji_sequence, paths))
	}
	pub fn accept_server_emojis(
		&mut self,
		ctx: &egui::Context,
		scope: (u64, Id, u64),
		result: Result<Vec<(String, String, bool, egui::ColorImage)>, &'static str>,
	) {
		if self.server_settings.scope == Some((scope.0, scope.1))
			&& self.server_settings.admin.request == scope.2
		{
			self.server_settings.admin.accept_files(ctx, result);
		}
	}
	pub fn has_server_settings_changes(&self) -> bool {
		self.server_settings.is_open() && self.server_settings.has_changes()
	}
	/// Opens the same permission-checked editor used by the server menu.
	pub fn preview_server_settings(&mut self, state: &mut State, guild: Id) -> Option<Command> {
		let request = (state.generation, guild);
		self.open_server_settings_request(state, request)
	}
	pub(super) fn open_server_settings_request(
		&mut self,
		state: &mut State,
		(generation, guild): (u64, Id),
	) -> Option<Command> {
		if generation != state.generation || self.server_settings.scope == Some((generation, guild))
		{
			return None;
		}
		let page = Page::landing(state, guild)?;
		self.open_server_page(state, guild, page)
	}
	pub(super) fn open_server_safety(&mut self, state: &mut State, guild: Id) -> Option<Command> {
		self.open_server_page(state, guild, Page::Safety)
	}
	fn open_server_page(&mut self, state: &mut State, guild: Id, page: Page) -> Option<Command> {
		if !page.allowed(state, guild) {
			return None;
		}
		let scope = Some((state.generation, guild));
		let editor = &mut self.server_settings;
		if editor.scope == scope {
			let previous = editor.page;
			if !editor.select_page(page, state) {
				return None;
			}
			if previous != page {
				state.retire_server_admin_read();
			}
		} else {
			if state.server_settings.saving || state.server_admin.saving {
				return None;
			}
			if editor
				.scope
				.is_some_and(|(generation, _)| generation == state.generation)
				&& !self.navigate_away_from_server_settings(state)
			{
				return None;
			}
			self.server_settings = Editor {
				scope,
				page,
				..Default::default()
			};
		}
		self.settings.open = false;
		if page == Page::Members {
			return self.server_settings.admin.load(state, guild, true);
		}
		if page.shares_draft()
			&& !(state.server_settings.guild == Some(guild)
				&& (state.server_settings.snapshot.is_some() || state.server_settings.pending))
		{
			state.load_server_settings(guild)
		} else {
			None
		}
	}

	pub fn server_icon_kind(&self) -> u8 {
		self.server_settings.icon_kind
	}

	pub fn take_server_icon_request(&mut self) -> Option<(u64, Id, u64)> {
		let editor = &mut self.server_settings;
		if !std::mem::take(&mut editor.icon_requested) {
			return None;
		}
		self.server_icon_sequence = self.server_icon_sequence.wrapping_add(1);
		editor.icon_request = self.server_icon_sequence;
		editor
			.scope
			.map(|(generation, guild)| (generation, guild, editor.icon_request))
	}

	pub fn accept_server_icon(
		&mut self,
		ctx: &egui::Context,
		scope: (u64, Id, u64),
		result: Result<Option<(String, egui::ColorImage)>, &'static str>,
	) {
		let editor = &mut self.server_settings;
		if editor.scope != Some((scope.0, scope.1))
			|| editor.icon_request != scope.2
			|| !editor.icon_pending
		{
			return;
		}
		editor.icon_pending = false;
		match result {
			Ok(Some((data, image)))
				if model::valid_avatar_uri(&data)
					&& !image.size.contains(&0)
					&& image.size[0] <= 512
					&& image.size[1] <= 512 =>
			{
				match editor.icon_kind {
					1 => {
						editor.banner = Patch::Value(data);
						editor.banner_preview = Some(ctx.load_texture(
							"server-banner-draft",
							image,
							egui::TextureOptions::LINEAR,
						));
					}
					2 => {
						editor.splash = Patch::Value(data);
						editor.splash_preview = Some(ctx.load_texture(
							"server-splash-draft",
							image,
							egui::TextureOptions::LINEAR,
						));
					}
					_ => {
						editor.icon = Patch::Value(data);
						editor.icon_preview = Some(ctx.load_texture(
							"server-icon-draft",
							image,
							egui::TextureOptions::LINEAR,
						));
					}
				}
				editor.icon_error = None;
			}
			Ok(Some(_)) => editor.icon_error = Some("server-settings-icon-too-large"),
			Ok(None) => {}
			Err(error) => editor.icon_error = Some(error),
		}
	}
}

impl Editor {
	pub(super) fn available(state: &State, guild: Id) -> bool {
		Page::landing(state, guild).is_some()
	}
	pub fn guild(&self) -> Option<Id> {
		self.scope.map(|(_, guild)| guild)
	}
	fn shared_changes(&self) -> bool {
		self.dirty() || self.refresh_conflict || self.submitted || self.icon_pending
	}
	fn has_changes(&self) -> bool {
		self.shared_changes()
			|| self.access.has_changes()
			|| self.community.has_changes()
			|| self.automod.has_changes()
			|| self.moderation.has_changes()
			|| self.integrations.has_changes()
			|| self.roles.has_changes()
			|| self.stickers.has_changes()
			|| self.sounds.has_changes()
			|| self.invites.busy()
			|| self.admin.has_changes()
	}
	pub(super) fn write_pending(&self, state: &State) -> bool {
		state.server_admin.saving || state.server_settings.saving || self.invites.busy()
	}
	fn close(&mut self, state: &mut State) {
		*self = Self::default();
		state.close_server_settings();
		state.close_server_admin();
	}
	pub fn navigate_away(&mut self, state: &mut State) -> bool {
		if !self.is_open() {
			return true;
		}
		if self.has_changes() || self.write_pending(state) {
			self.admin.navigation_error();
			return false;
		}
		self.close(state);
		true
	}
	pub fn is_open(&self) -> bool {
		self.scope.is_some()
	}
	fn dirty(&self) -> bool {
		self.draft != self.baseline
			|| !matches!(self.icon, Patch::Absent)
			|| !matches!(self.banner, Patch::Absent)
			|| !matches!(self.splash, Patch::Absent)
	}
	fn reset(&mut self) {
		self.draft.clone_from(&self.baseline);
		self.icon = Patch::Absent;
		self.icon_preview = None;
		self.banner = Patch::Absent;
		self.banner_preview = None;
		self.splash = Patch::Absent;
		self.splash_preview = None;
		self.icon_error = None;
		self.form_error = None;
		self.icon_requested = false;
		self.icon_pending = false;
		self.refresh_conflict = false;
	}
	fn accept_latest(&mut self, state: &State, reapply: bool) {
		let Some(snapshot) = state
			.server_settings
			.snapshot
			.as_ref()
			.filter(|snapshot| self.guild() == Some(snapshot.guild))
		else {
			return;
		};
		let changes = reapply
			.then(|| {
				self.baseline
					.as_ref()
					.zip(self.draft.as_ref())
					.map(|(before, draft)| Edit::between(before, draft))
			})
			.flatten();
		self.baseline = Some(snapshot.clone());
		self.revision = state.server_settings.revision;
		let icon = if reapply {
			self.icon.clone()
		} else {
			Patch::Absent
		};
		let banner = if reapply {
			self.banner.clone()
		} else {
			Patch::Absent
		};
		let splash = if reapply {
			self.splash.clone()
		} else {
			Patch::Absent
		};
		let preview = reapply.then(|| self.icon_preview.take()).flatten();
		let banner_preview = reapply.then(|| self.banner_preview.take()).flatten();
		let splash_preview = reapply.then(|| self.splash_preview.take()).flatten();
		self.reset();
		self.icon_preview = preview;
		self.banner_preview = banner_preview;
		self.splash_preview = splash_preview;
		if let Some(changes) = changes {
			changes.apply(self.draft.as_mut().unwrap());
		}
		self.icon = icon;
		self.banner = banner;
		self.splash = splash;
	}
	pub fn show(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		avatars: &mut Avatars,
		profile: &mut crate::profiles::ProfileSession,
		commands: &mut Vec<Command>,
	) {
		let Some((generation, guild)) = self.scope else {
			return;
		};
		if generation != state.generation {
			*self = Self::default();
			return;
		}
		if !self.page.allowed(state, guild)
			|| (self.page == Page::Events && !Self::available(state, guild))
		{
			let Some(landing) = Page::landing(state, guild) else {
				self.close(state);
				return;
			};
			*self = Self {
				scope: Some((generation, guild)),
				page: landing,
				..Default::default()
			};
			state.close_server_admin();
		}
		let manages_guild = state.can_manage_guild(guild);
		if !manages_guild {
			// A cached snapshot or a late completion must not restore a revoked draft.
			self.baseline = None;
			self.reset();
			self.submitted = false;
			if state.server_settings.guild == Some(guild) {
				state.close_server_settings();
			}
		}
		if let Some(page) = match self.page {
			Page::Applications => Some(crate::server_access::Page::Applications),
			Page::Access => Some(crate::server_access::Page::Access),
			Page::Safety => Some(crate::server_access::Page::Safety),
			_ => None,
		} && let Some(command) = self.access.load(state, guild, page)
		{
			commands.push(command);
		}
		self.invites.sync(state, guild);
		if self.page == Page::AuditLog
			&& let Some(command) = self.audit_log.load(state, guild)
		{
			commands.push(command);
		}
		self.integrations.sync(state, guild);
		if self.page == Page::Integrations
			&& let Some(command) = self.integrations.load(state, guild)
		{
			commands.push(command);
		}
		if self.page == Page::Invites
			&& let Some(command) = self.invites.load(state, guild)
		{
			commands.push(command);
		}
		if self.page == Page::VanityUrl
			&& state.guild_has_feature(guild, model::GUILD_FEATURE_VANITY_URL)
			&& let Some(command) = self.extras.load_vanity(state, guild)
		{
			commands.push(command);
		}
		if self.page == Page::Widget
			&& let Some(command) = self.extras.load_widget(state, guild)
		{
			commands.push(command);
		}
		if self.page == Page::Templates
			&& let Some(command) = self.extras.load_templates(state, guild)
		{
			commands.push(command);
		}
		if matches!(self.page, Page::Bans | Page::Moderation)
			&& let Some(command) = self.moderation.load_bans(state, guild)
		{
			commands.push(command);
		}
		if self.page == Page::Roles
			&& let Some(command) = self.roles.load(state, guild)
		{
			commands.push(command);
		}
		if matches!(self.page, Page::Emoji | Page::Members)
			&& let Some(command) = self.admin.load(state, guild, self.page == Page::Members)
		{
			commands.push(command);
		}
		if self.page == Page::Stickers
			&& let Some(command) = self.stickers.load(state, guild)
		{
			commands.push(command);
		}
		if self.page == Page::Soundboard
			&& let Some(command) = self.sounds.load(state, guild)
		{
			commands.push(command);
		}
		if manages_guild && state.server_settings.guild == Some(guild) {
			if self.submitted && !state.server_settings.pending {
				self.submitted = false;
				if state.server_settings.error.is_none() {
					self.baseline.clone_from(&state.server_settings.snapshot);
					self.reset();
				}
			}
			if (self.draft.is_none() || self.revision != state.server_settings.revision)
				&& let Some(snapshot) = &state.server_settings.snapshot
			{
				let changes = self
					.baseline
					.as_ref()
					.zip(self.draft.as_ref())
					.map(|(before, draft)| Edit::between(before, draft));
				let conflict = self.baseline.as_ref().zip(self.draft.as_ref()).is_some_and(
					|(before, draft)| {
						settings_conflict(
							before,
							draft,
							snapshot,
							&self.icon,
							&self.banner,
							&self.splash,
						)
					},
				);
				if conflict || self.refresh_conflict {
					self.refresh_conflict = true;
				} else {
					let mut draft = snapshot.clone();
					if let Some(changes) = changes {
						changes.apply(&mut draft);
					}
					self.draft = Some(draft);
					self.baseline = Some(snapshot.clone());
				}
				self.revision = state.server_settings.revision;
			}
		}
		let child_overlay = self.discard
			|| self.delete
			|| (self.page == Page::AutoMod && self.automod.overlay_open())
			|| (matches!(
				self.page,
				Page::Onboarding | Page::ChannelsRoles | Page::Screening | Page::Guide
			) && self.community.overlay_open())
			|| self.invites.overlay_open()
			|| self.integrations.overlay_open()
			|| self.access.overlay_open()
			|| (self.page == Page::Roles && self.roles.overlay_open())
			|| (matches!(self.page, Page::Members | Page::Emoji) && self.admin.overlay_open())
			|| (matches!(self.page, Page::Moderation | Page::Bans)
				&& self.moderation.overlay_open())
			|| (self.page == Page::Soundboard && self.sounds.overlay_open())
			|| (self.page == Page::Stickers && self.stickers.overlay_open())
			|| profile.open_user().is_some();
		let settings_bar = manages_guild
			&& (self.dirty() || self.refresh_conflict || state.server_settings.saving);
		let roles_bar = self.page == Page::Roles && self.roles.has_changes();
		let mut compact_navigation = false;
		let close = dialog::SettingsShell::new("server-settings")
			.save_bar(settings_bar || roles_bar || self.discard)
			.allow_escape(!child_overlay)
			.show(ctx, |ui, region| match region {
				dialog::ShellRegion::Navigation { compact } => {
					compact_navigation = compact;
					self.navigation(ui, state, guild, compact, avatars, commands);
				}
				dialog::ShellRegion::Body
					if compact_navigation && !self.navigation_search.trim().is_empty() => {}
				dialog::ShellRegion::SaveBar => {
					if self.discard {
						let busy = self.write_pending(state);
						dialog::save_bar_frame(ctx).show(ui, |ui| {
							if busy {
								design::notice(
									ui,
									design::Level::Info,
									"server-settings-discard-busy",
								);
								ui.add_space(6.0);
							}
							if let Some(confirmed) = inline_confirm_gated(
								ui,
								!busy,
								"server-settings-discard-message",
								"channel-menu-discard-confirm",
								"channel-menu-discard-keep",
								true,
							) {
								if confirmed {
									ctx.data_mut(|data| {
										data.insert_temp(
											egui::Id::unique(("server-settings-discard", guild)),
											true,
										);
									});
								} else {
									self.discard = false;
								}
							}
						});
					} else if roles_bar && self.page == Page::Roles {
						dialog::save_bar_frame(ctx)
							.show(ui, |ui| self.roles.save_bar(ui, state, guild, commands));
					} else if settings_bar {
						dialog::save_bar_frame(ctx)
							.show(ui, |ui| self.save_bar(ui, state, commands));
					} else if roles_bar {
						dialog::save_bar_frame(ctx)
							.show(ui, |ui| self.roles.save_bar(ui, state, guild, commands));
					}
				}
				// Pages that virtualize their own list own the only vertical scrollbar;
				// wrapping them again would nest two scroll areas over one list.
				dialog::ShellRegion::Body if self.scrolling_page() => {
					let lane = ui.scope_id();
					dialog::settings_signal(
						ui,
						lane,
						egui::Id::unique(("server-settings-content", self.page as u8)),
					);
					dialog::fixed_width(ui, |ui| {
						self.page_body(ui, state, guild, avatars, profile, commands);
					});
				}
				dialog::ShellRegion::Body => {
					dialog::settings_page(ui, ("server-settings-content", self.page as u8), |ui| {
						self.page_body(ui, state, guild, avatars, profile, commands);
					});
				}
			});
		if self.page == Page::Roles {
			self.roles.overlays(ctx, state);
		}
		if let Some(page) = match self.page {
			Page::Applications => Some(crate::server_access::Page::Applications),
			Page::Safety => Some(crate::server_access::Page::Safety),
			Page::Access => Some(crate::server_access::Page::Access),
			_ => None,
		} {
			self.access.overlays(ctx, state, guild, page, commands);
		}
		if self.page == Page::Invites {
			self.invites.overlays(ctx, state, guild, avatars, commands);
		}
		if self.page == Page::Integrations {
			self.integrations.overlays(ctx, state, guild, commands);
		}
		if !child_overlay && close {
			if self.has_changes() || self.write_pending(state) {
				self.discard = true;
			} else {
				self.close(state);
			}
		}
		let confirmed_discard = ctx
			.data_mut(|data| {
				data.remove_temp::<bool>(egui::Id::unique(("server-settings-discard", guild)))
			})
			.unwrap_or(false);
		if confirmed_discard {
			self.close(state);
		}
		if self.delete {
			self.delete_dialog(ctx, state, guild, commands);
		}
	}

	/// Grouped destinations remain keyboard reachable in the compact picker and sidebar.
	fn navigation(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		compact: bool,
		avatars: &mut Avatars,
		commands: &mut Vec<Command>,
	) {
		if !compact {
			self.navigation_header(ui, state, guild, avatars);
			ui.add_space(12.0);
		}
		let search_id = egui::Id::unique(("server-settings-search", guild));
		let has_ime_event = ui.input(|input| {
			input
				.events
				.iter()
				.any(|event| matches!(event, egui::Event::Ime(_)))
		});
		ui.input(|input| {
			for event in &input.events {
				match event {
					egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
						self.navigation_ime = !text.is_empty()
					}
					egui::Event::Ime(egui::ImeEvent::Commit(_)) => self.navigation_ime = false,
					_ => {}
				}
			}
		});
		let composing = self.navigation_ime || has_ime_event;
		let (down, up, enter, escape) =
			if ui.memory(|memory| memory.has_focus(search_id)) && !composing {
				ui.input_mut(|input| {
					(
						input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
						input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
						input.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
						!self.navigation_search.is_empty()
							&& input.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
					)
				})
			} else {
				(false, false, false, false)
			};
		// egui schedules directional focus before these keys are consumed, including
		// the first focused frame before TextEdit installs its focus filter.
		if down || up {
			ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
		}
		if escape {
			self.navigation_search.clear();
			self.navigation_cursor = 0;
		}
		let search = design::search_input_with_id(
			ui,
			search_id,
			&mut self.navigation_search,
			"server-settings-search",
		);
		if search.changed() {
			self.navigation_cursor = 0;
		}
		let results = destinations(state, guild, &self.navigation_search);
		self.navigation_cursor = self.navigation_cursor.min(results.len().saturating_sub(1));
		let mut chosen = None;
		if !results.is_empty() {
			if down {
				self.navigation_cursor = (self.navigation_cursor + 1) % results.len();
			}
			if up {
				self.navigation_cursor =
					(self.navigation_cursor + results.len() - 1) % results.len();
			}
			if enter {
				chosen = results.get(self.navigation_cursor).copied();
			}
		}

		let searching = !self.navigation_search.trim().is_empty();
		let can_delete = !searching && state.can_delete_server(guild);
		let mut delete_clicked = false;
		if compact && searching {
			let height = (ui.ctx().content_rect().height() * 0.23).clamp(64.0, 132.0);
			egui::ScrollArea::vertical()
				.id_salt(("server-settings-search-results", state.generation, guild))
				.max_height(height)
				.show(ui, |ui| {
					self.destination_rows(
						ui,
						state,
						guild,
						&results,
						search.has_focus(),
						down || up || search.changed(),
						&mut chosen,
					);
				});
		} else if compact {
			egui::ComboBox::from_id_salt(("server-settings-page-picker", guild))
				.width(ui.available_width())
				.selected_text(crate::i18n::translate_if_key(self.page.label()))
				.show_ui(ui, |ui| {
					self.destination_rows(
						ui,
						state,
						guild,
						&results,
						search.has_focus(),
						false,
						&mut chosen,
					);
					if can_delete {
						ui.separator();
						delete_clicked = dialog::danger_nav_item(
							ui,
							"server-settings-delete-server-button-delete-server",
						)
						.clicked();
						if delete_clicked {
							ui.close();
						}
					}
				});
		} else if self.page == Page::Roles
			&& self.roles.editing()
			&& !self.show_all_pages
			&& self.navigation_search.trim().is_empty()
		{
			if design::button(ui, "server-settings-all-pages", design::ButtonKind::Outline)
				.clicked()
			{
				self.show_all_pages = true;
			}
			self.roles.navigation(ui, state, guild, commands);
		} else {
			self.destination_rows(
				ui,
				state,
				guild,
				&results,
				search.has_focus(),
				down || up || search.changed(),
				&mut chosen,
			);
		}
		if let Some(target) = chosen
			&& self.open_destination(target, state, commands)
		{
			self.navigation_search.clear();
			self.navigation_cursor = 0;
			search.surrender_focus();
			ui.ctx().request_repaint();
		}
		if let Some(error) = self.navigation_error {
			dialog::notice(ui, dialog::Level::Warning, error);
			if compact
				&& !self.navigation_search.trim().is_empty()
				&& design::text_action(ui, "server-settings-back-to-current-form").clicked()
			{
				self.navigation_search.clear();
				self.navigation_cursor = 0;
				self.navigation_error = None;
				search.surrender_focus();
			}
		}
		if !compact && can_delete {
			ui.add_space(10.0);
			ui.separator();
			delete_clicked =
				dialog::danger_nav_item(ui, "server-settings-delete-server-button-delete-server")
					.clicked();
		}
		if delete_clicked {
			state.clear_server_action_result(guild);
			self.delete = true;
			self.delete_name.clear();
		}
	}
	fn open_destination(
		&mut self,
		target: Destination,
		state: &mut State,
		commands: &mut Vec<Command>,
	) -> bool {
		let Some((generation, guild)) = self.scope else {
			return false;
		};
		if generation != state.generation
			|| !target.allowed(state, guild)
			|| !self.can_select_page(target.page, state)
		{
			return false;
		}
		if target.page == Page::Integrations {
			let tab = match target.detail {
				Some(Detail::Integrations(tab)) => tab,
				_ => ServerTab::Overview,
			};
			if !self.integrations.open_server_tab(state, guild, tab) {
				self.navigation_error = Some("server-settings-save-before-navigation");
				return false;
			}
		}
		let changed = self.page != target.page;
		self.set_page(target.page);
		self.field_anchor = match target.detail {
			Some(Detail::Field(anchor)) => Some(anchor),
			_ => None,
		};
		if changed {
			state.retire_server_admin_read();
			if self.page == Page::Integrations {
				commands.extend(self.integrations.load(state, guild));
			} else if self.page.shares_draft()
				&& self.draft.is_none()
				&& !state.server_settings.pending
				&& state.server_settings.error.is_none()
				&& !(state.server_settings.guild == Some(guild)
					&& state.server_settings.snapshot.is_some())
			{
				commands.extend(state.load_server_settings(guild));
			}
		}
		true
	}
	#[allow(clippy::too_many_arguments)]
	fn destination_rows(
		&self,
		ui: &mut egui::Ui,
		state: &State,
		guild: Id,
		results: &[Destination],
		search_focused: bool,
		track_cursor: bool,
		chosen: &mut Option<Destination>,
	) {
		if results.is_empty() {
			ui.weak(crate::i18n::translate("server-settings-no-results"));
			return;
		}
		let colors = design::palette(ui);
		let mut section = None;
		for (index, target) in results.iter().enumerate() {
			if section != Some(target.page.section()) {
				section = Some(target.page.section());
				ui.add_space(10.0);
				ui.label(
					design::semibold(
						ui,
						sentence_case(&crate::i18n::translate_if_key(
							target.page.section().label(),
						)),
						design::FONT_CAPTION,
					)
					.color(colors.muted),
				);
			}
			let selected = if search_focused && !self.navigation_search.trim().is_empty() {
				index == self.navigation_cursor
			} else {
				target.page == self.page && target.detail.is_none()
			};
			let label = target.page.activity_label(state, guild, target.label);
			let response =
				crate::settings::nav_item(ui, label.as_deref().unwrap_or(target.label), selected);
			if selected && search_focused && track_cursor {
				response.scroll_to_me(None);
			}
			if response.clicked() {
				*chosen = Some(*target);
			}
		}
	}
	fn page_has_draft(&self) -> bool {
		match self.page {
			Page::Applications | Page::Access => self.access.has_changes(),
			Page::Safety => self.access.has_changes(),
			Page::Bans => self.moderation.has_changes(),
			Page::Onboarding | Page::ChannelsRoles | Page::Screening | Page::Guide => {
				self.community.has_changes()
			}
			Page::AutoMod => self.automod.has_changes(),
			Page::Moderation => self.moderation.has_changes(),
			Page::Members | Page::Emoji => self.admin.has_changes(),
			Page::Stickers => self.stickers.has_changes(),
			Page::Soundboard => self.sounds.has_changes(),
			Page::Roles => self.roles.has_changes(),
			Page::Integrations => {
				self.integrations.has_changes() || self.integrations.overlay_open()
			}
			Page::Invites => self.invites.busy() || self.invites.overlay_open(),
			_ => false,
		}
	}
	fn select_page(&mut self, page: Page, state: &State) -> bool {
		if !self.can_select_page(page, state) {
			return false;
		}
		self.set_page(page);
		true
	}
	fn can_select_page(&mut self, page: Page, state: &State) -> bool {
		if self.scope.is_none_or(|(generation, guild)| {
			generation != state.generation || !page.allowed(state, guild)
		}) {
			return false;
		}
		if page == self.page {
			return true;
		}
		if self.page_has_draft()
			|| self.write_pending(state)
			|| (!page.shares_draft() && self.shared_changes())
			|| self.discard
			|| self.delete
		{
			self.navigation_error = Some("server-settings-save-before-navigation");
			return false;
		}
		true
	}
	fn set_page(&mut self, page: Page) {
		if self.page != page {
			self.page = page;
			self.show_all_pages = false;
			self.field_anchor = None;
		}
		self.navigation_error = None;
	}

	/// The server's icon, name and member count above the page list.
	fn navigation_header(
		&self,
		ui: &mut egui::Ui,
		state: &State,
		guild: Id,
		avatars: &mut Avatars,
	) {
		let colors = design::palette(ui);
		let Some(known) = state.guild(guild) else {
			return;
		};
		let mut shown = known.clone();
		if let Some(draft) = &self.draft {
			shown.name.clone_from(&draft.name);
		}
		ui.horizontal(|ui| {
			ui.spacing_mut().item_spacing.x = 10.0;
			if let Some(texture) = &self.icon_preview {
				let (rect, _) =
					ui.allocate_exact_size(egui::Vec2::splat(40.0), egui::Sense::hover());
				egui::Image::from_texture(texture)
					.corner_radius(12)
					.paint_at(ui, rect);
			} else {
				if matches!(self.icon, Patch::Null) {
					shown.icon = None;
				}
				let (rect, _) =
					ui.allocate_exact_size(egui::Vec2::splat(40.0), egui::Sense::hover());
				avatars.paint_guild(ui, &shown, rect, state.demo, 12);
			}
			ui.vertical(|ui| {
				ui.spacing_mut().item_spacing.y = 0.0;
				ui.add(
					egui::Label::new(
						design::semibold(ui, &shown.name, 15.0).color(colors.text_strong),
					)
					.truncate(),
				);
				let members = self.draft.as_ref().and_then(|draft| draft.member_count);
				let subtitle = members.map_or_else(
					|| crate::i18n::translate("server-settings-nav-title"),
					|count| {
						format!(
							"{count} {}",
							crate::i18n::translate("server-settings-preview-members")
						)
					},
				);
				ui.add(
					egui::Label::new(egui::RichText::new(subtitle).size(12.0).color(colors.muted))
						.truncate(),
				);
			});
		});
	}

	fn delete_dialog(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		guild: Id,
		commands: &mut Vec<Command>,
	) {
		let Some(name) = state.guild(guild).map(|guild| guild.name.clone()) else {
			self.delete = false;
			return;
		};
		if !state.can_delete_server(guild) {
			self.delete = false;
			return;
		}
		let pending = state.server_action_pending();
		let reason = state.delete_server_reason(guild);
		let mut delete = false;
		let mut close = false;
		let response = dialog::Dialog::new(
			"delete-server",
			format!(
				"{} '{name}'",
				crate::i18n::translate("server-settings-delete-dialog-delete")
			),
		)
		.subtitle(format!(
			"{} {name}? {}",
			crate::i18n::translate("server-settings-delete-dialog-are-you-sure-you-want-to-delete"),
			crate::i18n::translate("server-settings-delete-dialog-this-action-cannot-be-undone")
		))
		.danger()
		.width(520.0)
		.show(ctx, |d| {
			d.content(|ui| {
				let label = dialog::label(ui, "server-settings-delete-dialog-enter-server-name");
				dialog::input(
					ui,
					egui::TextEdit::singleline(&mut self.delete_name)
						.align(egui::Align2::LEFT_CENTER)
						.char_limit(100)
						.desired_width(f32::INFINITY),
				)
				.labelled_by(label.id);
				if let Some(reason) = reason {
					dialog::notice(ui, dialog::Level::Warning, reason);
				} else if let Some(status) = state.server_action_status(guild) {
					dialog::notice(ui, dialog::Level::Error, status);
				}
				if state.demo {
					dialog::hint(
						ui,
						"server-settings-delete-dialog-offline-preview-no-server-changes",
					);
				}
			});
			d.footer(|ui| {
				ui.add_enabled_ui(
					!pending && reason.is_none() && self.delete_name == name,
					|ui| {
						delete = dialog::action(
							ui,
							if pending {
								"server-settings-delete-dialog-deleting"
							} else {
								"server-settings-delete-dialog-delete-server"
							},
							dialog::Action::Danger,
						)
						.clicked();
					},
				);
				close |= dialog::action(
					ui,
					"server-settings-delete-dialog-cancel",
					dialog::Action::Neutral,
				)
				.clicked();
			});
		});
		if delete && let Some(command) = state.delete_server(guild) {
			commands.push(command);
		}
		if (close || response.close) && !pending {
			self.delete = false;
			self.delete_name.clear();
		}
	}

	/// Pages whose own virtualized list scrolls; they must not sit inside a second scroll area.
	fn scrolling_page(&self) -> bool {
		match self.page {
			Page::AuditLog | Page::Invites => true,
			Page::Integrations => self.integrations.scrolls_itself(),
			_ => false,
		}
	}

	/// One page of settings content, with no scroll chrome of its own.
	fn page_body(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		guild: Id,
		avatars: &mut Avatars,
		profile: &mut crate::profiles::ProfileSession,
		commands: &mut Vec<Command>,
	) {
		match self.page {
			Page::Applications | Page::Access => {
				self.access.show_back_to_members =
					self.page == Page::Applications && Page::Members.allowed(state, guild);
				self.access.back_to_members_clicked = false;
				self.access.show(
					ui,
					state,
					guild,
					if self.page == Page::Applications {
						crate::server_access::Page::Applications
					} else {
						crate::server_access::Page::Access
					},
					commands,
				);
				if self.page == Page::Applications
					&& std::mem::take(&mut self.access.back_to_members_clicked)
					&& self.select_page(Page::Members, state)
				{
					state.retire_server_admin_read();
					commands.extend(self.admin.load(state, guild, true));
					return;
				}
				if self.page == Page::Access
					&& std::mem::take(&mut self.access.open_safety_requirements)
					&& !self.shared_changes()
					&& !self.write_pending(state)
					&& !self.access.overlay_open()
				{
					self.access_safety_detour = true;
					self.set_page(Page::Safety);
					self.navigation_search.clear();
					if self.draft.is_none()
						&& let Some(command) = state.load_server_settings(guild)
					{
						commands.push(command);
					}
				}
				if self.page == Page::Applications
					&& let Some(channel) = self.access.opened_channel.take()
				{
					// Use the existing settings exit guard before selecting the interview DM.
					self.admin.message = Some(channel);
				}
				return;
			}
			Page::Bans => {
				self.moderation
					.show_bans(ui, state, guild, avatars, commands);
				return;
			}
			Page::Events => {
				design::page_header(
					ui,
					"server-settings-page-events",
					Some("server-settings-events-help"),
					|_| {},
				);
				if design::button(
					ui,
					"server-settings-open-events",
					design::ButtonKind::Primary,
				)
				.clicked()
				{
					if self.dirty()
						|| self.page_has_draft()
						|| state.server_admin.saving
						|| state.server_settings.saving
					{
						self.navigation_error = Some("server-settings-save-before-navigation");
					} else {
						self.events_requested = Some(guild);
					}
				}
				return;
			}
			Page::Onboarding | Page::ChannelsRoles | Page::Screening | Page::Guide => {
				self.community.show(
					ui,
					state,
					guild,
					(
						match self.page {
							Page::Screening => model::community_admin::Section::Screening,
							Page::Guide => model::community_admin::Section::Guide,
							_ => model::community_admin::Section::Onboarding,
						},
						self.page == Page::ChannelsRoles,
					),
					avatars,
					commands,
				);
				return;
			}
			Page::AutoMod => {
				self.automod.show(ui, state, guild, commands);
				return;
			}
			Page::Moderation => {
				self.moderation.show(ui, state, guild, avatars, commands);
				if Page::Members.allowed(state, guild) {
					ui.add_space(16.0);
					let clicked = design::card(ui, |ui| {
						design::button(
							ui,
							"moderation-search-server-members",
							design::ButtonKind::Outline,
						)
						.clicked()
					});
					if clicked && self.select_page(Page::Members, state) {
						state.retire_server_admin_read();
						commands.extend(self.admin.load(state, guild, true));
					}
				}
				return;
			}
			Page::AuditLog => {
				self.audit_log.show(ui, state, guild, avatars, commands);
				if let Some(target) = self.audit_log.target.take() {
					match target {
						crate::server_audit_log::Target::User(id) => {
							if let Some(user) = state
								.server_admin
								.audit_log
								.as_ref()
								.and_then(|page| page.users.iter().find(|user| user.id == id))
							{
								profile.command_open(user.clone());
							}
						}
						crate::server_audit_log::Target::Channel(id) if state.can_view(id) => {
							self.admin.message = Some(id)
						}
						crate::server_audit_log::Target::Role(id)
							if self.select_page(Page::Roles, state) =>
						{
							state.retire_server_admin_read();
							self.roles.select(Some(id), guild);
							if let Some(command) = self.roles.load(state, guild) {
								commands.push(command);
							}
						}
						_ => {}
					}
				}
				return;
			}
			Page::Integrations => {
				self.integrations.show(ui, state, guild, avatars, commands);
				return;
			}
			Page::Invites => {
				self.invites.show(ui, state, guild, avatars, commands);
				return;
			}
			Page::Roles => {
				self.roles.show(ui, state, guild, avatars, commands);
				return;
			}
			Page::Stickers => {
				self.stickers.show(ui, state, guild, avatars, commands);
				return;
			}
			Page::Soundboard => {
				self.sounds.show(ui, state, guild, avatars, commands);
				return;
			}
			Page::Emoji | Page::Members => {
				self.admin.show(
					ui,
					state,
					guild,
					self.page == Page::Members,
					avatars,
					profile,
					commands,
				);
				return;
			}
			Page::VanityUrl => {
				self.extras.show_vanity(ui, state, guild, commands);
				return;
			}
			Page::Widget => {
				self.extras.show_widget(ui, state, guild, commands);
				return;
			}
			Page::Templates => {
				self.extras.show_templates(ui, state, guild, commands);
				return;
			}
			Page::Profile | Page::Engagement | Page::Safety => {}
		}
		if self.page == Page::Safety {
			let available = !state.server_admin.pending && (state.demo || state.gateway_connected);
			design::page_header(
				ui,
				"server-settings-page-safety",
				Some("server-settings-safety-subtitle"),
				|ui| {
					if design::button_enabled(
						ui,
						available,
						"server-access-reload",
						design::ButtonKind::Outline,
					)
					.clicked()
					{
						if let Some(command) = state.request_server_admin(
							guild,
							model::server_admin::Action::Access(
								model::server_access::Action::Settings,
							),
						) {
							commands.push(command);
						}
						if (self.draft.is_none() || state.server_settings.needs_refresh)
							&& !state.server_settings.pending
							&& let Some(command) = state.load_server_settings(guild)
						{
							commands.push(command);
						}
					}
				},
			);
		}
		if let Some(error) = state.server_settings.error {
			dialog::notice(ui, dialog::Level::Error, error);
			if !state.server_settings.pending
				&& design::button(
					ui,
					"server-settings-page-body-reload-server-settings",
					design::ButtonKind::Outline,
				)
				.clicked() && let Some(command) = state.load_server_settings(guild)
			{
				commands.push(command);
			}
		}
		if self.draft.is_none() {
			if state.server_settings.pending {
				ui.horizontal(|ui| {
					ui.add(crate::design::Busy::new());
					ui.label(crate::i18n::translate(
						"server-settings-page-body-loading-server-settings",
					));
				});
			} else if !state.gateway_connected && !state.demo {
				ui.weak(crate::i18n::translate(
					"server-settings-page-body-reconnect-to-load-server-settings",
				));
			} else if design::button(
				ui,
				"server-settings-page-body-load-server-settings",
				design::ButtonKind::Primary,
			)
			.clicked() && let Some(command) = state.load_server_settings(guild)
			{
				commands.push(command);
			}
			return;
		}
		if self.page == Page::Safety {
			if self.access_safety_detour {
				design::hint(ui, "access-prerequisites-draft-kept");
				if ui
					.add_enabled_ui(
						!self.shared_changes()
							&& !self.write_pending(state)
							&& !self.access.overlay_open(),
						|ui| design::text_action(ui, "access-prerequisites-back"),
					)
					.inner
					.clicked()
				{
					self.access_safety_detour = false;
					self.set_page(Page::Access);
					commands.extend(state.request_server_admin(
						guild,
						model::server_admin::Action::Access(model::server_access::Action::Settings),
					));
					return;
				}
			}
			self.access.show(
				ui,
				state,
				guild,
				crate::server_access::Page::Safety,
				commands,
			);
			ui.add_space(24.0);
		}
		ui.add_enabled_ui(!state.server_settings.pending, |ui| {
			if self.page == Page::Profile {
				self.profile(ui, state, avatars);
			} else if let Some(draft) = &mut self.draft {
				if self.page == Page::Safety {
					safety(ui, state, draft, &mut self.field_anchor);
				} else {
					engagement(ui, state, draft, &mut self.field_anchor);
				}
			}
		});
	}

	fn save_bar(&mut self, ui: &mut egui::Ui, state: &mut State, commands: &mut Vec<Command>) {
		let available = !state.server_settings.pending && !self.icon_pending;
		let (save, reset) = design::save_bar(
			ui,
			state
				.server_settings
				.saving
				.then_some("server-settings-save-bar-saving-changes"),
			available
				&& !state.server_admin.saving
				&& self.scope.is_some_and(|(generation, guild)| {
					generation == state.generation
						&& state.server_settings.guild == Some(guild)
						&& state.can_manage_guild(guild)
				}) && !self.refresh_conflict
				&& !state.server_settings.needs_refresh
				&& (state.demo || state.gateway_connected),
			available,
		);
		if reset {
			if self.refresh_conflict {
				self.accept_latest(state, false);
			} else {
				self.reset();
			}
		}
		if save && let (Some(baseline), Some(draft)) = (&self.baseline, &self.draft) {
			let mut edit = Edit::between(baseline, draft);
			if let Some(traits) = &mut edit.traits {
				traits.retain(|entry| !entry.label.is_empty());
			}
			edit.icon = self.icon.clone();
			edit.banner = self.banner.clone();
			edit.splash = self.splash.clone();
			if !edit.valid() {
				self.form_error = Some("server-settings-form-error-invalid");
				return;
			}
			if let Some(command) = state.save_server_settings(edit) {
				commands.push(command);
				self.submitted = true;
				self.form_error = None;
			} else {
				self.form_error = Some("server-settings-form-error-save-failed");
			}
		}
		if self.refresh_conflict {
			dialog::notice(ui, dialog::Level::Warning, "server-settings-conflict");
			ui.add_enabled_ui(available, |ui| {
				ui.horizontal_wrapped(|ui| {
					if design::button(
						ui,
						"server-settings-conflict-reload",
						design::ButtonKind::Outline,
					)
					.clicked()
					{
						self.accept_latest(state, false);
					}
					if design::button(
						ui,
						"server-settings-conflict-reapply",
						design::ButtonKind::Primary,
					)
					.clicked()
					{
						self.accept_latest(state, true);
					}
				});
			});
		}
		if state.server_settings.needs_refresh {
			ui.add_space(8.0);
			dialog::notice(
				ui,
				dialog::Level::Warning,
				"server-settings-save-bar-reload-the-server-settings-before-saving-again-your-edits-will",
			);
		}
		if !state.demo && !state.gateway_connected {
			ui.add_space(8.0);
			dialog::notice(
				ui,
				dialog::Level::Warning,
				"server-settings-save-bar-reconnect-to-save-changes",
			);
		}
		if let Some(error) = self.form_error {
			ui.add_space(8.0);
			dialog::notice(ui, dialog::Level::Error, error);
		}
	}

	fn profile(&mut self, ui: &mut egui::Ui, state: &State, avatars: &mut Avatars) {
		design::page_header(
			ui,
			"server-settings-profile-form-server-profile",
			Some(
				"server-settings-profile-form-customize-how-your-server-appears-in-invite-links-and-if",
			),
			|_| {},
		);
		let width = ui.available_width();
		if width >= 700.0 {
			let preview_width = if width >= 820.0 { 300.0 } else { 260.0 };
			let form_width = width - preview_width - 32.0;
			ui.horizontal_top(|ui| {
				ui.spacing_mut().item_spacing.x = 32.0;
				ui.allocate_ui_with_layout(
					egui::vec2(form_width, 0.0),
					egui::Layout::top_down(egui::Align::Min),
					|ui| {
						ui.set_width(form_width);
						self.profile_form(ui, state, avatars);
					},
				);
				ui.vertical(|ui| {
					ui.set_width(preview_width);
					ui.add_space(4.0);
					self.preview(ui, state, avatars);
				});
			});
		} else {
			self.profile_form(ui, state, avatars);
			ui.add_space(28.0);
			self.preview(ui, state, avatars);
		}
	}
	fn profile_form(&mut self, ui: &mut egui::Ui, state: &State, avatars: &mut Avatars) {
		let Some(draft) = &mut self.draft else {
			return;
		};
		let guild = draft.guild;
		let colors = design::palette(ui);
		// Column spacing must not leak into the swatch, trait and button rows.
		ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
		search_anchor(ui, &mut self.field_anchor, "name");
		design::group(ui, "server-settings-profile-form-name", |ui| {
			design::input(
				ui,
				egui::TextEdit::singleline(&mut draft.name)
					.align(egui::Align2::LEFT_CENTER)
					.char_limit(100)
					.hint_text(crate::i18n::translate("server-settings-profile-form-name")),
			)
			.on_hover_text(crate::i18n::translate("server-settings-profile-form-name"));
		});
		ui.add_space(16.0);
		search_anchor(ui, &mut self.field_anchor, "icon");
		let icon_pending = self.icon_pending;
		let removable = (draft.icon.is_some() && !matches!(self.icon, Patch::Null))
			|| matches!(self.icon, Patch::Value(_));
		let (change, remove) = design::group(ui, "server-settings-profile-form-icon", |ui| {
			design::hint(
				ui,
				"server-settings-profile-form-we-recommend-an-image-of-at-least-512512",
			);
			ui.add_space(4.0);
			ui.horizontal_wrapped(|ui| icon_buttons(ui, icon_pending, removable))
				.inner
		});
		if change {
			self.icon_kind = 0;
			self.icon_requested = true;
			self.icon_pending = true;
			self.icon_error = None;
		}
		if remove {
			self.icon = Patch::Null;
			self.icon_preview = None;
			if self.icon_kind == 0 {
				self.icon_pending = false;
				self.icon_requested = false;
			}
		}
		if let Some(error) = self.icon_error {
			ui.add_space(8.0);
			design::notice(ui, design::Level::Error, error);
		}
		ui.add_space(16.0);
		search_anchor(ui, &mut self.field_anchor, "banner");
		let has_banner = state.guild_has_feature(guild, model::GUILD_FEATURE_BANNER)
			|| state.guild_has_feature(guild, model::GUILD_FEATURE_ANIMATED_BANNER)
			|| state.server_boost_tier(guild).is_some_and(|tier| tier >= 2)
			|| draft.banner.is_some();
		let has_animated_banner = state
			.guild_has_feature(guild, model::GUILD_FEATURE_ANIMATED_BANNER)
			|| state.server_boost_tier(guild).is_some_and(|tier| tier >= 3);
		let banner_removable = (draft.banner.is_some() && !matches!(self.banner, Patch::Null))
			|| matches!(self.banner, Patch::Value(_));
		let mut banner_change = false;
		let mut banner_remove = false;
		design::group(ui, "server-settings-profile-form-banner-image", |ui| {
			design::hint(
				ui,
				if has_animated_banner {
					"server-settings-banner-image-animated-hint"
				} else if has_banner {
					"server-settings-banner-image-hint"
				} else {
					"server-settings-banner-image-tier-hint"
				},
			);
			ui.add_space(4.0);
			ui.horizontal_wrapped(|ui| {
				banner_change = ui
					.add_enabled_ui(!icon_pending && has_banner, |ui| {
						design::button(
							ui,
							if icon_pending && self.icon_kind == 1 {
								"server-settings-profile-form-preparing-image"
							} else {
								"server-settings-banner-image-upload"
							},
							design::ButtonKind::Outline,
						)
					})
					.inner
					.clicked();
				banner_remove = ui
					.add_enabled_ui(banner_removable, |ui| {
						design::button(
							ui,
							"server-settings-banner-image-remove",
							design::ButtonKind::Outline,
						)
					})
					.inner
					.clicked();
			});
		});
		if banner_change {
			self.icon_kind = 1;
			self.icon_requested = true;
			self.icon_pending = true;
			self.icon_error = None;
		}
		if banner_remove {
			self.banner = Patch::Null;
			self.banner_preview = None;
			if self.icon_kind == 1 {
				self.icon_pending = false;
				self.icon_requested = false;
			}
		}
		ui.add_space(16.0);
		let has_splash = state.guild_has_feature(guild, model::GUILD_FEATURE_INVITE_SPLASH)
			|| state.server_boost_tier(guild).is_some_and(|tier| tier >= 1)
			|| draft.splash.is_some();
		let splash_removable = (draft.splash.is_some() && !matches!(self.splash, Patch::Null))
			|| matches!(self.splash, Patch::Value(_));
		let mut splash_change = false;
		let mut splash_remove = false;
		design::group(ui, "server-settings-profile-form-splash", |ui| {
			design::hint(
				ui,
				if has_splash {
					"server-settings-splash-hint"
				} else {
					"server-settings-splash-tier-hint"
				},
			);
			if let Some(texture) = &self.splash_preview {
				ui.add_space(4.0);
				let (rect, _) =
					ui.allocate_exact_size(egui::vec2(224.0, 126.0), egui::Sense::hover());
				egui::Image::from_texture(texture)
					.corner_radius(8)
					.paint_at(ui, rect);
			} else if !matches!(self.splash, Patch::Null)
				&& let Some(hash) = draft.splash.as_deref()
			{
				ui.add_space(4.0);
				let (rect, _) =
					ui.allocate_exact_size(egui::vec2(224.0, 126.0), egui::Sense::hover());
				avatars.paint_cover_art(
					ui,
					format!("guild-splash-{guild}-{hash}"),
					rect,
					8,
					state.demo,
				);
			}
			ui.add_space(4.0);
			ui.horizontal_wrapped(|ui| {
				splash_change = ui
					.add_enabled_ui(!icon_pending && has_splash, |ui| {
						design::button(
							ui,
							if icon_pending && self.icon_kind == 2 {
								"server-settings-profile-form-preparing-image"
							} else {
								"server-settings-splash-upload"
							},
							design::ButtonKind::Outline,
						)
					})
					.inner
					.clicked();
				splash_remove = ui
					.add_enabled_ui(splash_removable, |ui| {
						design::button(
							ui,
							"server-settings-splash-remove",
							design::ButtonKind::Outline,
						)
					})
					.inner
					.clicked();
			});
		});
		if splash_change {
			self.icon_kind = 2;
			self.icon_requested = true;
			self.icon_pending = true;
			self.icon_error = None;
		}
		if splash_remove {
			self.splash = Patch::Null;
			self.splash_preview = None;
			if self.icon_kind == 2 {
				self.icon_pending = false;
				self.icon_requested = false;
			}
		}
		ui.add_space(16.0);
		design::group(ui, "server-settings-profile-form-banner", |ui| {
			ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
			let gap = ui.spacing().item_spacing.x * 4.0;
			let swatch_width = ((ui.available_width() - gap) / 5.0).max(20.0);
			for row in BANNER_SWATCHES.chunks(5) {
				ui.horizontal(|ui| {
					for &color in row {
						banner_swatch(ui, draft, color, swatch_width, &colors);
					}
				});
			}
			design::card_divider(ui);
			let current = draft.banner_color.unwrap_or(BANNER_SWATCHES[0]);
			let mut rgb = [(current >> 16) as u8, (current >> 8) as u8, current as u8];
			design::row(
				ui,
				"server-settings-profile-form-banner-custom",
				Some("server-settings-profile-form-banner-custom-help"),
				|ui| {
					if design::color_edit(ui, &mut rgb).changed() {
						draft.banner_color = Some(u32::from_be_bytes([0, rgb[0], rgb[1], rgb[2]]));
					}
				},
			);
		});
		ui.add_space(16.0);
		search_anchor(ui, &mut self.field_anchor, "traits");
		design::group(ui, "server-settings-profile-form-traits", |ui| {
			design::hint(
				ui,
				"server-settings-profile-form-add-up-to-5-traits-to-show-off-your-server",
			);
			ui.add_space(4.0);
			let columns = if ui.available_width() >= 480.0 {
				3
			} else if ui.available_width() >= 330.0 {
				2
			} else {
				1
			};
			let cell_width = (ui.available_width() - 8.0 * (columns - 1) as f32) / columns as f32;
			let mut traits = draft.traits.clone();
			traits.resize_with(5, || Trait {
				label: String::new(),
				emoji: None,
			});
			for (row, cells) in traits.chunks_mut(columns).enumerate() {
				ui.horizontal(|ui| {
					for (column, entry) in cells.iter_mut().enumerate() {
						ui.push_id(("server-trait", row, column), |ui| {
							trait_cell(ui, &mut self.emoji_picker, entry, cell_width, &colors);
						});
					}
				});
			}
			// Keep empty slots in the editor so an emoji can be chosen before typing its label.
			while traits.last().is_some_and(|entry| {
				entry.label.is_empty() && entry.emoji.as_deref().is_none_or(str::is_empty)
			}) {
				traits.pop();
			}
			for entry in &mut traits {
				if entry.emoji.as_deref() == Some("") {
					entry.emoji = None;
				}
			}
			draft.traits = traits;
		});
		ui.add_space(16.0);
		search_anchor(ui, &mut self.field_anchor, "description");
		design::group(ui, "server-settings-profile-form-description", |ui| {
			design::hint(
				ui,
				"server-settings-profile-form-how-did-your-server-get-started-why-should-people-join",
			);
			ui.add_space(4.0);
			design::input(
				ui,
				egui::TextEdit::multiline(&mut draft.description)
					.hint_text(crate::i18n::translate(
						"server-settings-profile-form-tell-the-world-a-bit-about-this-server",
					))
					.char_limit(300)
					.desired_width(f32::INFINITY)
					.desired_rows(4),
			)
			.on_hover_text(crate::i18n::translate(
				"server-settings-profile-form-description",
			));
			let used = draft.description.chars().count();
			ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
				ui.label(egui::RichText::new(format!("{used}/300")).size(12.0).color(
					if used >= 280 {
						colors.warning
					} else {
						colors.muted
					},
				));
			});
		});
		ui.add_space(16.0);
		design::group(ui, "server-settings-profile-server-id", |ui| {
			design::row(
				ui,
				&guild.0.to_string(),
				Some("server-settings-profile-server-id-help"),
				|ui| {
					if design::button(
						ui,
						"server-settings-profile-copy-id",
						design::ButtonKind::Outline,
					)
					.clicked()
					{
						ui.ctx().copy_text(guild.0.to_string());
					}
				},
			);
		});
	}
	fn preview(&self, ui: &mut egui::Ui, state: &State, avatars: &mut Avatars) {
		let Some(draft) = &self.draft else {
			return;
		};
		let colors = design::palette(ui);
		ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
		ui.style_mut().override_font_id = Some(egui::FontId::proportional(13.0));
		let width = ui.available_width().min(300.0) - 2.0;
		let inner_width = (width - 32.0).max(40.0);
		egui::Frame::new()
			.fill(colors.raised)
			.stroke(egui::Stroke::new(1.0, colors.border))
			.corner_radius(16)
			.show(ui, |ui| {
				ui.set_width(width);
				ui.set_max_width(width);
				let (banner, _) =
					ui.allocate_exact_size(egui::vec2(width, 125.0), egui::Sense::hover());
				gradient(ui, banner, draft.banner_color.unwrap_or(0x2153dc), 16);
				if let Some(texture) = &self.banner_preview {
					egui::Image::from_texture(texture)
						.corner_radius(egui::CornerRadius {
							nw: 16,
							ne: 16,
							sw: 0,
							se: 0,
						})
						.paint_at(ui, banner);
				} else if !matches!(self.banner, Patch::Null)
					&& let Some(hash) = draft.banner.as_deref()
				{
					avatars.paint_guild_banner(ui, draft.guild, hash, banner, 16, state.demo);
				}
				egui::Frame::new().inner_margin(16).show(ui, |ui| {
					ui.set_width(inner_width);
					ui.set_max_width(inner_width);
					let icon_rect = egui::Rect::from_min_size(
						egui::pos2(ui.cursor().left(), banner.bottom() - 36.0),
						egui::Vec2::splat(72.0),
					);
					ui.painter()
						.rect_filled(icon_rect.expand(4.0), 20, colors.raised);
					if let Some(texture) = &self.icon_preview {
						egui::Image::from_texture(texture)
							.corner_radius(16)
							.paint_at(ui, icon_rect);
					} else if let Some(guild) = state.guild(draft.guild) {
						let mut guild = guild.clone();
						guild.name.clone_from(&draft.name);
						if matches!(self.icon, Patch::Null) {
							guild.icon = None;
						}
						ui.scope_builder(egui::UiBuilder::new().max_rect(icon_rect), |ui| {
							avatars.with_avatar_animation(true, |avatars| {
								avatars.show_guild_sized(ui, &guild, true, state.demo, 72.0);
							});
						});
					}
					ui.advance_cursor_after_rect(icon_rect);
					ui.label(design::semibold(ui, &draft.name, 16.0));
					ui.horizontal_wrapped(|ui| {
						if let Some(count) = draft.online_count {
							ui.horizontal(|ui| {
								ui.spacing_mut().item_spacing.x = 5.0;
								let (dot, _) = ui.allocate_exact_size(
									egui::Vec2::splat(8.0),
									egui::Sense::hover(),
								);
								ui.painter()
									.circle_filled(dot.center(), 3.5, colors.positive);
								ui.colored_label(
									colors.positive,
									format!(
										"{count} {}",
										crate::i18n::translate("server-settings-preview-online")
									),
								);
							});
						}
						if let Some(count) = draft.member_count {
							ui.horizontal(|ui| {
								ui.spacing_mut().item_spacing.x = 5.0;
								let (dot, _) = ui.allocate_exact_size(
									egui::Vec2::splat(8.0),
									egui::Sense::hover(),
								);
								ui.painter().circle_filled(dot.center(), 3.5, colors.muted);
								ui.weak(format!(
									"{count} {}",
									crate::i18n::translate("server-settings-preview-members")
								));
							});
						}
					});
					let seconds = ((draft.guild.0 >> 22) + 1_420_070_400_000) / 1000;
					if let Some(date) = crate::local_time::discord_timestamp(seconds as i64, b'D') {
						ui.weak(format!(
							"{} {date}",
							crate::i18n::translate("server-settings-preview-established")
						));
					}
					struct TraitPill<'a> {
						image: Option<egui::Image<'static>>,
						glyph: Option<&'a str>,
						label: &'a str,
					}
					let pill_font = egui::FontId::proportional(13.0);
					let pill_gap = 6.0;
					let mut rows: Vec<Vec<TraitPill<'_>>> = Vec::new();
					let mut row_width = 0.0;
					for entry in &draft.traits {
						if entry.label.is_empty() {
							continue;
						}
						let mut image = None;
						let mut glyph = None;
						let mut emoji_w = 0.0;
						if let Some(emoji) = entry.emoji.as_deref().filter(|s| !s.is_empty()) {
							if let Some(resolved) =
								crate::emoji_picker::resolve_unicode_image(ui.ctx(), emoji, 15.0)
							{
								image = Some(resolved);
								emoji_w = 20.0;
							} else if !emoji.is_ascii() {
								glyph = Some(emoji);
								emoji_w = ui
									.painter()
									.layout_no_wrap(
										emoji.to_owned(),
										pill_font.clone(),
										colors.text,
									)
									.size()
									.x + 5.0;
							}
						}
						let label_w = ui
							.painter()
							.layout_no_wrap(entry.label.clone(), pill_font.clone(), colors.text)
							.size()
							.x;
						let pill_w = (24.0 + emoji_w + label_w).min(inner_width);
						let pill = TraitPill {
							image,
							glyph,
							label: entry.label.as_str(),
						};
						if rows.is_empty()
							|| (row_width > 0.0 && row_width + pill_gap + pill_w > inner_width)
						{
							rows.push(vec![pill]);
							row_width = pill_w;
						} else if let Some(current) = rows.last_mut() {
							row_width += pill_gap + pill_w;
							current.push(pill);
						}
					}
					let max_pill_inner = (inner_width - 22.0).max(20.0);
					for row in rows {
						ui.horizontal(|ui| {
							ui.spacing_mut().item_spacing.x = pill_gap;
							for pill in row {
								egui::Frame::new()
									.fill(Color32::TRANSPARENT)
									.stroke(egui::Stroke::new(1.0, colors.border))
									.corner_radius(20)
									.inner_margin(egui::Margin::symmetric(10, 4))
									.show(ui, |ui| {
										ui.set_max_width(max_pill_inner);
										ui.horizontal(|ui| {
											ui.spacing_mut().item_spacing.x = 5.0;
											if let Some(image) = pill.image {
												ui.add(
													image
														.fit_to_exact_size(egui::Vec2::splat(15.0)),
												);
											} else if let Some(glyph) = pill.glyph {
												ui.label(egui::RichText::new(glyph).size(13.0));
											}
											ui.add(
												egui::Label::new(
													egui::RichText::new(pill.label).size(13.0),
												)
												.wrap(),
											);
										});
									});
							}
						});
					}
					if !draft.description.is_empty() {
						ui.add_space(8.0);
						ui.add(egui::Label::new(&draft.description).wrap());
					}
				});
			});
	}
}

fn settings_conflict(
	before: &Settings,
	draft: &Settings,
	actual: &Settings,
	icon: &Patch<String>,
	banner: &Patch<String>,
	splash: &Patch<String>,
) -> bool {
	macro_rules! field {
		($field:ident) => {
			before.$field != draft.$field
				&& before.$field != actual.$field
				&& draft.$field != actual.$field
		};
	}
	field!(name)
		|| field!(banner_color)
		|| field!(traits)
		|| field!(description)
		|| field!(system_channel_id)
		|| field!(system_channel_flags)
		|| field!(activity_feed)
		|| field!(default_message_notifications)
		|| field!(afk_channel_id)
		|| field!(afk_timeout)
		|| field!(verification_level)
		|| field!(explicit_content_filter)
		|| field!(premium_progress_bar_enabled)
		|| field!(preferred_locale)
		|| field!(safety_alerts_channel_id)
		|| field!(raid_alerts_disabled)
		|| (!matches!(icon, Patch::Absent)
			&& before.icon != actual.icon
			&& !(matches!(icon, Patch::Null) && actual.icon.is_none()))
		|| (!matches!(banner, Patch::Absent)
			&& before.banner != actual.banner
			&& !(matches!(banner, Patch::Null) && actual.banner.is_none()))
		|| (!matches!(splash, Patch::Absent)
			&& before.splash != actual.splash
			&& !(matches!(splash, Patch::Null) && actual.splash.is_none()))
}

const BANNER_SWATCHES: [u32; 10] = [
	0x2153dc, 0xf916a0, 0xed171a, 0xef7912, 0xf1cd29, 0x763a94, 0x04adf1, 0x46dcca, 0x496b00,
	0x282828,
];

/// "Change Server Icon" and "Remove Icon"; returns which one was clicked.
fn icon_buttons(ui: &mut egui::Ui, pending: bool, removable: bool) -> (bool, bool) {
	let change = ui
		.add_enabled_ui(!pending, |ui| {
			design::button(
				ui,
				if pending {
					"server-settings-profile-form-preparing-icon"
				} else {
					"server-settings-profile-form-change-server-icon"
				},
				design::ButtonKind::Outline,
			)
		})
		.inner
		.clicked();
	let remove = ui
		.add_enabled_ui(removable, |ui| {
			design::button(
				ui,
				"server-settings-profile-form-remove-icon",
				design::ButtonKind::Outline,
			)
		})
		.inner
		.clicked();
	(change, remove)
}

fn banner_swatch(
	ui: &mut egui::Ui,
	draft: &mut Settings,
	color: u32,
	width: f32,
	colors: &design::Palette,
) {
	let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 56.0), egui::Sense::click());
	let selected = draft.banner_color.unwrap_or(BANNER_SWATCHES[0]) == color;
	let fill = Color32::from_rgb((color >> 16) as u8, (color >> 8) as u8, color as u8);
	ui.painter().rect_filled(rect, design::RADIUS_CONTROL, fill);
	let stroke = if selected {
		egui::Stroke::new(2.0, colors.text_strong)
	} else if response.has_focus() {
		egui::Stroke::new(2.0, colors.link)
	} else if response.hovered() {
		egui::Stroke::new(1.5, colors.text.gamma_multiply(0.5))
	} else {
		egui::Stroke::new(1.0, colors.border.gamma_multiply(0.85))
	};
	ui.painter().rect_stroke(
		rect,
		design::RADIUS_CONTROL,
		stroke,
		egui::StrokeKind::Inside,
	);
	if selected {
		let badge = egui::Rect::from_center_size(
			rect.right_top() + egui::vec2(-14.0, 14.0),
			egui::Vec2::splat(18.0),
		);
		ui.painter()
			.circle_filled(badge.center(), 9.0, Color32::from_black_alpha(195));
		ui.painter()
			.circle_stroke(badge.center(), 9.0, egui::Stroke::new(1.5, Color32::WHITE));
		crate::icons::paint(
			ui.painter(),
			crate::icons::Icon::Check,
			badge.shrink(3.5),
			Color32::WHITE,
		);
	}
	let hex = format!("{color:06X}");
	let name =
		crate::i18n::translate_args("server-settings-banner-color", &[("hex", hex.as_str())]);
	response.widget_info(|| {
		egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), selected, &name)
	});
	if response.clicked() {
		draft.banner_color = Some(color);
	}
	response.on_hover_text(name);
}

fn trait_cell(
	ui: &mut egui::Ui,
	picker: &mut crate::emoji_picker::Picker,
	entry: &mut Trait,
	cell_width: f32,
	colors: &design::Palette,
) {
	let _ = colors;
	let filled = !entry.label.is_empty();
	let reserved = 28.0 + 6.0 + if filled { 24.0 } else { 0.0 };
	let input_w = (cell_width - reserved).clamp(0.0, cell_width);
	ui.allocate_ui_with_layout(
		egui::vec2(cell_width, 42.0),
		egui::Layout::left_to_right(egui::Align::Center),
		|ui| {
			ui.spacing_mut().item_spacing.x = 6.0;
			picker.unicode_button(ui, &mut entry.emoji);
			let hint = crate::i18n::translate("server-settings-profile-form-trait-name");
			design::input_width(
				ui,
				egui::TextEdit::singleline(&mut entry.label)
					.align(egui::Align2::LEFT_CENTER)
					.char_limit(100)
					.hint_text(hint.clone()),
				input_w,
			)
			.on_hover_text(hint);
			if filled
				&& crate::icons::button(
					ui,
					crate::icons::Icon::Close,
					18.0,
					&crate::i18n::translate("server-settings-profile-form-remove-trait"),
				)
				.clicked()
			{
				entry.label.clear();
				entry.emoji = None;
			}
		},
	);
}
/// Converts ALL-CAPS localized section and table headings into sentence case without modifying
/// catalog strings shared by other locales.
pub(crate) fn sentence_case(text: &str) -> String {
	let mut chars = text.chars();
	let Some(first) = chars.next() else {
		return String::new();
	};
	let mut out = first.to_uppercase().collect::<String>();
	for ch in chars {
		out.extend(ch.to_lowercase());
	}
	out
}
/// Inline two-step confirmation banner where Confirm reflects `can_confirm` while Cancel/Keep
/// always stays clickable so users are never trapped during offline/refresh/invalid-reason states.
pub(crate) fn inline_confirm_gated(
	ui: &mut egui::Ui,
	can_confirm: bool,
	message: &str,
	confirm_label: &str,
	cancel_label: &str,
	danger: bool,
) -> Option<bool> {
	let message = crate::i18n::translate_if_key(message);
	let confirm_text = crate::i18n::translate_if_key(confirm_label);
	let cancel_text = crate::i18n::translate_if_key(cancel_label);
	let p = design::palette(ui);
	let fill = if danger {
		p.danger.gamma_multiply(0.12)
	} else {
		p.raised
	};
	let stroke = if danger {
		egui::Stroke::NONE
	} else {
		egui::Stroke::new(1.0, p.border)
	};
	let confirm_kind = if danger {
		design::ButtonKind::Danger
	} else {
		design::ButtonKind::Primary
	};
	let mut decision = None;
	egui::Frame::new()
		.fill(fill)
		.stroke(stroke)
		.corner_radius(design::RADIUS_CONTROL)
		.inner_margin(egui::Margin::symmetric(12, 8))
		.show(ui, |ui| {
			let avail_w = ui.available_width().max(1.0);
			ui.set_width(avail_w);
			let font = egui::FontId::new(design::FONT_BODY, design::medium_family(ui.ctx()));
			let confirm_w = (ui
				.painter()
				.layout_no_wrap(confirm_text.clone(), font.clone(), p.text)
				.size()
				.x + 24.0)
				.max(60.0);
			let cancel_w = (ui
				.painter()
				.layout_no_wrap(cancel_text.clone(), font, p.text)
				.size()
				.x + 24.0)
				.max(60.0);
			let actions_w = confirm_w + 8.0 + cancel_w;
			if avail_w < 420.0 || actions_w + 120.0 > avail_w {
				ui.vertical(|ui| {
					ui.spacing_mut().item_spacing.y = 8.0;
					ui.add(
						egui::Label::new(
							egui::RichText::new(&message)
								.size(design::FONT_BODY)
								.color(p.text),
						)
						.wrap(),
					);
					ui.horizontal_wrapped(|ui| {
						ui.spacing_mut().item_spacing.x = 8.0;
						if design::compact_button_enabled(
							ui,
							can_confirm,
							&confirm_text,
							confirm_kind,
						)
						.clicked()
						{
							decision = Some(true);
						}
						if design::compact_button(ui, &cancel_text, design::ButtonKind::Neutral)
							.clicked()
						{
							decision = Some(false);
						}
					});
				});
			} else {
				let text_w = (avail_w - actions_w - 12.0).max(40.0);
				let msg_galley = ui.painter().layout(
					message.clone(),
					egui::FontId::proportional(design::FONT_BODY),
					p.text,
					text_w,
				);
				let row_h = msg_galley.size().y.max(design::COMPACT_BUTTON_HEIGHT);
				ui.horizontal_top(|ui| {
					ui.spacing_mut().item_spacing.x = 12.0;
					let (text_rect, _) =
						ui.allocate_exact_size(egui::vec2(text_w, row_h), egui::Sense::hover());
					let text_y = text_rect.center().y - msg_galley.size().y * 0.5;
					ui.painter()
						.galley(egui::pos2(text_rect.left(), text_y), msg_galley, p.text);
					ui.allocate_ui_with_layout(
						egui::vec2(actions_w, row_h),
						egui::Layout::right_to_left(egui::Align::Center),
						|ui| {
							ui.spacing_mut().item_spacing.x = 8.0;
							if design::compact_button_enabled(
								ui,
								can_confirm,
								&confirm_text,
								confirm_kind,
							)
							.clicked()
							{
								decision = Some(true);
							}
							if design::compact_button(ui, &cancel_text, design::ButtonKind::Neutral)
								.clicked()
							{
								decision = Some(false);
							}
						},
					);
				});
			}
		});
	decision
}
fn gradient(ui: &mut egui::Ui, rect: egui::Rect, color: u32, radius: u8) {
	let fill = Color32::from_rgb((color >> 16) as u8, (color >> 8) as u8, color as u8);
	ui.painter().rect_filled(
		rect,
		egui::CornerRadius {
			nw: radius,
			ne: radius,
			sw: 0,
			se: 0,
		},
		fill,
	);
}
/// System message toggles: the flag bit is set when the message is suppressed.
const SYSTEM_MESSAGES: [(u64, &str); 4] = [
	(0, "server-settings-engagement-system-welcome"),
	(3, "server-settings-engagement-system-welcome-sticker"),
	(1, "server-settings-engagement-system-boost"),
	(2, "server-settings-engagement-system-tips"),
];
/// Controls sit at a fixed width on the right of a [`design::row`].
const PICKER_WIDTH: f32 = design::CONTROL_DROPDOWN_WIDTH;

fn engagement(
	ui: &mut egui::Ui,
	state: &State,
	draft: &mut Settings,
	anchor: &mut Option<&'static str>,
) {
	design::page_header(
		ui,
		"server-settings-engagement-engagement",
		Some("server-settings-engagement-manage-settings-that-help-keep-your-server-active"),
		|_| {},
	);
	search_anchor(ui, anchor, "system");
	design::section(
		ui,
		"server-settings-engagement-system-messages",
		Some("server-settings-engagement-configure-system-event-messages-sent-to-your-server"),
	);
	design::card(ui, |ui| {
		for (index, (bit, text)) in SYSTEM_MESSAGES.into_iter().enumerate() {
			if index > 0 {
				design::card_divider(ui);
			}
			let mask = 1 << bit;
			let mut enabled = draft.system_channel_flags & mask == 0;
			if design::switch(ui, text, None, &mut enabled).changed() {
				if enabled {
					draft.system_channel_flags &= !mask;
				} else {
					draft.system_channel_flags |= mask;
				}
			}
		}
		design::card_divider(ui);
		design::row(
			ui,
			"server-settings-engagement-system-messages-channel",
			Some("server-settings-engagement-this-is-the-channel-we-send-system-event-messages-to"),
			|ui| channel_picker(ui, state, draft.guild, &mut draft.system_channel_id, false),
		);
	});
	ui.add_space(24.0);
	search_anchor(ui, anchor, "activity");
	design::section(
		ui,
		"server-settings-engagement-activity-feed-settings",
		Some("server-settings-engagement-shows-a-feed-of-activity-from-games-and-connected-apps"),
	);
	design::card(ui, |ui| {
		let mut enabled = draft.activity_feed.unwrap_or(false);
		if design::switch(
			ui,
			"server-settings-engagement-display-activity-feed-in-this-server",
			draft
				.activity_feed
				.is_none()
				.then_some("server-settings-engagement-server-default"),
			&mut enabled,
		)
		.changed()
		{
			draft.activity_feed = Some(enabled);
		}
	});
	ui.add_space(24.0);
	search_anchor(ui, anchor, "notifications");
	design::section(
		ui,
		"server-settings-engagement-default-notification-settings",
		Some(
			"server-settings-engagement-this-will-determine-whether-members-who-have-not-explicitly-set",
		),
	);
	design::card(ui, |ui| {
		for (value, label, detail) in [
			(0, "server-settings-engagement-all-messages", None),
			(
				1,
				"server-settings-engagement-only-mentions",
				Some(
					"server-settings-engagement-we-highly-recommend-setting-this-to-only-mentions-for-a",
				),
			),
		] {
			let selected = draft.default_message_notifications == value;
			if design::radio_row(ui, selected, label, detail).clicked() {
				draft.default_message_notifications = value;
			}
		}
	});
	ui.add_space(24.0);
	search_anchor(ui, anchor, "boost");
	design::section(
		ui,
		"server-settings-engagement-boost-bar-section",
		Some("server-settings-engagement-boost-bar-desc"),
	);
	design::card(ui, |ui| {
		design::switch(
			ui,
			"server-settings-engagement-boost-bar",
			None,
			&mut draft.premium_progress_bar_enabled,
		);
	});
	ui.add_space(24.0);
	search_anchor(ui, anchor, "locale");
	design::section(
		ui,
		"server-settings-engagement-locale-section",
		Some("server-settings-engagement-locale-desc"),
	);
	design::card(ui, |ui| {
		design::row(ui, "server-settings-engagement-locale-label", None, |ui| {
			locale_picker(ui, &mut draft.preferred_locale)
		});
	});
	ui.add_space(24.0);
	search_anchor(ui, anchor, "inactive");
	design::section(
		ui,
		"server-settings-engagement-inactive-channel",
		Some(
			"server-settings-engagement-automatically-move-members-to-this-channel-and-mute-them-when",
		),
	);
	design::card(ui, |ui| {
		design::row(
			ui,
			"server-settings-engagement-inactive-channel",
			None,
			|ui| {
				channel_picker_for(
					ui,
					state,
					draft.guild,
					&mut draft.afk_channel_id,
					true,
					"server-afk-channel",
					"server-settings-channel-picker-no-inactive-channel",
				)
			},
		);
		design::card_divider(ui);
		search_anchor(ui, anchor, "timeout");
		design::row(
			ui,
			"server-settings-engagement-inactive-timeout",
			None,
			|ui| {
				ui.add_enabled_ui(draft.afk_channel_id.is_some(), |ui| {
					timeout_picker(ui, &mut draft.afk_timeout);
				});
			},
		);
	});
}

/// Verification levels with their documented member requirements.
const VERIFICATION_LEVELS: [(&str, &str); 5] = [
	(
		"server-settings-safety-verification-none",
		"server-settings-safety-verification-none-detail",
	),
	(
		"server-settings-safety-verification-low",
		"server-settings-safety-verification-low-detail",
	),
	(
		"server-settings-safety-verification-medium",
		"server-settings-safety-verification-medium-detail",
	),
	(
		"server-settings-safety-verification-high",
		"server-settings-safety-verification-high-detail",
	),
	(
		"server-settings-safety-verification-highest",
		"server-settings-safety-verification-highest-detail",
	),
];
const CONTENT_FILTERS: [&str; 3] = [
	"server-settings-safety-filter-disabled",
	"server-settings-safety-filter-no-roles",
	"server-settings-safety-filter-all",
];

fn safety(
	ui: &mut egui::Ui,
	state: &State,
	draft: &mut Settings,
	anchor: &mut Option<&'static str>,
) {
	let community = draft.community();
	if community {
		design::notice(
			ui,
			design::Level::Info,
			"server-settings-safety-community-note",
		);
		ui.add_space(16.0);
	}
	search_anchor(ui, anchor, "verification");
	design::section(
		ui,
		"server-settings-safety-verification",
		Some("server-settings-safety-verification-help"),
	);
	design::card(ui, |ui| {
		for (level, (label, detail)) in (0u8..).zip(VERIFICATION_LEVELS) {
			let selected = draft.verification_level == level;
			let allowed = !community || level >= 1;
			if ui
				.add_enabled_ui(allowed, |ui| {
					design::radio_row(ui, selected, label, Some(detail))
				})
				.inner
				.clicked()
			{
				draft.verification_level = level;
			}
		}
	});
	ui.add_space(24.0);
	search_anchor(ui, anchor, "filter");
	design::section(
		ui,
		"server-settings-safety-filter",
		Some("server-settings-safety-filter-help"),
	);
	design::card(ui, |ui| {
		for (level, label) in (0u8..).zip(CONTENT_FILTERS) {
			let selected = draft.explicit_content_filter == level;
			let allowed = !community || level == model::server_settings::MAX_CONTENT_FILTER;
			if ui
				.add_enabled_ui(allowed, |ui| design::radio_row(ui, selected, label, None))
				.inner
				.clicked()
			{
				draft.explicit_content_filter = level;
			}
		}
	});
	ui.add_space(24.0);
	search_anchor(ui, anchor, "raid-alerts");
	design::section(
		ui,
		"server-settings-safety-raid-alerts-section",
		Some("server-settings-safety-raid-alerts-desc"),
	);
	design::card(ui, |ui| {
		let mut enabled = !draft.raid_alerts_disabled;
		if design::switch(ui, "server-settings-safety-raid-alerts", None, &mut enabled).changed() {
			draft.raid_alerts_disabled = !enabled;
		}
		design::card_divider(ui);
		design::row(
			ui,
			"server-settings-safety-alerts-channel",
			Some("server-settings-safety-alerts-channel-help"),
			|ui| {
				channel_picker_for(
					ui,
					state,
					draft.guild,
					&mut draft.safety_alerts_channel_id,
					false,
					"server-safety-alerts-channel",
					"server-settings-channel-picker-no-safety-channel",
				)
			},
		);
	});
}

const PREFERRED_LOCALES: [(&str, &str); 32] = [
	("en-US", "English (US)"),
	("en-GB", "English (UK)"),
	("bg", "Български (bg)"),
	("zh-CN", "中文 (zh-CN)"),
	("zh-TW", "繁體中文 (zh-TW)"),
	("hr", "Hrvatski (hr)"),
	("cs", "Čeština (cs)"),
	("da", "Dansk (da)"),
	("nl", "Nederlands (nl)"),
	("fi", "Suomi (fi)"),
	("fr", "Français (fr)"),
	("de", "Deutsch (de)"),
	("el", "Ελληνικά (el)"),
	("hi", "हिन्दी (hi)"),
	("hu", "Magyar (hu)"),
	("id", "Bahasa Indonesia (id)"),
	("it", "Italiano (it)"),
	("ja", "日本語 (ja)"),
	("ko", "한국어 (ko)"),
	("lt", "Lietuviškai (lt)"),
	("no", "Norsk (no)"),
	("pl", "Polski (pl)"),
	("pt-BR", "Português do Brasil (pt-BR)"),
	("ro", "Română (ro)"),
	("ru", "Русский (ru)"),
	("es-ES", "Español (es-ES)"),
	("es-419", "Español LATAM (es-419)"),
	("sv-SE", "Svenska (sv-SE)"),
	("th", "ไทย (th)"),
	("tr", "Türkçe (tr)"),
	("uk", "Українська (uk)"),
	("vi", "Tiếng Việt (vi)"),
];

fn locale_picker(ui: &mut egui::Ui, locale: &mut String) {
	let current = PREFERRED_LOCALES
		.iter()
		.find(|(code, _)| *code == locale.as_str())
		.map_or(locale.as_str(), |(_, label)| *label);
	egui::ComboBox::from_id_salt("server-preferred-locale")
		.selected_text(current)
		.width(PICKER_WIDTH.min(ui.available_width()))
		.show_ui(ui, |ui| {
			for (code, label) in PREFERRED_LOCALES {
				if ui.selectable_label(locale == code, label).clicked() {
					locale.clear();
					locale.push_str(code);
				}
			}
		});
}

fn channel_picker(
	ui: &mut egui::Ui,
	state: &State,
	guild: Id,
	selected: &mut Option<Id>,
	voice: bool,
) {
	channel_picker_for(
		ui,
		state,
		guild,
		selected,
		voice,
		if voice {
			"server-afk-channel"
		} else {
			"server-system-channel"
		},
		if voice {
			"server-settings-channel-picker-no-inactive-channel"
		} else {
			"server-settings-channel-picker-no-system-messages-channel"
		},
	);
}

fn channel_picker_for(
	ui: &mut egui::Ui,
	state: &State,
	guild: Id,
	selected: &mut Option<Id>,
	voice: bool,
	salt: &'static str,
	none_key: &'static str,
) {
	let choices: Vec<_> = state
		.channels
		.iter()
		.filter(|channel| {
			channel.guild == Some(guild)
				&& state.can_view(channel.id)
				&& if voice {
					channel.kind == 2
				} else {
					matches!(channel.kind, 0 | 5)
				}
		})
		.collect();
	let muted = design::palette(ui).muted;
	let current = selected.and_then(|id| choices.iter().find(|channel| channel.id == id));
	let label = current.map_or_else(
		|| {
			crate::i18n::translate_if_key(if selected.is_some() {
				"server-settings-channel-picker-unavailable-channel"
			} else {
				none_key
			})
		},
		|channel| channel.name.clone(),
	);
	let mut label = egui::Atoms::new(label);
	if let Some(channel) = current {
		label.push_left(crate::icons::atom(
			crate::icons::channel(channel.kind),
			16.0,
			muted,
		));
	}
	let empty = choices.is_empty();
	let response = egui::ComboBox::from_id_salt(salt)
		.selected_text(label)
		.width(PICKER_WIDTH.min(ui.available_width()))
		.show_ui(ui, |ui| {
			ui.selectable_value(
				selected,
				None,
				crate::i18n::translate("server-settings-channel-picker-none"),
			);
			for channel in choices {
				ui.selectable_value(
					selected,
					Some(channel.id),
					(
						crate::icons::atom(crate::icons::channel(channel.kind), 16.0, muted),
						channel.name.as_str(),
					),
				);
			}
		})
		.response;
	if empty {
		response.on_hover_text(crate::i18n::translate(
			"server-settings-channel-picker-no-accessible-channels-available",
		));
	}
}
fn timeout_picker(ui: &mut egui::Ui, timeout: &mut u32) {
	egui::ComboBox::from_id_salt("server-afk-timeout")
		.selected_text(format!(
			"{} {}",
			*timeout / 60,
			crate::i18n::translate("server-settings-timeout-picker-minutes")
		))
		.width(PICKER_WIDTH.min(ui.available_width()))
		.show_ui(ui, |ui| {
			for seconds in [60, 300, 900, 1800, 3600] {
				ui.selectable_value(
					timeout,
					seconds,
					format!(
						"{} {}",
						seconds / 60,
						crate::i18n::translate("server-settings-timeout-picker-minutes")
					),
				);
			}
		});
}

#[cfg(test)]
mod navigation_tests {
	use super::*;
	fn access_frame(
		ctx: &egui::Context,
		editor: &mut Editor,
		state: &mut State,
		events: Vec<egui::Event>,
	) -> (egui::FullOutput, Vec<Command>) {
		let mut commands = Vec::new();
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(1440.0, 1100.0),
				)),
				events,
				..Default::default()
			},
			|ui| {
				editor.show(
					ui.ctx(),
					state,
					&mut Avatars::default(),
					&mut crate::profiles::ProfileSession::default(),
					&mut commands,
				)
			},
		);
		(output, commands)
	}
	fn text_position(output: &egui::FullOutput, label: &str) -> egui::Pos2 {
		fn find(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
			match shape {
				egui::Shape::Text(text) if text.galley.job.text == label => {
					Some(text.pos + text.galley.size() / 2.0)
				}
				egui::Shape::Vec(shapes) => {
					shapes.iter().rev().find_map(|shape| find(shape, label))
				}
				_ => None,
			}
		}
		output
			.shapes
			.iter()
			.rev()
			.find_map(|shape| find(&shape.shape, label))
			.unwrap_or_else(|| panic!("production button {label}"))
	}
	fn click(position: egui::Pos2) -> Vec<egui::Event> {
		vec![
			egui::Event::PointerMoved(position),
			egui::Event::PointerButton {
				pos: position,
				button: egui::PointerButton::Primary,
				pressed: true,
				modifiers: egui::Modifiers::NONE,
			},
			egui::Event::PointerButton {
				pos: position,
				button: egui::PointerButton::Primary,
				pressed: false,
				modifiers: egui::Modifiers::NONE,
			},
		]
	}

	#[test]
	fn translated_discard_confirmation_keeps_draft_and_blocks_discard_while_saving() {
		let (mut state, _guild, mut editor) = fixture();
		crate::i18n::set_current(crate::i18n::Language::Czech);
		editor.draft.as_mut().unwrap().name = "Edited synthetic server".into();
		editor.discard = true;
		let ctx = egui::Context::default();
		design::apply(&ctx);
		access_settle(&ctx, &mut editor, &mut state);
		for _ in 0..3 {
			let (output, _) = access_frame(&ctx, &mut editor, &mut state, vec![]);
			for key in [
				"server-settings-discard-message",
				"channel-menu-discard-confirm",
				"channel-menu-discard-keep",
			] {
				let label = crate::i18n::translate(key);
				let _ = text_position(&output, &label);
			}
			output.drop_without_applying_deltas();
		}
		let (output, _) = access_frame(&ctx, &mut editor, &mut state, vec![]);
		let keep = text_position(
			&output,
			&crate::i18n::translate("channel-menu-discard-keep"),
		);
		output.drop_without_applying_deltas();
		let (output, commands) = access_frame(&ctx, &mut editor, &mut state, click(keep));
		output.drop_without_applying_deltas();
		assert!(!editor.discard);
		assert_eq!(
			editor.draft.as_ref().unwrap().name,
			"Edited synthetic server"
		);
		assert!(
			commands
				.iter()
				.all(|command| client_core::mfa::Target::from_command(command).is_none())
		);

		editor.discard = true;
		state.server_settings.saving = true;
		for _ in 0..3 {
			let (output, _) = access_frame(&ctx, &mut editor, &mut state, vec![]);
			let _ = text_position(
				&output,
				&crate::i18n::translate("server-settings-discard-busy"),
			);
			output.drop_without_applying_deltas();
		}
		let (output, _) = access_frame(&ctx, &mut editor, &mut state, vec![]);
		let discard = text_position(
			&output,
			&crate::i18n::translate("channel-menu-discard-confirm"),
		);
		output.drop_without_applying_deltas();
		let (output, commands) = access_frame(&ctx, &mut editor, &mut state, click(discard));
		output.drop_without_applying_deltas();
		assert!(editor.discard && editor.is_open());
		assert_eq!(
			editor.draft.as_ref().unwrap().name,
			"Edited synthetic server"
		);
		assert!(
			commands
				.iter()
				.all(|command| client_core::mfa::Target::from_command(command).is_none())
		);
		crate::i18n::set_current(crate::i18n::Language::English);
	}

	#[test]
	fn blocked_settings_exit_preserves_draft_and_shows_one_localized_notice() {
		let (mut state, _, mut editor) = fixture();
		crate::i18n::set_current(crate::i18n::Language::Czech);
		editor.draft.as_mut().unwrap().name = "Edited synthetic server".into();
		let mut view = MessagingUi {
			server_settings: editor,
			..Default::default()
		};
		let selected = state.selected;
		for _ in 0..2 {
			assert!(!view.navigate_away_from_server_settings(&mut state));
		}
		assert!(view.server_settings.is_open());
		assert_eq!(
			view.server_settings.draft.as_ref().unwrap().name,
			"Edited synthetic server"
		);
		assert_eq!(state.selected, selected);
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let warmup = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(900.0, 700.0),
				)),
				..Default::default()
			},
			|_| view.toasts.show(&ctx, 0.0),
		);
		warmup.drop_without_applying_deltas();
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(900.0, 700.0),
				)),
				..Default::default()
			},
			|_| view.toasts.show(&ctx, 0.0),
		);
		fn count(shape: &egui::Shape, text: &str) -> usize {
			match shape {
				egui::Shape::Text(value) => usize::from(value.galley.job.text == text),
				egui::Shape::Vec(shapes) => shapes.iter().map(|shape| count(shape, text)).sum(),
				_ => 0,
			}
		}
		let notice = crate::i18n::translate("server-settings-save-before-leaving");
		let visible = output
			.shapes
			.iter()
			.map(|shape| count(&shape.shape, &notice))
			.sum::<usize>();
		output.drop_without_applying_deltas();
		assert_eq!(visible, 1);
		crate::i18n::set_current(crate::i18n::Language::English);
	}

	#[test]
	fn blocked_member_routes_show_one_localized_notice_and_preserve_the_draft() {
		fn notice_count(view: &mut MessagingUi, ctx: &egui::Context, key: &str) -> usize {
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(900.0, 700.0),
					)),
					..Default::default()
				},
				|_| view.toasts.show(ctx, 0.0),
			);
			fn count(shape: &egui::Shape, text: &str) -> usize {
				match shape {
					egui::Shape::Text(value) => usize::from(value.galley.job.text == text),
					egui::Shape::Vec(shapes) => shapes.iter().map(|shape| count(shape, text)).sum(),
					_ => 0,
				}
			}
			let expected = crate::i18n::translate(key);
			let total = output
				.shapes
				.iter()
				.map(|shape| count(&shape.shape, &expected))
				.sum();
			output.drop_without_applying_deltas();
			total
		}
		for (audit, key) in [
			(true, "admin-member-audit-save"),
			(false, "admin-member-review-save"),
		] {
			let (mut state, guild, mut editor) = fixture();
			crate::i18n::set_current(crate::i18n::Language::Czech);
			editor.draft.as_mut().unwrap().name = "Edited synthetic server".into();
			let mut view = MessagingUi {
				server_settings: editor,
				..Default::default()
			};
			let selected = state.selected;
			for _ in 0..2 {
				let request = if audit {
					view.open_member_audit(&mut state, guild, Id(777))
				} else {
					view.review_activity_members(&mut state, guild, Default::default())
				};
				assert!(request.is_none());
			}
			assert_eq!(
				view.server_settings.draft.as_ref().unwrap().name,
				"Edited synthetic server"
			);
			assert_eq!(state.selected, selected);
			let ctx = egui::Context::default();
			design::apply(&ctx);
			let _ = notice_count(&mut view, &ctx, key);
			for _ in 0..2 {
				assert_eq!(
					notice_count(&mut view, &ctx, key),
					1,
					"repeated attempts must not stack notices"
				);
			}
		}
		let (mut state, guild, editor) = fixture();
		crate::i18n::set_current(crate::i18n::Language::Czech);
		let mut view = MessagingUi {
			server_settings: editor,
			..Default::default()
		};
		state.server_admin.saving = true;
		state.server_admin.pending = true;
		assert!(
			view.review_activity_members(&mut state, guild, Default::default())
				.is_none()
		);
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let _ = notice_count(&mut view, &ctx, "admin-member-review-pending");
		assert_eq!(
			notice_count(&mut view, &ctx, "admin-member-review-pending"),
			1
		);
		assert!(view.server_settings.is_open());
		crate::i18n::set_current(crate::i18n::Language::English);
	}
	fn access_fixture() -> (State, Id, Editor) {
		let (mut state, guild, mut editor) = fixture();
		editor.page = Page::Safety;
		state.server_admin.guild = Some(guild);
		state.server_admin.access.settings = Some(model::server_access::Settings {
			guild,
			owner: state.user.as_ref().unwrap().id,
			features: vec![],
			configuration: Default::default(),
			mfa_level: 0,
			verification_level: 1,
			content_filter: 2,
			incident: Some(Default::default()),
			dm_spam_detected_at: None,
			raid_detected_at: None,
		});
		(state, guild, editor)
	}
	fn access_settle(ctx: &egui::Context, editor: &mut Editor, state: &mut State) {
		for _ in 0..3 {
			let (output, commands) = access_frame(ctx, editor, state, vec![]);
			assert!(
				commands
					.iter()
					.all(|c| client_core::mfa::Target::from_command(c).is_none())
			);
			output.drop_without_applying_deltas();
		}
	}
	fn open_access_confirmation(ctx: &egui::Context, editor: &mut Editor, state: &mut State) {
		access_settle(ctx, editor, state);
		let (output, commands) = access_frame(ctx, editor, state, vec![]);
		assert!(
			commands
				.iter()
				.all(|c| client_core::mfa::Target::from_command(c).is_none())
		);
		let button = text_position(&output, "Require moderator MFA");
		output.drop_without_applying_deltas();
		let (output, commands) = access_frame(ctx, editor, state, click(button));
		output.drop_without_applying_deltas();
		assert!(
			commands
				.iter()
				.all(|c| client_core::mfa::Target::from_command(c).is_none())
		);
		assert!(editor.access.overlay_open());
		access_settle(ctx, editor, state);
	}
	#[test]
	fn access_confirmation_is_top_modal_cancel_and_escape_do_not_write_or_close_settings() {
		let (mut state, _, mut editor) = access_fixture();
		let selected = state.selected;
		let ctx = egui::Context::default();
		design::apply(&ctx);
		open_access_confirmation(&ctx, &mut editor, &mut state);
		let layer = egui::LayerId::new(
			egui::Order::Foreground,
			egui::Id::unique("access-confirmation"),
		);
		assert_eq!(ctx.memory(|m| m.top_modal_layer()), Some(layer));
		let (output, commands) =
			access_frame(&ctx, &mut editor, &mut state, vec![key(egui::Key::Escape)]);
		output.drop_without_applying_deltas();
		assert!(
			commands
				.iter()
				.all(|c| client_core::mfa::Target::from_command(c).is_none())
		);
		assert!(!editor.access.overlay_open());
		assert!(editor.is_open());
		assert!(!editor.discard);
		open_access_confirmation(&ctx, &mut editor, &mut state);
		let (output, _) = access_frame(&ctx, &mut editor, &mut state, vec![]);
		let cancel = text_position(&output, "Cancel");
		assert_eq!(ctx.layer_id_at(cancel), Some(layer));
		output.drop_without_applying_deltas();
		let (output, commands) = access_frame(&ctx, &mut editor, &mut state, click(cancel));
		output.drop_without_applying_deltas();
		assert!(
			commands
				.iter()
				.all(|c| client_core::mfa::Target::from_command(c).is_none())
		);
		assert!(!editor.access.overlay_open());
		assert!(editor.is_open());
		assert!(!editor.discard);
		assert_eq!(state.selected, selected);
	}
	#[test]
	fn access_confirmation_dispatches_once_and_rechecks_the_current_snapshot() {
		for stale in [false, true] {
			let (mut state, guild, mut editor) = access_fixture();
			let ctx = egui::Context::default();
			design::apply(&ctx);
			open_access_confirmation(&ctx, &mut editor, &mut state);
			if stale {
				state
					.server_admin
					.access
					.settings
					.as_mut()
					.unwrap()
					.mfa_level = 1;
			}
			let (output, _) = access_frame(&ctx, &mut editor, &mut state, vec![]);
			let confirm = text_position(
				&output,
				&crate::i18n::translate("server-access-require-mfa"),
			);
			assert_eq!(
				ctx.layer_id_at(confirm),
				Some(egui::LayerId::new(
					egui::Order::Foreground,
					egui::Id::unique("access-confirmation")
				))
			);
			output.drop_without_applying_deltas();
			let (output, commands) = access_frame(&ctx, &mut editor, &mut state, click(confirm));
			output.drop_without_applying_deltas();
			let writes: Vec<_> = commands
				.iter()
				.filter(|c| client_core::mfa::Target::from_command(c).is_some())
				.collect();
			if stale {
				assert!(writes.is_empty());
				assert!(!state.server_admin.pending);
			} else {
				assert_eq!(writes.len(), 1);
				assert!(
					matches!(writes[0],Command::ServerAdmin {guild:target,action,..}if *target==guild&&matches!(action.as_ref(),model::server_admin::Action::Access(model::server_access::Action::MfaLevel {before:0,after:1})))
				);
				access_settle(&ctx, &mut editor, &mut state);
			}
		}
	}
	#[test]
	fn role_preview_is_the_top_settings_modal_and_dismisses_without_closing_settings() {
		fn render(
			ctx: &egui::Context,
			editor: &mut Editor,
			state: &mut State,
			events: Vec<egui::Event>,
		) -> egui::FullOutput {
			let mut commands = vec![];
			let output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(1440.0, 1100.0),
					)),
					events,
					..Default::default()
				},
				|ui| {
					editor.show(
						ui.ctx(),
						state,
						&mut Avatars::default(),
						&mut crate::profiles::ProfileSession::default(),
						&mut commands,
					)
				},
			);
			assert!(
				commands
					.iter()
					.all(|command| client_core::mfa::Target::from_command(command).is_none())
			);
			output
		}
		let (mut state, guild, mut editor) = fixture();
		editor.page = Page::Roles;
		editor.roles.preview_as_role(&state, guild, guild);
		let selected = state.selected;
		let ctx = egui::Context::default();
		design::apply(&ctx);
		for _ in 0..3 {
			render(&ctx, &mut editor, &mut state, vec![]).drop_without_applying_deltas();
		}
		let preview_layer = egui::LayerId::new(
			egui::Order::Foreground,
			egui::Id::unique("server-role-preview"),
		);
		assert_eq!(
			ctx.memory(|memory| memory.top_modal_layer()),
			Some(preview_layer)
		);
		render(&ctx, &mut editor, &mut state, vec![key(egui::Key::Escape)])
			.drop_without_applying_deltas();
		assert!(!editor.roles.preview_open());
		assert!(editor.is_open(), "Escape dismisses only the role preview");
		assert_eq!(state.selected, selected);
		render(&ctx, &mut editor, &mut state, vec![]).drop_without_applying_deltas();
		editor.roles.preview_as_role(&state, guild, guild);
		for _ in 0..2 {
			render(&ctx, &mut editor, &mut state, vec![]).drop_without_applying_deltas();
		}
		let output = render(&ctx, &mut editor, &mut state, vec![]);
		let back = output
			.shapes
			.iter()
			.find_map(|shape| match &shape.shape {
				egui::Shape::Text(text)
					if text.galley.job.text == "Disable preview / Back to Roles" =>
				{
					Some(text.pos + text.galley.size() / 2.0)
				}
				_ => None,
			})
			.expect("rendered production preview exit button");
		assert_eq!(
			ctx.layer_id_at(back),
			Some(preview_layer),
			"the preview button receives input above SettingsShell"
		);
		output.drop_without_applying_deltas();
		let events = vec![
			egui::Event::PointerMoved(back),
			egui::Event::PointerButton {
				pos: back,
				button: egui::PointerButton::Primary,
				pressed: true,
				modifiers: egui::Modifiers::NONE,
			},
			egui::Event::PointerButton {
				pos: back,
				button: egui::PointerButton::Primary,
				pressed: false,
				modifiers: egui::Modifiers::NONE,
			},
		];
		render(&ctx, &mut editor, &mut state, events).drop_without_applying_deltas();
		assert!(
			!editor.roles.preview_open(),
			"the visible exit button is actionable"
		);
		assert!(editor.is_open());
		assert_eq!(state.selected, selected);
	}
	#[test]
	fn activity_review_opens_members_with_the_explicit_filter_without_navigating_history() {
		let (mut state, guild, _) = fixture();
		let selected = state.selected;
		let mut messaging = crate::MessagingUi::default();
		let filters = model::server_admin::MemberFilters {
			signal: Some(model::server_admin::MemberSignal::UnusualDm),
			..Default::default()
		};
		let command = messaging
			.review_activity_members(&mut state, guild, filters.clone())
			.unwrap();
		assert!(
			matches!(command, Command::ServerAdmin { guild: target, action, .. } if target == guild && matches!(*action, model::server_admin::Action::LoadMembers(ref query) if query.filters == filters))
		);
		assert_eq!(state.selected, selected);
		assert_eq!(state.server_admin.query.filters, filters);
		assert!(messaging.server_settings.page == Page::Members);
	}
	#[test]
	fn application_updates_show_a_neutral_marker_only_when_the_count_is_unknown() {
		let (mut state, guild, _) = fixture();
		state.server_admin.guild = Some(guild);
		state.server_admin.access.applications_changed = true;
		state.server_admin.access.pending_count = None;
		for page in [Page::Members, Page::Applications] {
			assert!(
				page.activity_label(&state, guild, page.label())
					.unwrap()
					.ends_with('•')
			);
			assert!(
				page.activity_label(&state, Id(999_999), page.label())
					.is_none()
			);
		}
		assert!(
			Page::Roles
				.activity_label(&state, guild, Page::Roles.label())
				.is_none()
		);
		state.server_admin.access.pending_count = Some(0);
		assert!(
			Page::Applications
				.activity_label(&state, guild, Page::Applications.label())
				.is_none()
		);
		assert!(
			Page::Members
				.activity_label(&state, guild, Page::Members.label())
				.is_none()
		);
		state.server_admin.access.pending_count = Some(100);
		assert!(
			Page::Applications
				.activity_label(&state, guild, Page::Applications.label())
				.unwrap()
				.ends_with("(99+)")
		);
		state.server_admin.access.pending_count = None;
		state.server_admin.access.applications_changed = false;
		assert!(
			Page::Applications
				.activity_label(&state, guild, Page::Applications.label())
				.is_none()
		);
		state.server_admin.access.applications_changed = true;
		state.permissions.guilds.clear();
		state.permissions.clear_cache();
		assert!(
			Page::Members
				.activity_label(&state, guild, Page::Members.label())
				.is_none()
		);
	}
	fn fixture() -> (State, Id, Editor) {
		crate::i18n::set_current(crate::i18n::Language::English);
		let mut state = test_support::demo_state();
		let guild = state.guilds[0].id;
		let mut permissions = test_support::permission_snapshot(&state);
		for entry in &mut permissions.guilds {
			entry.owner = state.user.as_ref().map(|user| user.id);
		}
		state.permissions.replace(permissions).unwrap();
		let baseline = Settings {
			guild,
			name: "Synthetic server".into(),
			..Settings::default()
		};
		let editor = Editor {
			scope: Some((state.generation, guild)),
			draft: Some(baseline.clone()),
			baseline: Some(baseline),
			..Default::default()
		};
		(state, guild, editor)
	}
	fn key(key: egui::Key) -> egui::Event {
		egui::Event::Key {
			key,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: egui::Modifiers::NONE,
		}
	}
	fn frame(
		ctx: &egui::Context,
		editor: &mut Editor,
		state: &mut State,
		width: f32,
		compact: bool,
		events: Vec<egui::Event>,
	) -> egui::Rect {
		let guild = editor.guild().unwrap();
		let mut rect = egui::Rect::NOTHING;
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(width, 1400.0),
				)),
				events,
				..Default::default()
			},
			|ui| {
				ui.set_width(width);
				editor.navigation(
					ui,
					state,
					guild,
					compact,
					&mut Avatars::default(),
					&mut vec![],
				);
				rect = ui.min_rect();
			},
		);
		output.drop_without_applying_deltas();
		rect
	}
	fn restrict_settings_to(state: &mut State, guild: Id, bits: u128) {
		let mut permissions = test_support::permission_snapshot(state);
		let entry = permissions
			.guilds
			.iter_mut()
			.find(|entry| entry.id == guild)
			.unwrap();
		entry.roles.as_mut().unwrap()[0].bits = model::permissions::VIEW_CHANNEL | bits;
		state.permissions.replace(permissions).unwrap();
	}

	#[test]
	fn member_sidebar_obeys_editor_draft_guards_and_opens_without_a_conversation_change() {
		let (mut state, guild, mut editor) = fixture();
		state.server_members_shortcuts.insert(guild, true);
		let selected = state.selected;
		editor.draft.as_mut().unwrap().name = "Unsaved server name".into();
		let mut view = MessagingUi {
			guild: Some(guild),
			server_settings: editor,
			..Default::default()
		};
		assert!(view.open_member_sidebar(&mut state, guild).is_none());
		assert_eq!(view.server_settings.page, Page::Profile);
		assert!(view.server_settings.dirty());
		view.server_settings.reset();
		assert!(
			matches!(view.open_member_sidebar(&mut state, guild), Some(Command::ServerAdmin { guild: target, action, .. })
			if target == guild && matches!(*action, model::server_admin::Action::LoadMembers(_)))
		);
		assert_eq!(view.server_settings.page, Page::Members);
		assert_eq!(state.selected, selected);
		assert!(
			view.open_member_sidebar(&mut state, guild).is_none(),
			"no duplicate pending read"
		);
		view.guild = None;
		assert!(view.open_member_sidebar(&mut state, guild).is_none());
	}

	#[test]
	fn settings_entry_uses_current_generation_and_section_permissions() {
		use model::permissions as p;
		let (mut state, guild, _) = fixture();
		let generation = state.generation;
		for (bits, page) in [
			(p::MANAGE_ROLES, Page::Roles),
			(p::MODERATE_MEMBERS, Page::Moderation),
			(p::CREATE_GUILD_EXPRESSIONS, Page::Emoji),
		] {
			restrict_settings_to(&mut state, guild, bits);
			let mut view = MessagingUi::default();
			assert!(Editor::available(&state, guild));
			assert!(
				view.open_server_settings_request(&mut state, (generation.wrapping_add(1), guild))
					.is_none()
			);
			assert!(!view.server_settings.is_open());
			assert!(
				view.open_server_settings_request(&mut state, (generation, guild))
					.is_none()
			);
			assert_eq!(view.server_settings.scope, Some((generation, guild)));
			assert_eq!(view.server_settings.page, page);
			assert!(!state.server_settings.pending);
		}
		restrict_settings_to(&mut state, guild, 0);
		assert!(state.can_browse_events(guild));
		assert!(!Editor::available(&state, guild));
		let mut view = MessagingUi::default();
		assert!(
			view.open_server_settings_request(&mut state, (generation, guild))
				.is_none()
		);
		assert!(!view.server_settings.is_open());
	}

	#[test]
	fn safety_route_opens_without_restarting_a_cached_or_pending_read() {
		let (mut state, guild, editor) = fixture();
		let generation = state.generation;
		let mut view = MessagingUi::default();
		assert!(
			matches!(view.open_server_safety(&mut state, guild), Some(Command::ServerSettings {
			guild: target, edit: None, ..
		}) if target == guild)
		);
		assert_eq!(view.server_settings.page, Page::Safety);
		assert!(view.open_server_safety(&mut state, guild).is_none());
		assert!(
			view.open_server_settings_request(&mut state, (generation, guild))
				.is_none()
		);
		assert_eq!(view.server_settings.page, Page::Safety);

		state.server_settings.pending = false;
		state.server_settings.snapshot = editor.baseline;
		let mut view = MessagingUi::default();
		assert!(view.open_server_safety(&mut state, guild).is_none());
		assert_eq!(view.server_settings.scope, Some((generation, guild)));
		assert_eq!(view.server_settings.page, Page::Safety);
		assert!(!state.server_settings.pending);
	}

	#[test]
	fn losing_manage_server_keeps_roles_but_clears_the_server_draft() {
		let (mut state, guild, mut editor) = fixture();
		state.server_settings.guild = Some(guild);
		state.server_settings.snapshot.clone_from(&editor.baseline);
		editor.draft.as_mut().unwrap().name = "Unsaved synthetic name".into();
		editor.icon_pending = true;
		editor.discard = true;
		restrict_settings_to(&mut state, guild, model::permissions::MANAGE_ROLES);
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let (output, commands) = access_frame(&ctx, &mut editor, &mut state, vec![]);
		output.drop_without_applying_deltas();
		assert_eq!(editor.guild(), Some(guild));
		assert_eq!(editor.page, Page::Roles);
		assert!(editor.draft.is_none() && editor.baseline.is_none());
		assert!(!editor.icon_pending && !editor.discard);
		assert!(state.server_settings.snapshot.is_none());
		assert!(
			commands
				.iter()
				.all(|command| !matches!(command, Command::ServerSettings { .. }))
		);
	}

	#[test]
	fn reset_unlocks_navigation_without_writing_and_shared_pages_keep_the_draft() {
		let (mut state, guild, mut editor) = fixture();
		state.server_settings.guild = Some(guild);
		state.server_settings.snapshot.clone_from(&editor.baseline);
		editor.draft.as_mut().unwrap().name = "Unsaved synthetic name".into();
		assert!(editor.select_page(Page::Engagement, &state));
		assert!(!editor.select_page(Page::Roles, &state));
		assert_eq!(editor.page, Page::Engagement);
		assert_eq!(
			editor.draft.as_ref().unwrap().name,
			"Unsaved synthetic name"
		);
		let ctx = egui::Context::default();
		design::apply(&ctx);
		for _ in 0..3 {
			access_frame(&ctx, &mut editor, &mut state, vec![])
				.0
				.drop_without_applying_deltas();
		}
		let (output, _) = access_frame(&ctx, &mut editor, &mut state, vec![]);
		let reset = text_position(&output, &crate::i18n::translate("design-save-bar-reset"));
		output.drop_without_applying_deltas();
		let (output, commands) = access_frame(&ctx, &mut editor, &mut state, click(reset));
		output.drop_without_applying_deltas();
		assert!(commands.is_empty());
		assert!(!editor.dirty());
		assert!(editor.select_page(Page::Roles, &state));
	}

	#[test]
	fn settings_search_returns_authorized_destinations_and_setting_anchors() {
		let (mut state, guild, _) = fixture();
		assert!(
			destinations(&state, guild, "nickname")
				.iter()
				.any(|row| row.page == Page::Members)
		);
		assert!(
			destinations(&state, guild, "safety verification")
				.iter()
				.any(|row| row.detail == Some(Detail::Field("verification")))
		);
		assert_eq!(destinations(&state, guild, "").len(), PAGES.len());
		state.permissions.guilds.clear();
		state.permissions.clear_cache();
		assert!(destinations(&state, guild, "permission").is_empty());
	}
	#[test]
	fn compact_search_results_are_directly_clickable_without_opening_the_page_picker() {
		let (mut state, guild, mut editor) = fixture();
		editor.navigation_search = "channels followed".into();
		let ctx = egui::Context::default();
		design::apply(&ctx);
		{
			let mut frame = |events| {
				ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(560.0, 580.0),
						)),
						events,
						..Default::default()
					},
					|ui| {
						editor.navigation(
							ui,
							&mut state,
							guild,
							true,
							&mut Avatars::default(),
							&mut Vec::new(),
						);
					},
				)
			};
			frame(vec![]).drop_without_applying_deltas();
			let output = frame(vec![]);
			let result = text_position(
				&output,
				&crate::i18n::translate("server-integrations-show-channels-followed"),
			);
			output.drop_without_applying_deltas();
			frame(click(result)).drop_without_applying_deltas();
		}
		assert_eq!(editor.page, Page::Integrations);
		assert!(editor.navigation_search.is_empty());
	}

	#[test]
	fn moderation_links_to_member_search_only_with_roster_access() {
		let (mut state, guild, mut editor) = fixture();
		editor.page = Page::Moderation;
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let label = crate::i18n::translate("moderation-search-server-members");
		let selected = state.selected;
		let mut commands = Vec::new();
		let render =
			|state: &mut State, editor: &mut Editor, commands: &mut Vec<Command>, events| {
				ctx.run_ui(
					egui::RawInput {
						screen_rect: Some(egui::Rect::from_min_size(
							egui::Pos2::ZERO,
							egui::vec2(560.0, 580.0),
						)),
						events,
						..Default::default()
					},
					|ui| {
						editor.page_body(
							ui,
							state,
							guild,
							&mut Avatars::default(),
							&mut Default::default(),
							commands,
						)
					},
				)
			};
		let output = render(&mut state, &mut editor, &mut commands, vec![]);
		let pos = text_position(&output, &label);
		output.drop_without_applying_deltas();
		assert!(commands.is_empty());
		render(&mut state, &mut editor, &mut commands, click(pos)).drop_without_applying_deltas();
		assert_eq!(editor.page, Page::Members);
		assert_eq!(state.selected, selected);
		assert!(
			matches!(commands.as_slice(), [Command::ServerAdmin { guild: target, action, .. }]
			if *target == guild && matches!(action.as_ref(), model::server_admin::Action::LoadMembers(_)))
		);

		restrict_settings_to(&mut state, guild, model::permissions::BAN_MEMBERS);
		state.retire_server_admin_read();
		editor.page = Page::Moderation;
		assert!(Page::Moderation.allowed(&state, guild));
		assert!(!Page::Members.allowed(&state, guild));
		commands.clear();
		let output = render(&mut state, &mut editor, &mut commands, vec![]);
		let mut text = Vec::new();
		for shape in &output.shapes {
			crate::test_ui::logical_text(&shape.shape, &mut text);
		}
		assert!(!text.iter().any(|(s, _)| s == &label));
		assert!(commands.is_empty());
		output.drop_without_applying_deltas();
	}

	#[test]
	fn integration_search_checks_permission_again_and_only_loads_once() {
		use model::permissions as p;
		let (mut state, guild, mut editor) = fixture();
		let target = destinations(&state, guild, "integrations webhooks")
			.into_iter()
			.find(|target| target.detail == Some(Detail::Integrations(ServerTab::Webhooks)))
			.unwrap();
		let mut commands = Vec::new();
		restrict_settings_to(&mut state, guild, p::MANAGE_GUILD);
		assert!(destinations(&state, guild, "webhooks").is_empty());
		assert!(!editor.open_destination(target, &mut state, &mut commands));
		assert_eq!(editor.page, Page::Profile);
		assert!(commands.is_empty());

		restrict_settings_to(&mut state, guild, p::MANAGE_GUILD | p::MANAGE_WEBHOOKS);
		editor.draft.as_mut().unwrap().name = "Unsaved name".into();
		assert!(!editor.open_destination(target, &mut state, &mut commands));
		assert!(commands.is_empty());
		editor.reset();
		assert!(editor.open_destination(target, &mut state, &mut commands));
		assert!(editor.open_destination(target, &mut state, &mut commands));
		assert!(
			matches!(commands.as_slice(), [Command::ServerAdmin { guild: target, action, .. }]
			if *target == guild && matches!(action.as_ref(), model::server_admin::Action::Integrations(
				model::server_integrations::Action::Load { channel: None, integrations: true, webhooks: true }
			)))
		);
	}

	#[test]
	fn changing_destination_retires_a_field_jump_that_could_not_render_yet() {
		let (mut state, guild, mut editor) = fixture();
		editor.draft = None;
		editor.baseline = None;
		let target = destinations(&state, guild, "inactive timeout")
			.into_iter()
			.find(|target| target.detail == Some(Detail::Field("timeout")))
			.unwrap();
		assert!(editor.open_destination(target, &mut state, &mut Vec::new()));
		assert_eq!(editor.field_anchor, Some("timeout"));
		assert!(editor.select_page(Page::Profile, &state));
		assert!(editor.select_page(Page::Engagement, &state));
		assert_eq!(editor.field_anchor, None);
	}

	#[test]
	fn navigation_search_keyboard_skips_headers_and_compact_picker_stays_short() {
		for compact in [false, true] {
			let (mut state, guild, mut editor) = fixture();
			let ctx = egui::Context::default();
			design::apply(&ctx);
			editor.navigation_search = "filter".into();
			frame(&ctx, &mut editor, &mut state, 300.0, compact, vec![]);
			ctx.memory_mut(|memory| {
				memory.request_focus(egui::Id::unique(("server-settings-search", guild)))
			});
			frame(
				&ctx,
				&mut editor,
				&mut state,
				300.0,
				compact,
				vec![key(egui::Key::ArrowDown)],
			);
			assert_eq!(editor.navigation_cursor, 1);
			assert_eq!(
				destinations(&state, guild, &editor.navigation_search)[editor.navigation_cursor]
					.detail,
				Some(Detail::Field("filter"))
			);
			assert!(ctx.memory(|memory| {
				memory.has_focus(egui::Id::unique(("server-settings-search", guild)))
			}));
			frame(
				&ctx,
				&mut editor,
				&mut state,
				300.0,
				compact,
				vec![key(egui::Key::Enter)],
			);
			assert_eq!(editor.page, Page::Safety);
			assert_eq!(editor.field_anchor, Some("filter"));
			assert!(editor.navigation_search.is_empty());
			if compact {
				let rect = frame(&ctx, &mut editor, &mut state, 300.0, compact, vec![]);
				assert!(rect.width() <= 301.0 && rect.height() < 160.0, "{rect:?}");
			}
		}
	}
	#[test]
	fn navigation_ime_enter_and_pending_saves_preserve_current_page_and_draft() {
		let (mut state, guild, mut editor) = fixture();
		let ctx = egui::Context::default();
		design::apply(&ctx);
		editor.navigation_search = "roles".into();
		frame(&ctx, &mut editor, &mut state, 300.0, true, vec![]);
		ctx.memory_mut(|memory| {
			memory.request_focus(egui::Id::unique(("server-settings-search", guild)))
		});
		editor.navigation_ime = true;
		frame(
			&ctx,
			&mut editor,
			&mut state,
			300.0,
			true,
			vec![key(egui::Key::Enter)],
		);
		assert_eq!(editor.page, Page::Profile);
		editor.draft.as_mut().unwrap().description = "Unsaved description".into();
		state.server_admin.saving = true;
		assert!(!editor.select_page(Page::Roles, &state));
		assert_eq!(editor.page, Page::Profile);
		state.server_admin.saving = false;
		assert!(editor.select_page(Page::Engagement, &state));
		assert_eq!(
			editor.draft.as_ref().unwrap().description,
			"Unsaved description"
		);
		state.permissions.guilds.clear();
		state.permissions.clear_cache();
		assert!(!editor.select_page(Page::AuditLog, &state));
	}
	#[test]
	fn concurrent_server_settings_edits_require_deliberate_reapplication() {
		let (mut state, guild, mut editor) = fixture();
		let before = editor.baseline.as_ref().unwrap().clone();
		editor.draft.as_mut().unwrap().name = "My server name".into();
		let mut latest = before.clone();
		latest.description = "Changed elsewhere".into();
		assert!(!settings_conflict(
			&before,
			editor.draft.as_ref().unwrap(),
			&latest,
			&Patch::Absent,
			&Patch::Absent,
			&Patch::Absent,
		));
		latest.name = "Another server name".into();
		assert!(settings_conflict(
			&before,
			editor.draft.as_ref().unwrap(),
			&latest,
			&Patch::Absent,
			&Patch::Absent,
			&Patch::Absent,
		));
		state.server_settings.guild = Some(guild);
		state.server_settings.snapshot = Some(latest.clone());
		editor.refresh_conflict = true;
		editor.accept_latest(&state, true);
		assert!(!editor.refresh_conflict);
		assert_eq!(editor.draft.as_ref().unwrap().name, "My server name");
		assert_eq!(
			editor.draft.as_ref().unwrap().description,
			"Changed elsewhere"
		);
		assert_eq!(editor.baseline, Some(latest.clone()));
		editor.refresh_conflict = true;
		editor.accept_latest(&state, false);
		assert_eq!(editor.draft, Some(latest));
		assert!(!editor.dirty());
	}

	#[test]
	fn moderation_auto_loads_bans_once_when_permitted_and_skips_when_not() {
		let (mut state, guild, mut editor) = fixture();
		editor.page = Page::Moderation;
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let (output, commands) = access_frame(&ctx, &mut editor, &mut state, vec![]);
		output.drop_without_applying_deltas();
		assert!(matches!(
			commands.as_slice(),
			[Command::ServerAdmin { guild: target, action, .. }]
				if *target == guild
					&& matches!(
						action.as_ref(),
						model::server_admin::Action::Moderation(
							model::moderation::Action::Bans { after: None }
						)
					)
		));

		state.server_admin.pending = false;
		state.server_admin.guild = Some(guild);
		state.server_admin.bans = Some(model::moderation::Bans {
			guild,
			items: vec![],
			next: None,
		});
		let (output, commands) = access_frame(&ctx, &mut editor, &mut state, vec![]);
		output.drop_without_applying_deltas();
		assert!(commands.is_empty());

		state.server_admin.bans = None;
		state.server_admin.pending = false;
		state.server_admin.error = None;
		restrict_settings_to(&mut state, guild, model::permissions::MODERATE_MEMBERS);
		assert!(Page::Moderation.allowed(&state, guild));
		assert!(!state.can_view_guild_bans(guild));
		let (output, commands) = access_frame(&ctx, &mut editor, &mut state, vec![]);
		output.drop_without_applying_deltas();
		assert!(commands.is_empty());
	}

	#[test]
	fn vanity_url_skips_auto_fetch_without_feature_and_fetches_once_with_it() {
		let (mut state, guild, mut editor) = fixture();
		editor.page = Page::VanityUrl;
		let ctx = egui::Context::default();
		design::apply(&ctx);
		assert!(!state.guild_has_feature(guild, model::GUILD_FEATURE_VANITY_URL));
		let (output, commands) = access_frame(&ctx, &mut editor, &mut state, vec![]);
		output.drop_without_applying_deltas();
		assert!(commands.is_empty());

		let mut snapshot = editor.baseline.clone().unwrap();
		snapshot.features = vec!["VANITY_URL".into()];
		state.server_settings.snapshot = Some(snapshot);
		assert!(state.guild_has_feature(guild, model::GUILD_FEATURE_VANITY_URL));
		let (output, commands) = access_frame(&ctx, &mut editor, &mut state, vec![]);
		output.drop_without_applying_deltas();
		assert!(matches!(
			commands.as_slice(),
			[Command::ServerAdmin { guild: target, action, .. }]
				if *target == guild
					&& matches!(
						action.as_ref(),
						model::server_admin::Action::Extras(
							model::server_extras::Action::LoadVanity
						)
					)
		));

		state.server_admin.pending = false;
		state.server_admin.guild = Some(guild);
		state.server_admin.vanity = Some(model::server_extras::VanityUrl {
			guild,
			code: None,
			uses: 0,
		});
		let (output, commands) = access_frame(&ctx, &mut editor, &mut state, vec![]);
		output.drop_without_applying_deltas();
		assert!(commands.is_empty());
	}

	#[test]
	fn safety_page_renders_title_above_reload_without_orphan_button() {
		let (mut state, guild, mut editor) = fixture();
		editor.page = Page::Safety;
		state.server_admin.guild = Some(guild);
		state.server_admin.access.settings = Some(model::server_access::Settings {
			guild,
			owner: state.user.as_ref().unwrap().id,
			features: vec![],
			configuration: model::server_access::Configuration::default(),
			mfa_level: 0,
			verification_level: 0,
			content_filter: 0,
			incident: Some(model::server_access::Incident::default()),
			raid_detected_at: None,
			dm_spam_detected_at: None,
		});
		let ctx = egui::Context::default();
		design::apply(&ctx);
		let mut commands = Vec::new();
		let output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(820.0, 900.0),
				)),
				..Default::default()
			},
			|ui| {
				editor.page_body(
					ui,
					&mut state,
					guild,
					&mut Avatars::default(),
					&mut Default::default(),
					&mut commands,
				)
			},
		);
		let title = crate::i18n::translate("server-settings-page-safety");
		let reload = crate::i18n::translate("server-access-reload");
		let mut texts = Vec::new();
		for shape in &output.shapes {
			crate::test_ui::logical_text(&shape.shape, &mut texts);
		}
		assert_eq!(
			texts.iter().filter(|(s, _)| s == &title).count(),
			1,
			"Safety Setup header must render exactly once"
		);
		let title_pos = text_position(&output, &title);
		let reload_pos = text_position(&output, &reload);
		assert!(
			reload_pos.x > title_pos.x && reload_pos.y >= title_pos.y - 4.0,
			"expected Reload ({reload_pos:?}) inside header row right of/not above Safety Setup ({title_pos:?})"
		);
		output.drop_without_applying_deltas();
	}
}
