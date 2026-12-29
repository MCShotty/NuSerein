//! Native event browsing/editing and explicit Stage controls. All drafts stay session-only.
use crate::extensions_ui::TextInputStates;
use client_core::{Command, State};
use model::{Id, community::*};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Clone, Copy)]
enum SavedDraft {
	Event,
	Occurrence,
	Confirmation,
}

#[derive(Clone, Copy)]
enum EventMenuAction {
	Edit,
	Start,
	Cancel,
	End,
	Delete,
}

enum DraftReplacement {
	Event(Box<Editor>),
	Occurrence(Box<OccurrenceEditor>),
}

#[derive(Default)]
pub(super) struct CommunityUi {
	guild: Option<Id>,
	generation: u64,
	selected: Option<Id>,
	interested_open: Option<Id>,
	draft: Option<Editor>,
	cover_sequence: u64,
	browsing_draft: bool,
	browsing_occurrence: bool,
	occurrence_draft: Option<OccurrenceEditor>,
	replacement: Option<DraftReplacement>,
	confirm: Option<Action>,
	submitted: Option<(u64, SavedDraft)>,
	link: String,
	link_error: Option<&'static str>,
	pub stage_channel: Option<Id>,
	stage_topic: String,
	stage_event: Option<Id>,
	stage_draft_channel: Option<Id>,
	stage_dirty: bool,
	stage_draft_conflict: bool,
	stage_submitted: Option<u64>,
	requested_stage: Option<Id>,
	audience_page: usize,
	end_stage_confirm: bool,
	stage_notify_everyone: bool,
	inputs: Option<TextInputStates>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum CreateStep {
	Location,
	Details,
	Review,
}

struct Editor {
	step: CreateStep,
	inputs: TextInputStates,
	guild: Id,
	before: Option<ScheduledEvent>,
	name: String,
	description: String,
	entity_type: u8,
	channel: Option<Id>,
	location: String,
	start: String,
	end: String,
	repeat: u8,
	image_patch: model::Patch<String>,
	cover_preview: Option<egui::TextureHandle>,
	cover_error: Option<&'static str>,
	cover_request: u64,
	cover_pick: bool,
	cover_pending: bool,
}

struct OccurrenceEditor {
	inputs: TextInputStates,
	before: ScheduledEvent,
	original: i64,
	start: String,
	end: String,
	canceled: bool,
}
impl OccurrenceEditor {
	fn new(before: ScheduledEvent, original: i64) -> Self {
		let exception =
			occurrence_id(original).and_then(|id| before.exceptions.iter().find(|e| e.id == id));
		let default_end = before
			.draft
			.end
			.map(|e| original + (e - before.draft.start));
		Self {
			inputs: TextInputStates::new(
				egui::Id::unique((
					"community-occurrence-editor",
					before.guild,
					before.id,
					original,
				)),
				6,
			),
			original,
			start: format_time(exception.and_then(|e| e.start).unwrap_or(original)),
			end: exception
				.and_then(|e| e.end)
				.or(default_end)
				.map(format_time)
				.unwrap_or_default(),
			canceled: exception.is_some_and(|e| e.canceled),
			before,
		}
	}
	fn action(&self) -> Result<Action, &'static str> {
		let start = parse_event_time(&self.start)?;
		let end = if self.end.trim().is_empty() {
			None
		} else {
			Some(parse_event_time(&self.end)?)
		};
		if end.is_some_and(|e| e <= start) {
			return Err("event-occurrence-end-after-start");
		}
		let default_end = self
			.before
			.draft
			.end
			.map(|e| self.original + (e - self.before.draft.start));
		Ok(Action::EditOccurrence {
			before: self.before.clone(),
			original: self.original,
			canceled: self.canceled,
			start: (start != self.original).then_some(start),
			end: end.filter(|e| Some(*e) != default_end),
		})
	}
}
impl Editor {
	fn new(guild: Id, event: Option<ScheduledEvent>) -> Self {
		let d = event
			.as_ref()
			.map(|e| e.draft.clone())
			.unwrap_or_else(|| EventDraft {
				name: String::new(),
				description: String::new(),
				entity_type: 3,
				channel: None,
				location: String::new(),
				start: (OffsetDateTime::now_utc() + time::Duration::hours(1)).unix_timestamp(),
				end: Some((OffsetDateTime::now_utc() + time::Duration::hours(2)).unix_timestamp()),
				recurrence: None,
				image: model::Patch::Absent,
			});
		Self {
			step: CreateStep::Location,
			inputs: TextInputStates::new(
				egui::Id::unique((
					"community-event-editor",
					guild,
					event.as_ref().map(|e| e.id),
				)),
				9,
			),
			guild,
			name: d.name,
			description: d.description,
			entity_type: d.entity_type,
			channel: d.channel,
			location: d.location,
			start: format_time(d.start),
			end: d.end.map(format_time).unwrap_or_default(),
			repeat: if d.recurrence.is_some() { 1 } else { 0 },
			image_patch: model::Patch::Absent,
			cover_preview: None,
			cover_error: None,
			cover_request: 0,
			cover_pick: false,
			cover_pending: false,
			before: event,
		}
	}
	fn reapply_on(&mut self, current: ScheduledEvent) {
		let Some(before) = self.before.clone() else {
			return;
		};
		let old = Self::new(self.guild, Some(before));
		let mut latest = Self::new(self.guild, Some(current));
		if self.name != old.name {
			latest.name.clone_from(&self.name);
		}
		if self.description != old.description {
			latest.description.clone_from(&self.description);
		}
		if (self.entity_type, self.channel, &self.location)
			!= (old.entity_type, old.channel, &old.location)
		{
			latest.entity_type = self.entity_type;
			latest.channel = self.channel;
			latest.location.clone_from(&self.location);
		}
		if self.start != old.start {
			latest.start.clone_from(&self.start);
		}
		if self.end != old.end {
			latest.end.clone_from(&self.end);
		}
		if self.repeat != old.repeat {
			latest.repeat = self.repeat;
		}
		if self.image_patch != model::Patch::Absent {
			latest.image_patch = self.image_patch.clone();
			latest.cover_preview = self.cover_preview.clone();
		}
		*self = latest;
	}

	fn create_location_ready(&self, state: &State) -> bool {
		if self.entity_type == 3 {
			!self.location.trim().is_empty() && state.can_create_event_at(self.guild, 3, None)
		} else {
			self.channel.is_some_and(|id| {
				state.can_view(id)
					&& state.can_create_event_at(self.guild, self.entity_type, Some(id))
			})
		}
	}

	fn draft(&self) -> Result<EventDraft, &'static str> {
		let start = parse_event_time(&self.start)?;
		let end = if self.end.trim().is_empty() {
			None
		} else {
			Some(parse_event_time(&self.end)?)
		};
		let at =
			OffsetDateTime::from_unix_timestamp(start).map_err(|_| "event-start-out-of-range")?;
		let recurrence = if self.repeat == 1 {
			self.before
				.as_ref()
				.and_then(|e| e.draft.recurrence.clone())
		} else if self.repeat >= 2 {
			let mut r = Recurrence {
				start,
				end: None,
				frequency: 3,
				interval: 1,
				by_weekday: vec![],
				by_n_weekday: vec![],
				by_month: vec![],
				by_month_day: vec![],
				by_year_day: vec![],
				count: None,
			};
			match self.repeat {
				2 => {}
				3 => r.by_weekday = vec![0, 1, 2, 3, 4],
				4 | 5 => {
					r.frequency = 2;
					r.interval = if self.repeat == 5 { 2 } else { 1 };
					r.by_weekday = vec![at.weekday().number_days_from_monday()];
				}
				6 => {
					r.frequency = 1;
					r.by_n_weekday = vec![NWeekday {
						n: (at.day() - 1) / 7 + 1,
						day: at.weekday().number_days_from_monday(),
					}];
				}
				7 => {
					r.frequency = 0;
					r.by_month = vec![u8::from(at.month())];
					r.by_month_day = vec![at.day()];
				}
				_ => return Err("event-recurrence-unsupported"),
			}
			Some(r)
		} else {
			None
		};
		let draft = EventDraft {
			name: self.name.trim().to_owned(),
			description: self.description.clone(),
			entity_type: self.entity_type,
			channel: if self.entity_type == 3 {
				None
			} else {
				self.channel
			},
			location: if self.entity_type == 3 {
				self.location.trim().to_owned()
			} else {
				String::new()
			},
			start,
			end,
			recurrence,
			image: self.image_patch.clone(),
		};
		if !draft.valid() {
			return Err("event-draft-incomplete");
		}
		Ok(draft)
	}
}
fn parse_time(value: &str) -> Result<i64, &'static str> {
	if value.len() > 64 {
		return Err("event-timestamp-too-long");
	}
	let value = value.trim();
	let normalized = value.split_once('T').and_then(|(date, rest)| {
		let zone = rest.find(['+', '-', 'Z', 'z'])?;
		(zone == 5).then(|| format!("{date}T{}:00{}", &rest[..zone], &rest[zone..]))
	});
	OffsetDateTime::parse(normalized.as_deref().unwrap_or(value), &Rfc3339)
		.map(|t| t.unix_timestamp())
		.map_err(|_| "event-clock-invalid")
}
/// An explicit offset preserves the captured instant. Blank means the configured wall time.
fn event_wall_time(value: &str) -> Result<Vec<OffsetDateTime>, &'static str> {
	// Validate syntax and the calendar before distinguishing a clock gap from an invalid date.
	parse_time(&format!("{value}Z"))?;
	if crate::local_time::timezone_status() == Some("timezone-updating") {
		return Err("timezone-updating");
	}
	let candidates = crate::local_time::wall_time(value);
	if candidates.is_empty() {
		Err("event-clock-gap")
	} else {
		Ok(candidates)
	}
}

fn parse_event_time(value: &str) -> Result<i64, &'static str> {
	let value = value.trim();
	if value.len() > 64 {
		return Err("event-clock-invalid");
	}
	let (_, time) = value.split_once('T').ok_or("event-clock-invalid")?;
	if time.contains(['+', '-', 'Z', 'z']) {
		return parse_time(value);
	}
	match event_wall_time(value)?.as_slice() {
		[at] => Ok(at.unix_timestamp()),
		_ => Err("event-clock-fold"),
	}
}

#[cfg(test)]
#[test]
fn scheduling_accepts_minutes_and_preserves_existing_second_precision() {
	assert_eq!(
		parse_time("2027-01-09T18:30+05:30"),
		parse_time("2027-01-09T13:00:00Z")
	);
	assert_eq!(
		parse_time("2027-01-09T18:30:21+05:30"),
		parse_time("2027-01-09T13:00:21Z")
	);
	assert!(parse_time("2027-01-09T18:30").is_err());
	assert!(parse_time("2027-02-30T18:30+05:30").is_err());
}

#[cfg(test)]
#[test]
fn scheduling_requires_a_choice_at_the_fold_and_rejects_the_gap() {
	let _zone = crate::local_time::pin_timezone("Europe/London");
	assert_eq!(parse_event_time("2026-03-29T01:30"), Err("event-clock-gap"));
	assert_eq!(
		parse_event_time("2026-02-30T01:30"),
		Err("event-clock-invalid")
	);
	let wall = "2026-10-25T01:30:21";
	assert_eq!(parse_event_time(wall), Err("event-clock-fold"));
	let candidates = event_wall_time(wall).unwrap();
	assert_eq!(candidates.len(), 2);
	assert_eq!((candidates[1] - candidates[0]).whole_hours(), 1);
	for (index, candidate) in candidates.iter().enumerate() {
		let explicit = candidate.format(&Rfc3339).unwrap();
		assert_eq!(
			parse_event_time(&explicit),
			Ok(candidates[index].unix_timestamp())
		);
		assert_eq!(candidate.second(), 21);
	}
	assert_eq!(
		parse_event_time("2026-06-20T13:30"),
		parse_time("2026-06-20T12:30:00Z")
	);
}

fn can_create_event_type(state: &State, guild: Id, entity_type: u8) -> bool {
	let channel_kind = match entity_type {
		1 => 13,
		2 => 2,
		3 => return state.can_create_event_at(guild, entity_type, None),
		_ => return false,
	};
	state.channels.iter().any(|channel| {
		channel.guild == Some(guild)
			&& channel.kind == channel_kind
			&& state.can_create_event_at(guild, entity_type, Some(channel.id))
	})
}

fn owned_input(inputs: &mut TextInputStates, response: egui::Response) -> egui::Response {
	inputs.track(&response);
	response
}
fn format_time(value: i64) -> String {
	OffsetDateTime::from_unix_timestamp(value)
		.ok()
		.and_then(|t| crate::local_time::local(t).format(&Rfc3339).ok())
		.unwrap_or_default()
}
fn time_label(value: i64) -> String {
	OffsetDateTime::from_unix_timestamp(value)
		.ok()
		.map(crate::local_time::full)
		.unwrap_or_else(|| crate::i18n::translate("event-time-unknown"))
}
fn submit(
	state: &mut State,
	guild: Id,
	action: Action,
	commands: &mut Vec<Command>,
) -> Option<u64> {
	let command = state.request_community(guild, action)?;
	let request = if let Command::Community { request, .. } = &command {
		*request
	} else {
		return None;
	};
	commands.push(command);
	Some(request)
}
impl CommunityUi {
	fn open_stage_editor(
		&mut self,
		state: &mut State,
		channel: Id,
		topic: String,
		event: Option<Id>,
	) -> bool {
		if self.stage_dirty
			&& (self.stage_draft_channel != Some(channel) || self.stage_event != event)
		{
			self.stage_channel = self.stage_draft_channel;
			self.stage_draft_conflict = true;
			state.status = "A different Stage draft is preserved; review or discard it before starting this event";
			return false;
		}
		self.stage_draft_conflict = false;
		self.stage_channel = Some(channel);
		if !self.stage_dirty {
			self.inputs = None;
			self.stage_topic = topic;
			self.stage_event = event;
			self.stage_notify_everyone = false;
			self.stage_draft_channel = Some(channel);
		}
		self.end_stage_confirm = false;
		true
	}
	pub fn is_open(&self) -> bool {
		self.guild.is_some() || self.stage_channel.is_some()
	}

