use crate::{DiscordApi, Failure};
use discord_protocol::{UserDto, profile};
use model::{Id, ProfileEdit, UserProfile};
use reqwest::Method;

impl DiscordApi {
	/// Read-only optional enrichment in the existing cancellable profile worker.
	pub(super) async fn load_profile_board_games(
		&self,
		profile: &mut UserProfile,
	) -> Result<(), Failure> {
		let Some(board) = &profile.board else {
			return Ok(());
		};
		let mut ids: Vec<Id> = board
			.iter()
			.flat_map(|widget| widget.games.iter().map(|game| game.id))
			.collect();
		ids.sort_unstable();
		ids.dedup();
		for batch in ids.chunks(25) {
			let path = board_games_path(batch);
			let bytes = match self
				.request_limited(Method::GET, &path, None, profile::MAX_PROFILE_WIRE)
				.await
			{
				Ok(bytes) => bytes,
				Err(failure) if failure.ends_session() => return Err(failure),
				// Optional metadata failures must not hide the rest of the profile.
				Err(_) => break,
			};
			let mut enriched = profile.clone();
			if profile::apply_board_games(&mut enriched, &bytes, batch).is_ok() {
				*profile = enriched;
			}
		}
		Ok(())
	}

	pub(super) async fn edit_profile(
		&self,
		user: Id,
		changes: Option<ProfileEdit>,
	) -> Result<Box<UserProfile>, Failure> {
		if user.0 == 0 {
			return Err(Failure::Protocol);
		}
		if let Some(changes) = &changes {
			let mut body = profile::encode_edit(changes).map_err(|_| Failure::Protocol)?;
			let mut profile_body = serde_json::Map::new();
			if let Some(object) = body.as_object_mut() {
				for key in ["pronouns", "theme_colors"] {
					if let Some(value) = object.remove(key) {
						profile_body.insert(key.into(), value);
					}
				}
			}
			if changes != &ProfileEdit::default() {
				if body.as_object().is_some_and(|body| !body.is_empty()) {
					// One explicitly requested write, without retries. Account responses may
					// contain tokens; ignore those fields and clear the owned response buffer.
					let bytes = zeroize::Zeroizing::new(
						self.request_limited(
							Method::PATCH,
							"/users/@me",
							Some(body),
							profile::MAX_PROFILE_WIRE,
						)
						.await?,
					);
					let saved: UserDto = discord_protocol::decode(&bytes).map_err(|_| {
						Failure::ProtocolAt(
							"Profile save could not be confirmed; reload before retrying",
						)
					})?;
					if saved.id != user || saved.bot {
						return Err(Failure::Protocol);
					}
				}
				if !profile_body.is_empty() {
					let _bytes = zeroize::Zeroizing::new(
						self.request_limited(
							Method::PATCH,
							"/users/@me/profile",
							Some(serde_json::Value::Object(profile_body)),
							profile::MAX_PROFILE_WIRE,
						)
						.await?,
					);
				}
			}
		}
		let path = format!(
			"/users/{user}/profile?with_mutual_guilds=false&with_mutual_friends=false&with_mutual_friends_count=false"
		);
		let bytes = self
			.request_limited(Method::GET, &path, None, profile::MAX_PROFILE_WIRE)
			.await?;
		let saved = profile::decode_profile(&bytes, None, false).map_err(|_| Failure::Protocol)?;
		if saved.user.id != user || saved.limited || saved.private || saved.guild.is_some() {
			return Err(Failure::ProtocolAt(
				"Full account profile is unavailable; reload before editing",
			));
		}
		if let Some(changes) = changes
			&& (changes
				.global_name
				.as_ref()
				.is_some_and(|name| *name != saved.global_name)
				|| changes.bio.as_ref().is_some_and(|bio| *bio != saved.bio)
				|| changes
					.pronouns
					.as_ref()
					.is_some_and(|pronouns| *pronouns != saved.pronouns)
				|| changes
					.accent_color
					.is_some_and(|color| color != saved.accent_color)
				|| changes
					.avatar
					.as_ref()
					.is_some_and(|avatar| avatar.is_some() != saved.user.avatar.is_some())
				|| changes
					.banner
					.as_ref()
					.is_some_and(|banner| banner.is_some() != saved.banner.is_some())
				|| changes
					.theme_colors
					.is_some_and(|colors| colors != saved.theme_colors)
				|| changes
					.name_style
					.as_ref()
					.is_some_and(|style| *style != model::ProfileNameStyle::from_user(&saved.user)))
		{
			return Err(Failure::ProtocolAt(
				"Profile changes were not confirmed; reload before retrying",
			));
		}
		Ok(Box::new(saved))
	}
	/// Selects or clears the account's active Server Tag (`PUT /users/@me/clan`, `[unofficial]`).
	pub(super) async fn set_primary_guild(
		&self,
		user: Id,
		guild: Option<Id>,
	) -> Result<Option<model::ClanTag>, Failure> {
		if user.0 == 0 || guild.is_some_and(|id| id.0 == 0) {
			return Err(Failure::Protocol);
		}
		let body = profile::primary_guild_body(guild);
		let bytes = zeroize::Zeroizing::new(
			self.request_limited(
				Method::PUT,
				"/users/@me/clan",
				Some(body),
				discord_protocol::account_settings::MAX_OVERVIEW_WIRE,
			)
			.await?,
		);
		if let Ok(updated) = discord_protocol::decode::<discord_protocol::UserDto>(&bytes)
			&& updated.id == user
		{
			return Ok(updated.into_model().primary_guild.map(|boxed| *boxed));
		}
		// Fallback readback via own profile when the endpoint returns 204 or minimal body.
		let saved = self.edit_profile(user, None).await?;
		Ok(saved.clan)
	}
}

