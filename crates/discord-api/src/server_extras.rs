//! Documented Discord REST routes for guild Vanity URL, Server Widget, and Server Templates.
use crate::{DiscordApi, Failure};
use discord_protocol::server_extras::{self as wire, MAX_EXTRAS_WIRE};
use model::{
	Id,
	server_extras::{Action, Result as ExtrasResult},
};
use reqwest::Method;
use serde_json::json;

impl DiscordApi {
	pub(super) async fn server_extras_action(
		&self,
		guild: Id,
		action: &Action,
	) -> Result<ExtrasResult, Failure> {
		if guild.0 == 0 || !action.valid() {
			return Err(Failure::Protocol);
		}
		match action {
			Action::LoadVanity => {
				// Unofficial/unverified issue-tracker reports note non-VANITY_URL guilds may return 400/404.
				let Some(bytes) = self
					.request_optional_limited(
						&format!("/guilds/{guild}/vanity-url"),
						MAX_EXTRAS_WIRE,
					)
					.await
					.map_err(|f| {
						f.protocol_at("Custom invite link is unavailable for this server.")
					})?
				else {
					return Err(Failure::ProtocolAt(
						"Custom invite link is unavailable for this server.",
					));
				};
				let vanity = wire::decode_vanity(guild, &bytes).map_err(|_| {
					Failure::ProtocolAt("Could not load custom invite link. Try again in a moment.")
				})?;
				Ok(ExtrasResult::Vanity(vanity))
			}
			Action::SaveVanity { code } => {
				let body = json!({ "code": code });
				let bytes = self
					.request_limited(
						Method::PATCH,
						&format!("/guilds/{guild}/vanity-url"),
						Some(body),
						MAX_EXTRAS_WIRE,
					)
					.await?;
				let vanity = wire::decode_vanity(guild, &bytes).map_err(|_| {
					Failure::ProtocolAt(
						"Could not confirm the custom invite link change. Reload to check.",
					)
				})?;
				Ok(ExtrasResult::Vanity(vanity))
			}
			Action::LoadWidget => {
				let bytes = self
					.request_limited(
						Method::GET,
						&format!("/guilds/{guild}/widget"),
						None,
						MAX_EXTRAS_WIRE,
					)
					.await?;
				let widget = wire::decode_widget(guild, &bytes).map_err(|_| {
					Failure::ProtocolAt(
						"Could not load server widget settings. Try again in a moment.",
					)
				})?;
				Ok(ExtrasResult::Widget(widget))
			}
			Action::SaveWidget {
				enabled,
				channel_id,
			} => {
				let body = json!({
					"enabled": enabled,
					"channel_id": channel_id,
				});
				let bytes = self
					.request_limited(
						Method::PATCH,
						&format!("/guilds/{guild}/widget"),
						Some(body),
						MAX_EXTRAS_WIRE,
					)
					.await?;
				let widget = wire::decode_widget(guild, &bytes).map_err(|_| {
					Failure::ProtocolAt(
						"Could not confirm the server widget change. Reload to check.",
					)
				})?;
				Ok(ExtrasResult::Widget(widget))
			}
			Action::LoadTemplates => {
				let bytes = self
					.request_limited(
						Method::GET,
						&format!("/guilds/{guild}/templates"),
						None,
						MAX_EXTRAS_WIRE,
					)
					.await?;
				let templates = wire::decode_templates(guild, &bytes).map_err(|_| {
					Failure::ProtocolAt("Could not load server templates. Try again in a moment.")
				})?;
				Ok(ExtrasResult::Templates(templates))
			}
			Action::CreateTemplate { name, description } => {
				let body = json!({
					"name": name,
					"description": if description.is_empty() { None } else { Some(description.as_str()) },
				});
				let bytes = self
					.request_limited(
						Method::POST,
						&format!("/guilds/{guild}/templates"),
						Some(body),
						MAX_EXTRAS_WIRE,
					)
					.await?;
				let _ = wire::decode_template(&bytes).map_err(|_| Failure::Ambiguous)?;
				let list_bytes = self
					.request_limited(
						Method::GET,
						&format!("/guilds/{guild}/templates"),
						None,
						MAX_EXTRAS_WIRE,
					)
					.await?;
				let templates =
					wire::decode_templates(guild, &list_bytes).map_err(|_| Failure::Ambiguous)?;
				Ok(ExtrasResult::Templates(templates))
			}
			Action::SyncTemplate { code } => {
				let bytes = self
					.request_limited(
						Method::PUT,
						&format!("/guilds/{guild}/templates/{code}"),
						None,
						MAX_EXTRAS_WIRE,
					)
					.await?;
				let _ = wire::decode_template(&bytes).map_err(|_| Failure::Ambiguous)?;
				let list_bytes = self
					.request_limited(
						Method::GET,
						&format!("/guilds/{guild}/templates"),
						None,
						MAX_EXTRAS_WIRE,
					)
					.await?;
				let templates =
					wire::decode_templates(guild, &list_bytes).map_err(|_| Failure::Ambiguous)?;
				Ok(ExtrasResult::Templates(templates))
			}
			Action::DeleteTemplate { code } => {
				let _ = self
					.request_limited(
						Method::DELETE,
						&format!("/guilds/{guild}/templates/{code}"),
						None,
						MAX_EXTRAS_WIRE,
					)
					.await?;
				let list_bytes = self
					.request_limited(
						Method::GET,
						&format!("/guilds/{guild}/templates"),
						None,
						MAX_EXTRAS_WIRE,
					)
					.await?;
				let templates =
					wire::decode_templates(guild, &list_bytes).map_err(|_| Failure::Ambiguous)?;
				Ok(ExtrasResult::Templates(templates))
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::SessionSecret;
	use std::{sync::Arc, time::Duration};
	use tokio::{
		io::{AsyncReadExt, AsyncWriteExt},
		net::TcpListener,
	};

	#[tokio::test]
	async fn load_vanity_maps_400_404_null_uses_and_empty_204_cleanly() {
		tokio::time::timeout(Duration::from_secs(10), async {
			for (status, body, expected_code) in [
				("200 OK", r#"{"code":null,"uses":null}"#, Ok(None)),
				("204 No Content", "", Ok(None)),
				(
					"400 Bad Request",
					r#"{"code":50020,"message":"synthetic"}"#,
					Err(Failure::ProtocolAt(
						"Custom invite link is unavailable for this server.",
					)),
				),
				(
					"404 Not Found",
					r#"{"message":"synthetic"}"#,
					Err(Failure::ProtocolAt(
						"Custom invite link is unavailable for this server.",
					)),
				),
			] {
				let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
				let mut api = DiscordApi::new(Arc::new(
					SessionSecret::from_owner_input("SYNTHETIC_EXTRAS_TOKEN".into()).unwrap(),
				))
				.unwrap();
				api.base = format!("http://{}", listener.local_addr().unwrap());
				let server = tokio::spawn(async move {
					let (mut socket, _) = listener.accept().await.unwrap();
					let mut buf = [0u8; 4096];
					let n = socket.read(&mut buf).await.unwrap();
					let req = String::from_utf8_lossy(&buf[..n]);
					assert!(req.starts_with("GET /guilds/10/vanity-url "));
					let reply = format!(
						"HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
						body.len()
					);
					socket.write_all(reply.as_bytes()).await.unwrap();
				});
				let result = api.server_extras_action(Id(10), &Action::LoadVanity).await;
				server.await.unwrap();
				match (result, expected_code) {
					(Ok(ExtrasResult::Vanity(vanity)), Ok(code)) => {
						assert_eq!(vanity.guild, Id(10));
						assert_eq!(vanity.code.as_deref(), code);
						assert_eq!(vanity.uses, 0);
					}
					(Err(actual), Err(expected)) => assert_eq!(actual, expected),
					other => panic!("unexpected vanity result: {other:?}"),
				}
			}
		})
		.await
		.unwrap();
	}
}