	#[cfg(any(test, feature = "demo"))]
	pub fn preview(&mut self, state: &mut State, guild: Id, detail: bool, edit: bool) {
		self.generation = state.generation;
		self.guild = Some(guild);
		state.community.opened = Some(guild);
		self.selected = if detail {
			state
				.community
				.events
				.as_ref()
				.and_then(|p| p.events.first())
				.map(|e| e.id)
		} else {
			None
		};
		if edit {
			self.draft = Some(Editor::new(
				guild,
				state
					.community
					.events
					.as_ref()
					.and_then(|p| p.events.first())
					.cloned(),
			));
		}
	}
	pub fn open_link(
		&mut self,
		state: &mut State,
		guild: Id,
		event: Id,
		commands: &mut Vec<Command>,
	) {
		if !state.can_browse_events(guild) {
			state.status = "The event server is unavailable";
			return;
		}
		if self.generation != state.generation {
			*self = Self::default();
			self.generation = state.generation;
		}
		self.guild = Some(guild);
		self.selected = Some(event);
		self.confirm = None;
		self.replacement = None;
		state.community.opened = Some(guild);
		if state
			.community
			.events
			.as_ref()
			.is_some_and(|p| p.guild != guild)
		{
			state.community.events = None;
		}
		submit(state, guild, Action::GetEvent(event), commands);
	}

	pub fn open_events(&mut self, state: &mut State, guild: Id, commands: &mut Vec<Command>) {
		if !state.can_browse_events(guild) {
			return;
		}
		if self.generation != state.generation {
			*self = Self::default();
			self.generation = state.generation;
		}
		self.guild = Some(guild);
		self.selected = None;
		self.confirm = None;
		self.replacement = None;
		state.community.opened = Some(guild);
		submit(state, guild, Action::ListEvents, commands);
	}
	pub fn can_offer_create(state: &State, guild: Id) -> bool {
		state.can_browse_events(guild)
			&& [1, 2, 3]
				.into_iter()
				.any(|kind| can_create_event_type(state, guild, kind))
	}

	pub fn open_create_event(&mut self, state: &mut State, guild: Id, commands: &mut Vec<Command>) {
		if state.community.pending() || !Self::can_offer_create(state, guild) {
			return;
		}
		if self.guild != Some(guild) || self.generation != state.generation {
			self.open_events(state, guild, commands);
		}
		if self.confirm.is_none() && self.replacement.is_none() {
			self.start_event_draft(state, guild);
		}
	}

	fn start_event_draft(&mut self, state: &State, guild: Id) {
		if self
			.draft
			.as_ref()
			.is_some_and(|draft| draft.guild == guild && draft.before.is_none())
		{
			self.browsing_draft = false;
			self.browsing_occurrence = true;
			return;
		}
		let Some(kind) = [1, 2, 3]
			.into_iter()
			.find(|kind| can_create_event_type(state, guild, *kind))
		else {
			return;
		};
		let mut draft = Editor::new(guild, None);
		draft.entity_type = kind;
		if self.draft.is_some() {
			self.replacement = Some(DraftReplacement::Event(Box::new(draft)));
		} else {
			self.draft = Some(draft);
			self.browsing_draft = false;
			self.browsing_occurrence = true;
			self.selected = None;
		}
	}

	pub fn take_event_cover_request(&mut self) -> Option<(u64, Id, u64)> {
		let editor = self.draft.as_mut()?;
		if !std::mem::take(&mut editor.cover_pick) {
			return None;
		}
		self.cover_sequence = self.cover_sequence.wrapping_add(1).max(1);
		editor.cover_request = self.cover_sequence;
		editor.cover_pending = true;
		editor.cover_error = None;
		Some((self.generation, editor.guild, editor.cover_request))
	}

	pub fn event_cover_active(&self, scope: (u64, Id, u64)) -> bool {
		self.generation == scope.0
			&& self
				.draft
				.as_ref()
				.is_some_and(|editor| editor.guild == scope.1 && editor.cover_request == scope.2)
	}

	pub fn accept_event_cover(
		&mut self,
		ctx: &egui::Context,
		scope: (u64, Id, u64),
		result: Result<Option<(String, egui::ColorImage)>, &'static str>,
	) {
		if !self.event_cover_active(scope) {
			return;
		}
		let Some(editor) = self.draft.as_mut() else {
			return;
		};
		editor.cover_pending = false;
		match result {
			Ok(Some((uri, preview))) => {
				editor.image_patch = model::Patch::Value(uri);
				editor.cover_preview = Some(ctx.load_texture(
					format!("event-cover-draft-{}-{}-{}", scope.0, scope.1, scope.2),
					preview,
					egui::TextureOptions::LINEAR,
				));
				editor.cover_error = None;
			}
			Ok(None) => {
				editor.cover_error = None;
			}
			Err(error) => {
				editor.cover_error = Some(error);
			}
		}
	}

