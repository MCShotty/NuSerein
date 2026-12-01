//! Bounded Server Discovery REST adapter.
//! `/guilds/{id}/preview` is documented; `/discovery-categories`, `/discoverable-guilds`,
//! `/guild-discovery/search`, and `PUT /guilds/{id}/members/@me?lurker=false` are unofficial
//! and live-unverified for normal accounts.
use crate::{DiscordApi, Failure};
use client_core::discovery::{Event, Request, sanitize_query};
use model::discovery::{MAX_PAGE_GUILDS, MAX_WIRE_BYTES};
use reqwest::Method;

fn percent_encode(input: &str) -> String {
	let mut out = String::with_capacity(input.len());
	for byte in input.bytes() {
		if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
			out.push(char::from(byte));
		} else {
			out.push_str(&format!("%{byte:02X}"));
		}
	}
	out
}

impl DiscordApi {
	pub(super) async fn discovery(&self, request: Request) -> Event {
		match request {
			Request::Categories { request } => {
				let result = self
					.request_limited(
						Method::GET,
						"/discovery-categories?locale=en-US&primary_only=true",
						None,
						MAX_WIRE_BYTES,
					)
					.await
					.and_then(|bytes| {
						discord_protocol::discovery::categories(&bytes)
							.map_err(|_| Failure::Protocol)
					});
				Event::Categories { request, result }
			}
			Request::Guilds {
				request,
				category,
				query,
				offset,
				limit,
			} => {
				let clean = sanitize_query(&query);
				let limit = limit.clamp(1, MAX_PAGE_GUILDS as u16);
				let path = if clean.is_empty() {
					let mut url = format!("/discoverable-guilds?limit={limit}&offset={offset}");
					if let Some(cat) = category {
						url.push_str(&format!("&categories={cat}"));
					}
					url
				} else {
					let mut url = format!(
						"/guild-discovery/search?query={}&limit={limit}&offset={offset}",
						percent_encode(&clean)
					);
					if let Some(cat) = category {
						url.push_str(&format!("&category_id={cat}"));
					}
					url
				};
				let result = self
					.request_limited(Method::GET, &path, None, MAX_WIRE_BYTES)
					.await
					.and_then(|bytes| {
						discord_protocol::discovery::guilds_page(&bytes, offset, limit)
							.map_err(|_| Failure::Protocol)
					});
				Event::Guilds {
					request,
					category,
					query: clean,
					offset,
					result,
				}
			}
			Request::Preview { request, guild } => {
				let result = if guild.0 == 0 {
					Err(Failure::Protocol)
				} else {
					self.request_limited(
						Method::GET,
						&format!("/guilds/{guild}/preview"),
						None,
						MAX_WIRE_BYTES,
					)
					.await
					.and_then(|bytes| {
						discord_protocol::discovery::guild_preview(&bytes, guild)
							.map(Box::new)
							.map_err(|_| Failure::Protocol)
					})
				};
				Event::Preview {
					request,
					guild,
					result,
				}
			}
			Request::Join {
				request,
				guild,
				captcha,
			} => {
				if guild.0 == 0 {
					return Event::Joined {
						request,
						guild,
						result: Err(Failure::Protocol),
					};
				}
				let mut challenge = None;
				let response = self
					.request_with_captcha(
						Method::PUT,
						&format!("/guilds/{guild}/members/@me?lurker=false"),
						None,
						crate::MAX_WIRE,
						captcha.as_deref(),
						Some(&mut challenge),
					)
					.await;
				if let Some(challenge) = challenge {
					return Event::JoinChallenge {
						request,
						guild,
						challenge: Box::new(challenge),
					};
				}
				Event::Joined {
					request,
					guild,
					result: response.map(|_| guild).map_err(|f| match f {
						Failure::Network | Failure::Protocol | Failure::Capacity => {
							Failure::Ambiguous
						}
						other => other,
					}),
				}
			}
		}
	}
}
