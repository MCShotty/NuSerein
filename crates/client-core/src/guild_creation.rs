//! One explicit, bounded guild creation write. Gateway state remains authoritative.
use crate::{
	Command, State,
	auth::{AuthState, Failure},
};
use model::{Id, Patch};

/// Preset server templates for the Create Server flow (`[unofficial]` template codes & channel scaffolds).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PresetTemplate {
	#[default]
	Custom,
	Gaming,
	SchoolClub,
	StudyGroup,
	Friends,
	ArtistsCreators,
	LocalCommunity,
}

impl PresetTemplate {
	pub const PRESETS: [Self; 6] = [
		Self::Gaming,
		Self::SchoolClub,
		Self::StudyGroup,
		Self::Friends,
		Self::ArtistsCreators,
		Self::LocalCommunity,
	];
	pub fn template_code(self) -> &'static str {
		match self {
			Self::Custom => "2TffvPucqHkN",
			Self::Gaming => "6c8h647N7B2C",
			Self::SchoolClub => "2TffvPucqHkN",
			Self::StudyGroup => "2TffvPucqHkN",
			Self::Friends => "2TffvPucqHkN",
			Self::ArtistsCreators => "2TffvPucqHkN",
			Self::LocalCommunity => "2TffvPucqHkN",
		}
	}
	pub fn channels(self) -> &'static [(&'static str, u8)] {
		match self {
			Self::Custom => &[],
			Self::Gaming => &[
				("general", 0),
				("clips-and-highlights", 0),
				("Lobby", 2),
				("Gaming", 2),
			],
			Self::SchoolClub => &[
				("general", 0),
				("announcements", 0),
				("resources", 0),
				("Meeting Room", 2),
			],
			Self::StudyGroup => &[
				("general", 0),
				("homework-help", 0),
				("notes-and-links", 0),
				("Study Room", 2),
			],
			Self::Friends => &[("general", 0), ("memes", 0), ("Lounge", 2)],
			Self::ArtistsCreators => &[
				("general", 0),
				("showcase", 0),
				("feedback", 0),
				("Studio", 2),
			],
			Self::LocalCommunity => &[
				("general", 0),
				("events", 0),
				("introductions", 0),
				("Town Hall", 2),
			],
		}
	}
	pub fn label_key(self) -> &'static str {
		match self {
			Self::Custom => "join-server-template-custom",
			Self::Gaming => "join-server-template-gaming",
			Self::SchoolClub => "join-server-template-school-club",
			Self::StudyGroup => "join-server-template-study-group",
			Self::Friends => "join-server-template-friends",
			Self::ArtistsCreators => "join-server-template-artists",
			Self::LocalCommunity => "join-server-template-local-community",
		}
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
	name: String,
	icon: Option<String>,
	template: PresetTemplate,
}

impl Request {
	pub fn new(name: String, icon: Option<String>) -> Option<Self> {
		Self::with_template(name, icon, PresetTemplate::Custom)
	}
	pub fn with_template(
		name: String,
		icon: Option<String>,
		template: PresetTemplate,
	) -> Option<Self> {
		let request = Self {
			name: name.trim().to_owned(),
			icon,
			template,
		};
		request.valid().then_some(request)
	}
	pub fn valid(&self) -> bool {
		model::server_settings::Edit {
			name: Some(self.name.clone()),
			icon: self.icon.clone().map_or(Patch::Null, Patch::Value),
			..Default::default()
		}
		.valid()
	}
	pub fn name(&self) -> &str {
		&self.name
	}
	pub fn icon(&self) -> Option<&str> {
		self.icon.as_deref()
	}
	pub fn template(&self) -> PresetTemplate {
		self.template
	}
}

#[derive(Default)]
pub struct Creation {
	pub pending: bool,
	pub result: Option<Result<Id, Failure>>,
	sequence: u64,
}

impl State {
	pub fn create_guild(&mut self, name: String, icon: Option<String>) -> Option<Command> {
		self.create_guild_with_template(name, icon, PresetTemplate::Custom)
	}
	pub fn create_guild_with_template(
		&mut self,
		name: String,
		icon: Option<String>,
		template: PresetTemplate,
	) -> Option<Command> {
		if self.demo
			|| self.auth != AuthState::Authenticated
			|| !self.gateway_connected
			|| self.guild_creation.pending
		{
			return None;
		}
		let request = Request::with_template(name, icon, template)?;
		self.guild_creation.sequence = self.guild_creation.sequence.wrapping_add(1);
		self.guild_creation.pending = true;
		self.guild_creation.result = None;
		Some(Command::CreateGuild {
			request,
			sequence: self.guild_creation.sequence,
		})
	}

	pub(crate) fn cancel_guild_creation(&mut self) {
		if self.guild_creation.pending {
			self.guild_creation.pending = false;
			self.guild_creation.result = Some(Err(Failure::Ambiguous));
		}
	}

	pub(crate) fn apply_guild_created(&mut self, sequence: u64, result: Result<Id, Failure>) {
		if !self.guild_creation.pending || sequence != self.guild_creation.sequence {
			return;
		}
		self.guild_creation.pending = false;
		self.guild_creation.result = Some(result);
		self.status = match result {
			Ok(_) => "Server created · waiting for Discord to load it",
			Err(failure) => failure.label(),
		};
		if let Err(failure) = result
			&& failure.ends_session()
		{
			self.fail(failure);
		}
	}
}