	pub fn show(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		commands: &mut Vec<Command>,
		avatars: &mut crate::avatars::Avatars,
	) {
		if self.generation != state.generation {
			*self = Self::default();
			return;
		}
		self.stage_dialog(ctx, state, commands);
		if self.stage_channel.is_some() {
			return;
		}
		let Some(guild) = self.guild else {
			return;
		};
		if !state.can_browse_events(guild) {
			self.guild = None;
			state.close_events();
			return;
		}
		if let Some((request, saved)) = self.submitted
			&& state.community.completed == request
		{
			self.submitted = None;
			match saved {
				SavedDraft::Event => self.draft = None,
				SavedDraft::Occurrence => self.occurrence_draft = None,
				SavedDraft::Confirmation => {}
			}
			self.confirm = None;
		}
		if !state.community.pending() && state.community.error.is_some() {
			self.submitted = None;
		}
		if !self.browsing_draft
			&& self.replacement.is_none()
			&& self.confirm.is_none()
			&& (self.occurrence_draft.is_none() || self.browsing_occurrence)
			&& self
				.draft
				.as_ref()
				.is_some_and(|draft| draft.guild == guild)
		{
			self.editor(ctx, state, guild, commands, avatars);
			return;
		}
		let server = state
			.guild(guild)
			.map_or_else(String::new, |g| g.name.clone());
		let confirm = self.confirm.clone();
		let occurrence = !self.browsing_occurrence
			&& self
				.occurrence_draft
				.as_ref()
				.is_some_and(|draft| draft.before.guild == guild);
		let allowed = confirm.as_ref().is_some_and(|action| {
			state.community_action_allowed(guild, action)
				&& !state.community.needs_refresh
				&& if action.stage_channel().is_some() {
					!state.community.stage_stale
				} else {
					!state.community.stale
				}
		});
		let response = crate::dialog::Dialog::new(("server-event-browser", self.generation, guild), crate::i18n::translate("server-events-title"))
			.subtitle(server)
			.width(crate::dialog::WIDTH_WIDE)
			.show(ctx, |body| {
				body.scroll(180.0, |ui| {
					ui.horizontal_wrapped(|ui| {
						if stage_button(ui, !state.community.pending(), "server-events-refresh", false) {
							submit(state, guild, Action::ListEvents, commands);
						}
						if confirm.is_none()
							&& !occurrence
							&& self.replacement.is_none()
							&& Self::can_offer_create(state, guild)
							&& stage_button(
								ui,
								!state.community.pending(),
								"server-events-create",
								true,
							)
						{
							self.start_event_draft(state, guild);
						}
						if state.community.pending() {
							ui.add(crate::design::Busy::new());
							ui.label(crate::i18n::translate("event-loading"));
						}
					});
					if state.community.stale {
						ui.colored_label(
							crate::design::palette(ui).warning,
							crate::i18n::translate("event-stale-refresh-warning"),
						);
					}
					if let Some(error) = state.community.error {
						ui.colored_label(crate::design::palette(ui).danger, error);
					}
					if let Some(replacement) = self.replacement.as_ref() {
						let (old_name, new_name) = match replacement {
							DraftReplacement::Event(next) => (self.draft.as_ref().map(|old| old.name.as_str()), next.name.as_str()),
							DraftReplacement::Occurrence(next) => (self.occurrence_draft.as_ref().map(|old| old.before.draft.name.as_str()), next.before.draft.name.as_str()),
						};
						let untitled = crate::i18n::translate("event-draft-untitled");
						let old = old_name.filter(|name| !name.trim().is_empty()).unwrap_or(&untitled);
						let next = if new_name.trim().is_empty() { untitled.as_str() } else { new_name };
						ui.label(crate::i18n::translate_args("event-draft-replace-note", &[("old", old), ("next", next)]));
						return;
					}
					if let Some(action) = &confirm {
						ui.separator();
						let (id, occurrence) = match action {
							Action::EditOccurrence { before, original, .. } => (Some(before.id), Some(time_label(*original))),
							Action::RestoreOccurrence { before, exception } => (Some(before.id), Some(occurrence_time(*exception).map_or_else(|| exception.to_string(), time_label))),
							Action::Delete(id) | Action::Status { event: id, .. } => (Some(*id), None),
							_ => (None, None),
						};
						if let Some(id) = id {
							let captured = match action {
								Action::EditOccurrence { before, .. } | Action::RestoreOccurrence { before, .. } if before.guild == guild => Some(before),
								_ => None,
							};
							let event = captured.or_else(|| state.community.events.as_ref().filter(|page| page.guild == guild)
								.and_then(|page| page.events.iter().find(|event| event.id == id)));
							if let Some(event) = event { ui.strong(&event.draft.name); }
							else { ui.strong(crate::i18n::translate_args("event-confirm-id", &[("id", &id.to_string())])); }
							if let Some(when) = &occurrence {
								ui.label(crate::i18n::translate_args("event-confirm-occurrence", &[("time", when)]));
							} else if event.is_some_and(|event| event.draft.recurrence.is_some()) {
								design_event_series_scope(ui, action);
							}
						}
						ui.label(crate::i18n::translate(match action {
							Action::Delete(_) => "event-confirm-delete",
							Action::EditOccurrence { canceled: true, .. } => {
								"event-confirm-cancel-occurrence"
							}
							Action::EditOccurrence { .. } => "event-confirm-update-occurrence",
							Action::RestoreOccurrence { .. } => "event-confirm-restore-occurrence",
							Action::Status { status: 4, .. } => "event-confirm-cancel",
							Action::Status { status: 3, .. } => "event-confirm-end",
							_ => "event-confirm-start",
						}));
						if !allowed {
							ui.small(crate::i18n::translate("event-confirm-changed-warning"));
						}
						return;
					}
					if occurrence {
						self.occurrence_editor(ui, state, guild);
						return;
					}
					if let Some(draft) = &self.occurrence_draft {
						let here = draft.before.guild == guild;
						ui.label(crate::i18n::translate_args("event-draft-saved-name", &[("name", &draft.before.draft.name)]));
							if here && crate::design::text_action(ui, "event-occurrence-continue").clicked() {
							self.browsing_occurrence = false;
						} else if !here {
							crate::design::hint(ui, "event-occurrence-different-server");
						}
						if !state.community.pending() && crate::design::text_action(ui, "event-occurrence-discard").clicked() {
							self.occurrence_draft = None;
						}
					}
					if let Some(draft) = &self.draft {
						let untitled = crate::i18n::translate("event-draft-untitled");
							let saved = if draft.name.trim().is_empty() { untitled.as_str() } else { &draft.name };
							let owner = state.guild(draft.guild).map_or_else(|| draft.guild.to_string(), |server| server.name.clone());
							ui.label(crate::i18n::translate_args("event-draft-saved-scope", &[("name", saved), ("server", &owner)]));
							if draft.guild == guild {
								if crate::design::text_action(ui, "server-events-continue").clicked() {
								self.browsing_draft = false;
							}
						} else {
							crate::design::hint(ui, "server-events-different-server");
							if crate::design::text_action(ui, "server-events-discard-draft").clicked() {
								self.draft = None;
							}
						}
					}
					ui.separator();
					ui.horizontal_wrapped(|ui| {
						ui.label(crate::i18n::translate("event-link-label"));
						let inputs=self.inputs.get_or_insert_with(||TextInputStates::new(egui::Id::unique("community-inputs"),8));
						owned_input(inputs,ui.add(
							egui::TextEdit::singleline(&mut self.link)
								.id(egui::Id::unique(("community-event-link",self.generation,guild)))
								.char_limit(128)
								.hint_text("https://discord.com/events/server/event"),
						));
						if stage_button(ui, !state.community.pending(), "event-open", false) {
							if let Some((linked, id)) = event_link(self.link.trim()) {
								if linked == guild {
									self.link_error = None;
									self.selected = Some(id);
									submit(state, guild, Action::GetEvent(id), commands);
								} else {
									self.link_error = Some("event-link-open-server-first");
								}
							} else {
								self.link_error = Some("event-link-invalid");
							}
						}
					});
					if let Some(error) = self.link_error {
						ui.colored_label(
							crate::design::palette(ui).danger,
							crate::i18n::translate_if_key(error),
						);
					}
					if let Some(id) = self.selected {
						if crate::design::button(
							ui,
							"event-all-events",
							crate::design::ButtonKind::Neutral,
						)
						.clicked()
						{
							self.selected = None;
						}
						let event = state
							.community
							.events
							.as_ref()
							.filter(|p| p.guild == guild)
							.and_then(|p| {
								p.events
									.iter()
									.find(|e| e.id == id && state.event_visible(e))
							})
							.cloned();
						if let Some(event) = event {
							self.detail(ui, state, event, commands, avatars);
						} else if !state.community.pending() {
							ui.label(crate::i18n::translate("event-unavailable"));
						}
						return;
					}
					let events = state
						.community
						.events
						.as_ref()
						.filter(|p| p.guild == guild)
						.map(|p| p.events.as_slice())
						.unwrap_or(&[]);
					if !events.iter().any(|event| state.event_visible(event)) && !state.community.pending() {
						ui.label(crate::i18n::translate(
							if state.community.error.is_some() || state.community.events.is_none() {
								"event-list-unavailable"
							} else {
								"event-list-empty"
							},
						));
					}
					let mut menu_action = None;
					for event in events.iter().filter(|e| state.event_visible(e)) {
						ui.push_id(event.id, |ui| {
							let colors = crate::design::palette(ui);
							let card_id = ui.scope_id().with(("event-card", event.id));
							let prev_rect = ui.data(|d| d.get_temp::<egui::Rect>(card_id));
							let card_resp = prev_rect.map(|rect| {
								ui.interact(rect, card_id, egui::Sense::click())
							});
							let hovered = card_resp
								.as_ref()
								.is_some_and(|r| r.hovered() || r.has_focus());
							let mut menu_clicked = false;
							let card = egui::Frame::new()
								.fill(colors.base)
								.stroke(if hovered {
									egui::Stroke::new(1.0, colors.accent.gamma_multiply(0.45))
								} else {
									egui::Stroke::NONE
								})
								.corner_radius(crate::design::RADIUS_OVERLAY)
								.inner_margin(10)
								.show(ui, |ui| {
									ui.set_width(ui.available_width());
									if let Some(hash) = &event.image {
										let width = ui.available_width().max(120.0);
										let (rect, _) = ui.allocate_exact_size(
											egui::vec2(width, 112.0),
											egui::Sense::hover(),
										);
										avatars.paint_cover_art(
											ui,
											format!("event-cover-{}-{hash}", event.id),
											rect,
											crate::design::inner_radius(
												crate::design::RADIUS_OVERLAY,
												10,
											),
											state.demo,
										);
										ui.add_space(6.0);
									}
									ui.allocate_ui_with_layout(
										egui::vec2(ui.available_width(), 28.0),
										egui::Layout::right_to_left(egui::Align::Center),
										|ui| {
											if let Some(action) = Self::event_menu(ui, state, event) {
												menu_action = Some((event.clone(), action));
												menu_clicked = true;
											}
											ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
												let title = crate::design::semibold(ui, &event.draft.name, crate::design::FONT_CHAT);
												if ui.add(egui::Button::new(title).frame(false).truncate()).on_hover_text(&event.draft.name).clicked() {
													self.selected = Some(event.id);
												}
											});
										},
									);
									ui.label(time_label(event.draft.start));
								});
							ui.data_mut(|d| d.insert_temp(card_id, card.response.rect));
							if let Some(resp) = card_resp {
								resp.widget_info(|| {
									egui::WidgetInfo::labeled(
										egui::Role::Button,
										ui.is_enabled(),
										&event.draft.name,
									)
								});
								if resp.clicked() && !menu_clicked {
									self.selected = Some(event.id);
								}
							}
						});
					}
					if let Some((event, action)) = menu_action {
						self.selected = Some(event.id);
						self.apply_event_menu(state, event, action, commands);
					}
				});
				body.footer(|ui| {
					use crate::dialog::{self, Action as Tone};
					if self.replacement.is_some() {
						if ui.add_enabled_ui(!state.community.pending(), |ui| dialog::action(ui, "event-draft-replace", Tone::Danger)).inner.clicked()
							&& let Some(replacement) = self.replacement.take()
						{
							match replacement {
								DraftReplacement::Event(next) => {
									self.selected = next.before.as_ref().map(|event| event.id);
									self.draft = Some(*next);
									self.browsing_draft = false;
									self.browsing_occurrence = true;
								}
								DraftReplacement::Occurrence(next) => {
									self.occurrence_draft = Some(*next);
									self.browsing_occurrence = false;
								}
							}
						}
						if dialog::action(ui, "event-draft-keep", Tone::Neutral).clicked() {
							self.replacement = None;
						}
						false
					} else if let Some(action) = confirm {
						let tone = if matches!(
							action,
							Action::Delete(_)
								| Action::Status { status: 4, .. }
								| Action::EditOccurrence { canceled: true, .. }
						) {
							Tone::Danger
						} else {
							Tone::Primary
						};
						let confirm_key = match action {
							Action::Delete(_) => "event-menu-delete",
							Action::Status { status: 2, .. } => "event-menu-start",
							Action::Status { status: 3, .. } => "event-menu-end",
							Action::Status { status: 4, .. }
							| Action::EditOccurrence { canceled: true, .. } => "event-menu-cancel",
							_ => "event-action-confirm",
						};
						if ui
							.add_enabled_ui(!state.community.pending() && allowed, |ui| {
								dialog::action(ui, confirm_key, tone)
							})
							.inner
							.clicked()
						{
							let saved = occurrence && matches!(&action, Action::EditOccurrence { before, original, .. }
								if self.occurrence_draft.as_ref().is_some_and(|draft| draft.before.id == before.id && draft.original == *original));
							let request = submit(state, guild, action, commands);
							self.submitted = request.map(|r| (r, if saved { SavedDraft::Occurrence } else { SavedDraft::Confirmation }));
						}
						if !state.community.pending() && dialog::action(ui, "event-action-back", Tone::Neutral).clicked() {
							self.confirm = None;
						}
						false
					} else if occurrence {
						let action = self.occurrence_draft.as_ref().and_then(|editor| editor.action().ok())
							.filter(|action| state.community_action_allowed(guild, action));
						if ui
							.add_enabled_ui(
								!state.community.pending()
									&& !state.community.stale
									&& !state.community.needs_refresh
									&& action.is_some(),
								|ui| dialog::action(ui, "event-occurrence-review", Tone::Primary),
							)
							.inner
							.clicked()
						{
							self.confirm = action;
						}
						if dialog::action(ui, "event-action-back", Tone::Neutral).clicked() {
							self.browsing_occurrence = true;
						}
						false
					} else {
						dialog::action(ui, "server-events-done", Tone::Neutral).clicked()
					}
				})
			});
		if response.close && self.replacement.is_some() {
			self.replacement = None;
		} else if response.close && self.confirm.is_some() {
			if !state.community.pending() {
				self.confirm = None;
			}
		} else if response.close && occurrence {
			self.browsing_occurrence = true;
		} else if response.close || response.inner {
			self.guild = None;
			state.close_events();
		}
	}

	fn detail(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		event: ScheduledEvent,
		commands: &mut Vec<Command>,
		avatars: &mut crate::avatars::Avatars,
	) {
		let guild = event.guild;
		if let Some(hash) = &event.image {
			let width = ui.available_width().max(120.0);
			let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 160.0), egui::Sense::hover());
			avatars.paint_cover_art(
				ui,
				format!("event-cover-{}-{hash}", event.id),
				rect,
				8,
				state.demo,
			);
			ui.add_space(6.0);
		}
		ui.heading(&event.draft.name);
		ui.label(event_status(event.status));
		ui.label(time_label(event.draft.start));
		if let Some(end) = event.draft.end {
			ui.label(crate::i18n::translate_args(
				"event-ends-at",
				&[("time", &time_label(end))],
			));
		}
		if let Some(r) = &event.draft.recurrence {
			let frequency = crate::i18n::translate(match r.frequency {
				0 => "event-frequency-yearly",
				1 => "event-frequency-monthly",
				2 => "event-frequency-weekly",
				_ => "event-frequency-daily",
			});
			ui.label(crate::i18n::translate_args(
				"event-repeats-schedule",
				&[
					("frequency", &frequency),
					("interval", &r.interval.to_string()),
				],
			));
		}
		if let Some(channel) = event.draft.channel {
			ui.label(
				state
					.channel(channel)
					.map(|c| {
						crate::i18n::translate_args("event-in-channel", &[("channel", &c.name)])
					})
					.unwrap_or_else(|| crate::i18n::translate("event-channel-unavailable")),
			);
		} else {
			ui.label(&event.draft.location);
		}
		if !event.draft.description.is_empty() {
			ui.label(&event.draft.description);
		}
		ui.horizontal_wrapped(|ui| {
			if let Some(count) = event.user_count {
				ui.small(crate::i18n::translate_args(
					"event-interested-count",
					&[("count", &count.to_string())],
				));
			}
			let users_open = self.interested_open == Some(event.id);
			let label = if users_open {
				"event-hide-interested"
			} else {
				"event-view-interested"
			};
			if stage_button(ui, !state.community.pending(), label, false) {
				if users_open {
					self.interested_open = None;
				} else {
					self.interested_open = Some(event.id);
					let loaded = state
						.community
						.event_users
						.as_ref()
						.is_some_and(|(g, e, _)| *g == guild && *e == event.id);
					if !loaded {
						submit(state, guild, Action::ListUsers(event.id), commands);
					}
				}
			}
		});
		if self.interested_open == Some(event.id) {
			egui::Frame::new()
				.fill(crate::design::palette(ui).base)
				.corner_radius(8)
				.inner_margin(8)
				.show(ui, |ui| {
					ui.set_width(ui.available_width());
					match state
						.community
						.event_users
						.as_ref()
						.filter(|(g, e, _)| *g == guild && *e == event.id)
					{
						Some((_, _, users)) if users.is_empty() => {
							ui.small(crate::i18n::translate("event-interested-empty"));
						}
						Some((_, _, users)) => {
							egui::ScrollArea::vertical()
								.id_salt(("event-interested-users", event.id))
								.max_height(180.0)
								.show(ui, |ui| {
									for entry in users {
										ui.horizontal(|ui| {
											avatars.show(ui, &entry.user, 24.0, state.demo);
											let display = entry
												.nick
												.as_deref()
												.unwrap_or(entry.user.name.as_str());
											ui.label(display);
											if let Some(username) = entry.user.username.as_deref()
												&& display != username
											{
												ui.small(
													egui::RichText::new(format!("@{username}"))
														.color(crate::design::palette(ui).muted),
												);
											}
										});
									}
								});
						}
						None => {
							ui.horizontal(|ui| {
								ui.add(crate::design::Busy::new());
								ui.small(crate::i18n::translate("event-loading"));
							});
						}
					}
				});
		}
		let subscribed = state.community.events.as_ref().and_then(|p| {
			p.subscriptions
				.as_ref()
				.and_then(|s| {
					s.iter()
						.find(|s| s.event == event.id && s.occurrence.is_none())
						.map(|s| s.interested)
				})
				.or(p.subscriptions_complete.then_some(false))
		});
		let ready =
			!state.community.pending() && !state.community.stale && !state.community.needs_refresh;
		ui.horizontal_wrapped(|ui| {
			if matches!(event.status, 1 | 2) {
				if stage_button(
					ui,
					ready,
					if subscribed == Some(true) {
						"event-rsvp-interested-checked"
					} else {
						"event-rsvp-interested"
					},
					false,
				) {
					submit(
						state,
						guild,
						Action::Rsvp {
							event: event.id,
							interested: true,
						},
						commands,
					);
				}
				if stage_button(ui, ready, "event-rsvp-not-interested", false) {
					submit(
						state,
						guild,
						Action::Rsvp {
							event: event.id,
							interested: false,
						},
						commands,
					);
				}
			}
			if crate::design::button(ui, "event-copy-link", crate::design::ButtonKind::Outline)
				.clicked()
			{
				ui.ctx().copy_text(event.link());
			}
			if let Some(channel) = event.draft.channel
				&& event.status == 2
				&& stage_button(
					ui,
					state.can_call(channel),
					if state.is_stage(channel) {
						"voice-join-audience"
					} else {
						"event-join-voice"
					},
					true,
				) {
				if let Some(c) = state.select(channel) {
					commands.push(c);
				}
				if let Some(c) = state.start_call(channel, false) {
					commands.push(c);
				}
			}
		});
		if subscribed.is_none() {
			ui.small(crate::i18n::translate("event-rsvp-unavailable-hint"));
		}
		self.occurrences(ui, state, &event, commands);
		if let Some(action) = Self::event_menu(ui, state, &event) {
			self.apply_event_menu(state, event, action, commands);
		}
	}

	fn event_menu(
		ui: &mut egui::Ui,
		state: &State,
		event: &ScheduledEvent,
	) -> Option<EventMenuAction> {
		if !state.can_manage_event(event) {
			return None;
		}
		let ready =
			!state.community.pending() && !state.community.stale && !state.community.needs_refresh;
		let button = crate::icons::button(
			ui,
			crate::icons::Icon::More,
			28.0,
			&crate::i18n::translate("event-more-options"),
		);
		let mut selected = None;
		egui::Popup::menu(&button).show(|ui| {
			let actions = [
				(
					EventMenuAction::Edit,
					"server-events-edit",
					matches!(event.status, 1 | 2),
				),
				(
					EventMenuAction::Start,
					"event-menu-start",
					event.status == 1,
				),
				(
					EventMenuAction::Cancel,
					"event-menu-cancel",
					event.status == 1,
				),
				(EventMenuAction::End, "event-menu-end", event.status == 2),
				(EventMenuAction::Delete, "event-menu-delete", true),
			];
			for (action, label, visible) in actions {
				if visible
					&& ui
						.add_enabled(ready, egui::Button::new(crate::i18n::translate(label)))
						.clicked()
				{
					selected = Some(action);
					ui.close();
				}
			}
		});
		selected
	}

	fn apply_event_menu(
		&mut self,
		state: &mut State,
		event: ScheduledEvent,
		action: EventMenuAction,
		commands: &mut Vec<Command>,
	) {
		let guild = event.guild;
		match action {
			EventMenuAction::Edit => {
				if self
					.draft
					.as_ref()
					.and_then(|draft| draft.before.as_ref())
					.is_some_and(|before| before.guild == guild && before.id == event.id)
				{
					self.browsing_draft = false;
				} else if self.draft.is_some() {
					self.replacement = Some(DraftReplacement::Event(Box::new(Editor::new(
						guild,
						Some(event.clone()),
					))));
				} else {
					self.draft = Some(Editor::new(guild, Some(event.clone())));
					self.browsing_draft = false;
				}
			}
			EventMenuAction::Start => {
				if event.draft.entity_type == 1
					&& let Some(channel) = event.draft.channel
				{
					if !self.open_stage_editor(
						state,
						channel,
						event.draft.name.clone(),
						Some(event.id),
					) {
						return;
					}
					submit(
						state,
						guild,
						Action::GetStage {
							channel,
							call_request: state
								.voice
								.active
								.as_ref()
								.filter(|c| c.channel == channel)
								.map(|c| c.request),
						},
						commands,
					);
				} else {
					self.confirm = Some(Action::Status {
						event: event.id,
						status: 2,
					});
				}
			}
			EventMenuAction::Cancel => {
				self.confirm = Some(Action::Status {
					event: event.id,
					status: 4,
				})
			}
			EventMenuAction::End => {
				self.confirm = Some(Action::Status {
					event: event.id,
					status: 3,
				})
			}
			EventMenuAction::Delete => self.confirm = Some(Action::Delete(event.id)),
		}
	}

	fn occurrences(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		event: &ScheduledEvent,
		commands: &mut Vec<Command>,
	) {
		let Some(rule) = &event.draft.recurrence else {
			return;
		};
		if !rule.writable() {
			ui.small(crate::i18n::translate("event-recurrence-service-only"));
			return;
		}
		let after = if event.status == 2 {
			event.draft.start
		} else {
			OffsetDateTime::now_utc().unix_timestamp()
		};
		let mut occurrences = rule.upcoming(after, 8);
		for exception in &event.exceptions {
			if let Some(original) = occurrence_time(exception.id)
				&& !occurrences.contains(&original)
			{
				occurrences.push(original);
			}
		}
		occurrences.sort_unstable();
		let ready =
			!state.community.pending() && !state.community.stale && !state.community.needs_refresh;
		let occurrences_id =
			egui::Id::unique(("event-occurrences-open", self.generation, event.id));
		let occurrences_label = crate::i18n::translate("event-occurrences-heading");
		if section_disclosure(ui, occurrences_id, &occurrences_label) {
			egui::ScrollArea::vertical()
				.max_height(240.0)
				.show(ui, |ui| {
					for original in occurrences {
						let Some(id) = occurrence_id(original) else {
							continue;
						};
						let exception = event.exceptions.iter().find(|e| e.id == id);
						let canceled = exception.is_some_and(|e| e.canceled);
						egui::Frame::group(ui.style()).show(ui, |ui| {
							ui.label(time_label(
								exception.and_then(|e| e.start).unwrap_or(original),
							));
							if canceled {
								ui.label(crate::i18n::translate("event-occurrence-canceled"));
							} else if exception.is_some() {
								ui.small(crate::i18n::translate_args(
									"event-occurrence-originally",
									&[("time", &time_label(original))],
								));
							}
							let subscriptions = state
								.community
								.events
								.as_ref()
								.and_then(|p| p.subscriptions.as_ref());
							let response = subscriptions.and_then(|s| {
								s.iter()
									.find(|s| s.event == event.id && s.occurrence == Some(id))
							});
							ui.small(crate::i18n::translate(match response {
								Some(s) if s.interested => "event-occurrence-rsvp-interested",
								Some(_) => "event-occurrence-rsvp-skipping",
								None if state
									.community
									.events
									.as_ref()
									.is_some_and(|p| p.subscriptions_complete) =>
								{
									"event-occurrence-rsvp-series"
								}
								None => "event-occurrence-rsvp-unavailable",
							}));
							let has_override = response.is_some();
							ui.horizontal_wrapped(|ui| {
								if !canceled && matches!(event.status, 1 | 2) {
									for (interested, label) in [
										(true, "event-occurrence-interested-action"),
										(false, "event-occurrence-skip-action"),
									] {
										if stage_button(ui, ready, label, false) {
											submit(
												state,
												event.guild,
												Action::RsvpOccurrence {
													event: event.id,
													occurrence: id,
													interested,
												},
												commands,
											);
										}
									}
									if has_override
										&& stage_button(
											ui,
											ready,
											"event-occurrence-use-series",
											false,
										) {
										submit(
											state,
											event.guild,
											Action::ResetOccurrenceRsvp {
												event: event.id,
												occurrence: id,
											},
											commands,
										);
									}
								}
								if state.can_manage_event(event) && matches!(event.status, 1 | 2) {
									if stage_button(
										ui,
										ready && self.replacement.is_none(),
										"event-occurrence-edit",
										false,
									) {
										if self.occurrence_draft.as_ref().is_some_and(|old| {
											old.before.guild == event.guild
												&& old.before.id == event.id && old.original == original
										}) {
											self.browsing_occurrence = false;
										} else if self.occurrence_draft.is_some() {
											self.replacement =
												Some(DraftReplacement::Occurrence(Box::new(
													OccurrenceEditor::new(event.clone(), original),
												)));
										} else {
											self.occurrence_draft = Some(OccurrenceEditor::new(
												event.clone(),
												original,
											));
											self.browsing_occurrence = false;
										}
									}
									if !canceled
										&& stage_button(ui, ready, "event-occurrence-cancel", false)
									{
										self.confirm = Some(Action::EditOccurrence {
											before: event.clone(),
											original,
											canceled: true,
											start: exception.and_then(|e| e.start),
											end: exception.and_then(|e| e.end),
										});
									}
									if exception.is_some()
										&& stage_button(
											ui,
											ready,
											"event-occurrence-restore",
											false,
										) {
										self.confirm = Some(Action::RestoreOccurrence {
											before: event.clone(),
											exception: id,
										});
									}
								}
							});
						});
					}
				});
		}
	}
	fn occurrence_editor(&mut self, ui: &mut egui::Ui, state: &State, guild: Id) {
		let Some(editor) = &mut self.occurrence_draft else {
			return;
		};
		if editor.before.guild != guild {
			ui.label(crate::i18n::translate("event-occurrence-other-server"));
			return;
		}
		ui.heading(crate::i18n::translate("event-occurrence-editor-title"));
		ui.label(crate::i18n::translate_args(
			"event-occurrence-original-schedule",
			&[("time", &time_label(editor.original))],
		));
		Self::clock_fields(
			ui,
			&mut editor.inputs,
			"start",
			"event-clock-start",
			&mut editor.start,
		);
		Self::clock_fields(
			ui,
			&mut editor.inputs,
			"end",
			"event-clock-end",
			&mut editor.end,
		);
		crate::design::switch(
			ui,
			"event-occurrence-cancel-checkbox",
			None,
			&mut editor.canceled,
		);
		let current = state
			.community
			.events
			.as_ref()
			.filter(|p| p.guild == guild)
			.and_then(|p| p.events.iter().find(|event| event.id == editor.before.id));
		if current != Some(&editor.before) {
			crate::design::hint(ui, "event-draft-changed-review");
			if !state.community.pending()
				&& !state.community.stale
				&& !state.community.needs_refresh
				&& let Some(current) = current
					.filter(|event| state.can_manage_event(event) && matches!(event.status, 1 | 2))
			{
				let baseline = OccurrenceEditor::new(editor.before.clone(), editor.original);
				let mut latest = OccurrenceEditor::new(current.clone(), editor.original);
				if editor.start != baseline.start {
					latest.start.clone_from(&editor.start);
				}
				if editor.end != baseline.end {
					latest.end.clone_from(&editor.end);
				}
				if editor.canceled != baseline.canceled {
					latest.canceled = editor.canceled;
				}
				if latest
					.action()
					.is_ok_and(|action| state.community_action_allowed(guild, &action))
					&& crate::design::text_action(ui, "event-draft-reapply").clicked()
				{
					*editor = latest;
				}
			}
		}
		if let Err(error) = editor.action() {
			crate::design::hint(ui, error);
		}
	}

	fn editor(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		guild: Id,
		commands: &mut Vec<Command>,
		avatars: &mut crate::avatars::Avatars,
	) {
		let Some(editor) = self.draft.as_mut() else {
			return;
		};
		let event_id = editor.before.as_ref().map(|event| event.id);
		let creating = event_id.is_none();
		let step = editor.step;
		let title = crate::i18n::translate(if event_id.is_some() {
			"server-events-edit"
		} else {
			"server-events-create"
		});
		let server = state
			.guild(guild)
			.map_or_else(String::new, |guild| guild.name.clone());
		let response = crate::dialog::Dialog::new(
			("server-event-editor", state.generation, guild, event_id),
			title,
		)
		.subtitle(server)
		.width(600.0)
		.show(ctx, |body| {
			body.scroll(280.0, |ui| {
				if !creating {
					Self::event_location_fields(editor, ui, state, guild);
					Self::event_details_fields(editor, ui, state.demo, avatars);
					return;
				}
				ui.heading(crate::i18n::translate(match step {
					CreateStep::Location => "event-create-where",
					CreateStep::Details => "event-create-details",
					CreateStep::Review => "event-create-review",
				}));
				match step {
					CreateStep::Location => Self::event_location_fields(editor, ui, state, guild),
					CreateStep::Details => {
						Self::event_details_fields(editor, ui, state.demo, avatars)
					}
					CreateStep::Review => Self::event_review(editor, ui, state),
				}
			});
			let location_ready = editor.create_location_ready(state);
			if creating && step == CreateStep::Location && !location_ready {
				body.content(|ui| crate::design::hint(ui, "event-create-choose-location"));
			}
			let built = if state.community.stale || state.community.needs_refresh {
				Err("server-events-save-stale")
			} else if !state.demo && !state.gateway_connected {
				Err("server-events-save-offline")
			} else if editor.before.as_ref().is_some_and(|before| {
				!state
					.community
					.events
					.as_ref()
					.is_some_and(|page| page.guild == guild && page.events.contains(before))
			}) {
				Err("server-events-save-changed")
			} else {
				editor.draft().and_then(|draft| {
					let action = if let Some(before) = &editor.before {
						Action::Edit {
							before: before.clone(),
							after: draft,
						}
					} else {
						Action::Create(draft)
					};
					state
						.community_action_allowed(guild, &action)
						.then_some(action)
						.ok_or("server-events-save-denied")
				})
			};
			body.content(|ui| {
				if let Some(error) = state.community.error {
					crate::dialog::notice(ui, crate::dialog::Level::Warning, error);
				}
				if (!creating || step != CreateStep::Location)
					&& let Err(error) = &built
				{
					crate::design::hint(ui, error);
					if *error == "server-events-save-changed"
						&& !state.community.pending()
						&& let Some(current) = state
							.community
							.events
							.as_ref()
							.filter(|page| page.guild == guild)
							.and_then(|page| {
								page.events.iter().find(|event| Some(event.id) == event_id)
							})
							.filter(|event| {
								state.can_manage_event(event) && matches!(event.status, 1 | 2)
							}) && crate::design::text_action(ui, "event-draft-reapply").clicked()
					{
						editor.reapply_on(current.clone());
					}
				}
				if state.community.pending() {
					ui.horizontal(|ui| {
						ui.add(crate::design::Busy::new());
						ui.label(crate::i18n::translate("server-events-working"));
					});
				}
			});
			body.footer(|ui| {
				use crate::dialog::{Action as Button, action};
				let pending = state.community.pending();
				let primary = match (creating, step) {
					(false, _) => "server-events-save",
					(true, CreateStep::Review) => "server-events-create",
					(true, _) => "event-create-next",
				};
				let ready = if creating && step == CreateStep::Location {
					location_ready
				} else {
					built.is_ok()
				};
				let picked = ui
					.add_enabled_ui(!pending && ready, |ui| {
						action(ui, primary, Button::Primary).clicked()
					})
					.inner;
				let discard = ui
					.add_enabled_ui(!pending, |ui| {
						action(ui, "server-events-discard-draft", Button::Neutral).clicked()
					})
					.inner;
				let refresh = ui
					.add_enabled_ui(!pending && (state.demo || state.gateway_connected), |ui| {
						action(ui, "server-events-refresh", Button::Neutral).clicked()
					})
					.inner;
				let back = ui
					.add_enabled_ui(!pending, |ui| {
						action(ui, "server-events-back", Button::Neutral).clicked()
					})
					.inner;
				let (next, submit) = match (creating, step, picked, back) {
					(true, CreateStep::Location, true, _) => (Some(CreateStep::Details), None),
					(true, CreateStep::Details, true, _) => (Some(CreateStep::Review), None),
					(true, CreateStep::Details, _, true) => (Some(CreateStep::Location), None),
					(true, CreateStep::Review, _, true) => (Some(CreateStep::Details), None),
					(_, _, true, _) => (None, built.ok()),
					_ => (None, refresh.then_some(Action::ListEvents)),
				};
				(discard, back && next.is_none(), next, submit)
			})
		});
		let (discard, back, next, action) = response.inner;
		if response.close {
			self.guild = None;
			state.close_events();
		} else if discard {
			self.draft = None;
		} else if back {
			self.browsing_draft = true;
		} else if let Some(step) = next {
			editor.step = step;
		} else if let Some(action) = action {
			let write = action.write();
			let request = submit(state, guild, action, commands);
			if write {
				self.submitted = request.map(|request| (request, SavedDraft::Event));
			}
		}
	}
	fn event_review(editor: &Editor, ui: &mut egui::Ui, state: &State) {
		if let Ok(draft) = editor.draft() {
			ui.strong(&draft.name);
			if let Some(channel) = draft.channel {
				if let Some(channel) = state.channel(channel).filter(|c| state.can_view(c.id)) {
					ui.label(&channel.name);
				}
			} else {
				ui.label(&draft.location);
			}
			ui.label(time_label(draft.start));
			if let Some(end) = draft.end {
				ui.label(crate::i18n::translate_args(
					"event-create-end",
					&[("time", &time_label(end))],
				));
			}
			if draft.recurrence.is_some() {
				ui.label(crate::i18n::translate("event-create-repeats"));
			}
			if !draft.description.is_empty() {
				ui.label(&draft.description);
			}
		}
	}
	fn event_location_fields(editor: &mut Editor, ui: &mut egui::Ui, state: &State, guild: Id) {
		ui.horizontal_wrapped(|ui| {
			for (kind, label) in [
				(1, "event-location-stage"),
				(2, "event-location-voice"),
				(3, "event-location-external"),
			] {
				let enabled = editor.before.is_some() || can_create_event_type(state, guild, kind);
				ui.add_enabled_ui(enabled, |ui| {
					if ui
						.selectable_value(
							&mut editor.entity_type,
							kind,
							crate::i18n::translate(label),
						)
						.changed() && editor.before.is_none()
					{
						editor.channel = None;
					}
				});
			}
		});
		if editor.entity_type == 3 {
			ui.label(crate::i18n::translate("event-location-label"));
			let id = editor.inputs.id("location");
			owned_input(
				&mut editor.inputs,
				ui.add(
					egui::TextEdit::singleline(&mut editor.location)
						.id(id)
						.char_limit(100)
						.desired_width(f32::INFINITY),
				),
			);
		} else {
			let choose = crate::i18n::translate("event-choose-channel");
			egui::ComboBox::from_id_salt("event-channel")
				.selected_text(
					editor
						.channel
						.and_then(|id| state.channel(id))
						.map_or(choose.as_str(), |c| c.name.as_str()),
				)
				.show_ui(ui, |ui| {
					for c in state.channels.iter().filter(|c| {
						c.guild == Some(guild)
							&& c.kind == if editor.entity_type == 1 { 13 } else { 2 }
							&& state.can_view(c.id)
							&& (editor.before.is_some()
								|| state.can_create_event_at(guild, editor.entity_type, Some(c.id)))
					}) {
						ui.selectable_value(&mut editor.channel, Some(c.id), &c.name);
					}
				});
		}
	}
	fn event_details_fields(
		editor: &mut Editor,
		ui: &mut egui::Ui,
		demo: bool,
		avatars: &mut crate::avatars::Avatars,
	) {
		ui.label(crate::i18n::translate("event-name-label"));
		let id = editor.inputs.id("name");
		owned_input(
			&mut editor.inputs,
			ui.add(
				egui::TextEdit::singleline(&mut editor.name)
					.id(id)
					.char_limit(100)
					.desired_width(f32::INFINITY),
			),
		);
		ui.label(crate::i18n::translate("event-description-label"));
		let id = editor.inputs.id("description");
		owned_input(
			&mut editor.inputs,
			ui.add(
				egui::TextEdit::multiline(&mut editor.description)
					.id(id)
					.char_limit(1000)
					.desired_rows(3)
					.desired_width(f32::INFINITY),
			),
		);
		ui.label(crate::i18n::translate("event-cover-label"));
		let existing_cover = editor
			.before
			.as_ref()
			.and_then(|event| event.image.as_ref().map(|hash| (event.id, hash.as_str())));
		let has_cover = match &editor.image_patch {
			model::Patch::Value(_) => true,
			model::Patch::Null => false,
			model::Patch::Absent => existing_cover.is_some(),
		};
		if let Some(texture) = &editor.cover_preview {
			let width = ui.available_width().clamp(160.0, 360.0);
			let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 120.0), egui::Sense::hover());
			crate::emoji_picker::paint_cover(ui, rect, (texture.id(), texture.size()), 8);
		} else if editor.image_patch == model::Patch::Absent
			&& let Some((event_id, hash)) = existing_cover
		{
			let width = ui.available_width().clamp(160.0, 360.0);
			let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 120.0), egui::Sense::hover());
			avatars.paint_cover_art(ui, format!("event-cover-{event_id}-{hash}"), rect, 8, demo);
		}
		ui.horizontal_wrapped(|ui| {
			if ui
				.add_enabled(
					!editor.cover_pending,
					egui::Button::new(crate::i18n::translate("event-cover-upload")),
				)
				.clicked()
			{
				editor.cover_pick = true;
			}
			if has_cover
				&& ui
					.add_enabled(
						!editor.cover_pending,
						egui::Button::new(crate::i18n::translate("event-cover-remove")),
					)
					.clicked()
			{
				editor.cover_preview = None;
				editor.cover_error = None;
				editor.image_patch = if existing_cover.is_some() {
					model::Patch::Null
				} else {
					model::Patch::Absent
				};
			}
			if editor.cover_pending {
				ui.add(crate::design::Busy::new());
			}
		});
		if let Some(error) = editor.cover_error {
			ui.colored_label(crate::design::palette(ui).danger, error);
		}
		Self::clock_fields(
			ui,
			&mut editor.inputs,
			"start",
			"event-clock-start",
			&mut editor.start,
		);
		Self::clock_fields(
			ui,
			&mut editor.inputs,
			"end",
			"event-clock-end",
			&mut editor.end,
		);
		let names = [
			"event-repeat-none",
			"event-repeat-keep",
			"event-repeat-daily",
			"event-repeat-weekdays",
			"event-repeat-weekly",
			"event-repeat-biweekly",
			"event-repeat-monthly-weekday",
			"event-repeat-yearly",
		];
		egui::ComboBox::from_id_salt("event-repeat")
			.selected_text(crate::i18n::translate(
				names[usize::from(editor.repeat.min(7))],
			))
			.show_ui(ui, |ui| {
				for (i, name) in names.iter().enumerate() {
					if i != 1
						|| editor
							.before
							.as_ref()
							.is_some_and(|e| e.draft.recurrence.is_some())
					{
						ui.selectable_value(
							&mut editor.repeat,
							i as u8,
							crate::i18n::translate(name),
						);
					}
				}
			});
		if editor.repeat != 0 {
			crate::design::hint(ui, "event-clock-recurrence");
			if let Ok(draft) = editor.draft()
				&& let Some(repeat) = draft.recurrence
			{
				for instant in repeat.upcoming(OffsetDateTime::now_utc().unix_timestamp(), 3) {
					ui.small(time_label(instant));
				}
			}
		}
	}
	fn clock_fields(
		ui: &mut egui::Ui,
		inputs: &mut TextInputStates,
		key: &str,
		label: &str,
		value: &mut String,
	) {
		use crate::i18n::{translate, translate_args};
		ui.strong(translate(label));
		let (day, rest) = value.split_once('T').unwrap_or((value.as_str(), ""));
		let zone_at = rest.find(['+', '-', 'Z', 'z']).unwrap_or(rest.len());
		let mut date = day.to_owned();
		let mut clock = rest[..zone_at].to_owned();
		let mut zone = rest[zone_at..].to_owned();
		let root = inputs.id(key);
		let changed = ui
			.horizontal_wrapped(|ui| {
				let each = |ui: &mut egui::Ui,
				            id: &str,
				            value: &mut String,
				            caption: &str,
				            hint: &str,
				            width: f32| {
					let name = ui.label(translate(caption));
					ui.add(
						egui::TextEdit::singleline(value)
							.id(root.with(id))
							.char_limit(24)
							.desired_width(width)
							.hint_text(hint),
					)
					.labelled_by(name.id)
				};
				let day = each(
					ui,
					"date",
					&mut date,
					"event-clock-date",
					"YYYY-MM-DD",
					86.0,
				);
				let time = each(ui, "time", &mut clock, "event-clock-time", "HH:MM", 62.0);
				let offset = each(ui, "zone", &mut zone, "event-clock-zone", "+00:00", 58.0);
				let changed = day.changed() || time.changed() || offset.changed();
				for response in [day, time, offset] {
					inputs.track(&response);
				}
				changed
			})
			.inner;
		let picked = crate::search::date_picker::event_pick(
			ui,
			root,
			key,
			crate::search::date_picker::parse_date(date.trim()),
		);
		if let Some(picked) = picked {
			date = picked.to_string();
		}
		let use_local = !zone.is_empty()
			&& !date.is_empty()
			&& !clock.is_empty()
			&& crate::design::text_action(ui, "event-clock-use-local").clicked();
		if use_local {
			zone.clear();
		}
		if changed || picked.is_some() || use_local {
			if date.trim().is_empty() && clock.trim().is_empty() && zone.trim().is_empty() {
				value.clear();
			} else {
				*value = format!("{}T{}{}", date.trim(), clock.trim(), zone.trim());
			}
		}
		if zone.is_empty() && !value.is_empty() {
			ui.small(translate_args(
				"event-clock-local-zone",
				&[("zone", &crate::local_time::timezone_label())],
			));
			if let Ok(candidates) = event_wall_time(value)
				&& let [early, late] = candidates.as_slice()
			{
				crate::design::hint(ui, "event-clock-fold");
				ui.horizontal_wrapped(|ui| {
					for option in [early, late] {
						let Ok(label) = option.format(&Rfc3339) else {
							continue;
						};
						let offset = option.offset().to_string();
						let offset = offset.get(..6).unwrap_or(&offset);
						if crate::design::button(
							ui,
							&translate_args("event-clock-choose-offset", &[("offset", offset)]),
							crate::design::ButtonKind::Outline,
						)
						.on_hover_text(&label)
						.clicked()
						{
							*value = label;
						}
					}
				});
			}
		}
		if !value.is_empty() {
			match parse_event_time(value) {
				Ok(at) => {
					ui.small(translate_args(
						"event-clock-local-preview",
						&[("time", &time_label(at))],
					));
				}
				Err(reason) if reason != "event-clock-fold" => {
					crate::design::hint(ui, reason);
				}
				_ => {}
			}
		}
	}

	pub fn stage_controls(
		&mut self,
		ui: &mut egui::Ui,
		state: &mut State,
		channel: Id,
		avatars: &mut crate::avatars::Avatars,
		commands: &mut Vec<Command>,
	) {
		if !state.is_stage(channel) || !state.can_view(channel) {
			return;
		}
		if self.generation != state.generation {
			*self = Self::default();
			self.generation = state.generation;
		}
		let Some(guild) = state.channel(channel).and_then(|c| c.guild) else {
			return;
		};
		if self.requested_stage != Some(channel) && !state.community.pending() {
			self.requested_stage = Some(channel);
			submit(
				state,
				guild,
				Action::GetStage {
					channel,
					call_request: state
						.voice
						.active
						.as_ref()
						.filter(|c| c.channel == channel)
						.map(|c| c.request),
				},
				commands,
			);
		}
		let colors = crate::design::palette(ui);
		let topic = state
			.community
			.stage
			.as_ref()
			.filter(|s| s.channel == channel)
			.map(|s| s.topic.clone());
		let heading = topic
			.as_deref()
			.map(str::to_owned)
			.unwrap_or_else(|| crate::i18n::translate("stage-channel"));
		ui.horizontal_top(|ui| {
			let heading_width =
				(ui.available_width() - 28.0 - ui.spacing().item_spacing.x).max(1.0);
			ui.allocate_ui_with_layout(
				egui::vec2(heading_width, 0.0),
				egui::Layout::top_down(egui::Align::Min),
				|ui| {
					ui.set_width(heading_width);
					ui.add(
						egui::Label::new(
							crate::design::semibold(ui, heading, 18.0).color(colors.text_strong),
						)
						.wrap(),
					);
				},
			);
			if ui
				.add_enabled_ui(!state.community.pending(), |ui| {
					crate::icons::button(
						ui,
						crate::icons::Icon::Reload,
						28.0,
						&crate::i18n::translate("stage-refresh"),
					)
				})
				.inner
				.clicked()
			{
				submit(
					state,
					guild,
					Action::GetStage {
						channel,
						call_request: state
							.voice
							.active
							.as_ref()
							.filter(|c| c.channel == channel)
							.map(|c| c.request),
					},
					commands,
				);
			}
		});
		let ready = !state.community.pending()
			&& !state.community.stage_stale
			&& !state.community.needs_refresh;
		let moderator_edit_label = if topic.is_some() {
			"stage-edit-topic"
		} else {
			"stage-start"
		};
		let mut open_editor = false;
		if let Some(error) = state.community.error {
			ui.colored_label(colors.danger, error);
		}
		let call = state
			.voice
			.active
			.as_ref()
			.filter(|c| c.channel == channel)
			.map(|c| (c.request, c.stage_role(), c.phase));
		if let Some((call_request, stage, phase)) = call {
			if !matches!(
				phase,
				client_core::voice::Phase::Connected | client_core::voice::Phase::Waiting
			) {
				if state.stage_moderator(channel) {
					stage_action_row(ui, |ui| {
						if stage_button(ui, ready, moderator_edit_label, topic.is_none()) {
							open_editor = true;
						}
					});
				}
				if phase == client_core::voice::Phase::Failed {
					crate::design::notice(
						ui,
						crate::design::Level::Warning,
						"stage-connection-failed",
					);
				} else {
					ui.label(crate::i18n::translate_if_key(phase.label()));
				}
				stage_privacy_row(ui);
				if open_editor {
					self.open_stage_editor(
						state,
						channel,
						topic.as_deref().unwrap_or_default().to_owned(),
						None,
					);
				}
				ui.separator();
				return;
			}
			if phase == client_core::voice::Phase::Waiting {
				ui.label(
					egui::RichText::new(crate::i18n::translate_if_key(phase.label()))
						.size(13.0)
						.color(colors.muted),
				);
			}
			let status_key = match stage {
				StageParticipation::Speaker => "stage-you-are-speaker",
				StageParticipation::Invited => "stage-invitation-hint",
				StageParticipation::Audience { requested: true } => "stage-request-sent",
				StageParticipation::Audience { requested: false } => "stage-audience-muted",
				StageParticipation::Unknown => "stage-waiting-for-state",
			};
			ui.add(
				egui::Label::new(
					egui::RichText::new(crate::i18n::translate(status_key))
						.size(13.0)
						.color(colors.muted),
				)
				.wrap(),
			);
			let has_primary_cta = matches!(
				stage,
				StageParticipation::Invited | StageParticipation::Audience { requested: false }
			);
			let mut action = None;
			stage_action_row(ui, |ui| {
				match stage {
					StageParticipation::Speaker => {
						if stage_button(ui, ready, "stage-move-audience", false) {
							action = Some(StageVoiceChange::Audience);
						}
					}
					StageParticipation::Invited => {
						if stage_button(ui, ready, "stage-accept-invitation", true) {
							action = Some(StageVoiceChange::AcceptInvitation);
						}
						if stage_button(ui, ready, "stage-decline", false) {
							action = Some(StageVoiceChange::Audience);
						}
					}
					StageParticipation::Audience { requested } => {
						if stage_button(
							ui,
							ready
								&& (requested
									|| state
										.permission(channel, model::permissions::REQUEST_TO_SPEAK)
										== Some(true)),
							if requested {
								"stage-cancel-request"
							} else {
								"stage-request-to-speak"
							},
							!requested,
						) {
							action = Some(StageVoiceChange::RequestToSpeak(!requested));
						}
					}
					StageParticipation::Unknown => {}
				}
				if stage != StageParticipation::Speaker
					&& state.permission(channel, model::permissions::MUTE_MEMBERS) == Some(true)
					&& stage_button(ui, ready, "stage-moderator-become-speaker", false)
				{
					action = Some(StageVoiceChange::BecomeSpeaker);
				}
				if state.stage_moderator(channel)
					&& stage_button(
						ui,
						ready,
						moderator_edit_label,
						topic.is_none() && !has_primary_cta,
					) {
					open_editor = true;
				}
			});
			if let Some(change) = action {
				submit(
					state,
					guild,
					Action::StageVoice {
						channel,
						call_request,
						change,
					},
					commands,
				);
			}
			stage_privacy_row(ui);

			let moderator =
				state.permission(channel, model::permissions::MUTE_MEMBERS) == Some(true);
			let own = state.user.as_ref().map(|u| u.id);
			let requests: Vec<_> = state
				.voice
				.roster
				.iter()
				.filter(|r| {
					r.channel == channel
						&& Some(r.participant.user) != own
						&& matches!(
							r.participant.stage,
							StageParticipation::Audience { requested: true }
						)
				})
				.take(64)
				.map(|r| {
					let name = r
						.member
						.as_ref()
						.map(|m| m.nick.as_deref().unwrap_or(&m.user.name).to_owned())
						.unwrap_or_else(|| r.participant.user.to_string());
					let user = r.member.as_ref().map(|m| m.user.clone());
					let is_mod = state.user_is_stage_moderator(channel, r.participant.user);
					(r.participant, user, name, is_mod)
				})
				.collect();
			if moderator {
				let req_label = crate::i18n::translate_args(
					"stage-requests-heading",
					&[("count", &requests.len().to_string())],
				);
				let req_id = egui::Id::unique(("stage-requests-open", self.generation, channel));
				if section_disclosure(ui, req_id, &req_label) {
					if requests.is_empty() {
						ui.small(crate::i18n::translate("stage-requests-empty"));
					} else {
						for (p, user, name, is_mod) in &requests {
							stage_action_row(ui, |ui| {
								if let Some(user) = user {
									avatars.show(ui, user, 22.0, state.demo);
								} else {
									crate::design::avatar(ui, name, 22.0);
								}
								crate::design::truncated_label(ui, name);
								if *is_mod {
									stage_mod_badge(ui);
								}
								if stage_button(ui, ready, "stage-invite-to-speak", false) {
									submit(
										state,
										guild,
										Action::StageVoice {
											channel,
											call_request,
											change: StageVoiceChange::Invite(p.user),
										},
										commands,
									);
								}
								if stage_button(ui, ready, "stage-dismiss-request", false) {
									submit(
										state,
										guild,
										Action::StageVoice {
											channel,
											call_request,
											change: StageVoiceChange::DismissRequest(p.user),
										},
										commands,
									);
								}
							});
						}
					}
				}
			}
			let audience_total = state
				.voice
				.roster
				.iter()
				.filter(|r| {
					r.channel == channel
						&& matches!(r.participant.stage, StageParticipation::Audience { .. })
				})
				.count();
			if audience_total > 0 {
				let aud_label = crate::i18n::translate_args(
					"stage-audience-heading",
					&[("count", &audience_total.to_string())],
				);
				let aud_id =
					egui::Id::unique(("stage-audience-grid-open", self.generation, channel));
				if section_disclosure(ui, aud_id, &aud_label) {
					let listeners: Vec<_> = state
						.voice
						.roster
						.iter()
						.filter(|r| {
							r.channel == channel
								&& matches!(
									r.participant.stage,
									StageParticipation::Audience { .. }
								)
						})
						.take(48)
						.map(|r| {
							let name = r
								.member
								.as_ref()
								.map(|m| m.nick.as_deref().unwrap_or(&m.user.name).to_owned())
								.unwrap_or_else(|| r.participant.user.to_string());
							let user = r.member.as_ref().map(|m| m.user.clone());
							let is_mod = state.user_is_stage_moderator(channel, r.participant.user);
							(user, name, is_mod)
						})
						.collect();
					ui.horizontal_wrapped(|ui| {
						ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
						for (user, name, is_mod) in &listeners {
							ui.allocate_ui_with_layout(
								egui::vec2(72.0, 56.0),
								egui::Layout::top_down(egui::Align::Center),
								|ui| {
									if let Some(user) = user {
										avatars.show(ui, user, 28.0, state.demo);
									} else {
										crate::design::avatar(ui, name, 28.0);
									}
									ui.add(
										egui::Label::new(
											egui::RichText::new(name)
												.size(crate::design::FONT_CAPTION)
												.color(colors.text),
										)
										.truncate(),
									);
									if *is_mod {
										stage_mod_badge(ui);
									}
								},
							);
						}
					});
				}
			}
			let total = state
				.voice
				.roster
				.iter()
				.filter(|r| r.channel == channel && Some(r.participant.user) != own)
				.count();
			let pages = total.div_ceil(64).max(1);
			self.audience_page = self.audience_page.min(pages - 1);
			let participants = state
				.voice
				.roster
				.iter()
				.filter(|r| r.channel == channel && Some(r.participant.user) != own)
				.skip(self.audience_page * 64)
				.take(64)
				.map(|r| {
					(
						r.participant,
						r.member
							.as_ref()
							.map(|m| m.nick.as_deref().unwrap_or(&m.user.name).to_owned())
							.unwrap_or_else(|| r.participant.user.to_string()),
						state.user_is_stage_moderator(channel, r.participant.user),
					)
				})
				.collect::<Vec<_>>();
			let members_label =
				crate::i18n::translate_args("stage-members", &[("count", &total.to_string())]);
			let members_id = egui::Id::unique(("stage-members-open", self.generation, channel));
			if section_disclosure(ui, members_id, &members_label) {
				stage_action_row(ui, |ui| {
					if stage_button(
						ui,
						self.audience_page > 0,
						"search-page-previous-short",
						false,
					) {
						self.audience_page = self.audience_page.saturating_sub(1);
					}
					ui.label(crate::i18n::translate_args(
						"stage-page",
						&[
							("current", &(self.audience_page + 1).to_string()),
							("total", &pages.to_string()),
						],
					));
					if stage_button(
						ui,
						self.audience_page + 1 < pages,
						"search-page-next-short",
						false,
					) {
						self.audience_page += 1;
					}
				});
				egui::ScrollArea::vertical()
					.max_height(140.0)
					.show(ui, |ui| {
						for (p, name, is_mod) in participants {
							stage_action_row(ui, |ui| {
								crate::design::truncated_label(ui, name);
								if is_mod {
									stage_mod_badge(ui);
								}
								ui.small(crate::i18n::translate(match p.stage {
									StageParticipation::Speaker => "stage-speaker",
									StageParticipation::Invited => "stage-invitation-pending",
									StageParticipation::Audience { requested: true } => {
										"stage-requested-to-speak"
									}
									_ => "stage-audience",
								}));
								let speaker = matches!(
									p.stage,
									StageParticipation::Speaker | StageParticipation::Invited
								);
								if moderator
									&& stage_button(
										ui,
										ready,
										if speaker {
											"stage-move-audience"
										} else {
											"stage-invite-to-speak"
										},
										false,
									) {
									submit(
										state,
										guild,
										Action::StageVoice {
											channel,
											call_request,
											change: if speaker {
												StageVoiceChange::MoveToAudience(p.user)
											} else {
												StageVoiceChange::Invite(p.user)
											},
										},
										commands,
									);
								}
								if moderator
									&& matches!(
										p.stage,
										StageParticipation::Audience { requested: true }
									) && stage_button(ui, ready, "stage-dismiss-request", false)
								{
									submit(
										state,
										guild,
										Action::StageVoice {
											channel,
											call_request,
											change: StageVoiceChange::DismissRequest(p.user),
										},
										commands,
									);
								}
							});
						}
					});
			}
		} else {
			if state.stage_moderator(channel) {
				stage_action_row(ui, |ui| {
					if stage_button(ui, ready, moderator_edit_label, topic.is_none()) {
						open_editor = true;
					}
				});
			}
			ui.add(
				egui::Label::new(
					egui::RichText::new(crate::i18n::translate("stage-join-audience-hint"))
						.size(12.0)
						.color(colors.muted),
				)
				.wrap(),
			);
			stage_privacy_row(ui);
		}
		if open_editor {
			self.open_stage_editor(
				state,
				channel,
				topic.as_deref().unwrap_or_default().to_owned(),
				None,
			);
		}
		ui.separator();
	}
	fn stage_dialog(
		&mut self,
		ctx: &egui::Context,
		state: &mut State,
		commands: &mut Vec<Command>,
	) {
		if self
			.stage_submitted
			.is_some_and(|r| state.community.completed == r)
		{
			self.stage_submitted = None;
			self.stage_dirty = false;
		}
		if !state.community.pending() && state.community.error.is_some() {
			self.stage_submitted = None;
		}
		let Some(channel) = self.stage_channel else {
			return;
		};
		if !state.stage_moderator(channel) {
			self.stage_channel = None;
			return;
		}
		let Some(guild) = state.channel(channel).and_then(|c| c.guild) else {
			return;
		};
		let exists = state
			.community
			.stage
			.as_ref()
			.is_some_and(|s| s.channel == channel);
		let event_conflict = exists
			&& self.stage_event.is_some_and(|id| {
				state
					.community
					.stage
					.as_ref()
					.is_some_and(|s| s.event != Some(id))
			});
		let response = crate::dialog::Dialog::new(
			"stage-topic-editor",
			crate::i18n::translate(if exists { "stage-topic" } else { "stage-start" }),
		)
		.width(crate::dialog::WIDTH_STANDARD)
		.show(ctx, |body| {
			body.scroll(180.0, |ui| {
				ui.label(crate::i18n::translate("channel-menu-overview-topic"));
				if self.stage_draft_conflict {
					crate::design::notice(
						ui,
						crate::design::Level::Warning,
						"stage-draft-target-conflict",
					);
				}
				if let Some(event) = self.stage_event.and_then(|id| {
					state
						.community
						.events
						.as_ref()
						.and_then(|p| p.events.iter().find(|e| e.id == id))
				}) {
					ui.label(crate::i18n::translate_args(
						"stage-scheduled-event",
						&[("name", &event.draft.name)],
					));
				}
				let inputs = self.inputs.get_or_insert_with(|| {
					TextInputStates::new(egui::Id::unique("community-inputs"), 8)
				});
				if owned_input(
					inputs,
					ui.add(
						egui::TextEdit::multiline(&mut self.stage_topic)
							.id(egui::Id::unique((
								"community-topic",
								self.generation,
								channel,
							)))
							.char_limit(120)
							.desired_rows(2)
							.desired_width(f32::INFINITY),
					),
				)
				.changed()
				{
					self.stage_dirty = true;
				}
				if !exists {
					ui.add_space(4.0);
					crate::design::switch(
						ui,
						"stage-notify-everyone",
						Some("stage-notify-everyone-desc"),
						&mut self.stage_notify_everyone,
					);
				}
				if let Some(error) = state.community.error {
					ui.colored_label(crate::design::palette(ui).danger, error);
				}
				if event_conflict {
					ui.label(crate::i18n::translate("stage-event-conflict"));
				}
				if self.end_stage_confirm {
					ui.label(crate::i18n::translate("stage-end-confirmation"));
					ui.horizontal_wrapped(|ui| {
						if ui
							.add_enabled_ui(
								!state.community.pending()
									&& !state.community.stage_stale
									&& !state.community.needs_refresh
									&& state.community_action_allowed(
										guild,
										&Action::EndStage(channel),
									),
								|ui| {
									crate::design::button(
										ui,
										"stage-end",
										crate::design::ButtonKind::Danger,
									)
								},
							)
							.inner
							.clicked()
						{
							self.stage_submitted =
								submit(state, guild, Action::EndStage(channel), commands);
							self.end_stage_confirm = false;
						}
						if stage_button(ui, true, "join-server-audience-back", false) {
							self.end_stage_confirm = false;
						}
					});
					return;
				}
				let action = if exists {
					Action::EditStage {
						channel,
						topic: self.stage_topic.trim().to_owned(),
					}
				} else {
					Action::CreateStage {
						channel,
						topic: self.stage_topic.trim().to_owned(),
						event: self.stage_event,
						send_start_notification: self.stage_notify_everyone,
					}
				};
				let allowed = state.community_action_allowed(guild, &action);
				ui.horizontal_wrapped(|ui| {
					if stage_button(
						ui,
						!state.community.pending()
							&& !state.community.stage_stale
							&& !state.community.needs_refresh
							&& !event_conflict && allowed,
						if exists {
							"stage-save-topic"
						} else {
							"stage-start"
						},
						true,
					) {
						self.stage_dirty = true;
						self.stage_submitted = submit(state, guild, action, commands);
					}
					if exists
						&& stage_button(ui, !state.community.pending(), "stage-end-ellipsis", false)
					{
						self.end_stage_confirm = true;
					}
				});
				if self.stage_dirty
					&& !state.community.pending()
					&& stage_button(ui, true, "stage-discard-topic", false)
				{
					self.stage_topic = state
						.community
						.stage
						.as_ref()
						.filter(|s| s.channel == channel)
						.map(|s| s.topic.clone())
						.unwrap_or_default();
					self.stage_event = None;
					self.stage_notify_everyone = false;
					self.stage_dirty = false;
					self.inputs = None;
				}
				ui.small(crate::i18n::translate("stage-start-hint"));
			});
		});
		if response.close {
			self.stage_channel = None;
			self.end_stage_confirm = false;
		}
	}
}

