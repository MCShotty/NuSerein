//! Bounded, generation-scoped Server Discovery state and explicit join admission.
use crate::{
	Command, State,
	auth::{AuthState, Failure},
};
use model::{
	Id,
	discovery::{
		Category, DiscoverGuild, DiscoveryPage, MAX_QUERY_CHARS, PAGE_LIMIT, categories_bytes,
		valid_categories,
	},
};

pub enum Request {
	Categories {
		request: u64,
	},
	Guilds {
		request: u64,
		category: Option<u32>,
		query: String,
		offset: u32,
		limit: u16,
	},
	Preview {
		request: u64,
		guild: Id,
	},
	Join {
		request: u64,
		guild: Id,
		captcha: Option<Box<crate::captcha::Retry>>,
	},
}

pub enum Event {
	Categories {
		request: u64,
		result: Result<Vec<Category>, Failure>,
	},
	Guilds {
		request: u64,
		category: Option<u32>,
		query: String,
		offset: u32,
		result: Result<DiscoveryPage, Failure>,
	},
	Preview {
		request: u64,
		guild: Id,
		result: Result<Box<DiscoverGuild>, Failure>,
	},
	Joined {
		request: u64,
		guild: Id,
		result: Result<Id, Failure>,
	},
	JoinChallenge {
		request: u64,
		guild: Id,
		challenge: Box<crate::captcha::Challenge>,
	},
}

impl Event {
	pub fn bytes(&self) -> usize {
		match self {
			Self::Categories {
				result: Ok(cats), ..
			} => categories_bytes(cats),
			Self::Guilds {
				query,
				result: Ok(page),
				..
			} => query.capacity() + page.bytes(),
			Self::Guilds { query, .. } => query.capacity(),
			Self::Preview {
				result: Ok(guild), ..
			} => guild.bytes(),
			Self::JoinChallenge { challenge, .. } => challenge.bytes(),
			_ => 0,
		}
	}
}

#[derive(Default)]
pub struct Discovery {
	pub categories: Vec<Category>,
	pub categories_loaded: bool,
	pub categories_loading: bool,
	pub categories_error: Option<&'static str>,
	pub category: Option<u32>,
	pub query: String,
	pub page: DiscoveryPage,
	pub loading: bool,
	pub loaded: bool,
	pub error: Option<&'static str>,
	pub preview: Option<DiscoverGuild>,
	pub preview_loading: Option<Id>,
	pub preview_error: Option<&'static str>,
	pub joining: Option<Id>,
	pub joined_guild: Option<Id>,
	pub join_error: Option<&'static str>,
	pub join_challenge: Option<(Id, u64, std::time::Instant, crate::captcha::Challenge)>,
	cat_req: u64,
	page_req: u64,
	preview_req: u64,
	join_req: u64,
	seq: u64,
}

impl Discovery {
	pub fn reset(&mut self) {
		*self = Self {
			seq: self.seq.wrapping_add(1),
			..Self::default()
		};
	}

	fn next_req(&mut self) -> u64 {
		self.seq = self.seq.wrapping_add(1).max(1);
		self.seq
	}
}

pub fn sanitize_query(input: &str) -> String {
	input
		.trim()
		.chars()
		.filter(|c| !c.is_control())
		.take(MAX_QUERY_CHARS)
		.collect()
}

impl State {
	pub fn can_discover(&self) -> bool {
		self.demo || (self.auth == AuthState::Authenticated && self.gateway_connected)
	}

	pub fn request_discovery_categories(&mut self) -> Option<Command> {
		if !self.can_discover() || self.discovery.categories_loading {
			return None;
		}
		let request = self.discovery.next_req();
		self.discovery.cat_req = request;
		self.discovery.categories_loading = true;
		self.discovery.categories_error = None;
		Some(Command::Discovery(Request::Categories { request }))
	}

	pub fn request_discover_guilds(
		&mut self,
		category: Option<u32>,
		query: String,
		offset: u32,
	) -> Option<Command> {
		if !self.can_discover() {
			return None;
		}
		let query = sanitize_query(&query);
		let request = self.discovery.next_req();
		self.discovery.page_req = request;
		self.discovery.category = category;
		self.discovery.query = query.clone();
		self.discovery.loading = true;
		self.discovery.error = None;
		Some(Command::Discovery(Request::Guilds {
			request,
			category,
			query,
			offset,
			limit: PAGE_LIMIT,
		}))
	}

	pub fn request_discover_preview(&mut self, guild: Id) -> Option<Command> {
		if !self.can_discover() || guild.0 == 0 {
			return None;
		}
		let request = self.discovery.next_req();
		self.discovery.preview_req = request;
		self.discovery.preview_loading = Some(guild);
		self.discovery.preview_error = None;
		Some(Command::Discovery(Request::Preview { request, guild }))
	}

	pub fn join_discoverable_guild(&mut self, guild: Id) -> Option<Command> {
		if !self.can_discover()
			|| guild.0 == 0
			|| self.discovery.joining.is_some()
			|| self.guild(guild).is_some()
		{
			return None;
		}
		let request = self.discovery.next_req();
		self.discovery.join_req = request;
		self.discovery.joining = Some(guild);
		self.discovery.join_error = None;
		self.discovery.join_challenge = None;
		Some(Command::Discovery(Request::Join {
			request,
			guild,
			captcha: None,
		}))
	}

