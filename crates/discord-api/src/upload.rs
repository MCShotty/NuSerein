//! User-selected files, staged to Discord's signed storage target before message creation.
//! Paths, signed URLs and file bytes are never serialized into diagnostics or retained as drafts.
pub mod external;
mod voice;
pub use voice::VoiceMessage;

use crate::{DiscordApi, Failure};
use client_core::{Command, Event};
use reqwest::{Method, Url};
use std::{
	path::PathBuf,
	time::{Duration, SystemTime},
};
use tokio::{fs::File, io::AsyncReadExt, sync::watch};

pub const MAX_BYTES: u64 = 500_000_000;
pub const MAX_FILES: usize = 10;
pub const MAX_TOTAL_BYTES: u64 = MAX_BYTES;
const CHUNK_BYTES: usize = 64 * 1024;
const MAX_FILENAME_BYTES: usize = 256;
const SPOILER_PREFIX: &str = "SPOILER_";
const MAX_RESPONSE: usize = 64 * 1024;
/// Longest an upload may go without handing the connection a single new byte.
pub(super) const STALL: Duration = Duration::from_secs(60);
/// Longest storage may take to answer once it has been given the last byte. It reports the
/// outcome only after the whole body, and the socket buffers hold some of it until then.
pub(super) const STORAGE_REPLY: Duration = Duration::from_secs(120);
pub(super) const STORAGE_REPLY_BODY: Duration = Duration::from_secs(30);
const CANCELLED: &str = "Upload cancelled; no message was sent";
const CHANGED: &str = "Selected file changed or disappeared; select it again";

/// Maximum character length of attachment alt-text (`description`) accepted by Discord.
pub const MAX_DESCRIPTION_CHARS: usize = 1024;

// Deliberately neither Debug nor Serialize: local paths must not enter logs or session caches.
#[derive(Clone)]
pub struct Source {
	path: PathBuf,
	bytes: Option<std::sync::Arc<[u8]>>,
	filename: String,
	description: Option<String>,
	spoiler: Option<bool>,
	size: u64,
	modified: SystemTime,
}
impl Source {
	pub async fn inspect(path: PathBuf) -> Result<Self, &'static str> {
		if path.as_os_str().as_encoded_bytes().len() > 4096 {
			return Err("Selected path is too long");
		}
		let filename = path
			.file_name()
			.and_then(|n| n.to_str())
			.ok_or("Unsupported filename")?;
		if filename.trim().is_empty()
			|| matches!(filename, "." | "..")
			|| filename.len() > MAX_FILENAME_BYTES
			|| filename
				.chars()
				.any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
		{
			return Err("Unsupported filename");
		}
		let metadata = tokio::fs::symlink_metadata(&path)
			.await
			.map_err(|_| CHANGED)?;
		if !metadata.is_file() || metadata.file_type().is_symlink() {
			return Err("Choose a regular file");
		}
		if metadata.len() == 0 || metadata.len() > MAX_BYTES {
			return Err("Choose a nonempty file up to Discord's 500 MB maximum");
		}
		Ok(Self {
			bytes: None,
			filename: filename.into(),
			description: None,
			spoiler: None,
			path,
			size: metadata.len(),
			modified: metadata
				.modified()
				.map_err(|_| "File modification time is unavailable")?,
		})
	}
	/// A pasted PNG stays in bounded session memory, never in a temporary file.
	pub fn pasted_png(bytes: Vec<u8>) -> Result<Self, &'static str> {
		if bytes.is_empty() || bytes.len() as u64 > MAX_BYTES {
			return Err("Choose a nonempty image up to Discord's 500 MB maximum");
		}
		Ok(Self {
			path: PathBuf::new(),
			filename: "pasted-image.png".into(),
			description: None,
			spoiler: None,
			size: bytes.len() as u64,
			modified: SystemTime::UNIX_EPOCH,
			bytes: Some(bytes.into()),
		})
	}
	/// Pasted text too long for one message becomes an in-memory `message.txt`, like Discord.
	pub fn pasted_text(text: String) -> Result<Self, &'static str> {
		if text.is_empty() || text.len() as u64 > MAX_BYTES {
			return Err("Choose nonempty text up to Discord's 500 MB maximum");
		}
		Ok(Self {
			path: PathBuf::new(),
			filename: "message.txt".into(),
			description: None,
			spoiler: None,
			size: text.len() as u64,
			modified: SystemTime::UNIX_EPOCH,
			bytes: Some(text.into_bytes().into()),
		})
	}
	/// Public artwork already decoded and validated by the host image worker.
	pub fn image_bytes(filename: String, bytes: Vec<u8>) -> Result<Self, &'static str> {
		let valid_name = filename
			.strip_prefix("emoji-")
			.or_else(|| filename.strip_prefix("sticker-"))
			.and_then(|name| name.rsplit_once('.'))
			.is_some_and(|(id, extension)| {
				matches!(extension, "png" | "gif")
					&& id.bytes().all(|b| b.is_ascii_digit())
					&& id.parse::<model::Id>().is_ok_and(|id| id.0 != 0)
			});
		if !valid_name || filename.len() > 40 || bytes.is_empty() || bytes.len() > 8 * 1024 * 1024 {
			return Err("Choose valid emoji or sticker artwork up to 8 MiB");
		}
		Ok(Self {
			path: PathBuf::new(),
			filename,
			description: None,
			spoiler: None,
			size: bytes.len() as u64,
			modified: SystemTime::UNIX_EPOCH,
			bytes: Some(bytes.into()),
		})
	}
	pub fn filename(&self) -> &str {
		&self.filename
	}
	pub fn set_filename(&mut self, name: &str) -> Result<(), &'static str> {
		let trimmed = name.trim();
		if trimmed.is_empty()
			|| matches!(trimmed, "." | "..")
			|| trimmed.len() > 256
			|| trimmed
				.chars()
				.any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
		{
			return Err("Unsupported filename");
		}
		self.filename = trimmed.to_owned();
		Ok(())
	}
	pub fn description(&self) -> Option<&str> {
		self.description.as_deref()
	}
	pub fn set_description(&mut self, description: Option<String>) {
		self.description = description.and_then(|text| {
			let trimmed = text.trim();
			if trimmed.is_empty() {
				return None;
			}
			let mut bounded: String = trimmed
				.chars()
				.filter(|c| !c.is_control() || *c == '\n')
				.take(MAX_DESCRIPTION_CHARS)
				.collect();
			if bounded.trim().is_empty() {
				return None;
			}
			bounded.shrink_to_fit();
			Some(bounded)
		});
	}
	pub fn spoiler(&self) -> bool {
		self.spoiler
			.unwrap_or_else(|| self.filename.starts_with("SPOILER_"))
	}
	pub fn set_spoiler(&mut self, spoiler: bool) {
		self.spoiler = Some(spoiler);
	}
	fn outgoing_filename(&self) -> std::borrow::Cow<'_, str> {
		if self.spoiler == Some(false) {
			let name = self.filename.trim_start_matches(SPOILER_PREFIX);
			if name.trim().is_empty() || matches!(name, "." | "..") {
				return std::borrow::Cow::Borrowed("attachment");
			}
			return std::borrow::Cow::Borrowed(name);
		}
		if self.spoiler() && !self.filename.starts_with(SPOILER_PREFIX) {
			let budget = MAX_FILENAME_BYTES - SPOILER_PREFIX.len();
			if self.filename.len() <= budget {
				return std::borrow::Cow::Owned(format!("{SPOILER_PREFIX}{}", self.filename));
			}
			if let Some((stem, ext)) = self.filename.rsplit_once('.')
				&& !stem.is_empty()
				&& !ext.is_empty()
				&& let Some(stem_budget) = budget.checked_sub(ext.len() + 1)
			{
				let end = stem.floor_char_boundary(stem_budget);
				if end > 0 && !stem[..end].trim().is_empty() {
					return std::borrow::Cow::Owned(format!(
						"{SPOILER_PREFIX}{}.{ext}",
						&stem[..end]
					));
				}
			}
			let end = self.filename.floor_char_boundary(budget);
			let truncated = &self.filename[..end];
			if truncated.trim().is_empty() || matches!(truncated, "." | "..") {
				return std::borrow::Cow::Borrowed("SPOILER_attachment");
			}
			return std::borrow::Cow::Owned(format!("{SPOILER_PREFIX}{truncated}"));
		}
		std::borrow::Cow::Borrowed(&self.filename)
	}
	pub fn size(&self) -> u64 {
		self.size
	}
	/// Bytes this selection holds in session memory; chosen files hold only their metadata.
	pub fn resident_bytes(&self) -> u64 {
		self.bytes.as_ref().map_or(0, |bytes| bytes.len() as u64)
	}
	/// Whole selection bytes for a local preview, only while the file is at most `limit` bytes
	/// and still matches the inspected metadata. Pasted images reuse their in-memory buffer.
	pub async fn preview_bytes(&self, limit: u64) -> Option<std::sync::Arc<[u8]>> {
		if self.size > limit {
			return None;
		}
		if let Some(bytes) = &self.bytes {
			return Some(bytes.clone());
		}
		let metadata = tokio::fs::symlink_metadata(&self.path).await.ok()?;
		if !self.matches(&metadata) {
			return None;
		}
		let mut file = File::open(&self.path).await.ok()?;
		if !self.matches(&file.metadata().await.ok()?) {
			return None;
		}
		let bytes = read_preview(&mut file, self.size).await?;
		if !self.matches(&file.metadata().await.ok()?)
			|| !self.matches(&tokio::fs::symlink_metadata(&self.path).await.ok()?)
		{
			return None;
		}
		Some(bytes.into())
	}
	fn matches(&self, metadata: &std::fs::Metadata) -> bool {
		metadata.is_file()
			&& !metadata.file_type().is_symlink()
			&& metadata.len() == self.size
			&& metadata.modified().ok() == Some(self.modified)
	}
	async fn validate(&self) -> Result<(), Failure> {
		if self.bytes.is_some() {
			return Ok(());
		}
		let metadata = tokio::fs::symlink_metadata(&self.path)
			.await
			.map_err(|_| Failure::ProtocolAt(CHANGED))?;
		if self.matches(&metadata) {
			Ok(())
		} else {
			Err(Failure::ProtocolAt(CHANGED))
		}
	}
}

