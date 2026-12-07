//! Decoder-driven attachment ranges. No file cache or eager whole-video download.
mod social;
use std::{
	collections::VecDeque,
	io::{self, Read, Seek, SeekFrom},
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
	time::Duration,
};
use tokio::runtime::Handle;

const MAX_BYTES: usize = 100 * 1024 * 1024;
const CHUNK: usize = 256 * 1024;
const CACHE_CHUNKS: usize = 8;
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);
const INVALID: &str = "video-error-invalid";
const UNSUPPORTED: &str = "video-error-unsupported";
const EMBED_UNSUPPORTED: &str = "video-error-embed-unsupported";
const WEB_PAGE: &str = "video-error-web-page";
const LIMIT: &str = "video-error-limit";

fn shared_video_client(allow_embed_redirect: bool) -> Result<reqwest::Client, &'static str> {
	use std::sync::OnceLock;
	fn build(allow_embed_redirect: bool) -> Result<reqwest::Client, &'static str> {
		reqwest::Client::builder()
			.user_agent(concat!(
				"Serein/",
				env!("CARGO_PKG_VERSION"),
				" (+https://github.com/MCShotty/NuSerein)"
			))
			.no_gzip()
			.no_brotli()
			.no_deflate()
			.no_zstd()
			.redirect(if allow_embed_redirect {
				reqwest::redirect::Policy::custom(|attempt| {
					if embed_redirect_allowed(attempt.url(), attempt.previous().len()) {
						attempt.follow()
					} else {
						attempt.stop()
					}
				})
			} else {
				reqwest::redirect::Policy::none()
			})
			.connect_timeout(Duration::from_secs(10))
			.build()
			.map_err(|_| INVALID)
	}
	if allow_embed_redirect {
		static EMBED_CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
		EMBED_CLIENT
			.get_or_init(|| build(true).ok())
			.clone()
			.ok_or(INVALID)
	} else {
		static DIRECT_CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
		DIRECT_CLIENT
			.get_or_init(|| build(false).ok())
			.clone()
			.ok_or(INVALID)
	}
}
fn html_bytes(bytes: &[u8]) -> bool {
	let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
	bytes.iter().copied().find(|b| !b.is_ascii_whitespace()) == Some(b'<')
}
fn web_page(headers: &reqwest::header::HeaderMap) -> bool {
	headers
		.get(reqwest::header::CONTENT_TYPE)
		.and_then(|v| v.to_str().ok())
		.is_some_and(|value| {
			let value = value.split(';').next().unwrap_or(value).trim();
			value.eq_ignore_ascii_case("text/html")
				|| value.eq_ignore_ascii_case("application/xhtml+xml")
		})
}
fn invalid_content_encoding(headers: &reqwest::header::HeaderMap) -> bool {
	headers
		.get(reqwest::header::CONTENT_ENCODING)
		.is_some_and(|value| {
			!value
				.to_str()
				.is_ok_and(|value| value.trim().eq_ignore_ascii_case("identity"))
		})
}
fn status_error(status: reqwest::StatusCode, embed: bool) -> &'static str {
	if status.is_redirection() {
		WEB_PAGE
	} else if matches!(
		status,
		reqwest::StatusCode::FORBIDDEN | reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::GONE
	) || status.is_server_error()
	{
		INVALID
	} else if embed {
		EMBED_UNSUPPORTED
	} else {
		UNSUPPORTED
	}
}
fn parse_probe_content_range(value: &str) -> Option<usize> {
	let rest = value.trim().strip_prefix("bytes 0-")?;
	let (end, total) = rest.split_once('/')?;
	let end = end.parse::<usize>().ok()?;
	let total = total.parse::<usize>().ok()?;
	(total > 0 && end < total).then_some(total)
}
/// Bounded Reddit DASH companion audio URLs for `v.redd.it/<id>/DASH_*.mp4` video tracks
/// (including Discord `/external/.../https/v.redd.it/<id>/DASH_*.mp4` proxied video URLs).
pub(super) fn reddit_audio_candidates(video_url: &url::Url) -> Vec<url::Url> {
	let extract_id = || -> Option<&str> {
		let host = video_url.host_str()?;
		if host == "v.redd.it" {
			let mut parts = video_url.path().strip_prefix('/')?.split('/');
			let id = parts.next()?;
			let file = parts.next()?;
			if parts.next().is_some() {
				return None;
			}
			let lower = file.to_ascii_lowercase();
			if (lower.starts_with("dash_") || lower.starts_with("cmaf_")) && lower.ends_with(".mp4")
			{
				return Some(id);
			}
			return None;
		}
		if host == "media.discordapp.net"
			|| host
				.strip_prefix("images-ext-")
				.and_then(|rest| rest.strip_suffix(".discordapp.net"))
				.is_some_and(|d| {
					(1..=2).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_digit())
				}) {
			let rest = video_url.path().strip_prefix("/external/")?;
			let marker = "/https/v.redd.it/";
			let pos = rest.to_ascii_lowercase().find(marker)?;
			let tail = &rest[pos + marker.len()..];
			let mut parts = tail.split('/');
			let id = parts.next()?;
			let file = parts.next()?;
			let lower = file.to_ascii_lowercase();
			if (lower.starts_with("dash_") || lower.starts_with("cmaf_")) && lower.ends_with(".mp4")
			{
				return Some(id);
			}
		}
		None
	};
	let Some(id) = extract_id() else {
		return Vec::new();
	};
	if id.is_empty()
		|| id.len() > 64
		|| !id
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
	{
		return Vec::new();
	}
	[
		"DASH_AUDIO_128.mp4",
		"DASH_AUDIO_64.mp4",
		"DASH_audio.mp4",
		"audio",
	]
	.into_iter()
	.filter_map(|name| url::Url::parse(&format!("https://v.redd.it/{id}/{name}")).ok())
	.collect()
}
pub(super) const STARTUP_TIMEOUT: &str = "video-error-startup-timeout";
pub(super) const STALL_TIMEOUT: &str = "video-error-stall-timeout";
#[derive(Clone)]
pub(super) struct Startup {
	deadline: std::time::Instant,
	pub first_picture: Arc<AtomicBool>,
	progress: Arc<std::sync::Mutex<Option<std::time::Instant>>>,
}
impl Startup {
	pub fn new(deadline: std::time::Instant) -> Self {
		Self {
			deadline,
			first_picture: Arc::new(AtomicBool::new(false)),
			progress: Default::default(),
		}
	}
	pub fn progressed(&self) {
		if let Ok(mut progress) = self.progress.lock() {
			*progress = Some(std::time::Instant::now());
		}
	}
	pub fn expired(&self) -> bool {
		let now = std::time::Instant::now();
		if !self.first_picture.load(Ordering::Acquire) {
			return now >= self.deadline;
		}
		self.progress
			.lock()
			.map(|last| last.is_none_or(|last| now.duration_since(last) >= Duration::from_secs(15)))
			.unwrap_or(true)
	}
	pub fn timeout_error(&self) -> &'static str {
		if self.first_picture.load(Ordering::Acquire) {
			STALL_TIMEOUT
		} else {
			STARTUP_TIMEOUT
		}
	}
}