	pub(crate) fn apply_discovery(&mut self, event: Event) {
		match event {
			Event::Categories { request, result } => {
				if self.discovery.cat_req != request || !self.discovery.categories_loading {
					return;
				}
				self.discovery.categories_loading = false;
				match result {
					Ok(categories) if valid_categories(&categories) => {
						self.discovery.categories = categories;
						self.discovery.categories_loaded = true;
						self.discovery.categories_error = None;
					}
					Ok(_) => self.discovery.categories_error = Some(Failure::Capacity.label()),
					Err(failure) if failure.ends_session() => {
						self.discovery.reset();
						self.fail(failure);
					}
					Err(failure) => self.discovery.categories_error = Some(failure.label()),
				}
			}
			Event::Guilds {
				request,
				category,
				query,
				offset,
				result,
			} => {
				if self.discovery.page_req != request || !self.discovery.loading {
					return;
				}
				self.discovery.loading = false;
				match result {
					Ok(page) if page.valid() => {
						self.discovery.category = category;
						self.discovery.query = query;
						self.discovery.page = DiscoveryPage { offset, ..page };
						self.discovery.loaded = true;
						self.discovery.error = None;
					}
					Ok(_) => self.discovery.error = Some(Failure::Capacity.label()),
					Err(failure) if failure.ends_session() => {
						self.discovery.reset();
						self.fail(failure);
					}
					Err(failure) => self.discovery.error = Some(failure.label()),
				}
			}
			Event::Preview {
				request,
				guild,
				result,
			} => {
				if self.discovery.preview_req != request
					|| self.discovery.preview_loading != Some(guild)
				{
					return;
				}
				self.discovery.preview_loading = None;
				match result {
					Ok(detail) if detail.id == guild && detail.valid() => {
						self.discovery.preview = Some(*detail);
						self.discovery.preview_error = None;
					}
					Ok(_) => self.discovery.preview_error = Some(Failure::Protocol.label()),
					Err(failure) if failure.ends_session() => {
						self.discovery.reset();
						self.fail(failure);
					}
					Err(failure) => self.discovery.preview_error = Some(failure.label()),
				}
			}
			Event::Joined {
				request,
				guild,
				result,
			} => {
				if self.discovery.join_req != request || self.discovery.joining != Some(guild) {
					return;
				}
				self.discovery.joining = None;
				match result {
					Ok(joined) if joined == guild => {
						self.discovery.joined_guild = Some(joined);
						self.discovery.join_error = None;
					}
					Ok(_) => self.discovery.join_error = Some(Failure::Ambiguous.label()),
					Err(failure) if failure.ends_session() => {
						self.discovery.reset();
						self.fail(failure);
					}
					Err(failure) => self.discovery.join_error = Some(failure.label()),
				}
			}
			Event::JoinChallenge {
				request,
				guild,
				challenge,
			} => {
				if self.discovery.join_req != request || self.discovery.joining != Some(guild) {
					return;
				}
				self.discovery.joining = None;
				self.discovery.join_challenge =
					Some((guild, request, std::time::Instant::now(), *challenge));
				self.discovery.join_error = Some(
					"Discord requested verification to join this server; open the server invite or Discord to complete it",
				);
			}
		}
	}

	pub(crate) fn discovery_rejected(&mut self, request: &Request) {
		const MSG: &str = "Discovery request was not queued; try again";
		match request {
			Request::Categories { request } if self.discovery.cat_req == *request => {
				self.discovery.categories_loading = false;
				self.discovery.categories_error = Some(MSG);
			}
			Request::Guilds { request, .. } if self.discovery.page_req == *request => {
				self.discovery.loading = false;
				self.discovery.error = Some(MSG);
			}
			Request::Preview { request, guild }
				if self.discovery.preview_req == *request
					&& self.discovery.preview_loading == Some(*guild) =>
			{
				self.discovery.preview_loading = None;
				self.discovery.preview_error = Some(MSG);
			}
			Request::Join { request, guild, .. }
				if self.discovery.join_req == *request
					&& self.discovery.joining == Some(*guild) =>
			{
				self.discovery.joining = None;
				self.discovery.join_error = Some(MSG);
			}
			_ => {}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn discovery_rejects_stale_responses_and_guards_already_joined_guilds() {
		let mut state = State {
			auth: AuthState::Authenticated,
			gateway_connected: true,
			..State::default()
		};
		let Some(Command::Discovery(Request::Guilds { request: r1, .. })) =
			state.request_discover_guilds(None, "rust".into(), 0)
		else {
			panic!();
		};
		let Some(Command::Discovery(Request::Guilds { request: r2, .. })) =
			state.request_discover_guilds(Some(1), "gaming".into(), 0)
		else {
			panic!();
		};
		let guild = DiscoverGuild {
			id: Id(77),
			name: "Rust Hub".into(),
			description: Some("Native apps".into()),
			icon: None,
			splash: None,
			banner: None,
			member_count: 500,
			online_count: 80,
			vanity_url_code: Some("rust-hub".into()),
			primary_category_id: Some(1),
			keywords: vec!["rust".into()],
			verified: true,
			partnered: false,
		};
		// Stale r1 must be ignored.
		state.apply_discovery(Event::Guilds {
			request: r1,
			category: None,
			query: "rust".into(),
			offset: 0,
			result: Ok(DiscoveryPage {
				guilds: vec![guild.clone()],
				total: 1,
				offset: 0,
				limit: 24,
			}),
		});
		assert!(state.discovery.loading && state.discovery.page.guilds.is_empty());

		// Matching r2 populates state.
		state.apply_discovery(Event::Guilds {
			request: r2,
			category: Some(1),
			query: "gaming".into(),
			offset: 0,
			result: Ok(DiscoveryPage {
				guilds: vec![guild],
				total: 1,
				offset: 0,
				limit: 24,
			}),
		});
		assert!(!state.discovery.loading && state.discovery.page.guilds.len() == 1);

		// Explicit join works once, rejects duplicate while pending.
		assert!(state.join_discoverable_guild(Id(77)).is_some());
		assert!(state.join_discoverable_guild(Id(77)).is_none());
	}
}