/// Read no more than the inspected size plus one byte, even if the file keeps growing.
async fn read_preview(reader: impl tokio::io::AsyncRead + Unpin, size: u64) -> Option<Vec<u8>> {
	let mut bytes = Vec::new();
	reader
		.take(size.checked_add(1)?)
		.read_to_end(&mut bytes)
		.await
		.ok()?;
	(bytes.len() as u64 == size).then_some(bytes)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
	Preparing,
	Uploading { sent: u64, total: u64 },
	Sending,
	Finished,
	Cancelled,
	Failed(&'static str),
}

#[derive(serde::Deserialize)]
struct UploadResponse {
	attachments: Vec<Target>,
}
#[derive(serde::Deserialize)]
struct Target {
	#[serde(default)]
	id: Option<serde_json::Value>,
	upload_url: String,
	upload_filename: String,
}

/// What the staged files belong to: a message in an existing channel, or a new forum post.
enum Destination {
	Interaction(client_core::interactions::Request),
	Send {
		nonce: String,
		reply: Option<client_core::Reply>,
		tts: bool,
	},
	Post {
		guild: model::Id,
		title: String,
		tags: Vec<model::Id>,
		request: u64,
	},
}
impl Destination {
	/// Report a failure as the event the caller's flow expects; no write was accepted.
	fn failed(self, channel: model::Id, failure: Failure) -> Event {
		match self {
			Self::Interaction(request) => {
				Event::Interaction(client_core::interactions::Event::Submitted {
					nonce: request.nonce,
					result: Err(failure),
				})
			}
			Self::Send { nonce, .. } => Event::SendResult {
				nonce,
				result: Err(failure),
			},
			Self::Post { request, .. } => Event::PostCreated {
				parent: channel,
				request,
				result: Err(failure),
			},
		}
	}
}
fn status<T>(result: &Result<T, Failure>) -> Status {
	match result {
		Ok(_) => Status::Finished,
		Err(Failure::ProtocolAt(CANCELLED)) => Status::Cancelled,
		Err(failure) => Status::Failed(failure.label()),
	}
}

impl DiscordApi {
	pub async fn upload_message(
		&self,
		command: Command,
		source: Source,
		progress: watch::Sender<Status>,
		cancel: watch::Receiver<bool>,
	) -> Event {
		self.upload_messages(command, vec![source], progress, cancel)
			.await
	}

	pub async fn upload_messages(
		&self,
		command: Command,
		sources: Vec<Source>,
		progress: watch::Sender<Status>,
		mut cancel: watch::Receiver<bool>,
	) -> Event {
		let (channel, content, target) = match command {
			Command::Interaction(request) => {
				if !request.valid()
					|| !crate::interactions::valid_uploads(&request, sources.len())
					|| !crate::interactions::valid_file_types(&request, &sources)
					|| !matches!(
						&request.data,
						client_core::interactions::Data::Modal { .. }
							| client_core::interactions::Data::ApplicationCommand { .. }
					) {
					progress.send_replace(Status::Failed(
						"Invalid interaction upload; reselect the files",
					));
					return Event::Interaction(client_core::interactions::Event::Submitted {
						nonce: request.nonce,
						result: Err(Failure::ProtocolAt(
							"Invalid interaction upload; reselect the files",
						)),
					});
				}
				(
					request.channel_id,
					String::new(),
					Destination::Interaction(request),
				)
			}
			Command::Send {
				channel,
				content,
				nonce,
				reply,
				sticker: None,
				tts,
			} => (channel, content, Destination::Send { nonce, reply, tts }),
			// A forum post is one request: its files are staged before the thread exists.
			Command::CreatePost {
				parent,
				guild,
				title,
				content,
				tags,
				request,
				..
			} => (
				parent,
				content,
				Destination::Post {
					guild,
					title,
					tags,
					request,
				},
			),
			_ => {
				progress.send_replace(Status::Failed("Invalid upload request"));
				return Event::Failure(Failure::ProtocolAt("Invalid upload request"));
			}
		};
		if content.chars().count() > client_core::MAX_PREMIUM_CONTENT {
			let failure = Failure::ProtocolAt("Message is too long; no file was uploaded");
			progress.send_replace(Status::Failed(failure.label()));
			return target.failed(channel, failure);
		}
		if sources.is_empty()
			|| sources.len() > MAX_FILES
			|| sources.iter().map(Source::size).sum::<u64>() > MAX_TOTAL_BYTES
		{
			let failure = Failure::ProtocolAt(
				"Choose up to 10 files totaling at most 500 MB; account limits may be lower",
			);
			progress.send_replace(Status::Failed(failure.label()));
			return target.failed(channel, failure);
		}
		let total = sources.iter().map(Source::size).sum::<u64>();
		progress.send_replace(Status::Preparing);
		let prepare = async {
			for source in &sources {
				source.validate().await?;
			}
			let mut attachments = Vec::with_capacity(sources.len());
			let mut completed = 0;
			for (id, source) in sources.iter().enumerate() {
				attachments.push(
					self.upload_file(channel, source, id, &progress, completed, total)
						.await?,
				);
				completed += source.size();
			}
			Ok::<_, Failure>(attachments)
		};
		let prepared = tokio::select! {
			biased;
			_ = cancelled(&mut cancel) => Err(Failure::ProtocolAt(CANCELLED)),
			result = prepare => result,
		};
		// Past this boundary cancellation may race Discord's acceptance. Never claim
		// cancellation deleted a message or a post, and never retry the POST.
		let attachment = match prepared {
			Ok(attachment) if !*cancel.borrow() && cancel.has_changed().is_ok() => Some(attachment),
			Ok(_) => None,
			Err(failure) => {
				progress.send_replace(status(&Err::<(), _>(failure)));
				return target.failed(channel, failure);
			}
		};
		let Some(attachment) = attachment else {
			let failure = Failure::ProtocolAt(CANCELLED);
			progress.send_replace(Status::Cancelled);
			return target.failed(channel, failure);
		};
		progress.send_replace(Status::Sending);
		match target {
			Destination::Interaction(request) => {
				let result = tokio::select! {
					biased;
					_ = cancelled(&mut cancel) => Err(Failure::Ambiguous),
					result = self.interaction(&request,Some(attachment)) => result,
				};
				progress.send_replace(status(&result));
				Event::Interaction(client_core::interactions::Event::Submitted {
					nonce: request.nonce,
					result,
				})
			}
			Destination::Send { nonce, reply, tts } => {
				let result = tokio::select! {
					biased;
					_ = cancelled(&mut cancel) => Err(Failure::Ambiguous),
					result = self.send_message_with_captcha(channel, &content, &nonce, (reply, Some(attachment), None), tts, None, None) => result,
				};
				progress.send_replace(status(&result));
				Event::SendResult { nonce, result }
			}
			Destination::Post {
				guild,
				title,
				tags,
				request,
			} => {
				let result = tokio::select! {
					biased;
					_ = cancelled(&mut cancel) => Err(Failure::Ambiguous),
					result = self.create_post(channel, guild, (&title, &tags), &content, Some(attachment)) => result,
				};
				progress.send_replace(status(&result));
				Event::PostCreated {
					parent: channel,
					request,
					result,
				}
			}
		}
	}

	async fn upload_file(
		&self,
		channel: model::Id,
		source: &Source,
		id: usize,
		progress: &watch::Sender<Status>,
		completed: u64,
		batch_total: u64,
	) -> Result<serde_json::Value, Failure> {
		source.validate().await?;
		let (file, original): (Box<dyn tokio::io::AsyncRead + Send + Unpin>, Option<File>) =
			if let Some(bytes) = &source.bytes {
				(Box::new(std::io::Cursor::new(bytes.clone())), None)
			} else {
				let file = File::open(&source.path)
					.await
					.map_err(|_| Failure::ProtocolAt(CHANGED))?;
				if !source.matches(
					&file
						.metadata()
						.await
						.map_err(|_| Failure::ProtocolAt(CHANGED))?,
				) {
					return Err(Failure::ProtocolAt(CHANGED));
				}
				let original = file
					.try_clone()
					.await
					.map_err(|_| Failure::ProtocolAt(CHANGED))?;
				(Box::new(file), Some(original))
			};
		let body = serde_json::json!({"files":[{"id":id.to_string(),"filename":source.outgoing_filename(),"file_size":source.size(),"is_clip":false}]});
		let response = self
			.request_limited(
				Method::POST,
				&format!("/channels/{channel}/attachments"),
				Some(body),
				MAX_RESPONSE,
			)
			.await
			.map_err(|f| {
				if f == Failure::Ambiguous {
					Failure::ProtocolAt("Upload preparation failed; no message was sent")
				} else {
					f
				}
			})?;
		let mut response: UploadResponse = serde_json::from_slice(&response).map_err(|_| {
			Failure::ProtocolAt("Could not start the file upload. No message was sent.")
		})?;
		if response.attachments.len() != 1 {
			return Err(Failure::ProtocolAt(
				"Could not start the file upload. No message was sent.",
			));
		}
		let target = response.attachments.remove(0);
		if target
			.id
			.as_ref()
			.is_some_and(|value| value != &id.to_string() && value != id)
			|| target.upload_filename.is_empty()
			|| target.upload_filename.len() > 1024
			|| target.upload_filename.chars().any(char::is_control)
		{
			return Err(Failure::ProtocolAt(
				"Could not start the file upload. No message was sent.",
			));
		}
		let url = self.upload_url(&target.upload_url)?;
		if self.stopped() {
			return Err(Failure::Expired);
		}
		let client = self.upload_client().await?;
		if self.stopped() {
			return Err(Failure::Expired);
		}
		let total = source.size();
		progress.send_replace(Status::Uploading {
			sent: completed,
			total: batch_total,
		});
		let updates = progress.clone();
		let stream = futures_util::stream::try_unfold((file, 0u64), move |(mut file, sent)| {
			let updates = updates.clone();
			async move {
				if sent == total {
					return Ok::<_, std::io::Error>(None);
				}
				let mut bytes = vec![0; (total - sent).min(CHUNK_BYTES as u64) as usize];
				file.read_exact(&mut bytes).await?;
				let sent = sent + bytes.len() as u64;
				// Latest-value progress cannot fill the session event queue. Bytes count
				// data supplied to HTTP, not a remote receipt or confirmed message.
				updates.send_replace(Status::Uploading {
					sent: completed + sent,
					total: batch_total,
				});
				Ok(Some((bytes, (file, sent))))
			}
		});
		let sending = client
			.put(url)
			.header(
				reqwest::header::CONTENT_TYPE,
				content_type(&source.outgoing_filename()),
			)
			.header(reqwest::header::CONTENT_LENGTH, total)
			.body(reqwest::Body::wrap_stream(stream))
			.send();
		let mut response = tokio::select! {
			biased;
			response = sending => response
				.map_err(|_| Failure::ProtocolAt("File upload failed; no message was sent"))?,
			() = stalled(progress.subscribe(), completed + total) => {
				return Err(Failure::ProtocolAt("File upload stalled; no message was sent"));
			}
		};
		if !response.status().is_success() {
			return Err(Failure::ProtocolAt(
				"File upload rejected; no message was sent",
			));
		}
		if *progress.borrow()
			!= (Status::Uploading {
				sent: completed + total,
				total: batch_total,
			}) {
			return Err(Failure::ProtocolAt(
				"File upload incomplete; no message was sent",
			));
		}
		if response
			.content_length()
			.is_some_and(|n| n > MAX_RESPONSE as u64)
		{
			return Err(Failure::ProtocolAt("Upload response exceeded its limit"));
		}
		let mut received = 0;
		let drain = async {
			while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Network)? {
				received += chunk.len();
				if received > MAX_RESPONSE {
					return Err(Failure::ProtocolAt("Upload response exceeded its limit"));
				}
			}
			Ok(())
		};
		tokio::time::timeout(STORAGE_REPLY_BODY, drain)
			.await
			.map_err(|_| Failure::Network)??;
		source.validate().await?;
		if let Some(original) = original
			&& !source.matches(
				&original
					.metadata()
					.await
					.map_err(|_| Failure::ProtocolAt(CHANGED))?,
			) {
			return Err(Failure::ProtocolAt(CHANGED));
		}
		if self.stopped() {
			return Err(Failure::Expired);
		}
		let mut attachment = serde_json::json!({
			"id": id.to_string(),
			"filename": source.outgoing_filename(),
			"uploaded_filename": target.upload_filename,
		});
		if let Some(description) = source.description() {
			attachment["description"] = description.into();
		}
		Ok(attachment)
	}

	fn upload_url(&self, value: &str) -> Result<Url, Failure> {
		let invalid = Failure::ProtocolAt("Upload storage address rejected; no file was uploaded");
		if value.len() > 4096 {
			return Err(invalid);
		}
		let url = Url::parse(value).map_err(|_| invalid)?;
		if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
			return Err(invalid);
		}
		let allowed = url.scheme() == "https"
			&& url.host_str() == Some("discord-attachments-uploads-prd.storage.googleapis.com")
			&& url.port_or_known_default() == Some(443);
		#[cfg(test)]
		let allowed = allowed
			|| (url.scheme() == "http"
				&& self.upload_origin.is_some_and(|address| {
					address.ip().is_loopback()
						&& url.host_str() == Some("127.0.0.1")
						&& url.port() == Some(address.port())
				}));
		if allowed { Ok(url) } else { Err(invalid) }
	}
}