fn stage_mod_badge(ui: &mut egui::Ui) {
	let colors = crate::design::palette(ui);
	egui::Frame::new()
		.fill(colors.accent.gamma_multiply(0.22))
		.corner_radius(4)
		.inner_margin(egui::Margin::symmetric(5, 1))
		.show(ui, |ui| {
			ui.label(
				egui::RichText::new(crate::i18n::translate("stage-moderator-badge"))
					.size(crate::design::FONT_CAPTION)
					.color(colors.accent),
			);
		});
}

// An enabled scope gets only the remainder of a wrapping row. On a narrow
// stage that can be one glyph wide after the audience label.
fn stage_action_row(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
	if ui.available_width() < 400.0 {
		ui.vertical(add);
	} else {
		ui.horizontal_wrapped(add);
	}
}

fn stage_button(ui: &mut egui::Ui, enabled: bool, label: &str, primary: bool) -> bool {
	crate::design::button_enabled(
		ui,
		enabled,
		label,
		if primary {
			crate::design::ButtonKind::Primary
		} else {
			crate::design::ButtonKind::Outline
		},
	)
	.clicked()
}

fn stage_privacy_row(ui: &mut egui::Ui) {
	let colors = crate::design::palette(ui);
	ui.add_space(2.0);
	ui.horizontal_top(|ui| {
		ui.spacing_mut().item_spacing.x = 6.0;
		let (icon_rect, _) = ui.allocate_exact_size(egui::Vec2::splat(13.0), egui::Sense::hover());
		crate::icons::paint(
			ui.painter(),
			crate::icons::Icon::Lock,
			icon_rect.translate(egui::vec2(0.0, 1.5)),
			colors.muted,
		);
		ui.add(
			egui::Label::new(
				egui::RichText::new(crate::i18n::translate("stage-transport-privacy"))
					.size(crate::design::FONT_CAPTION)
					.color(colors.muted),
			)
			.wrap(),
		);
	});
}