// The client serializes array query parameters as repeated keys, not CSV.
fn board_games_path(ids: &[Id]) -> String {
	let query = ids
		.iter()
		.map(|id| format!("game_ids={id}"))
		.collect::<Vec<_>>()
		.join("&");
	format!("/games?{query}")
}

#[cfg(debug_assertions)]
pub fn debug_profile_board_request_check() {
	assert_eq!(
		board_games_path(&[Id(2), Id(3)]),
		"/games?game_ids=2&game_ids=3"
	);
	assert_eq!(board_games_path(&[Id(2)]), "/games?game_ids=2");
}

#[cfg(test)]
mod tests {
	use super::*;
	#[tokio::test]
	async fn profile_name_style_uses_own_account_fields_and_confirms_readback() {
		use crate::server_profile::tests::reply;
		let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
		let mut api = DiscordApi::new(std::sync::Arc::new(
			client_core::auth::SessionSecret::from_owner_input("SYNTHETIC_STYLE_TOKEN".into())
				.unwrap(),
		))
		.unwrap();
		api.base = format!("http://{}", listener.local_addr().unwrap());
		let style = model::ProfileNameStyle {
			font: 11,
			effect: 2,
			colors: vec![1, 2],
		};
		let server = async {
			reply(&listener,"PATCH /users/@me",Some(serde_json::json!({"display_name_font_id":11,"display_name_effect_id":2,"display_name_colors":[1,2]})),200,r#"{"id":"1","username":"synthetic"}"#).await;
			reply(&listener,"GET /users/1/profile?with_mutual_guilds=false&with_mutual_friends=false&with_mutual_friends_count=false",None,200,r#"{"user":{"id":"1","username":"synthetic","display_name_styles":{"font_id":11,"effect_id":2,"colors":[1,2]}},"user_profile":{}}"#).await;
		};
		let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
			tokio::join!(
				api.edit_profile(
					Id(1),
					Some(ProfileEdit {
						name_style: Some(Some(style.clone())),
						..Default::default()
					})
				),
				server
			)
		})
		.await
		.unwrap();
		assert!(model::ProfileNameStyle::from_user(&result.unwrap().user) == Some(style));
	}
	use client_core::{Command, Event, auth::SessionSecret};
	use serde_json::{Value, json};
	use std::{sync::Arc, time::Duration};
	use tokio::{
		io::{AsyncReadExt, AsyncWriteExt},
		net::TcpListener,
	};

	const GET: &str = "GET /users/1/profile?with_mutual_guilds=false&with_mutual_friends=false&with_mutual_friends_count=false";
	const PATCH: &str = "PATCH /users/@me";
	const USER: &str =
		r#"{"id":"1","username":"synthetic","global_name":null,"avatar":null,"discriminator":"0"}"#;
	const PROFILE: &str = r#"{"user":{"id":"1","username":"synthetic","global_name":null,"avatar":null,"discriminator":"0"},"user_profile":{"bio":"hello","pronouns":"","accent_color":null},"mutual_guilds":null,"mutual_friends":null}"#;