async fn interruption(cancelled: &AtomicBool, startup: Option<&Startup>) -> &'static str {
	loop {
		if cancelled.load(Ordering::Acquire) {
			return INVALID;
		}
		if let Some(startup) = startup
			&& startup.expired()
		{
			return startup.timeout_error();
		}
		tokio::time::sleep(Duration::from_millis(20)).await;
	}
}

fn embed_redirect_allowed(url: &url::Url, previous: usize) -> bool {
	previous <= 3
		&& ui::embedded_video_url(&model::EmbedMedia {
			url: Some(url.as_str().into()),
			..Default::default()
		})
		.is_some()
}

pub(super) fn source(
	url: Option<url::Url>,
	expected: usize,
	cancelled: Arc<AtomicBool>,
	runtime: Handle,
) -> Result<Box<dyn platform::video::ReadSeek>, &'static str> {
	source_until(url, expected, cancelled, runtime, None)
}
pub(super) fn source_until(
	url: Option<url::Url>,
	expected: usize,
	cancelled: Arc<AtomicBool>,
	runtime: Handle,
	startup: Option<Startup>,
) -> Result<Box<dyn platform::video::ReadSeek>, &'static str> {
	source_resolved(url, expected, cancelled, runtime, startup).map(|(reader, _)| reader)
}
pub(super) fn source_resolved(
	url: Option<url::Url>,
	expected: usize,
	cancelled: Arc<AtomicBool>,
	runtime: Handle,
	startup: Option<Startup>,
) -> Result<(Box<dyn platform::video::ReadSeek>, Option<url::Url>), &'static str> {
	if let Some(startup) = &startup
		&& startup.expired()
	{
		return Err(startup.timeout_error());
	}
	if expected > MAX_BYTES {
		return Err(LIMIT);
	}
	let mut cache = VecDeque::new();
	let embed = expected == 0;
	let (input, len, resolved_url) = if let Some(url) = url {
		// The caller has validated the service URL; never let URL userinfo add credentials.
		if !url.username().is_empty() || url.password().is_some() {
			return Err(INVALID);
		}
		let page = embed.then(|| ui::social_video_page(url.as_str())).flatten();
		// Use reqwest's configured proxy for direct clips as well as provider lookups,
		// reusing a shared TLS client per redirect policy instead of constructing one per clip.
		let client = shared_video_client(embed)?;
		let url = if let Some(page) = page {
			runtime.block_on(async {
				tokio::select! { biased;
					error = interruption(&cancelled, startup.as_ref()) => Err(error),
					url = social::resolve(page) => url,
				}
			})?
		} else {
			url
		};
		let resolved_url = Some(url.clone());
		let len = if embed {
			let (len, whole) = probe(&client, &url, &cancelled, &runtime, startup.as_ref())?;
			if let Some(bytes) = whole {
				cache.push_back((0, bytes));
			}
			len
		} else {
			expected
		};
		if len == 0 || len > MAX_BYTES {
			return Err(LIMIT);
		}
		(
			Input::Http {
				client,
				url,
				runtime,
			},
			len,
			resolved_url,
		)
	} else {
		#[cfg(not(feature = "demo"))]
		return Err(INVALID);
		#[cfg(feature = "demo")]
		{
			let bytes = include_bytes!("../../tests/fixtures/video.mov");
			if bytes.is_empty() || bytes.len() > MAX_BYTES {
				return Err(INVALID);
			}
			(Input::Demo(bytes), bytes.len(), None)
		}
	};
	Ok((
		Box::new(Source {
			input,
			cancelled,
			len,
			embed,
			position: 0,
			cache,
			startup,
		}),
		resolved_url,
	))
}

// Only an explicit player (with a startup deadline) can spend its entire range-cache budget
// on a single 200 response. Keep opportunistic posters at their previous single-chunk limit.
fn whole_limit(startup: Option<&Startup>) -> usize {
	if startup.is_some() {
		CHUNK * CACHE_CHUNKS
	} else {
		CHUNK
	}
}

async fn read_whole(
	mut response: reqwest::Response,
	known: Option<usize>,
	limit: usize,
	embed: bool,
) -> Result<Vec<u8>, &'static str> {
	let unsupported = if embed {
		EMBED_UNSUPPORTED
	} else {
		UNSUPPORTED
	};
	if response
		.headers()
		.contains_key(reqwest::header::CONTENT_RANGE)
	{
		return Err(INVALID);
	}
	let declared = response.content_length();
	if declared.is_some_and(|n| n > limit as u64) || known.is_some_and(|n| n > limit) {
		return Err(unsupported);
	}
	if known.zip(declared).is_some_and(|(a, b)| a as u64 != b) {
		return Err(INVALID);
	}
	let expected = known.or(declared.map(|n| n as usize));
	let cap = expected.unwrap_or(limit);
	let mut bytes = Vec::with_capacity(cap);
	while let Some(chunk) = tokio::time::timeout(IDLE_TIMEOUT, response.chunk())
		.await
		.map_err(|_| INVALID)?
		.map_err(|_| INVALID)?
	{
		if chunk.len() > cap - bytes.len() {
			return Err(if expected.is_some() {
				INVALID
			} else {
				unsupported
			});
		}
		bytes.extend_from_slice(&chunk);
	}
	if html_bytes(&bytes) {
		return Err(WEB_PAGE);
	}
	if bytes.is_empty() || expected.is_some_and(|n| n != bytes.len()) {
		return Err(INVALID);
	}
	Ok(bytes)
}