fn section_disclosure(ui: &mut egui::Ui, id: egui::Id, label: &str) -> bool {
	let colors = crate::design::palette(ui);
	let mut open = ui.ctx().data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
	let (rect, response) =
		ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
	let hot = response.hovered() || response.has_focus();
	let mut elided = false;
	if ui.is_rect_visible(rect) {
		if hot {
			ui.painter().rect_filled(rect, 6, colors.hover);
		}
		let icon = if open {
			crate::icons::Icon::ChevronDown
		} else {
			crate::icons::Icon::ChevronRight
		};
		crate::icons::paint(
			ui.painter(),
			icon,
			egui::Rect::from_center_size(
				egui::pos2(rect.left() + 12.0, rect.center().y),
				egui::Vec2::splat(14.0),
			),
			if hot {
				colors.text_strong
			} else {
				colors.muted
			},
		);
		let text_color = if hot { colors.text_strong } else { colors.text };
		let mut job = egui::text::LayoutJob::simple_singleline(
			label.to_owned(),
			egui::FontId::new(13.0, crate::design::medium_family(ui.ctx())),
			text_color,
		);
		job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 36.0).max(1.0));
		let galley = ui.painter().layout_job(job);
		elided = galley.elided;
		ui.painter().galley(
			egui::pos2(rect.left() + 28.0, rect.center().y - galley.size().y * 0.5),
			galley,
			text_color,
		);
		crate::design::focus_outline(ui, &response, 6);
	}
	if response.hovered() {
		ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
	}
	response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, label));
	let clicked = if elided {
		response.on_hover_text(label).clicked()
	} else {
		response.clicked()
	};
	if clicked {
		open = !open;
		ui.ctx().data_mut(|d| d.insert_temp(id, open));
	}
	open
}