	#[tokio::test]
	async fn banners_and_themes_are_explicitly_partitioned_and_confirmed() {
		tokio::time::timeout(Duration::from_secs(10), async {
			let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
			let mut api = DiscordApi::new(Arc::new(SessionSecret::from_owner_input("SYNTHETIC_PROFILE_APPEARANCE_TOKEN".into()).unwrap())).unwrap();
			api.base = format!("http://{}", listener.local_addr().unwrap());
			let banner = "data:image/png;base64,iVBORw0KGgo=";
			let edit = ProfileEdit { banner: Some(Some(banner.into())), theme_colors: Some(Some([0x123456, 0xabcdef])), ..Default::default() };
			let saved = json!({"user":{"id":"1","username":"synthetic"},"user_profile":{"banner":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","theme_colors":[0x123456,0xabcdef]}}).to_string();
			let server = async {
				respond(&listener, PATCH, Some(json!({"banner":banner})), 200, USER).await;
				respond(&listener, "PATCH /users/@me/profile", Some(json!({"theme_colors":[0x123456,0xabcdef]})), 200, "{}").await;
				respond(&listener, GET, None, 200, &saved).await;
			};
			let (result, ()) = tokio::join!(api.edit_profile(Id(1), Some(edit)), server);
			assert_eq!(result.unwrap().theme_colors, Some([0x123456,0xabcdef]));
			let clear = ProfileEdit { theme_colors: Some(None), ..Default::default() };
			let server = async {
				respond(&listener, "PATCH /users/@me/profile", Some(json!({"theme_colors":null})), 200, "{}").await;
				respond(&listener, GET, None, 200, PROFILE).await;
			};
			let (result, ()) = tokio::join!(api.edit_profile(Id(1), Some(clear)), server);
			assert!(result.unwrap().theme_colors.is_none());
			assert!(tokio::time::timeout(Duration::from_millis(20), listener.accept()).await.is_err());
		}).await.unwrap();
	}

	async fn respond(
		listener: &TcpListener,
		route: &str,
		body: Option<Value>,
		status: u16,
		response: &str,
	) {
		let (mut socket, _) = listener.accept().await.unwrap();
		let mut bytes = Vec::new();
		loop {
			let mut chunk = [0; 1024];
			let count = socket.read(&mut chunk).await.unwrap();
			assert!(count > 0);
			bytes.extend_from_slice(&chunk[..count]);
			assert!(bytes.len() <= 8192);
			if let Some(end) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
				let headers = std::str::from_utf8(&bytes[..end]).unwrap();
				let length = headers
					.lines()
					.find_map(|line| {
						line.to_ascii_lowercase()
							.strip_prefix("content-length: ")
							.and_then(|length| length.parse::<usize>().ok())
					})
					.unwrap_or_default();
				if bytes.len() < end + 4 + length {
					continue;
				}
				assert!(headers.starts_with(&format!("{route} HTTP/1.1\r\n")));
				assert_eq!(
					if length == 0 {
						None
					} else {
						Some(
							serde_json::from_slice::<Value>(&bytes[end + 4..end + 4 + length])
								.unwrap(),
						)
					},
					body
				);
				break;
			}
		}
		socket.write_all(format!("HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nRetry-After: 0.001\r\nConnection: close\r\n\r\n{response}", response.len()).as_bytes()).await.unwrap();
	}

	#[tokio::test]
	async fn profile_edits_send_only_changes_confirm_readback_and_do_not_retry() {
		tokio::time::timeout(Duration::from_secs(10), async {
			let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
			let mut api = DiscordApi::new(Arc::new(
				SessionSecret::from_owner_input("SYNTHETIC_PROFILE_EDIT_TOKEN".into()).unwrap(),
			))
			.unwrap();
			api.base = format!("http://{}", listener.local_addr().unwrap());
			let edit = ProfileEdit {
				global_name: Some(None),
				bio: Some("hello".into()),
				pronouns: Some(String::new()),
				accent_color: Some(None),
				avatar: None,
				..Default::default()
			};
			let server = async {
				respond(
					&listener,
					PATCH,
					Some(json!({"global_name":null,"bio":"hello","accent_color":null})),
					200,
					USER,
				)
				.await;
				respond(
					&listener,
					"PATCH /users/@me/profile",
					Some(json!({"pronouns":""})),
					200,
					"{}",
				)
				.await;
				respond(&listener, GET, None, 200, PROFILE).await;
			};
			let (event, ()) = tokio::join!(
				api.execute(Command::EditProfile {
					user: Id(1),
					request: 42,
					changes: Some(edit)
				}),
				server
			);
			let Event::ProfileEdited {
				user,
				request,
				result,
			} = event
			else {
				panic!("wrong event")
			};
			assert_eq!((user, request), (Id(1), 42));
			assert_eq!(result.unwrap().bio, "hello");
			let set = ProfileEdit {
				global_name: Some(Some("New name".into())),
				bio: Some(String::new()),
				pronouns: Some("they/them".into()),
				accent_color: Some(Some(0x123456)),
				avatar: None,
				..Default::default()
			};
			let server = async {
				respond(
					&listener,
					PATCH,
					Some(json!({"global_name":"New name","bio":"","accent_color":0x123456})),
					200,
					USER,
				)
				.await;
				respond(
					&listener,
					"PATCH /users/@me/profile",
					Some(json!({"pronouns":"they/them"})),
					200,
					"{}",
				)
				.await;
				let saved = json!({"user":{"id":"1","username":"synthetic","global_name":"New name"},"user_profile":{"bio":"","pronouns":"they/them","accent_color":0x123456}}).to_string();
				respond(&listener, GET, None, 200, &saved).await;
			};
			let (result, ()) = tokio::join!(api.edit_profile(Id(1), Some(set)), server);
			assert_eq!(result.unwrap().user.name, "New name");

			let only_pronouns = ProfileEdit {
				pronouns: Some("she/her".into()),
				..Default::default()
			};
			let server = async {
				respond(
					&listener,
					"PATCH /users/@me/profile",
					Some(json!({"pronouns":"she/her"})),
					200,
					"{}",
				)
				.await;
				let saved = json!({"user":{"id":"1","username":"synthetic"},"user_profile":{"pronouns":"she/her"}}).to_string();
				respond(&listener, GET, None, 200, &saved).await;
			};
			let (result, ()) = tokio::join!(api.edit_profile(Id(1), Some(only_pronouns)), server);
			assert_eq!(result.unwrap().pronouns, "she/her");

			let pronouns_and_theme = ProfileEdit {
				pronouns: Some("they/them".into()),
				theme_colors: Some(Some([0x123456, 0xabcdef])),
				..Default::default()
			};
			let server = async {
				respond(
					&listener,
					"PATCH /users/@me/profile",
					Some(json!({"pronouns":"they/them","theme_colors":[0x123456,0xabcdef]})),
					200,
					"{}",
				)
				.await;
				let saved = json!({"user":{"id":"1","username":"synthetic"},"user_profile":{"pronouns":"they/them","theme_colors":[0x123456,0xabcdef]}}).to_string();
				respond(&listener, GET, None, 200, &saved).await;
			};
			let (result, ()) =
				tokio::join!(api.edit_profile(Id(1), Some(pronouns_and_theme)), server);
			let saved = result.unwrap();
			assert_eq!(saved.pronouns, "they/them");
			assert_eq!(saved.theme_colors, Some([0x123456, 0xabcdef]));

			let only_bio = ProfileEdit {
				bio: Some("hello".into()),
				..Default::default()
			};
			for changes in [None, Some(ProfileEdit::default()), Some(only_bio.clone())] {
				let server = async {
					if changes.as_ref().is_some_and(|edit| edit.bio.is_some()) {
						respond(&listener, PATCH, Some(json!({"bio":"hello"})), 200, USER).await;
					}
					respond(&listener, GET, None, 200, PROFILE).await;
				};
				let (result, ()) = tokio::join!(api.edit_profile(Id(1), changes.clone()), server);
				assert_eq!(result.unwrap().bio, "hello");
			}

			for (status, body, expected) in [
				(401, "{}", Failure::Expired),
				(403, "{}", Failure::Forbidden),
				(429, r#"{"retry_after":0.001}"#, Failure::RateLimited),
				(500, "{}", Failure::Ambiguous),
				(200, r#"{"id":"2","username":"other"}"#, Failure::Protocol),
			] {
				let mut api = DiscordApi::new(Arc::new(
					SessionSecret::from_owner_input("SYNTHETIC_PROFILE_EDIT_TOKEN".into()).unwrap(),
				))
				.unwrap();
				api.base = format!("http://{}", listener.local_addr().unwrap());
				let (result, ()) = tokio::join!(
					api.edit_profile(Id(1), Some(only_bio.clone())),
					respond(&listener, PATCH, Some(json!({"bio":"hello"})), status, body)
				);
				assert_eq!(result.err(), Some(expected));
			}
			let server = async {
				respond(&listener, PATCH, Some(json!({"bio":"hello"})), 200, USER).await;
				respond(
					&listener,
					GET,
					None,
					200,
					&PROFILE.replace("hello", "old value"),
				)
				.await;
			};
			let (result, ()) = tokio::join!(api.edit_profile(Id(1), Some(only_bio)), server);
			assert!(matches!(result, Err(Failure::ProtocolAt(_))));
			for body in [format!(r#"{{"user":{USER}}}"#), PROFILE.replace(r#""id":"1""#, r#""id":"2""#)] {
				let (result, ()) = tokio::join!(api.edit_profile(Id(1), None), respond(&listener, GET, None, 200, &body));
				assert!(matches!(result, Err(Failure::ProtocolAt(_))));
			}

			let too_long = ProfileEdit {
				bio: Some("x".repeat(model::MAX_PROFILE_BIO_CHARS + 1)),
				..Default::default()
			};
			assert_eq!(
				api.edit_profile(Id(1), Some(too_long)).await.err(),
				Some(Failure::Protocol)
			);
			assert_eq!(
				api.edit_profile(Id(0), None).await.err(),
				Some(Failure::Protocol)
			);
			assert!(
				tokio::time::timeout(Duration::from_millis(10), listener.accept())
					.await
					.is_err(),
				"invalid edits and retry attempts must not reach the transport"
			);
		})
		.await
		.unwrap();
	}
}