/// Probe an unknown length, retaining a small complete response if Range was ignored.
fn probe(
	client: &reqwest::Client,
	url: &url::Url,
	cancelled: &AtomicBool,
	runtime: &Handle,
	startup: Option<&Startup>,
) -> Result<(usize, Option<Vec<u8>>), &'static str> {
	runtime.block_on(async {
		let cancelled = interruption(cancelled, startup);
		let transfer = async {
			let response = tokio::time::timeout(
				IDLE_TIMEOUT,
				client
					.get(url.clone())
					.header(reqwest::header::ACCEPT_ENCODING, "identity")
					.header(reqwest::header::RANGE, "bytes=0-0")
					.send(),
			)
			.await
			.map_err(|_| INVALID)?
			.map_err(|_| INVALID)?;
			if web_page(response.headers()) {
				return Err(WEB_PAGE);
			}
			if invalid_content_encoding(response.headers()) {
				return Err(INVALID);
			}
			if response.status() == reqwest::StatusCode::OK {
				let bytes = read_whole(response, None, whole_limit(startup), true).await?;
				return Ok((bytes.len(), Some(bytes)));
			}
			if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
				return Err(status_error(response.status(), true));
			}
			response
				.headers()
				.get(reqwest::header::CONTENT_RANGE)
				.and_then(|value| value.to_str().ok())
				.and_then(parse_probe_content_range)
				.map(|len| (len, None))
				.ok_or(INVALID)
		};
		tokio::select! { biased;
			error = cancelled => Err(error),
			result = transfer => result,
		}
	})
}

enum Input {
	Http {
		client: reqwest::Client,
		url: url::Url,
		runtime: Handle,
	},
	#[cfg(feature = "demo")]
	Demo(&'static [u8]),
}
struct Source {
	input: Input,
	cancelled: Arc<AtomicBool>,
	len: usize,
	embed: bool,
	position: usize,
	cache: VecDeque<(usize, Vec<u8>)>,
	startup: Option<Startup>,
}
fn invalid() -> io::Error {
	io::Error::new(io::ErrorKind::InvalidData, INVALID)
}
impl Source {
	fn check_cancelled(&self) -> io::Result<()> {
		if let Some(startup) = &self.startup
			&& startup.expired()
		{
			return Err(io::Error::new(
				io::ErrorKind::TimedOut,
				startup.timeout_error(),
			));
		}
		if self.cancelled.load(Ordering::Acquire) {
			// Read::read_exact retries Interrupted indefinitely.
			Err(io::Error::new(
				io::ErrorKind::ConnectionAborted,
				"Cancelled",
			))
		} else {
			Ok(())
		}
	}
	fn fill(&mut self) -> io::Result<()> {
		// Retain both tracks across demuxer seeks. Evict before transfer so encoded
		// payloads, including the new range, stay within eight chunks / 2 MiB.
		if self.cache.len() == CACHE_CHUNKS {
			self.cache.pop_front();
		}
		let (client, url, runtime) = match &self.input {
			Input::Http {
				client,
				url,
				runtime,
			} => (client, url, runtime),
			#[cfg(feature = "demo")]
			Input::Demo(_) => return Err(invalid()),
		};
		let start = self.position / CHUNK * CHUNK;
		let count = CHUNK.min(self.len - start);
		let end = start + count - 1;
		let embed = self.embed;
		let (start, bytes) = runtime.block_on(async {
			let cancelled = interruption(&self.cancelled, self.startup.as_ref());
			let transfer = async {
				let mut response = tokio::time::timeout(
					IDLE_TIMEOUT,
					client
						.get(url.clone())
						.header(reqwest::header::ACCEPT_ENCODING, "identity")
						.header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
						.send(),
				)
				.await
				.map_err(|_| invalid())?
				.map_err(|_| invalid())?;
				if web_page(response.headers()) {
					return Err(io::Error::new(io::ErrorKind::Unsupported, WEB_PAGE));
				}
				if invalid_content_encoding(response.headers()) {
					return Err(invalid());
				}
				if response.status() == reqwest::StatusCode::OK && self.cache.is_empty() {
					let bytes = read_whole(
						response,
						Some(self.len),
						whole_limit(self.startup.as_ref()),
						embed,
					)
					.await
					.map_err(|error| {
						if error == INVALID {
							invalid()
						} else {
							io::Error::new(io::ErrorKind::Unsupported, error)
						}
					})?;
					return Ok((0, bytes));
				}
				if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
					let error = status_error(response.status(), embed);
					return Err(if error == INVALID {
						invalid()
					} else {
						io::Error::new(io::ErrorKind::Unsupported, error)
					});
				}
				let range = format!("bytes {start}-{end}/{}", self.len);
				if response
					.headers()
					.get(reqwest::header::CONTENT_RANGE)
					.and_then(|value| value.to_str().ok())
					!= Some(range.as_str())
					|| response
						.content_length()
						.is_some_and(|len| len != count as u64)
				{
					return Err(invalid());
				}
				let mut bytes = Vec::with_capacity(count);
				while let Some(chunk) = tokio::time::timeout(IDLE_TIMEOUT, response.chunk())
					.await
					.map_err(|_| invalid())?
					.map_err(|_| invalid())?
				{
					if chunk.len() > count - bytes.len() {
						return Err(invalid());
					}
					bytes.extend_from_slice(&chunk);
				}
				if bytes.len() != count {
					return Err(invalid());
				}
				Ok((start, bytes))
			};
			tokio::select! { biased;
				error = cancelled => Err(io::Error::new(io::ErrorKind::ConnectionAborted, error)),
				result = transfer => result,
			}
		})?;
		self.check_cancelled()?;
		if start == 0 && html_bytes(&bytes) {
			return Err(io::Error::new(io::ErrorKind::Unsupported, WEB_PAGE));
		}
		self.cache.push_back((start, bytes));
		Ok(())
	}
}
impl Read for Source {
	fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
		self.check_cancelled()?;
		let mut count = output.len().min(CHUNK).min(self.len - self.position);
		if count == 0 {
			return Ok(0);
		}
		#[cfg(feature = "demo")]
		if let Input::Demo(bytes) = self.input {
			output[..count].copy_from_slice(&bytes[self.position..self.position + count]);
			self.position += count;
			return Ok(count);
		}
		if let Some(index) = self.cache.iter().position(|(start, bytes)| {
			self.position >= *start && self.position < start + bytes.len()
		}) {
			let range = self.cache.remove(index).ok_or_else(invalid)?;
			self.cache.push_back(range);
		} else {
			self.fill()?;
		}
		let (start, bytes) = self.cache.back().ok_or_else(invalid)?;
		let offset = self.position - start;
		count = count.min(bytes.len() - offset);
		output[..count].copy_from_slice(&bytes[offset..offset + count]);
		self.position += count;
		Ok(count)
	}
}
impl Seek for Source {
	fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
		self.check_cancelled()?;
		let position = match position {
			SeekFrom::Start(position) => Some(position),
			SeekFrom::Current(offset) => (self.position as u64).checked_add_signed(offset),
			SeekFrom::End(offset) => (self.len as u64).checked_add_signed(offset),
		}
		.filter(|position| *position <= self.len as u64)
		.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Invalid video seek"))?;
		self.position = position as usize;
		Ok(position)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::{io::Write, net::TcpListener, sync::atomic::AtomicUsize};