/// MIME type the official client declares on the storage PUT, from the filename extension.
fn content_type(filename: &str) -> &'static str {
	let extension = filename
		.rsplit_once('.')
		.map(|(_, e)| e.to_ascii_lowercase())
		.unwrap_or_default();
	match extension.as_str() {
		"png" => "image/png",
		"jpg" | "jpeg" => "image/jpeg",
		"gif" => "image/gif",
		"webp" => "image/webp",
		"heic" => "image/heic",
		"heif" => "image/heif",
		"svg" => "image/svg+xml",
		"mp4" => "video/mp4",
		"webm" => "video/webm",
		"mov" => "video/quicktime",
		"mp3" => "audio/mpeg",
		"ogg" => "audio/ogg",
		"wav" => "audio/wav",
		"pdf" => "application/pdf",
		"zip" => "application/zip",
		"json" => "application/json",
		"txt" | "md" | "log" | "rs" | "toml" | "csv" => "text/plain",
		_ => "application/octet-stream",
	}
}

/// Completes only when an upload has stopped making progress. A healthy upload on a slow link
/// takes minutes, so liveness is bytes handed to the connection, never elapsed time. Once every
/// byte is out, storage gets `STORAGE_REPLY` to answer.
pub(super) async fn stalled(progress: watch::Receiver<Status>, all_sent: u64) {
	stalled_with(progress, all_sent, STALL, STORAGE_REPLY).await;
}

