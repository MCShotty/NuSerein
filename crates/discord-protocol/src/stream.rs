//! Unofficial normal-user screen-stream Gateway dispatch payloads.
use model::Id;
use serde::Deserialize;

#[derive(Deserialize)]
pub struct Key {
	pub stream_key: String,
}
impl Key {
	/// Parses `call:<channel>:<user>` or `guild:<guild>:<channel>:<user>` stream keys.
	pub fn target(&self) -> Option<(Option<Id>, Id, Id)> {
		if self.stream_key.len() > 128 {
			return None;
		}
		let parse_id = |part: &str| {
			let value = part.parse::<u64>().ok()?;
			(value != 0).then_some(Id(value))
		};
		let mut parts = self.stream_key.split(':');
		match parts.next()? {
			"call" => {
				let channel = parse_id(parts.next()?)?;
				let user = parse_id(parts.next()?)?;
				parts.next().is_none().then_some((None, channel, user))
			}
			"guild" => {
				let guild = parse_id(parts.next()?)?;
				let channel = parse_id(parts.next()?)?;
				let user = parse_id(parts.next()?)?;
				parts
					.next()
					.is_none()
					.then_some((Some(guild), channel, user))
			}
			_ => None,
		}
	}
}

#[derive(Deserialize)]
pub struct Created {
	pub stream_key: String,
	pub rtc_server_id: Id,
	/// Viewer payloads have been seen without it; the RTC server then stands in.
	#[serde(default)]
	pub rtc_channel_id: Option<Id>,
}

#[derive(Deserialize)]
pub struct ServerUpdate {
	pub stream_key: String,
	pub token: String,
	pub endpoint: Option<String>,
}

#[derive(Deserialize)]
pub struct Deleted {
	pub stream_key: String,
	/// Why Discord ended the stream, for example `user_requested` or `stream_ended`.
	#[serde(default)]
	pub reason: Option<String>,
}

/// Bounded maximum number of Go Live viewer IDs retained from `STREAM_UPDATE`.
pub const MAX_STREAM_VIEWERS: usize = 128;

#[derive(Deserialize)]
pub struct Updated {
	pub stream_key: String,
	#[serde(default)]
	pub paused: Option<bool>,
	#[serde(
		default,
		deserialize_with = "crate::lossy::opt_truncating_vec::<_, _, MAX_STREAM_VIEWERS>"
	)]
	pub viewer_ids: Option<Vec<Id>>,
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn stream_update_decodes_paused_and_bounds_viewer_ids() {
		let mut ids = Vec::new();
		for i in 1..=(MAX_STREAM_VIEWERS + 20) {
			ids.push(format!("\"{i}\""));
		}
		let json = format!(
			r#"{{"stream_key":"guild:10:20:30","paused":true,"viewer_ids":[{}]}}"#,
			ids.join(",")
		);
		let decoded: Updated = serde_json::from_str(&json).unwrap();
		assert_eq!(decoded.stream_key, "guild:10:20:30");
		assert_eq!(decoded.paused, Some(true));
		let viewers = decoded.viewer_ids.unwrap();
		assert_eq!(viewers.len(), MAX_STREAM_VIEWERS);
		assert_eq!(viewers.first(), Some(&Id(1)));
		assert_eq!(viewers.last(), Some(&Id(MAX_STREAM_VIEWERS as u64)));
	}
}