fn design_event_series_scope(ui: &mut egui::Ui, action: &Action) {
	crate::design::hint(
		ui,
		if matches!(action, Action::Delete(_)) || matches!(action, Action::Status { status: 4, .. })
		{
			"event-confirm-entire-series"
		} else {
			"event-confirm-scheduled-series"
		},
	);
}

fn event_status(status: u8) -> String {
	crate::i18n::translate(match status {
		1 => "event-status-scheduled",
		2 => "event-status-live",
		3 => "event-status-completed",
		4 => "event-status-canceled",
		_ => "event-status-unknown",
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn stage_labels_and_dynamic_values_are_available_in_each_language() {
		for language in crate::i18n::Language::ALL {
			crate::i18n::set_current(language);
			assert_ne!(crate::i18n::translate("stage-start"), "stage-start");
			assert!(crate::i18n::translate("stage-start-hint").contains("@everyone"));
			assert!(crate::i18n::translate("stage-transport-privacy").contains("Discord"));
			let page =
				crate::i18n::translate_args("stage-page", &[("current", "4"), ("total", "17")]);
			assert!(
				page.contains('4') && page.contains("17"),
				"{language:?}: {page}"
			);
			let members = crate::i18n::translate_args("stage-members", &[("count", "123")]);
			assert!(members.contains("123"), "{language:?}: {members}");
		}
		crate::i18n::set_current(crate::i18n::Language::English);
	}

	#[test]
	fn editor_uses_explicit_offsets_and_recurs_from_utc_weekday() {
		let mut editor = Editor::new(Id(1), None);
		editor.name = "Synthetic event".into();
		editor.location = "Outside".into();
		editor.start = "2027-01-02T00:30:00+02:00".into();
		editor.end = "2027-01-02T01:30:00+02:00".into();
		editor.repeat = 4;
		let d = editor.draft().unwrap();
		assert_eq!(d.recurrence.unwrap().by_weekday, vec![4]);
		editor.start = "2027-03-28T02:30:00".into();
		assert!(editor.draft().is_err());
	}
	fn labels(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
		match shape {
			egui::Shape::Text(t) => out.push((
				t.galley.job.text.clone(),
				t.galley.rect.translate(t.pos.to_vec2()),
			)),
			egui::Shape::Vec(shapes) => {
				for shape in shapes {
					labels(shape, out)
				}
			}
			_ => {}
		}
	}
	fn frame(
		ctx: &egui::Context,
		view: &mut CommunityUi,
		state: &mut State,
		size: egui::Vec2,
		events: Vec<egui::Event>,
	) -> (Vec<Command>, Vec<(String, egui::Rect)>) {
		let mut commands = vec![];
		let mut avatars = crate::avatars::Avatars::default();
		let mut output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
				events,
				..Default::default()
			},
			|ui| view.show(ui.ctx(), state, &mut commands, &mut avatars),
		);
		output.textures_delta.clear();
		let mut text = vec![];
		for clipped in output.shapes {
			let mut painted = vec![];
			labels(&clipped.shape, &mut painted);
			text.extend(
				painted
					.into_iter()
					.filter(|(_, rect)| clipped.clip_rect.contains(rect.center())),
			);
		}
		(commands, text)
	}
	fn scroll_to_label(
		ctx: &egui::Context,
		view: &mut CommunityUi,
		state: &mut State,
		size: egui::Vec2,
		label: &str,
		down: bool,
	) -> Vec<(String, egui::Rect)> {
		let mut text = frame(ctx, view, state, size, vec![]).1;
		for _ in 0..4 {
			if text.iter().any(|(s, _)| s == label) {
				return text;
			}
			let pos = text.last().expect("visible scroll content").1.center();
			let (commands, _) = frame(
				ctx,
				view,
				state,
				size,
				vec![
					egui::Event::PointerMoved(pos),
					egui::Event::MouseWheel {
						unit: egui::MouseWheelUnit::Point,
						phase: egui::TouchPhase::Move,
						source: egui::MouseWheelSource::Unknown,
						delta: egui::vec2(0.0, if down { -1200.0 } else { 1200.0 }),
						modifiers: egui::Modifiers::NONE,
					},
				],
			);
			assert!(commands.is_empty());
			for _ in 0..16 {
				let (commands, labels) = frame(ctx, view, state, size, vec![]);
				assert!(commands.is_empty());
				text = labels;
			}
		}
		assert!(
			text.iter().any(|(s, _)| s == label),
			"{label} unreachable after scrolling: {text:?}"
		);
		text
	}
	#[test]
	fn stage_draft_is_not_relabelled_as_a_different_scheduled_event() {
		let mut view = CommunityUi::default();
		let mut state = State::default();
		assert!(view.open_stage_editor(&mut state, Id(2), "Our draft".into(), None));
		view.stage_dirty = true;
		assert!(!view.open_stage_editor(&mut state, Id(2), "Scheduled".into(), Some(Id(3))));
		assert_eq!(view.stage_event, None);
		assert_eq!(view.stage_topic, "Our draft");
		view.stage_dirty = false;
		assert!(view.open_stage_editor(&mut state, Id(2), "Scheduled".into(), Some(Id(3))));
		assert_eq!(view.stage_event, Some(Id(3)));
	}

	#[test]
	fn event_creation_requires_an_eligible_location_and_keeps_a_draft_on_revocation() {
		use model::permissions as p;
		let ctx = egui::Context::default();
		let mut state = test_support::community_state(false);
		let guild = state.community.opened.unwrap();
		let voice = state
			.channels
			.iter()
			.find(|c| c.guild == Some(guild) && c.kind == 2)
			.unwrap()
			.id;
		let snapshot = test_support::permission_snapshot(&state);
		state.permissions.replace(snapshot).unwrap();
		assert!(state.can_browse_events(guild));
		let mut view = CommunityUi {
			guild: Some(guild),
			generation: state.generation,
			..Default::default()
		};
		let size = egui::vec2(1000.0, 1100.0);
		let create = crate::i18n::translate("server-events-create");
		for _ in 0..3 {
			let (commands, text) = frame(&ctx, &mut view, &mut state, size, vec![]);
			assert!(commands.is_empty());
			assert!(!text.iter().any(|(label, _)| label == &create));
		}
		assert!(view.draft.is_none());

		let mut snapshot = test_support::permission_snapshot(&state);
		snapshot
			.channels
			.iter_mut()
			.find(|c| c.id == voice)
			.unwrap()
			.overwrites = Some(vec![p::Overwrite {
			id: guild,
			kind: 0,
			allow: p::CREATE_EVENTS,
			deny: 0,
		}]);
		state.permissions.replace(snapshot).unwrap();
		assert!(!state.can_create_event_at(guild, 3, None));
		assert!(state.can_create_event_at(guild, 2, Some(voice)));
		let pos = scroll_to_label(&ctx, &mut view, &mut state, size, &create, false)
			.into_iter()
			.find(|(label, _)| label == &create)
			.unwrap()
			.1
			.center();
		for pressed in [true, false] {
			let (commands, _) = frame(
				&ctx,
				&mut view,
				&mut state,
				size,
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
			assert!(commands.is_empty());
		}
		let draft = view.draft.as_mut().unwrap();
		assert_eq!(draft.entity_type, 2);
		assert_eq!(
			draft.channel, None,
			"a channel still requires an explicit choice"
		);
		assert!(draft.draft().is_err());
		draft.channel = Some(voice);
		draft.name = "Keep this draft".into();
		draft.step = CreateStep::Details;
		let snapshot = test_support::permission_snapshot(&state);
		state.permissions.replace(snapshot).unwrap();
		let denied = crate::i18n::translate("server-events-save-denied");
		scroll_to_label(&ctx, &mut view, &mut state, size, &denied, true);
		state.community.stale = true;
		let stale = crate::i18n::translate("server-events-save-stale");
		scroll_to_label(&ctx, &mut view, &mut state, size, &stale, true);
		assert_eq!(view.draft.as_ref().unwrap().name, "Keep this draft");
	}

	#[test]
	fn new_event_review_is_required_before_the_one_create_write() {
		let ctx = egui::Context::default();
		let mut state = test_support::community_state(false);
		let guild = state.community.events.as_ref().unwrap().guild;
		let mut editor = Editor::new(guild, None);
		editor.location = "Synthetic club hall".into();
		editor.name = "Synthetic gathering".into();
		let mut view = CommunityUi {
			guild: Some(guild),
			generation: state.generation,
			draft: Some(editor),
			..Default::default()
		};
		let size = egui::vec2(900.0, 1050.0);
		let mut click = |label: &str, view: &mut CommunityUi| -> Vec<Command> {
			for _ in 0..3 {
				assert!(frame(&ctx, view, &mut state, size, vec![]).0.is_empty());
			}
			let pos = scroll_to_label(&ctx, view, &mut state, size, label, true)
				.into_iter()
				.filter(|(text, rect)| text == label && ctx.content_rect().contains(rect.center()))
				.max_by(|(_, a), (_, b)| a.center().y.total_cmp(&b.center().y))
				.unwrap()
				.1
				.center();
			let mut commands = Vec::new();
			for pressed in [true, false] {
				commands.extend(
					frame(
						&ctx,
						view,
						&mut state,
						size,
						vec![
							egui::Event::PointerMoved(pos),
							egui::Event::PointerButton {
								pos,
								button: egui::PointerButton::Primary,
								pressed,
								modifiers: egui::Modifiers::NONE,
							},
						],
					)
					.0,
				);
			}
			commands
		};
		let next = crate::i18n::translate("event-create-next");
		assert!(click(&next, &mut view).is_empty());
		assert!(view.draft.as_ref().unwrap().step == CreateStep::Details);
		assert!(click(&next, &mut view).is_empty());
		assert!(view.draft.as_ref().unwrap().step == CreateStep::Review);
		let back = crate::i18n::translate("server-events-back");
		assert!(click(&back, &mut view).is_empty());
		assert_eq!(view.draft.as_ref().unwrap().name, "Synthetic gathering");
		assert!(click(&next, &mut view).is_empty());
		let create = crate::i18n::translate("server-events-create");
		let writes = click(&create, &mut view);
		assert!(
			matches!(writes.as_slice(), [Command::Community { action, .. }]
			if matches!(action.as_ref(), Action::Create(draft)
				if draft.name == "Synthetic gathering" && draft.location == "Synthetic club hall"))
		);
	}

	#[test]
	fn native_editor_dispatches_once_and_preserves_draft_after_unknown_write() {
		let ctx = egui::Context::default();
		let mut state = test_support::community_state(false);
		let before = state.community.events.as_ref().unwrap().events[0].clone();
		let guild = before.guild;
		let mut editor = Editor::new(guild, Some(before));
		editor.name = "Edited synthetic meetup".into();
		let mut view = CommunityUi {
			guild: Some(guild),
			generation: state.generation,
			draft: Some(editor),
			..Default::default()
		};
		let size = egui::vec2(1000.0, 1100.0);
		for _ in 0..3 {
			assert!(
				frame(&ctx, &mut view, &mut state, size, vec![])
					.0
					.is_empty()
			);
		}
		let text = scroll_to_label(&ctx, &mut view, &mut state, size, "Save event", true);
		let pos = text
			.iter()
			.find(|(s, _)| s == "Save event")
			.expect("native save button")
			.1
			.center();
		assert!(state.community_action_allowed(
			guild,
			&Action::Edit {
				before: view.draft.as_ref().unwrap().before.clone().unwrap(),
				after: view.draft.as_ref().unwrap().draft().unwrap()
			}
		));
		assert!(
			ctx.content_rect().contains(pos),
			"save control outside viewport: {pos:?}"
		);
		let mut writes = vec![];
		for pressed in [true, false] {
			writes.extend(
				frame(
					&ctx,
					&mut view,
					&mut state,
					size,
					vec![
						egui::Event::PointerMoved(pos),
						egui::Event::PointerButton {
							pos,
							button: egui::PointerButton::Primary,
							pressed,
							modifiers: egui::Modifiers::NONE,
						},
					],
				)
				.0,
			);
		}
		assert_eq!(
			writes.len(),
			1,
			"save at {pos:?}; status={} error={:?} pending={} stale={}",
			state.status,
			state.community.error,
			state.community.pending(),
			state.community.stale
		);
		let Command::Community {
			request, action, ..
		} = writes.pop().unwrap()
		else {
			panic!()
		};
		assert!(matches!(*action, Action::Edit { .. }));
		state.apply(client_core::Envelope {
			generation: state.generation,
			event: client_core::Event::Community(client_core::community::Event {
				guild,
				request,
				result: Err(client_core::auth::Failure::Ambiguous),
			}),
		});
		let (commands, _) = frame(&ctx, &mut view, &mut state, size, vec![]);
		assert!(commands.is_empty());
		assert_eq!(view.draft.as_ref().unwrap().name, "Edited synthetic meetup");
		assert!(view.submitted.is_none());
		assert!(state.community.needs_refresh);
		let error = state.community.error.unwrap();
		let text = scroll_to_label(&ctx, &mut view, &mut state, size, error, false);
		assert!(text.iter().any(|(s, _)| s.contains("unknown")));
	}
	#[test]
	fn event_details_and_editor_render_long_content_in_light_dark_and_narrow_windows() {
		for light in [false, true] {
			for width in [340.0, 1000.0] {
				let ctx = egui::Context::default();
				ctx.set_visuals(if light {
					egui::Visuals::light()
				} else {
					egui::Visuals::dark()
				});
				let mut state = test_support::community_state(false);
				let event = &mut state.community.events.as_mut().unwrap().events[0];
				event.draft.name = "Community ".repeat(10);
				event.draft.description = "Long synthetic community event description. ".repeat(20);
				let event = event.clone();
				let mut view = CommunityUi {
					guild: Some(event.guild),
					generation: state.generation,
					selected: Some(event.id),
					..Default::default()
				};
				let size = egui::vec2(width, 900.0);
				let mut text = vec![];
				for _ in 0..3 {
					let (commands, labels) = frame(&ctx, &mut view, &mut state, size, vec![]);
					assert!(commands.is_empty());
					text = labels;
				}
				assert!(text.iter().any(|(s, _)| s == &event.draft.name));
				assert!(text.iter().all(|(_, r)| r.is_finite()));
				view.draft = Some(Editor::new(event.guild, Some(event)));
				let (_, text) = frame(&ctx, &mut view, &mut state, size, vec![]);
				assert!(text.iter().any(|(s, _)| s == "Edit event"));
				let text = scroll_to_label(&ctx, &mut view, &mut state, size, "Save event", true);
				assert!(text.iter().any(|(s, _)| s == "Save event"));
				assert!(view.draft.is_some());
			}
		}
	}
	#[test]
	fn compact_event_editor_has_visible_actions_and_escape_keeps_the_draft() {
		let ctx = egui::Context::default();
		let mut state = test_support::community_state(false);
		let event = state.community.events.as_ref().unwrap().events[0].clone();
		let mut view = CommunityUi {
			guild: Some(event.guild),
			generation: state.generation,
			draft: Some(Editor::new(event.guild, Some(event))),
			..Default::default()
		};
		view.draft.as_mut().unwrap().name = "Retain my change".into();
		let size = egui::vec2(560.0, 460.0);
		for _ in 0..2 {
			frame(&ctx, &mut view, &mut state, size, vec![]);
		}
		let (commands, text) = frame(&ctx, &mut view, &mut state, size, vec![]);
		for key in [
			"server-events-save",
			"server-events-discard-draft",
			"server-events-refresh",
		] {
			let label = crate::i18n::translate(key);
			assert!(
				text.iter()
					.any(|(s, rect)| s == &label && rect.top() >= 0.0 && rect.bottom() <= size.y),
				"missing visible {label}"
			);
		}
		assert!(commands.is_empty());
		let (commands, _) = frame(
			&ctx,
			&mut view,
			&mut state,
			size,
			vec![egui::Event::Key {
				key: egui::Key::Escape,
				physical_key: None,
				pressed: true,
				repeat: false,
				modifiers: egui::Modifiers::NONE,
			}],
		);
		assert!(commands.is_empty());
		assert!(view.guild.is_none());
		assert_eq!(view.draft.as_ref().unwrap().name, "Retain my change");
	}
	#[test]
	fn native_stage_request_and_cancel_controls_do_not_grant_microphone_consent() {
		let ctx = egui::Context::default();
		let mut state = test_support::community_state(true);
		let mut view = CommunityUi {
			generation: state.generation,
			requested_stage: Some(Id(90)),
			..Default::default()
		};
		let render = |view: &mut CommunityUi, state: &mut State, events| {
			let mut commands = vec![];
			let mut output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(600.0, 900.0),
					)),
					events,
					..Default::default()
				},
				|ui| {
					view.stage_controls(
						ui,
						state,
						Id(90),
						&mut crate::avatars::Avatars::default(),
						&mut commands,
					)
				},
			);
			output.textures_delta.clear();
			let mut text = vec![];
			for clipped in output.shapes {
				labels(&clipped.shape, &mut text);
			}
			(commands, text)
		};
		for requested in [true, false] {
			for _ in 0..2 {
				assert!(render(&mut view, &mut state, vec![]).0.is_empty());
			}
			let (_, text) = render(&mut view, &mut state, vec![]);
			let pos = text
				.iter()
				.find(|(s, _)| {
					s == if requested {
						"Request to speak"
					} else {
						"Cancel request"
					}
				})
				.unwrap()
				.1
				.center();
			let mut writes = vec![];
			for pressed in [true, false] {
				writes.extend(
					render(
						&mut view,
						&mut state,
						vec![
							egui::Event::PointerMoved(pos),
							egui::Event::PointerButton {
								pos,
								button: egui::PointerButton::Primary,
								pressed,
								modifiers: egui::Modifiers::NONE,
							},
						],
					)
					.0,
				);
			}
			assert_eq!(writes.len(), 1);
			let Command::Community {
				guild,
				request,
				action,
				..
			} = writes.pop().unwrap()
			else {
				panic!()
			};
			assert!(
				matches!(*action,Action::StageVoice{change:StageVoiceChange::RequestToSpeak(r),..}if r==requested)
			);
			state.apply(client_core::Envelope {
				generation: state.generation,
				event: client_core::Event::Community(client_core::community::Event {
					guild,
					request,
					result: Ok(Outcome::StageVoice { channel: Id(90) }),
				}),
			});
			state.apply(client_core::Envelope {
				generation: state.generation,
				event: client_core::Event::Voice(client_core::voice::Event::State {
					guild: Some(guild),
					member: None,
					server_muted: false,
					server_deafened: false,
					stage: StageParticipation::Audience { requested },
					request: Some(1),
					channel: Some(Id(90)),
					user: Id(1),
					session: None,
					negotiation_revision: None,
					muted: true,
					deafened: false,
					video: false,
					streaming: false,
				}),
			});
			assert!(!state.can_speak(Id(90)));
			assert!(!state.voice.active.as_ref().unwrap().stage_consent);
		}
	}
	#[test]
	fn community_editor_undo_state_is_bounded_and_retires_with_draft_and_account() {
		let ctx = egui::Context::default();
		let mut state = test_support::community_state(false);
		let guild = Id(10);
		let size = egui::vec2(1000.0, 1000.0);
		let details_draft = || Editor {
			step: CreateStep::Details,
			..Editor::new(guild, None)
		};
		let mut view = CommunityUi {
			generation: state.generation,
			guild: Some(guild),
			draft: Some(details_draft()),
			..Default::default()
		};
		for _ in 0..3 {
			frame(&ctx, &mut view, &mut state, size, vec![]);
		}
		let name = view.draft.as_ref().unwrap().inputs.id("name");
		assert!(egui::text_edit::TextEditState::load(&ctx, name).is_some());
		// Name, description, optional location, and three inputs per clock row.
		assert!(ctx.data(|d| d.count::<egui::text_edit::TextEditState>()) <= 9);
		drop(view.draft.take());
		assert!(egui::text_edit::TextEditState::load(&ctx, name).is_none());
		view.draft = Some(details_draft());
		for _ in 0..3 {
			frame(&ctx, &mut view, &mut state, size, vec![]);
		}
		assert!(egui::text_edit::TextEditState::load(&ctx, name).is_some());
		state.generation += 1;
		frame(&ctx, &mut view, &mut state, size, vec![]);
		assert!(view.draft.is_none());
		assert!(egui::text_edit::TextEditState::load(&ctx, name).is_none());
		view.generation = state.generation;
		view.stage_channel = Some(Id(90));
		view.stage_topic = "Private synthetic Stage topic".into();
		for _ in 0..3 {
			frame(&ctx, &mut view, &mut state, size, vec![]);
		}
		let topic = egui::Id::unique(("community-topic", state.generation, Id(90)));
		assert!(egui::text_edit::TextEditState::load(&ctx, topic).is_some());
		drop(view);
		assert!(egui::text_edit::TextEditState::load(&ctx, topic).is_none());
		assert_eq!(ctx.data(|d| d.count::<egui::text_edit::TextEditState>()), 0);
	}
}