pub(super) async fn stalled_with(
	mut progress: watch::Receiver<Status>,
	all_sent: u64,
	stall: Duration,
	reply: Duration,
) {
	loop {
		let limit = match *progress.borrow_and_update() {
			Status::Uploading { sent, .. } if sent >= all_sent => reply,
			_ => stall,
		};
		match tokio::time::timeout(limit, progress.changed()).await {
			Err(_) => return,
			Ok(Ok(())) => {}
			// The sender is gone: the send is being abandoned elsewhere.
			Ok(Err(_)) => std::future::pending().await,
		}
	}
}

async fn cancelled(cancel: &mut watch::Receiver<bool>) {
	loop {
		let requested = *cancel.borrow_and_update();
		if requested || cancel.changed().await.is_err() {
			return;
		}
	}
}

#[cfg(test)]
mod tests {
	#[tokio::test]
	async fn the_stall_watch_follows_progress_not_elapsed_time() {
		assert_eq!(super::STALL, Duration::from_secs(60));
		assert_eq!(super::STORAGE_REPLY, Duration::from_secs(120));
		assert_eq!(super::STORAGE_REPLY_BODY, Duration::from_secs(30));
		let stall = Duration::from_millis(60);
		let reply = Duration::from_millis(120);
		let uploading = |sent| super::Status::Uploading { sent, total: 100 };
		let (progress, status) = super::watch::channel(uploading(0));
		let watch = super::stalled_with(status, 100, stall, reply);
		tokio::pin!(watch);
		// Steady progress outlasts both `stall` and `reply`.
		for sent in 1..=20 {
			tokio::select! {
				biased;
				() = &mut watch => panic!("a moving upload was called stalled"),
				() = tokio::time::sleep(Duration::from_millis(10)) => {}
			}
			progress.send_replace(uploading(sent * 4));
		}
		// Once every byte is out, storage gets `reply` (longer than `stall`) to answer.
		progress.send_replace(uploading(100));
		tokio::select! {
			biased;
			() = &mut watch => panic!("storage was not given time to answer"),
			() = tokio::time::sleep(stall + Duration::from_millis(10)) => {}
		}
		tokio::time::timeout(reply, &mut watch)
			.await
			.expect("an unanswered upload must end");
		// Before the last byte, silence for one stall ends it.
		let (_progress, status) = super::watch::channel(uploading(40));
		tokio::time::timeout(
			stall + Duration::from_millis(50),
			super::stalled_with(status, 100, stall, reply),
		)
		.await
		.expect("a stopped upload must end");
		// Dropping the sender leaves the watch pending until the send is aborted elsewhere.
		let (progress, status) = super::watch::channel(uploading(40));
		drop(progress);
		assert!(
			tokio::time::timeout(
				stall + Duration::from_millis(20),
				super::stalled_with(status, 100, stall, reply),
			)
			.await
			.is_err()
		);
	}

	#[tokio::test]
	async fn preview_reader_stops_when_a_source_grows_past_its_inspected_size() {
		struct Growing {
			read: usize,
		}
		impl tokio::io::AsyncRead for Growing {
			fn poll_read(
				mut self: std::pin::Pin<&mut Self>,
				_: &mut std::task::Context<'_>,
				buffer: &mut tokio::io::ReadBuf<'_>,
			) -> std::task::Poll<std::io::Result<()>> {
				let count = buffer.remaining();
				assert!(
					self.read + count <= 9,
					"preview read beyond the selection bound"
				);
				buffer.initialize_unfilled()[..count].fill(b'x');
				buffer.advance(count);
				self.read += count;
				std::task::Poll::Ready(Ok(()))
			}
		}
		let mut growing = Growing { read: 0 };
		assert!(super::read_preview(&mut growing, 8).await.is_none());
		assert_eq!(growing.read, 9);
		assert_eq!(
			super::read_preview(std::io::Cursor::new(b"original"), 8).await,
			Some(b"original".to_vec())
		);
		assert!(
			super::read_preview(std::io::Cursor::new(b"short"), 8)
				.await
				.is_none()
		);
	}

	#[tokio::test]
	async fn preview_rejects_changed_files_and_respects_selection_limit() {
		let fixture = Fixture::new(b"original").await;
		let source = Source::inspect(fixture.0.clone()).await.unwrap();
		assert!(source.preview_bytes(7).await.is_none());
		assert_eq!(source.preview_bytes(8).await.unwrap().as_ref(), b"original");
		tokio::fs::write(&fixture.0, b"changed and larger")
			.await
			.unwrap();
		assert!(source.preview_bytes(8).await.is_none());
	}

	#[test]
	fn image_sources_only_accept_bounded_generated_raster_names() {
		for name in ["emoji-7.gif", "sticker-8.png"] {
			let source = super::Source::image_bytes(name.into(), vec![1]).unwrap();
			assert_eq!(source.filename(), name);
			assert_eq!(source.size(), 1);
		}
		for name in [
			"emoji-0.png",
			"emoji-+7.png",
			"sticker-7.json",
			"../emoji-7.png",
			"sticker-7.png?x=1",
		] {
			assert!(super::Source::image_bytes(name.into(), vec![1]).is_err());
		}
		assert!(super::Source::image_bytes("emoji-7.png".into(), vec![]).is_err());
		assert!(
			super::Source::image_bytes("emoji-7.png".into(), vec![0; 8 * 1024 * 1024 + 1]).is_err()
		);
	}
	use super::*;
	use client_core::{Reply, auth::SessionSecret};
	use std::{
		sync::{
			Arc,
			atomic::{AtomicU64, Ordering},
		},
		time::Duration,
	};
	use tokio::{
		io::AsyncWriteExt,
		net::{TcpListener, TcpStream},
	};