	#[test]
	fn presentation_progress_and_recovery_share_the_stall_deadline() {
		let runtime = tokio::runtime::Runtime::new().unwrap();
		let startup = Startup::new(std::time::Instant::now() + Duration::from_secs(30));
		startup.first_picture.store(true, Ordering::Release);
		*startup.progress.lock().unwrap() =
			Some(std::time::Instant::now() - Duration::from_secs(16));
		let listener = TcpListener::bind("127.0.0.1:0").unwrap();
		listener.set_nonblocking(true).unwrap();
		let url =
			url::Url::parse(&format!("http://{}/clip", listener.local_addr().unwrap())).unwrap();
		let open = |limits| {
			source_until(
				Some(url.clone()),
				0,
				Arc::new(AtomicBool::new(false)),
				runtime.handle().clone(),
				Some(limits),
			)
		};
		assert_eq!(open(startup.clone()).err(), Some(STALL_TIMEOUT));
		assert!(
			listener.accept().is_err(),
			"a retry must not reset the last presentation deadline"
		);
		startup.progressed();
		assert!(!startup.expired());
	}

	#[test]
	fn startup_deadline_interrupts_a_body_and_html_never_reaches_the_decoder() {
		for html in [false, true] {
			let runtime = tokio::runtime::Runtime::new().unwrap();
			let listener = TcpListener::bind("127.0.0.1:0").unwrap();
			listener.set_nonblocking(true).unwrap();
			let url = url::Url::parse(&format!("http://{}/clip", listener.local_addr().unwrap()))
				.unwrap();
			let finished = Arc::new(AtomicBool::new(false));
			let done = finished.clone();
			let server = std::thread::spawn(move || {
				let deadline = std::time::Instant::now() + Duration::from_secs(5);
				let mut socket = loop {
					match listener.accept() {
						Ok((s, _)) => break s,
						Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
							if done.load(Ordering::Acquire) {
								return;
							}
							assert!(std::time::Instant::now() < deadline);
							std::thread::sleep(Duration::from_millis(5));
						}
						Err(e) => panic!("{e}"),
					}
				};
				socket.set_nonblocking(false).unwrap();
				socket
					.set_read_timeout(Some(Duration::from_secs(5)))
					.unwrap();
				let mut headers = Vec::new();
				while !headers.ends_with(b"\r\n\r\n") {
					let mut b = [0];
					socket.read_exact(&mut b).unwrap();
					headers.push(b[0]);
					assert!(headers.len() < 8192);
				}
				write!(
					socket,
					"HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: 128\r\nConnection: close\r\n\r\n",
					if html { "text/html" } else { "video/mp4" }
				)
				.unwrap();
				// Hold the declared body open until timeout or MIME rejection closes the reader.
				let _ = socket.read(&mut [0]);
			});
			let result = source_until(
				Some(url),
				0,
				Arc::new(AtomicBool::new(false)),
				runtime.handle().clone(),
				Some(Startup::new(
					std::time::Instant::now()
						+ if html {
							Duration::from_secs(5)
						} else {
							Duration::from_millis(200)
						},
				)),
			);
			finished.store(true, Ordering::Release);
			server.join().unwrap();
			assert_eq!(
				result.err(),
				Some(if html { WEB_PAGE } else { STARTUP_TIMEOUT })
			);
		}
	}

	#[test]
	fn embed_probe_requires_a_bounded_range_length() {
		let runtime = tokio::runtime::Builder::new_multi_thread()
			.worker_threads(1)
			.enable_all()
			.build()
			.unwrap();
		for (status, range, valid) in [
			("206 Partial Content", "bytes 0-0/8".to_owned(), true),
			("206 Partial Content", "bytes 0-0/0".to_owned(), false),
			(
				"206 Partial Content",
				format!("bytes 0-0/{}", MAX_BYTES + 1),
				false,
			),
			("206 Partial Content", "bytes 1-1/8".to_owned(), false),
			("206 Partial Content", "bytes 0-0/*".to_owned(), false),
			("200 OK", "bytes 0-0/8".to_owned(), false),
		] {
			let listener = TcpListener::bind("127.0.0.1:0").unwrap();
			listener.set_nonblocking(true).unwrap();
			let url = url::Url::parse(&format!(
				"http://{}/embedded.mp4",
				listener.local_addr().unwrap()
			))
			.unwrap();
			let server = std::thread::spawn(move || {
				// Covers client initialization plus the bounded 15-second request under parallel load.
				let deadline = std::time::Instant::now() + Duration::from_secs(20);
				let mut socket = loop {
					match listener.accept() {
						Ok((socket, _)) => break socket,
						Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
							assert!(
								std::time::Instant::now() < deadline,
								"probe did not connect"
							);
							std::thread::sleep(Duration::from_millis(5));
						}
						Err(error) => panic!("{error}"),
					}
				};
				// Winsock inherits the listener's nonblocking mode; headers use blocking reads.
				socket.set_nonblocking(false).unwrap();
				socket
					.set_read_timeout(Some(Duration::from_secs(20)))
					.unwrap();
				let mut header = Vec::new();
				while !header.ends_with(b"\r\n\r\n") {
					assert!(header.len() < 8192);
					let mut byte = [0];
					socket.read_exact(&mut byte).unwrap();
					header.push(byte[0]);
				}
				let header = String::from_utf8(header).unwrap().to_ascii_lowercase();
				assert!(header.contains("range: bytes=0-0\r\n"));
				assert!(!header.contains("authorization:") && !header.contains("cookie:"));
				write!(socket, "HTTP/1.1 {status}\r\nContent-Range: {range}\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx").unwrap();
			});
			let result = source(
				Some(url),
				0,
				Arc::new(AtomicBool::new(false)),
				runtime.handle().clone(),
			);
			assert_eq!(result.is_ok(), valid);
			if let Ok(mut source) = result {
				assert_eq!(source.seek(SeekFrom::End(0)).unwrap(), 8);
			}
			server.join().unwrap();
		}
	}

	#[test]
	fn unknown_size_embeds_decode_with_ranges_or_one_bounded_whole_response() {
		let runtime = tokio::runtime::Builder::new_multi_thread()
			.worker_threads(1)
			.enable_all()
			.build()
			.unwrap();
		// A valid top-level MOV free box pads the real synthetic movie past one range.
		let mut movie = include_bytes!("../../tests/fixtures/video.mov").to_vec();
		let padded = CACHE_CHUNKS * CHUNK;
		let free = u32::try_from(padded - movie.len()).unwrap();
		movie.extend_from_slice(&free.to_be_bytes());
		movie.extend_from_slice(b"free");
		movie.resize(padded, 0);
		for (ranges, length_header, known) in [
			(true, true, false),
			(false, true, false),
			(false, false, false),
			(false, true, true),
			(false, false, true),
		] {
			let movie = if ranges {
				include_bytes!("../../tests/fixtures/video.mov").to_vec()
			} else {
				movie.clone()
			};
			let size = movie.len();
			let listener = TcpListener::bind("127.0.0.1:0").unwrap();
			listener.set_nonblocking(true).unwrap();
			let url = url::Url::parse(&format!(
				"http://{}/offload/synthetic/1?sig=synthetic",
				listener.local_addr().unwrap()
			))
			.unwrap();
			let server = std::thread::spawn(move || {
				let deadline = std::time::Instant::now() + Duration::from_secs(10);
				for request in 0..if ranges { 2 } else { 1 } {
					let mut socket = loop {
						match listener.accept() {
							Ok((socket, _)) => break socket,
							Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
								assert!(
									std::time::Instant::now() < deadline,
									"missing video request"
								);
								std::thread::sleep(Duration::from_millis(5));
							}
							Err(error) => panic!("{error}"),
						}
					};
					socket.set_nonblocking(false).unwrap();
					socket
						.set_read_timeout(Some(Duration::from_secs(5)))
						.unwrap();
					let mut header = Vec::new();
					while !header.ends_with(b"\r\n\r\n") {
						assert!(header.len() < 8192);
						let mut byte = [0];
						socket.read_exact(&mut byte).unwrap();
						header.push(byte[0]);
					}
					let header = String::from_utf8(header).unwrap().to_ascii_lowercase();
					assert!(header.starts_with("get /offload/synthetic/1?sig=synthetic "));
					assert!(!header.contains("authorization:") && !header.contains("cookie:"));
					let end = if ranges && request == 0 {
						0
					} else {
						movie.len() - 1
					};
					if ranges {
						assert!(header.contains(&format!("range: bytes=0-{end}\r\n")));
						write!(
							socket,
							"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-{end}/{}\r\n",
							movie.len()
						)
						.unwrap();
					} else {
						if known {
							assert!(header.contains(&format!(
								"range: bytes={}-{}\r\n",
								size - CHUNK,
								size - 1
							)));
						} else {
							assert!(header.contains("range: bytes=0-0\r\n"));
						}
						write!(socket, "HTTP/1.1 200 OK\r\n").unwrap();
					}
					if length_header {
						write!(socket, "Content-Length: {}\r\n", end + 1).unwrap();
					}
					write!(
						socket,
						"Content-Type: video/mp4\r\nConnection: close\r\n\r\n"
					)
					.unwrap();
					socket.write_all(&movie[..=end]).unwrap();
				}
			});
			let mut input = source_until(
				Some(url),
				if known { size } else { 0 },
				Arc::new(AtomicBool::new(false)),
				runtime.handle().clone(),
				Some(Startup::new(
					std::time::Instant::now() + Duration::from_secs(15),
				)),
			)
			.unwrap();
			assert_eq!(input.seek(SeekFrom::End(0)).unwrap(), size as u64);
			if known {
				input.seek(SeekFrom::End(-1)).unwrap();
				let mut byte = [1];
				input.read_exact(&mut byte).unwrap();
				assert_eq!(byte, [0]);
			}
			input.seek(SeekFrom::Start(0)).unwrap();
			let mut decoder =
				platform::video::ffmpeg::AttachmentDecoder::open(input, None).unwrap();
			let deadline = std::time::Instant::now() + Duration::from_secs(10);
			loop {
				if matches!(
					decoder.poll_video().unwrap(),
					std::task::Poll::Ready(Some(_))
				) {
					break;
				}
				let _ = decoder.poll_audio().unwrap();
				assert!(std::time::Instant::now() < deadline, "no decoded picture");
				std::thread::sleep(Duration::from_millis(2));
			}
			server.join().unwrap();
		}
	}

	#[test]
	fn whole_embed_probe_rejects_excess_bytes_and_content_encoding() {
		let runtime = tokio::runtime::Builder::new_multi_thread()
			.worker_threads(1)
			.enable_all()
			.build()
			.unwrap();
		let limit = CHUNK * CACHE_CHUNKS;
		for (play, known, headers, body) in [
			(
				false,
				0,
				format!("Content-Length: {}\r\n", CHUNK + 1),
				Vec::new(),
			),
			(
				true,
				0,
				format!("Content-Length: {}\r\n", limit + 1),
				Vec::new(),
			),
			(true, 0, String::new(), vec![0; limit + 1]),
			(true, CHUNK + 10, "Content-Length: 1\r\n".into(), vec![0]),
			(true, CHUNK + 10, String::new(), vec![0]),
			(
				true,
				0,
				"Content-Encoding: gzip\r\nContent-Length: 1\r\n".into(),
				vec![0],
			),
			(true, 0, "Content-Length: 0\r\n".into(), Vec::new()),
			(false, 0, String::new(), vec![0; CHUNK + 1]),
		] {
			let listener = TcpListener::bind("127.0.0.1:0").unwrap();
			let url = url::Url::parse(&format!("http://{}/video", listener.local_addr().unwrap()))
				.unwrap();
			let server = std::thread::spawn(move || {
				let (mut socket, _) = listener.accept().unwrap();
				socket
					.set_read_timeout(Some(Duration::from_secs(5)))
					.unwrap();
				let mut header = Vec::new();
				while !header.ends_with(b"\r\n\r\n") {
					assert!(header.len() < 8192);
					let mut byte = [0];
					socket.read_exact(&mut byte).unwrap();
					header.push(byte[0]);
				}
				write!(
					socket,
					"HTTP/1.1 200 OK\r\n{headers}Connection: close\r\n\r\n"
				)
				.unwrap();
				let _ = socket.write_all(&body); // A rejected response can close before its body.
			});
			let input = source_until(
				Some(url),
				known,
				Arc::new(AtomicBool::new(false)),
				runtime.handle().clone(),
				play.then(|| Startup::new(std::time::Instant::now() + Duration::from_secs(15))),
			);
			if known == 0 {
				assert!(input.is_err());
			} else {
				assert_eq!(
					input.unwrap().read(&mut [0]).unwrap_err().kind(),
					io::ErrorKind::InvalidData
				);
			}
			server.join().unwrap();
		}
	}

	#[test]
	fn alternating_tracks_reuse_buffered_ranges() {
		let listener = TcpListener::bind("127.0.0.1:0").unwrap();
		let address = listener.local_addr().unwrap();
		let url = url::Url::parse(&format!("http://{address}/tracks.mov")).unwrap();
		let expected = 8 * 1024 * 1024;
		let requests = Arc::new(AtomicUsize::new(0));
		let observed = requests.clone();
		let stopped = Arc::new(AtomicBool::new(false));
		let stop = stopped.clone();
		let server = std::thread::spawn(move || {
			loop {
				let (mut socket, _) = listener.accept().unwrap();
				if stop.load(Ordering::Acquire) {
					break;
				}
				socket
					.set_read_timeout(Some(Duration::from_secs(2)))
					.unwrap();
				let mut header = Vec::new();
				while !header.ends_with(b"\r\n\r\n") {
					assert!(header.len() < 8192);
					let mut byte = [0];
					socket.read_exact(&mut byte).unwrap();
					header.push(byte[0]);
				}
				let header = String::from_utf8(header).unwrap().to_ascii_lowercase();
				let range = header
					.lines()
					.find_map(|line| line.strip_prefix("range: bytes="))
					.unwrap();
				let (start, end) = range.split_once('-').unwrap();
				let start = start.parse::<usize>().unwrap();
				let end = end.parse::<usize>().unwrap();
				let count = end - start + 1;
				assert!(count <= 256 * 1024 && end < expected);
				observed.fetch_add(1, Ordering::Release);
				std::thread::sleep(Duration::from_millis(10));
				write!(socket, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{expected}\r\nContent-Length: {count}\r\nConnection: close\r\n\r\n").unwrap();
				socket
					.write_all(&vec![(start / (4 * 1024 * 1024)) as u8; count])
					.unwrap();
			}
		});
		let runtime = tokio::runtime::Builder::new_multi_thread()
			.worker_threads(1)
			.enable_all()
			.build()
			.unwrap();
		let mut input = source(
			Some(url),
			expected,
			Arc::new(AtomicBool::new(false)),
			runtime.handle().clone(),
		)
		.unwrap();
		assert_eq!(requests.load(Ordering::Acquire), 0);
		let started = std::time::Instant::now();
		for sample in 0..32 {
			for track in 0..2 {
				input
					.seek(SeekFrom::Start(
						(track * 4 * 1024 * 1024 + sample * 4096) as u64,
					))
					.unwrap();
				let mut bytes = [0; 4096];
				input.read_exact(&mut bytes).unwrap();
				assert!(bytes.iter().all(|byte| *byte == track as u8));
			}
		}
		let elapsed = started.elapsed();
		let count = requests.load(Ordering::Acquire);
		stopped.store(true, Ordering::Release);
		std::net::TcpStream::connect(address).unwrap();
		server.join().unwrap();
		eprintln!(
			"alternating tracks: {count} requests, {elapsed:?}, 64 reads, 10 ms response delay"
		);
		assert_eq!(count, 2);
	}

	#[test]
	fn cancellation_interrupts_a_stalled_range_body() {
		let listener = TcpListener::bind("127.0.0.1:0").unwrap();
		let url = url::Url::parse(&format!(
			"http://{}/stalled.mov",
			listener.local_addr().unwrap()
		))
		.unwrap();
		let cancelled = Arc::new(AtomicBool::new(false));
		let stop = cancelled.clone();
		let server = std::thread::spawn(move || {
			let (mut socket, _) = listener.accept().unwrap();
			socket
				.set_read_timeout(Some(Duration::from_secs(2)))
				.unwrap();
			let mut header = Vec::new();
			while !header.ends_with(b"\r\n\r\n") {
				assert!(header.len() < 8192);
				let mut byte = [0];
				socket.read_exact(&mut byte).unwrap();
				header.push(byte[0]);
			}
			write!(socket, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-{}/{CHUNK}\r\nContent-Length: {CHUNK}\r\n\r\n", CHUNK - 1).unwrap();
			std::thread::sleep(Duration::from_millis(40));
			stop.store(true, Ordering::Release);
			// Keep the response open until cancellation drops the connection.
			match socket.read(&mut [0]) {
				Ok(0) => {}
				Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
				other => panic!("cancelled range connection stayed open: {other:?}"),
			}
		});
		let runtime = tokio::runtime::Builder::new_multi_thread()
			.worker_threads(1)
			.enable_all()
			.build()
			.unwrap();
		let mut input = source(Some(url), CHUNK, cancelled, runtime.handle().clone()).unwrap();
		assert_eq!(
			input.read(&mut [0]).unwrap_err().kind(),
			io::ErrorKind::ConnectionAborted
		);
		server.join().unwrap();
	}
	#[test]
	fn cancellation_interrupts_a_stalled_whole_embed_probe() {
		let listener = TcpListener::bind("127.0.0.1:0").unwrap();
		let url = url::Url::parse(&format!(
			"http://{}/stalled",
			listener.local_addr().unwrap()
		))
		.unwrap();
		let cancelled = Arc::new(AtomicBool::new(false));
		let stop = cancelled.clone();
		let server = std::thread::spawn(move || {
			let (mut socket, _) = listener.accept().unwrap();
			socket
				.set_read_timeout(Some(Duration::from_secs(5)))
				.unwrap();
			let mut header = Vec::new();
			while !header.ends_with(b"\r\n\r\n") {
				assert!(header.len() < 8192);
				let mut byte = [0];
				socket.read_exact(&mut byte).unwrap();
				header.push(byte[0]);
			}
			write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {CHUNK}\r\n\r\n").unwrap();
			std::thread::sleep(Duration::from_millis(40));
			stop.store(true, Ordering::Release);
			match socket.read(&mut [0]) {
				Ok(0) => {}
				Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
				other => panic!("probe connection stayed open: {other:?}"),
			}
		});
		let runtime = tokio::runtime::Builder::new_multi_thread()
			.worker_threads(1)
			.enable_all()
			.build()
			.unwrap();
		assert!(source(Some(url), 0, cancelled, runtime.handle().clone()).is_err());
		server.join().unwrap();
	}

	#[test]
	fn ranges_follow_reads_and_seeks_and_reject_changed_responses() {
		let listener = TcpListener::bind("127.0.0.1:0").unwrap();
		let url = url::Url::parse(&format!(
			"http://{}/synthetic.mov",
			listener.local_addr().unwrap()
		))
		.unwrap();
		let expected = CHUNK * (CACHE_CHUNKS + 1);
		let requests = Arc::new(AtomicUsize::new(0));
		let observed = requests.clone();
		let server = std::thread::spawn(move || {
			let starts = [0, CHUNK * CACHE_CHUNKS]
				.into_iter()
				.chain((1..CACHE_CHUNKS).map(|chunk| chunk * CHUNK))
				.chain([CHUNK * CACHE_CHUNKS]);
			for (index, start) in starts.enumerate() {
				let (mut socket, _) = listener.accept().unwrap();
				socket
					.set_read_timeout(Some(Duration::from_secs(2)))
					.unwrap();
				let mut header = Vec::new();
				while !header.ends_with(b"\r\n\r\n") {
					assert!(header.len() < 8192);
					let mut byte = [0];
					socket.read_exact(&mut byte).unwrap();
					header.push(byte[0]);
				}
				let header = String::from_utf8(header).unwrap().to_ascii_lowercase();
				assert!(
					header.contains(&format!("range: bytes={start}-{}\r\n", start + CHUNK - 1))
				);
				assert!(!header.contains("authorization:"));
				assert!(!header.contains("cookie:"));
				observed.fetch_add(1, Ordering::Release);
				let changed = index == CACHE_CHUNKS + 1;
				let total = expected + usize::from(changed);
				write!(socket, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{total}\r\nContent-Length: {CHUNK}\r\nConnection: close\r\n\r\n", start + CHUNK - 1).unwrap();
				let result = socket.write_all(&vec![(start / CHUNK) as u8; CHUNK]);
				if !changed {
					result.unwrap();
				}
			}
		});
		let runtime = tokio::runtime::Builder::new_multi_thread()
			.worker_threads(1)
			.enable_all()
			.build()
			.unwrap();
		let cancelled = Arc::new(AtomicBool::new(false));
		let mut input = source(
			Some(url.clone()),
			expected,
			cancelled.clone(),
			runtime.handle().clone(),
		)
		.unwrap();
		assert_eq!(requests.load(Ordering::Acquire), 0);
		let mut bytes = [1; 32];
		input.read_exact(&mut bytes).unwrap();
		assert_eq!(bytes, [0; 32]);
		assert_eq!(requests.load(Ordering::Acquire), 1);
		input.seek(SeekFrom::Start(8)).unwrap();
		input.read_exact(&mut bytes).unwrap();
		assert_eq!(requests.load(Ordering::Acquire), 1);
		input.seek(SeekFrom::End(-32)).unwrap();
		input.read_exact(&mut bytes).unwrap();
		assert_eq!(bytes, [CACHE_CHUNKS as u8; 32]);
		assert_eq!(requests.load(Ordering::Acquire), 2);
		assert_eq!(input.read(&mut bytes).unwrap(), 0);
		assert!(input.seek(SeekFrom::End(1)).is_err());
		assert!(input.seek(SeekFrom::Start(u64::MAX)).is_err());
		assert!(input.seek(SeekFrom::Current(i64::MIN)).is_err());
		for chunk in 1..CACHE_CHUNKS {
			// Keep the first range hot while loading enough others to evict the tail.
			input.seek(SeekFrom::Start(0)).unwrap();
			input.read_exact(&mut bytes).unwrap();
			assert_eq!(bytes, [0; 32]);
			input.seek(SeekFrom::Start((chunk * CHUNK) as u64)).unwrap();
			input.read_exact(&mut bytes).unwrap();
			assert_eq!(bytes, [chunk as u8; 32]);
		}
		assert_eq!(requests.load(Ordering::Acquire), CACHE_CHUNKS + 1);
		input.seek(SeekFrom::Start(0)).unwrap();
		input.read_exact(&mut bytes).unwrap();
		assert_eq!(bytes, [0; 32]);
		input.seek(SeekFrom::End(-32)).unwrap();
		assert_eq!(
			input.read(&mut bytes).unwrap_err().kind(),
			io::ErrorKind::InvalidData
		);
		assert_eq!(requests.load(Ordering::Acquire), CACHE_CHUNKS + 2);
		server.join().unwrap();
		cancelled.store(true, Ordering::Release);
		assert_eq!(
			input.read(&mut bytes).unwrap_err().kind(),
			io::ErrorKind::ConnectionAborted
		);
		assert!(
			source(
				Some(url),
				MAX_BYTES + 1,
				cancelled,
				runtime.handle().clone()
			)
			.is_err()
		);
	}
	#[test]
	fn embed_redirects_are_bounded_and_cannot_reach_arbitrary_origins() {
		let approved =
			url::Url::parse("https://video.xx.fbcdn.net/video/clip.mp4?sig=synthetic").unwrap();
		assert!(embed_redirect_allowed(&approved, 1));
		assert!(embed_redirect_allowed(&approved, 3));
		assert!(!embed_redirect_allowed(&approved, 4));
		for raw in [
			"https://example.org/clip.mp4",
			"https://127.0.0.1/clip.mp4",
			"https://video.xx.fbcdn.net.evil.test/clip.mp4",
			"https://user@video.xx.fbcdn.net/video/clip.mp4",
			"http://video.xx.fbcdn.net/video/clip.mp4",
		] {
			assert!(!embed_redirect_allowed(&url::Url::parse(raw).unwrap(), 1));
		}
		let runtime = tokio::runtime::Builder::new_multi_thread()
			.worker_threads(1)
			.enable_all()
			.build()
			.unwrap();
		let listener = TcpListener::bind("127.0.0.1:0").unwrap();
		let destination = TcpListener::bind("127.0.0.1:0").unwrap();
		destination.set_nonblocking(true).unwrap();
		let url =
			url::Url::parse(&format!("http://{}/clip", listener.local_addr().unwrap())).unwrap();
		let location = format!("http://{}/private", destination.local_addr().unwrap());
		let server = std::thread::spawn(move || {
			let (mut socket, _) = listener.accept().unwrap();
			socket
				.set_read_timeout(Some(Duration::from_secs(20)))
				.unwrap();
			let mut header = Vec::new();
			while !header.ends_with(b"\r\n\r\n") {
				assert!(header.len() < 8192);
				let mut byte = [0];
				socket.read_exact(&mut byte).unwrap();
				header.push(byte[0]);
			}
			write!(
				socket,
				"HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
			)
			.unwrap();
		});
		assert!(
			source(
				Some(url),
				0,
				Arc::new(AtomicBool::new(false)),
				runtime.handle().clone()
			)
			.is_err()
		);
		server.join().unwrap();
		assert_eq!(
			destination.accept().unwrap_err().kind(),
			io::ErrorKind::WouldBlock
		);
	}

	#[test]
	fn probe_differentiates_errors_accepts_wider_range_and_extracts_reddit_audio_candidates() {
		assert_eq!(parse_probe_content_range("bytes 0-1023/4096"), Some(4096));
		assert_eq!(parse_probe_content_range("bytes 0-0/8"), Some(8));
		assert_eq!(parse_probe_content_range("bytes 0-8/8"), None);
		assert_eq!(parse_probe_content_range("bytes 1-2/8"), None);

		let direct =
			url::Url::parse("https://v.redd.it/clip123/DASH_720.mp4?source=fallback").unwrap();
		let candidates = reddit_audio_candidates(&direct);
		assert_eq!(candidates.len(), 4);
		assert_eq!(
			candidates[0].as_str(),
			"https://v.redd.it/clip123/DASH_AUDIO_128.mp4"
		);
		let proxied = url::Url::parse(
			"https://images-ext-1.discordapp.net/external/hash/https/v.redd.it/clip123/DASH_720.mp4",
		)
		.unwrap();
		assert_eq!(reddit_audio_candidates(&proxied), candidates);
		assert!(
			reddit_audio_candidates(&url::Url::parse("https://example.org/DASH_720.mp4").unwrap())
				.is_empty()
		);

		let runtime = tokio::runtime::Builder::new_multi_thread()
			.worker_threads(1)
			.enable_all()
			.build()
			.unwrap();
		for (response_line, headers, expected) in [
			(
				"302 Found",
				"Location: http://127.0.0.1:1/blocked\r\nContent-Length: 0\r\n",
				Err(WEB_PAGE),
			),
			("404 Not Found", "Content-Length: 0\r\n", Err(INVALID)),
			(
				"405 Method Not Allowed",
				"Content-Length: 0\r\n",
				Err(EMBED_UNSUPPORTED),
			),
			(
				"206 Partial Content",
				"Content-Encoding: Identity\r\nContent-Range: bytes 0-3/8\r\nContent-Length: 4\r\n",
				Ok(8),
			),
		] {
			let listener = TcpListener::bind("127.0.0.1:0").unwrap();
			let url = url::Url::parse(&format!(
				"http://{}/clip.mp4",
				listener.local_addr().unwrap()
			))
			.unwrap();
			let server = std::thread::spawn(move || {
				let (mut socket, _) = listener.accept().unwrap();
				socket
					.set_read_timeout(Some(Duration::from_secs(5)))
					.unwrap();
				let mut req = Vec::new();
				while !req.ends_with(b"\r\n\r\n") {
					let mut byte = [0];
					socket.read_exact(&mut byte).unwrap();
					req.push(byte[0]);
				}
				write!(
					socket,
					"HTTP/1.1 {response_line}\r\n{headers}Connection: close\r\n\r\n"
				)
				.unwrap();
				if response_line.starts_with("206") {
					let _ = socket.write_all(b"abcd");
				}
			});
			let res = source(
				Some(url),
				0,
				Arc::new(AtomicBool::new(false)),
				runtime.handle().clone(),
			);
			server.join().unwrap();
			match expected {
				Ok(len) => assert_eq!(res.unwrap().seek(SeekFrom::End(0)).unwrap(), len),
				Err(code) => assert_eq!(res.err(), Some(code), "{response_line}"),
			}
		}
	}
}
