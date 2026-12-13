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
				let bytes = self
					.request_limited(
						Method::GET,
						&format!("/guilds/{guild}/vanity-url"),
						None,
						MAX_EXTRAS_WIRE,
					)
					.await?;
				let vanity = wire::decode_vanity(guild, &bytes)
					.map_err(|_| Failure::ProtocolAt("Vanity URL response was unsupported"))?;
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
				let vanity = wire::decode_vanity(guild, &bytes)
					.map_err(|_| Failure::ProtocolAt("Vanity URL response was unsupported"))?;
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
				let widget = wire::decode_widget(guild, &bytes)
					.map_err(|_| Failure::ProtocolAt("Server widget response was unsupported"))?;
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
				let widget = wire::decode_widget(guild, &bytes)
					.map_err(|_| Failure::ProtocolAt("Server widget response was unsupported"))?;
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
					Failure::ProtocolAt("Server templates response was unsupported")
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