	struct Fixture(PathBuf);
	impl Fixture {
		async fn new(bytes: &[u8]) -> Self {
			static NEXT: AtomicU64 = AtomicU64::new(0);
			let path = std::env::temp_dir().join(format!(
				"serein-upload-{}-{}-{}.txt",
				std::process::id(),
				SystemTime::now()
					.duration_since(SystemTime::UNIX_EPOCH)
					.unwrap()
					.as_nanos(),
				NEXT.fetch_add(1, Ordering::Relaxed)
			));
			let mut file = tokio::fs::OpenOptions::new()
				.write(true)
				.create_new(true)
				.open(&path)
				.await
				.unwrap();
			file.write_all(bytes).await.unwrap();
			file.flush().await.unwrap();
			Self(path)
		}
	}
	impl Drop for Fixture {
		fn drop(&mut self) {
			let _ = std::fs::remove_file(&self.0);
		}
	}
	fn api() -> DiscordApi {
		DiscordApi::new(Arc::new(
			SessionSecret::from_owner_input("SYNTHETIC_UPLOAD_TOKEN".into()).unwrap(),
		))
		.unwrap()
	}
	fn command() -> Command {
		Command::Send {
			sticker: None,
			channel: model::Id(1),
			content: String::new(),
			nonce: "synthetic-upload".into(),
			reply: Some(Reply::to(model::Id(2))),
			tts: false,
		}
	}
	async fn request(socket: &mut TcpStream) -> (String, Vec<u8>) {
		let mut data = Vec::new();
		loop {
			let mut chunk = [0; 4096];
			let n = socket.read(&mut chunk).await.unwrap();
			assert!(n > 0);
			data.extend_from_slice(&chunk[..n]);
			assert!(data.len() < 256 * 1024);
			if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
				let head = String::from_utf8(data[..end].to_vec()).unwrap();
				let length: usize = head
					.lines()
					.find_map(|line| {
						line.to_ascii_lowercase()
							.strip_prefix("content-length: ")
							.map(str::to_owned)
					})
					.unwrap()
					.parse()
					.unwrap();
				if data.len() >= end + 4 + length {
					return (head, data[end + 4..end + 4 + length].to_vec());
				}
			}
		}
	}
	async fn respond(socket: &mut TcpStream, status: &str, body: &str) {
		socket
			.write_all(
				format!(
					"HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
					body.len()
				)
				.as_bytes(),
			)
			.await
			.unwrap();
	}
	fn failed(event: Event) -> Failure {
		let Event::SendResult {
			nonce,
			result: Err(failure),
		} = event
		else {
			panic!("expected scoped send failure");
		};
		assert_eq!(nonce, "synthetic-upload");
		failure
	}

	#[tokio::test]
	async fn command_attachments_use_signed_uploads_and_never_repeat_uncertain_execution() {
		use client_core::interactions::{Data, Request};
		use model::{Id, application_commands::Command as Definition};
		for ambiguous in [false, true] {
			tokio::time::timeout(Duration::from_secs(10), async {
                let fixture=Fixture::new(b"synthetic command attachment").await;
                let source=Source::inspect(fixture.0.clone()).await.unwrap();
                let filename=source.filename().to_owned();
                let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();
                let storage=TcpListener::bind("127.0.0.1:0").await.unwrap();
                let mut api=api();
                api.base=format!("http://{}",listener.local_addr().unwrap());
                api.upload_origin=Some(storage.local_addr().unwrap());
                api.interaction_session(Some(zeroize::Zeroizing::new("synthetic-session".into()))).unwrap();
                let upload_url=format!("http://{}/signed",storage.local_addr().unwrap());
                let server=tokio::spawn(async move {
                    let (mut socket,_)=listener.accept().await.unwrap();
                    let (head,_)=request(&mut socket).await;
                    assert!(head.starts_with("POST /channels/1/attachments "));
                    respond(&mut socket,"200 OK",&serde_json::json!({"attachments":[{"id":0,"upload_url":upload_url,"upload_filename":"synthetic/command"}]}).to_string()).await;
                    let (mut socket,_)=storage.accept().await.unwrap();
                    let (head,bytes)=request(&mut socket).await;
                    assert!(head.starts_with("PUT /signed "));
                    assert!(!head.to_ascii_lowercase().contains("authorization"));
                    assert!(!head.to_ascii_lowercase().contains("cookie"));
                    assert!(!head.contains("SYNTHETIC_UPLOAD_TOKEN"));
                    assert_eq!(bytes,b"synthetic command attachment");
                    respond(&mut socket,"200 OK","").await;
                    let (mut socket,_)=listener.accept().await.unwrap();
                    let (head,bytes)=request(&mut socket).await;
                    assert!(head.starts_with("POST /interactions "));
                    let body:serde_json::Value=serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(body["type"],2);
                    assert_eq!(body["data"]["options"][0]["options"][0]["value"],"0");
                    assert_eq!(body["data"]["attachments"],serde_json::json!([{"id":"0","filename":filename,"uploaded_filename":"synthetic/command"}]));
                    if ambiguous { drop(socket); } else { respond(&mut socket,"204 No Content","").await; }
                    assert!(tokio::time::timeout(Duration::from_millis(100),listener.accept()).await.is_err());
                });
                let definition:Definition=serde_json::from_value(serde_json::json!({
                    "id":"10","version":"11","application_id":"12","name":"upload","description":"Upload",
                    "options":[{"type":1,"name":"post","description":"Post","options":[{"type":11,"name":"file","description":"File","required":true}]}]
                })).unwrap();
                let invocation=definition.invocation(&["post".into()],&[("file".into(),"0".into())]).unwrap();
                let request=Request {request:1,nonce:"1234".into(),application_id:Id(12),channel_id:Id(1),guild_id:None,message_id:None,message_flags:0,data:Data::ApplicationCommand {invocation:Box::new(invocation)}};
                assert!(request.valid());
                assert!(!crate::interactions::valid_uploads(&request,0));
                assert!(crate::interactions::valid_uploads(&request,1));
                assert!(!crate::interactions::valid_uploads(&request,2));
                let (progress,_)=watch::channel(Status::Preparing);
                let (_cancel,cancelled)=watch::channel(false);
                let Event::Interaction(client_core::interactions::Event::Submitted {result,..})=api.upload_messages(Command::Interaction(request),vec![source],progress,cancelled).await else {panic!("command submission outcome")};
                assert_eq!(result,if ambiguous {Err(Failure::Ambiguous)} else {Ok(())});
                server.await.unwrap();
            }).await.unwrap();
		}
	}

	#[tokio::test]
	async fn voice_upload_preserves_one_audio_attachment_and_never_retries_message() {
		for accepted in [true, false] {
			tokio::time::timeout(Duration::from_secs(10), async {
				let api_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
				let storage = TcpListener::bind("127.0.0.1:0").await.unwrap();
				let mut api = api();
				api.base = format!("http://{}", api_listener.local_addr().unwrap());
				api.upload_origin = Some(storage.local_addr().unwrap());
				let upload_url = format!("http://{}/signed", storage.local_addr().unwrap());
				// Transport-only synthetic bytes; this fixture does not prove Ogg/Opus decoding.
				let recording: Arc<[u8]> = b"synthetic native encoded audio".as_slice().into();
				let voice = VoiceMessage::new(recording.clone(), 1.25, vec![0, 127, 255]).unwrap();
				let server = tokio::spawn(async move {
					let (mut socket, _) = api_listener.accept().await.unwrap();
					let (head, bytes) = request(&mut socket).await;
					assert!(head.starts_with("POST /channels/1/attachments HTTP/1.1"));
					assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(), serde_json::json!({
						"files":[{"id":"0","filename":"voice-message.ogg","file_size":recording.len(),"is_clip":false}]
					}));
					respond(&mut socket, "200 OK", &serde_json::json!({"attachments":[{
						"id":"0","upload_url":upload_url,"upload_filename":"synthetic/voice-message.ogg"
					}]}).to_string()).await;
					let (mut socket, _) = storage.accept().await.unwrap();
					let (head, bytes) = request(&mut socket).await;
					assert!(head.starts_with("PUT /signed HTTP/1.1"));
					let head = head.to_ascii_lowercase();
					assert!(head.contains("content-type: audio/ogg"));
					for forbidden in ["authorization", "cookie", "x-super-properties", "synthetic_upload_token"] {
						assert!(!head.contains(forbidden));
					}
					assert_eq!(bytes, recording.as_ref());
					respond(&mut socket, "200 OK", "").await;
					let (mut socket, _) = api_listener.accept().await.unwrap();
					let (head, bytes) = request(&mut socket).await;
					assert!(head.starts_with("POST /channels/1/messages HTTP/1.1"));
					let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
					assert_eq!(body, serde_json::json!({
						"content":"","nonce":"synthetic-upload","flags":8192,
						"allowed_mentions":{"parse":[],"users":[],"roles":[],"replied_user":true},
						"message_reference":{"message_id":"2","channel_id":"1"},
						"attachments":[{"id":"0","filename":"voice-message.ogg","uploaded_filename":"synthetic/voice-message.ogg",
							"duration_secs":1.25,"waveform":"AH//"}]
					}));
					respond(&mut socket, "200 OK", if accepted {
						r#"{"id":"3","channel_id":"1","author":{"id":"4","username":"Synthetic"},"nonce":"synthetic-upload"}"#
					} else { r#"{"unsupported":true}"# }).await;
					assert!(tokio::time::timeout(Duration::from_millis(100), api_listener.accept()).await.is_err());
				});
				let (progress, status) = watch::channel(Status::Preparing);
				let (_cancel, cancel) = watch::channel(false);
				let Event::SendResult { result, .. } = api.upload_voice_message(command(), voice, progress, cancel).await else {
					panic!("expected voice send result");
				};
				if accepted {
					assert_eq!(result.unwrap().id, model::Id(3));
					assert_eq!(*status.borrow(), Status::Finished);
				} else {
					assert!(matches!(result, Err(Failure::Ambiguous)));
					assert_eq!(*status.borrow(), Status::Failed(Failure::Ambiguous.label()));
				}
				server.await.unwrap();
			}).await.unwrap();
		}
	}

	#[tokio::test]
	async fn voice_invalid_send_or_precancelled_recording_never_contacts_service() {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let mut api = api();
		api.base = format!("http://{}", listener.local_addr().unwrap());
		for (content, sticker, cancelled) in [
			("caption", None, false),
			("@silent", None, false),
			("", Some(model::Id(9)), false),
			("", None, true),
		] {
			let Command::Send {
				channel,
				nonce,
				reply,
				..
			} = command()
			else {
				unreachable!()
			};
			let command = Command::Send {
				channel,
				nonce,
				reply,
				content: content.into(),
				sticker,
				tts: false,
			};
			let voice = VoiceMessage::new(Arc::from([1u8]), 0.1, vec![0]).unwrap();
			let (progress, _) = watch::channel(Status::Preparing);
			let (_cancel, cancel) = watch::channel(cancelled);
			assert!(matches!(
				api.upload_voice_message(command, voice, progress, cancel)
					.await,
				Event::SendResult {
					result: Err(Failure::ProtocolAt(_)),
					..
				}
			));
		}
		assert!(
			tokio::time::timeout(Duration::from_millis(100), listener.accept())
				.await
				.is_err()
		);
	}

	#[test]
	fn voice_metadata_is_byte_and_duration_bounded() {
		for duration in [0.0, -1.0, 120.001, f64::NAN, f64::INFINITY] {
			assert!(VoiceMessage::new(Arc::from([1u8]), duration, vec![0]).is_err());
		}
		for waveform in [vec![], vec![0; 257]] {
			assert!(VoiceMessage::new(Arc::from([1u8]), 1.0, waveform).is_err());
		}
		assert!(VoiceMessage::new(Arc::from([]), 1.0, vec![0]).is_err());
		assert!(VoiceMessage::new(vec![0; voice::MAX_BYTES + 1].into(), 1.0, vec![0]).is_err());
		assert!(VoiceMessage::new(vec![0; voice::MAX_BYTES].into(), 120.0, vec![0; 256]).is_ok());
	}

	#[test]
	fn spoiler_outgoing_filenames_prepend_prefix_and_respect_utf8_cap() {
		let mut pasted = Source::pasted_png(vec![1, 2, 3]).unwrap();
		assert!(!pasted.spoiler());
		assert_eq!(pasted.outgoing_filename(), "pasted-image.png");
		pasted.set_spoiler(true);
		assert!(pasted.spoiler());
		assert_eq!(pasted.outgoing_filename(), "SPOILER_pasted-image.png");
		pasted.set_spoiler(false);
		assert_eq!(pasted.outgoing_filename(), "pasted-image.png");

		let mut already = Source::pasted_png(vec![1]).unwrap();
		already.filename = "SPOILER_shot.png".into();
		assert_eq!(already.outgoing_filename(), "SPOILER_shot.png");
		already.set_spoiler(true);
		assert_eq!(already.outgoing_filename(), "SPOILER_shot.png");
		already.set_spoiler(false);
		assert_eq!(already.outgoing_filename(), "shot.png");

		for degenerate in ["SPOILER_", "SPOILER_.", "SPOILER_.."] {
			let mut cleared = Source::pasted_png(vec![1]).unwrap();
			cleared.filename = degenerate.into();
			cleared.set_spoiler(false);
			assert_eq!(cleared.outgoing_filename(), "attachment");
		}

		// 256-byte ASCII name with extension truncates stem cleanly and keeps extension.
		let mut long_ascii = Source::pasted_png(vec![1]).unwrap();
		long_ascii.filename = format!("{}.png", "a".repeat(252));
		assert_eq!(long_ascii.filename.len(), MAX_FILENAME_BYTES);
		long_ascii.set_spoiler(true);
		let out = long_ascii.outgoing_filename();
		assert!(out.starts_with(SPOILER_PREFIX));
		assert!(out.ends_with(".png"));
		assert_eq!(out.len(), MAX_FILENAME_BYTES);

		// Multibyte UTF-8 stem with 5-byte ".jpeg" extension truncates on a char boundary.
		let mut long_utf8 = Source::pasted_png(vec![1]).unwrap();
		long_utf8.filename = format!("{}.jpeg", "é".repeat(125));
		assert_eq!(long_utf8.filename.len(), 255);
		long_utf8.set_spoiler(true);
		let out = long_utf8.outgoing_filename();
		assert!(out.starts_with(SPOILER_PREFIX));
		assert!(out.ends_with(".jpeg"));
		assert!(out.len() <= MAX_FILENAME_BYTES);
		assert_eq!(out.len(), 8 + 242 + 5);

		// Long name without extension truncates cleanly on a UTF-8 char boundary.
		let mut no_ext = Source::pasted_png(vec![1]).unwrap();
		no_ext.filename = "é".repeat(128);
		assert_eq!(no_ext.filename.len(), MAX_FILENAME_BYTES);
		no_ext.set_spoiler(true);
		let out = no_ext.outgoing_filename();
		assert!(out.starts_with(SPOILER_PREFIX));
		assert_eq!(out.len(), MAX_FILENAME_BYTES);

		// Long name whose extension alone exceeds stem budget falls back to prefix+truncated name.
		let mut huge_ext = Source::pasted_png(vec![1]).unwrap();
		huge_ext.filename = format!("a.{}", "b".repeat(254));
		huge_ext.set_spoiler(true);
		let out = huge_ext.outgoing_filename();
		assert!(out.starts_with("SPOILER_a."));
		assert_eq!(out.len(), MAX_FILENAME_BYTES);

		// 4-byte stem char that doesn't fit before a huge extension still produces valid UTF-8.
		let mut emoji_stem = Source::pasted_png(vec![1]).unwrap();
		emoji_stem.filename = format!("🦀.{}", "b".repeat(245));
		emoji_stem.set_spoiler(true);
		let out = emoji_stem.outgoing_filename();
		assert!(out.starts_with("SPOILER_🦀."));
		assert!(out.len() <= MAX_FILENAME_BYTES);
	}

	#[tokio::test]
	async fn staged_upload_streams_without_credentials_and_reconciles_message() {
		{
			tokio::time::timeout(Duration::from_secs(10), async {
	            let fixture = Fixture::new(&vec![b'x'; CHUNK_BYTES * 2 + 9]).await;
	            let source = Source::inspect(fixture.0.clone()).await.unwrap();
	            let filename = source.filename().to_owned();
	            let spoiler_filename = format!("SPOILER_{filename}");
            let mut clear_legacy = source.clone();
            clear_legacy.filename = spoiler_filename.clone();
            assert!(clear_legacy.spoiler());
            clear_legacy.set_spoiler(false);
            assert_eq!(clear_legacy.outgoing_filename(), filename.as_str());
            assert!(clear_legacy.filename().starts_with("SPOILER_"));
            let mut marked = source;
            marked.set_spoiler(true);
            assert_eq!(marked.outgoing_filename(), spoiler_filename.as_str());
	            let api_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	            let storage = TcpListener::bind("127.0.0.1:0").await.unwrap();
	            let mut api = api();
	            api.base = format!("http://{}", api_listener.local_addr().unwrap());
	            api.upload_origin = Some(storage.local_addr().unwrap());
	            let upload_url = format!("http://{}/signed?upload_id=synthetic", storage.local_addr().unwrap());
	            let server = tokio::spawn(async move {
	                for id in 0..2 {
	                let (mut socket, _) = api_listener.accept().await.unwrap();
	                let (head, bytes) = request(&mut socket).await;
	                assert!(head.starts_with("POST /channels/1/attachments HTTP/1.1"));
	                assert!(head.contains("SYNTHETIC_UPLOAD_TOKEN"));
	                assert!(head.to_ascii_lowercase().contains("x-super-properties: "));
	                assert!(head.contains(&format!("user-agent: {}", client_core::fingerprint::user_agent())));
	                let expected_name = if id == 0 { &filename } else { &spoiler_filename };
	                assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(), serde_json::json!({"files":[{"id":id.to_string(),"filename":expected_name,"file_size":CHUNK_BYTES*2+9,"is_clip":false}]}));
	                respond(&mut socket, "200 OK", &serde_json::json!({"attachments":[{"id":id,"upload_url":upload_url,"upload_filename":format!("synthetic-upload/{id}/file.txt")}]}).to_string()).await;
	                let (mut socket, _) = storage.accept().await.unwrap();
	                let (head, bytes) = request(&mut socket).await;
	                assert!(head.starts_with("PUT /signed?upload_id=synthetic HTTP/1.1"));
	                assert!(!head.to_ascii_lowercase().contains("authorization"));
	                assert!(!head.to_ascii_lowercase().contains("cookie"));
	                assert!(!head.contains("SYNTHETIC_UPLOAD_TOKEN"));
	                assert!(!head.to_ascii_lowercase().contains("x-super-properties"));
	                assert!(head.to_ascii_lowercase().contains("content-type: text/plain"));
	                assert_eq!(bytes, vec![b'x'; CHUNK_BYTES*2+9]);
	                respond(&mut socket, "200 OK", "").await;
	                }
	                let (mut socket, _) = api_listener.accept().await.unwrap();
	                let (head, bytes) = request(&mut socket).await;
	                assert!(head.starts_with("POST /channels/1/messages HTTP/1.1"));
	                assert!(head.contains("SYNTHETIC_UPLOAD_TOKEN"));
	                let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
	                assert_eq!(body["content"], "");
	                assert_eq!(body["nonce"], "synthetic-upload");
	                assert_eq!(body["attachments"], serde_json::json!([{"id":"0","filename":filename,"uploaded_filename":"synthetic-upload/0/file.txt"},{"id":"1","filename":spoiler_filename,"uploaded_filename":"synthetic-upload/1/file.txt"}]));
	                assert_eq!(body["allowed_mentions"], serde_json::json!({"parse":[],"users":[],"roles":[],"replied_user":true}));
	                assert_eq!(body["message_reference"], serde_json::json!({"message_id":"2","channel_id":"1"}));
	                respond(&mut socket, "200 OK", r#"{"id":"3","channel_id":"1","author":{"id":"4","username":"Synthetic"},"nonce":"synthetic-upload"}"#).await;
	            });
	            let (progress, status) = watch::channel(Status::Preparing);
	            let (_cancel, cancelled) = watch::channel(false);
	            assert!(matches!(api.upload_messages(command(), vec![clear_legacy, marked], progress, cancelled).await, Event::SendResult { result: Ok(message), .. } if message.id == model::Id(3)));
	            assert_eq!(*status.borrow(), Status::Finished);
	            server.await.unwrap();
	        }).await.unwrap();
		}
		{
			let fixture = Fixture::new(b"synthetic").await;
			let source = Source::inspect(fixture.0.clone()).await.unwrap();
			tokio::fs::write(&fixture.0, b"changed").await.unwrap();
			assert_eq!(source.validate().await, Err(Failure::ProtocolAt(CHANGED)));
			tokio::fs::remove_file(&fixture.0).await.unwrap();
			assert!(Source::inspect(fixture.0.clone()).await.is_err());
			let empty = Fixture::new(&[]).await;
			assert!(Source::inspect(empty.0.clone()).await.is_err());
			let large = tokio::fs::OpenOptions::new()
				.write(true)
				.open(&empty.0)
				.await
				.unwrap();
			large.set_len(20_000_001).await.unwrap();
			assert!(Source::inspect(empty.0.clone()).await.is_ok());
			large.set_len(MAX_BYTES + 1).await.unwrap();
			assert!(Source::inspect(empty.0.clone()).await.is_err());
			drop(large);
			let api = api();
			let host = "discord-attachments-uploads-prd.storage.googleapis.com";
			assert!(
				api.upload_url(&format!("https://{host}/opaque?upload_id=synthetic"))
					.is_ok()
			);
			for url in [
				format!("http://{host}/x"),
				format!("https://{host}.evil.test/x"),
				format!("https://user@{host}/x"),
				format!("https://{host}:444/x"),
				format!("https://{host}/x#fragment"),
				"http://127.0.0.1:1234/x".into(),
				format!("https://{host}/{}", "x".repeat(4096)),
			] {
				assert!(api.upload_url(&url).is_err());
			}
		}
	}

	#[tokio::test]
	async fn upload_cancel_before_write_and_redirect_never_send_message() {
		{
			tokio::time::timeout(Duration::from_secs(10), async {
	            let fixture = Fixture::new(b"synthetic").await;
	            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	            let mut api = api();
	            api.base = format!("http://{}", listener.local_addr().unwrap());
	            let (progress, status) = watch::channel(Status::Preparing);
	            let (_cancel, cancelled) = watch::channel(true);
	            assert_eq!(failed(api.upload_message(command(), Source::inspect(fixture.0.clone()).await.unwrap(), progress, cancelled).await), Failure::ProtocolAt(CANCELLED));
	            assert_eq!(*status.borrow(), Status::Cancelled);
	            assert!(tokio::time::timeout(Duration::from_millis(30), listener.accept()).await.is_err());

	            let storage = TcpListener::bind("127.0.0.1:0").await.unwrap();
	            let redirected = TcpListener::bind("127.0.0.1:0").await.unwrap();
	            api.upload_origin = Some(storage.local_addr().unwrap());
	            let target = format!("http://{}/signed", storage.local_addr().unwrap());
	            let redirect = format!("http://{}/must-not-open", redirected.local_addr().unwrap());
	            let server = tokio::spawn(async move {
	                let (mut socket, _) = listener.accept().await.unwrap();
	                request(&mut socket).await;
	                respond(&mut socket, "200 OK", &serde_json::json!({"attachments":[{"upload_url":target,"upload_filename":"synthetic/file"}]}).to_string()).await;
	                let (mut socket, _) = storage.accept().await.unwrap();
	                request(&mut socket).await;
	                socket.write_all(format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: {redirect}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
	                assert!(tokio::time::timeout(Duration::from_millis(50), listener.accept()).await.is_err());
	                assert!(tokio::time::timeout(Duration::from_millis(50), redirected.accept()).await.is_err());
	            });
	            let (progress, _) = watch::channel(Status::Preparing);
	            let (_cancel, cancelled) = watch::channel(false);
	            assert_eq!(failed(api.upload_message(command(), Source::inspect(fixture.0.clone()).await.unwrap(), progress, cancelled).await), Failure::ProtocolAt("File upload rejected; no message was sent"));
	            server.await.unwrap();
	        }).await.unwrap();
		}
		{
			tokio::time::timeout(Duration::from_secs(10), async {
	            let fixture = Fixture::new(b"synthetic").await;
	            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	            let storage = TcpListener::bind("127.0.0.1:0").await.unwrap();
	            let mut api = api();
	            api.base = format!("http://{}", listener.local_addr().unwrap());
	            api.upload_origin = Some(storage.local_addr().unwrap());
	            let target = format!("http://{}/signed", storage.local_addr().unwrap());
	            let (cancel, cancelled) = watch::channel(false);
	            let server = tokio::spawn(async move {
	                let (mut socket, _) = listener.accept().await.unwrap();
	                request(&mut socket).await;
	                respond(&mut socket, "200 OK", &serde_json::json!({"attachments":[{"upload_url":target,"upload_filename":"synthetic/file"}]}).to_string()).await;
	                let (mut socket, _) = storage.accept().await.unwrap();
	                request(&mut socket).await;
	                respond(&mut socket, "200 OK", "").await;
	                let (mut socket, _) = listener.accept().await.unwrap();
	                let (head, _) = request(&mut socket).await;
	                assert!(head.starts_with("POST /channels/1/messages HTTP/1.1"));
	                cancel.send_replace(true);
	                // Keep the cancellation sender and unanswered POST alive until its receiver ends.
	                cancel.closed().await;
	                assert!(tokio::time::timeout(Duration::from_millis(50), listener.accept()).await.is_err());
	            });
	            let (progress, status) = watch::channel(Status::Preparing);
	            assert_eq!(failed(api.upload_message(command(), Source::inspect(fixture.0.clone()).await.unwrap(), progress, cancelled).await), Failure::Ambiguous);
	            assert_eq!(*status.borrow(), Status::Failed(Failure::Ambiguous.label()));
	            server.await.unwrap();
	        }).await.unwrap();
		}
		{
			tokio::time::timeout(Duration::from_secs(10), async {
	            for cancel_put in [true, false] {
	                let fixture = Fixture::new(&vec![b'x'; CHUNK_BYTES * 2 + 9]).await;
	                let source = Source::inspect(fixture.0.clone()).await.unwrap();
	                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	                let storage = TcpListener::bind("127.0.0.1:0").await.unwrap();
	                let mut api = api();
	                api.base = format!("http://{}", listener.local_addr().unwrap());
	                api.upload_origin = Some(storage.local_addr().unwrap());
	                let target = format!("http://{}/signed", storage.local_addr().unwrap());
	                let path = fixture.0.clone();
	                let (cancel, cancelled) = watch::channel(false);
	                let server = tokio::spawn(async move {
	                    let (mut socket, _) = listener.accept().await.unwrap();
	                    request(&mut socket).await;
	                    respond(&mut socket, "200 OK", &serde_json::json!({"attachments":[{"upload_url":target,"upload_filename":"synthetic/file"}]}).to_string()).await;
	                    let (mut socket, _) = storage.accept().await.unwrap();
	                    if cancel_put {
	                        let mut first_bytes = [0; 1024];
	                        assert!(socket.read(&mut first_bytes).await.unwrap() > 0);
	                        cancel.send_replace(true);
	                        cancel.closed().await;
	                    } else {
	                        request(&mut socket).await;
	                        tokio::fs::write(path, b"changed during upload").await.unwrap();
	                        respond(&mut socket, "200 OK", "").await;
	                        cancel.closed().await;
	                    }
	                    assert!(tokio::time::timeout(Duration::from_millis(50), listener.accept()).await.is_err());
	                });
	                let (progress, _) = watch::channel(Status::Preparing);
	                assert_eq!(failed(api.upload_message(command(), source, progress, cancelled).await), Failure::ProtocolAt(if cancel_put { CANCELLED } else { CHANGED }));
	                server.await.unwrap();
	            }
	        }).await.unwrap();
		}
	}

	#[tokio::test]
	async fn upload_message_preserves_tts_flag() {
		tokio::time::timeout(Duration::from_secs(5), async {
			let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
			let storage = TcpListener::bind("127.0.0.1:0").await.unwrap();
			let mut api = api();
			api.base = format!("http://{}", listener.local_addr().unwrap());
			api.upload_origin = Some(storage.local_addr().unwrap());
			let target = format!("http://{}/signed", storage.local_addr().unwrap());
			let server = tokio::spawn(async move {
				let (mut socket, _) = listener.accept().await.unwrap();
				request(&mut socket).await;
				respond(
					&mut socket,
					"200 OK",
					&serde_json::json!({"attachments":[{"upload_url":target,"upload_filename":"synthetic/tts.png"}]}).to_string(),
				)
				.await;
				let (mut put_socket, _) = storage.accept().await.unwrap();
				request(&mut put_socket).await;
				respond(&mut put_socket, "200 OK", "").await;
				let (mut msg_socket, _) = listener.accept().await.unwrap();
				let (head, body) = request(&mut msg_socket).await;
				assert!(head.starts_with("POST /channels/1/messages HTTP/1.1"));
				let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
				assert_eq!(payload["tts"], serde_json::json!(true));
				respond(
					&mut msg_socket,
					"200 OK",
					r#"{"id":"99","channel_id":"1","author":{"id":"2","username":"Synthetic"},"content":"hello","nonce":"n1"}"#,
				)
				.await;
			});
			let source = Source::pasted_png(b"PNG".to_vec()).unwrap();
			let (progress, _) = watch::channel(Status::Preparing);
			let (_cancel, cancel) = watch::channel(false);
			let event = api
				.upload_message(
					Command::Send {
						channel: model::Id(1),
						content: "hello".into(),
						nonce: "n1".into(),
						reply: None,
						sticker: None,
						tts: true,
					},
					source,
					progress,
					cancel,
				)
				.await;
			assert!(matches!(event, Event::SendResult { result: Ok(_), .. }));
			server.await.unwrap();
		})
		.await
		.unwrap();
	}
}
