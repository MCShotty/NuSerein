use crate::connection_diagnostics::Connection;
#[cfg(test)]
use crate::video_receive::spawn_decoder;
use crate::{
	CapturedFrame, Controls, Frame, Status,
	crypto::{Dave, Encryption, Identity, MAX_PACKET, MAX_SIGNAL, MODE},
	diagnostics::{Signal, Video},
	video_receive::{
		Admission, DecoderQueue, Encoded, MAX_SOURCES, Receivers, SourceLifetime, VideoSink, admit,
		nack, pli, remove as remove_decoder, retain_sources, spawn_decoder_with_budget,
		spawn_decoder_with_hardware,
	},
};
use client_core::voice::VoiceConnection;
use futures_util::{SinkExt, StreamExt};
use model::voice_diagnostics::{ConnectionKind, PacketTotals, VideoConfiguration};
use model::voice_settings::{VideoCodec, VideoSettings};
use opus2::{Application, Bitrate, Channels, Encoder};
use serde_json::{Value, json};
use std::{
	net::{IpAddr, SocketAddr},
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
		mpsc::{Receiver, SyncSender},
	},
	time::Duration,
};
use tokio::{
	net::{TcpStream, UdpSocket},
	sync::watch,
	time::{Instant, MissedTickBehavior, timeout},
};
use tokio_tungstenite::{
	MaybeTlsStream, WebSocketStream,
	tungstenite::{Message, protocol::WebSocketConfig},
};
use zeroize::Zeroizing;
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
struct StreamTiming(Arc<crate::stream_sync::StreamSync>);
impl Drop for StreamTiming {
	fn drop(&mut self) {
		self.0.stop();
	}
}
fn snapshot_video_decoder(
	decoder: Option<&DecoderQueue>,
	participants: &[model::voice_diagnostics::ParticipantStatistics],
) -> Option<model::voice_diagnostics::VideoDecodeMode> {
	use model::voice_diagnostics::VideoDecodeMode;
	let active = decoder.and_then(|queue| {
		VideoDecodeMode::from_counts(
			queue.counters.hardware.load(Ordering::Relaxed),
			queue.counters.software.load(Ordering::Relaxed),
		)
	});
	if active.is_some() {
		return active;
	}
	let (mut hardware, mut software) = (0u64, 0u64);
	for mode in participants
		.iter()
		.filter_map(|peer| peer.video.and_then(|video| video.decoder))
	{
		match mode {
			VideoDecodeMode::Hardware => hardware += 1,
			VideoDecodeMode::Software => software += 1,
			VideoDecodeMode::Mixed => {
				hardware += 1;
				software += 1;
			}
		}
	}
	VideoDecodeMode::from_counts(hardware, software)
}

/// Time a sole member gives the roster announcement before waiting for a peer.
const PEER_GRACE: Duration = Duration::from_millis(500);
/// Approximate downstream audio buffer playout delay (jitter + StreamPlayout + OS ring).
const PLAYOUT_OFFSET: Duration = Duration::from_millis(40);

/// Build call-transport `op: 15` (`MEDIA_SINK_WANTS`, unofficial / live-unverified).
/// `{"any": 0}` asks the SFU to pause all incoming call cameras; per-user disables keep
/// `"any": 100` while setting each disabled user's announced video SSRCs to `0`.
fn call_sink_wants(
	disable_incoming_video: bool,
	disabled_video: &[u64; 64],
	receivers: &Receivers,
) -> Value {
	let mut map = serde_json::Map::new();
	if disable_incoming_video {
		map.insert("any".into(), json!(0));
	} else {
		map.insert("any".into(), json!(100));
		for &user in disabled_video {
			if user == 0 {
				continue;
			}
			for ssrc in receivers.user_ssrcs(user) {
				map.insert(ssrc.to_string(), json!(0));
			}
		}
	}
	json!({"op": 15, "d": Value::Object(map)})
}

fn malformed_video(
	receivers: &mut Receivers,
	decoder: &DecoderQueue,
	user: u64,
) -> Option<&'static str> {
	let error = receivers.reject_malformed(user)?;
	remove_decoder(decoder, user);
	Some(error)
}

fn negotiation_timeout(
	hello: bool,
	transport: bool,
	key: bool,
	dave: &Dave,
	resuming: bool,
) -> &'static str {
	if resuming {
		"Discord voice resume acknowledgement timed out; rejoin the call"
	} else if !hello {
		"Discord voice Hello timed out; rejoin the call"
	} else if !transport {
		"Discord voice Ready timed out; rejoin the call"
	} else if !key {
		"Discord voice protocol selection timed out; no transport key was received"
	} else if dave.session.is_ready() && dave.transitioning() {
		"Discord DAVE transition execution timed out; no audio was enabled"
	} else {
		"Discord DAVE group negotiation timed out; no accepted commit or welcome was received"
	}
}

fn endpoint(raw: &str) -> Result<String, &'static str> {
	let raw = raw.trim();
	if raw.is_empty()
		|| raw.len() > 256
		|| (raw.starts_with('/') && !raw.starts_with("//"))
		|| raw
			.bytes()
			.any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
		|| raw.contains('@')
		|| raw.contains('?')
		|| raw.contains('#')
		|| raw.contains('\\')
	{
		return Err("Invalid Discord voice endpoint");
	}
	// Preserve routing paths when adding the protocol version. Validate the parsed
	// host rather than treating every slash as an invalid authority.
	let address = if raw
		.split_once("://")
		.is_some_and(|(scheme, _)| !scheme.is_empty() && !scheme.contains('/'))
	{
		raw.to_owned()
	} else if raw.starts_with("//") {
		format!("wss:{raw}")
	} else {
		format!("wss://{raw}")
	};
	let mut url = url::Url::parse(&address).map_err(|_| "Invalid Discord voice endpoint")?;
	let host = url.host_str().ok_or("Missing Discord voice host")?;
	let valid_subdomain = host
		.strip_suffix(".discord.media")
		.is_some_and(|prefix| !prefix.is_empty() && !prefix.ends_with('.'));
	if url.scheme() != "wss" || !valid_subdomain || url.username() != "" || url.password().is_some()
	{
		return Err("Voice endpoint is outside Discord media");
	}
	url.set_query(Some("v=8"));
	Ok(url.into())
}
fn public_ip(ip: IpAddr) -> bool {
	match ip {
		IpAddr::V4(ip) => {
			!ip.is_private()
				&& !ip.is_loopback()
				&& !ip.is_link_local()
				&& !ip.is_broadcast()
				&& !ip.is_multicast()
				&& !ip.is_unspecified()
				&& !ip.is_documentation()
				&& ip.octets()[0] != 0
				&& ip.octets()[0] < 240
				&& !(ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1]))
		}
		IpAddr::V6(ip) => {
			!ip.is_loopback()
				&& !ip.is_unspecified()
				&& !ip.is_multicast()
				&& !ip.is_unique_local()
				&& !ip.is_unicast_link_local()
				&& ip.to_ipv4_mapped().is_none()
				&& !(ip.segments()[0] == 0x2001 && ip.segments()[1] == 0xdb8)
		}
	}
}
async fn send(ws: &mut Socket, message: Message) -> Result<(), &'static str> {
	timeout(Duration::from_secs(5), ws.send(message))
		.await
		.map_err(|_| "Voice signaling write timed out")?
		.map_err(|_| "Voice signaling disconnected")
}
async fn json_send(ws: &mut Socket, value: Value) -> Result<(), &'static str> {
	send(ws, Message::Text(value.to_string().into())).await
}
const MAX_OUTGOING_SIGNAL: usize = 64;
type WsSink = futures_util::stream::SplitSink<Socket, Message>;

/// Bounded, cancel-safe outgoing WebSocket writer driven inside `tokio::select!` so
/// stalled TCP send buffers never freeze the 20 ms audio/video media loop.
struct WsWriter {
	sink: WsSink,
	queue: std::collections::VecDeque<Message>,
	flushing: bool,
	deadline: Option<Instant>,
}
impl WsWriter {
	fn new(sink: WsSink) -> Self {
		Self {
			sink,
			queue: std::collections::VecDeque::with_capacity(8),
			flushing: false,
			deadline: None,
		}
	}
	fn has_work(&self) -> bool {
		self.flushing || !self.queue.is_empty()
	}
	fn push(&mut self, message: Message) -> Result<(), &'static str> {
		if self.queue.len() >= MAX_OUTGOING_SIGNAL {
			return Err("Voice signaling write queue exceeded its budget");
		}
		if !self.has_work() {
			self.deadline = Some(Instant::now() + Duration::from_secs(5));
		}
		self.queue.push_back(message);
		Ok(())
	}
	fn push_json(&mut self, value: Value) -> Result<(), &'static str> {
		self.push(Message::Text(value.to_string().into()))
	}
	async fn drive(&mut self) -> Result<(), &'static str> {
		use futures_util::Sink;
		use std::pin::Pin;
		use std::task::Poll;
		let deadline = self
			.deadline
			.unwrap_or_else(|| Instant::now() + Duration::from_secs(5));
		let step = std::future::poll_fn(|cx| {
			let mut sink = Pin::new(&mut self.sink);
			loop {
				if !self.queue.is_empty() {
					match sink.as_mut().poll_ready(cx) {
						Poll::Pending => return Poll::Pending,
						Poll::Ready(Err(_)) => {
							return Poll::Ready(Err("Voice signaling disconnected"));
						}
						Poll::Ready(Ok(())) => {
							let message = self.queue.pop_front().expect("queued signaling frame");
							if sink.as_mut().start_send(message).is_err() {
								return Poll::Ready(Err("Voice signaling disconnected"));
							}
							self.flushing = true;
							continue;
						}
					}
				}
				if self.flushing {
					match sink.as_mut().poll_flush(cx) {
						Poll::Pending => return Poll::Pending,
						Poll::Ready(Err(_)) => {
							return Poll::Ready(Err("Voice signaling disconnected"));
						}
						Poll::Ready(Ok(())) => {
							self.flushing = false;
							self.deadline = None;
							return Poll::Ready(Ok(()));
						}
					}
				}
				self.deadline = None;
				return Poll::Ready(Ok(()));
			}
		});
		tokio::select! {
			biased;
			result = step => result,
			_ = tokio::time::sleep_until(deadline) => Err("Voice signaling write timed out"),
		}
	}
}
/// Media datagrams are lossy by design. A full send buffer, a network roam or a stray
/// ICMP unreachable (which Windows reports on the next send of a connected socket) drops
/// one packet; only a path that keeps failing for `UDP_OUTAGE` ends the call.
/// Never wait for socket capacity here: that would stall audio, signaling and feedback.
const UDP_OUTAGE: Duration = Duration::from_secs(10);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Datagram {
	Sent,
	Dropped,
}
#[derive(Default)]
struct UdpFailures(Option<Instant>, PacketTotals, u64);
impl UdpFailures {
	fn send(
		&mut self,
		socket: &UdpSocket,
		data: &[u8],
		outage: &'static str,
	) -> Result<Datagram, &'static str> {
		if socket
			.try_send(data)
			.is_ok_and(|length| length == data.len())
		{
			self.1.add(data.len());
			self.0 = None;
			return Ok(Datagram::Sent);
		}
		self.2 = self.2.saturating_add(1);
		let now = Instant::now();
		if now.duration_since(*self.0.get_or_insert(now)) >= UDP_OUTAGE {
			return Err(outage);
		}
		Ok(Datagram::Dropped)
	}
}
/// Receive errors that describe one lost or rejected datagram rather than a dead socket.
fn transient_receive(error: &std::io::Error) -> bool {
	// WSAEMSGSIZE: Windows fails an oversized datagram instead of truncating it.
	const WSAEMSGSIZE: i32 = 10040;
	matches!(
		error.kind(),
		std::io::ErrorKind::ConnectionReset
			| std::io::ErrorKind::ConnectionRefused
			| std::io::ErrorKind::Interrupted
	) || (cfg!(windows) && error.raw_os_error() == Some(WSAEMSGSIZE))
}
// Native voice UDP ping: signaling heartbeats alone do not maintain an idle
// media path (notably a receive-only stream or a muted call).
fn udp_keepalive(
	socket: &UdpSocket,
	failures: &mut UdpFailures,
	sequence: &mut u32,
) -> Result<(), &'static str> {
	*sequence = sequence.wrapping_add(1);
	let mut packet = [0x13, 0x37, 0xca, 0xfe, 0, 0, 0, 0];
	packet[4..].copy_from_slice(&sequence.to_le_bytes());
	failures
		.send(socket, &packet, "Voice UDP keepalive failed")
		.map(|_| ())
}
fn number(data: &Value, key: &str) -> Result<u64, &'static str> {
	data[key].as_u64().ok_or("Malformed voice signaling field")
}
fn id(data: &Value, key: &str) -> Result<u64, &'static str> {
	data[key]
		.as_str()
		.and_then(|v| v.parse().ok())
		.filter(|v| *v != 0)
		.ok_or("Malformed voice participant")
}
fn transition(data: &Value) -> Result<u16, &'static str> {
	u16::try_from(number(data, "transition_id")?).map_err(|_| "Invalid voice transition")
}

/// DAVE's official scope excludes Stage channels. AEAD transport encryption is mandatory
/// in both modes; a server cannot select Stage mode for an ordinary voice/DM allocation.
fn accepted_media_mode(mode: client_core::voice::MediaMode, data: &Value) -> bool {
	data["mode"].as_str() == Some(MODE)
		&& data["dave_protocol_version"].as_u64()
			== Some(if mode == client_core::voice::MediaMode::Stage {
				0
			} else {
				1
			})
}
fn admit_stage_source(sources: &mut Vec<u64>, user: u64) -> Result<(), &'static str> {
	if user == 0 {
		return Err("Invalid Stage source identity");
	}
	if !sources.contains(&user) {
		if sources.len() >= client_core::voice::MAX_PARTICIPANTS - 1 {
			return Err("Stage audio source limit exceeded");
		}
		sources.push(user);
	}
	Ok(())
}

fn video_negotiated(data: &Value, codec: VideoCodec) -> bool {
	data["video_codec"]
		.as_str()
		.is_some_and(|selected| selected.eq_ignore_ascii_case(crate::video::codec_name(codec)))
}
fn offered_codecs(outgoing: Option<VideoCodec>, decode: bool) -> Vec<Value> {
	let mut codecs = vec![json!({"name":"opus","type":"audio","priority":1000,"payload_type":120})];
	if let Some(codec) = outgoing {
		let payload = crate::video::payload_type(codec);
		codecs.push(json!({"name":crate::video::codec_name(codec),"type":"video","priority":1000,"payload_type":payload,"rtx_payload_type":payload+1,"encode":true,"decode":decode}));
	}
	if decode {
		for codec in VideoCodec::ALL {
			if outgoing == Some(codec) {
				continue;
			}
			let payload = crate::video::payload_type(codec);
			codecs.push(json!({"name":crate::video::codec_name(codec),"type":"video","priority":900-codec.index()*100,"payload_type":payload,"rtx_payload_type":payload+1,"encode":false,"decode":true}));
		}
	}
	codecs
}
fn receive_codec(payload: u8) -> Option<VideoCodec> {
	match payload {
		101 => Some(VideoCodec::H264),
		103 => Some(VideoCodec::H265),
		109 => Some(VideoCodec::Av1),
		_ => None,
	}
}
fn codec_negotiation_error(codec: VideoCodec) -> &'static str {
	match codec {
		VideoCodec::H264 => "Discord did not negotiate DAVE H264 stream media",
		VideoCodec::H265 => "Discord did not negotiate DAVE H265 stream media",
		VideoCodec::Av1 => "Discord did not negotiate DAVE AV1 stream media",
	}
}
/// Bind every video SSRC of a client announcement (opcode 12) to its user; zero clears them.
pub(super) fn announce_video(
	receivers: &mut Receivers,
	decoder: &DecoderQueue,
	user: u64,
	data: &Value,
) -> Result<(), &'static str> {
	let ssrc = |value: &Value| value.as_u64().and_then(|v| u32::try_from(v).ok());
	let streams = data
		.get("streams")
		.map(|value| value.as_array().ok_or("Invalid video stream announcement"))
		.transpose()?;
	let primary = data
		.get("video_ssrc")
		.map(|value| ssrc(value).ok_or("Invalid video SSRC"))
		.transpose()?;
	let mut sources = Vec::with_capacity(5);
	if let Some(primary) = primary.filter(|value| *value != 0) {
		sources.push((primary, ssrc(&data["rtx_ssrc"])));
	}
	for stream in streams.into_iter().flatten().take(4) {
		if (stream.get("type").is_none() || stream["type"] == "video")
			&& let Some(value) = ssrc(&stream["ssrc"]).filter(|v| *v != 0)
		{
			sources.push((value, ssrc(&stream["rtx_ssrc"])));
		}
	}
	if streams.is_some() {
		// A present list is the current snapshot; absent lists are partial updates.
		let keep: Vec<_> = sources.iter().map(|(ssrc, _)| *ssrc).collect();
		receivers.retain_user_sources(user, &keep);
	} else if primary == Some(0) {
		receivers.remove(user);
	}
	for (ssrc, rtx) in sources {
		receivers.announce(user, ssrc)?;
		if let Some(rtx) = rtx {
			receivers.announce_rtx(ssrc, rtx)?;
		}
	}
	retain_sources(decoder, receivers);
	Ok(())
}
// Discovery is UDP too. Repeat only the address probe on the already connected socket;
// never replay Identify, Select Protocol, or a media packet. A delayed tick never bursts.
struct DiscoveryWindow {
	deadline: Instant,
	next_probe: Instant,
}
impl DiscoveryWindow {
	fn new(now: Instant) -> Self {
		Self {
			deadline: now + Duration::from_secs(8),
			next_probe: now,
		}
	}
	fn due(&mut self, now: Instant, timeout: &'static str) -> Result<bool, &'static str> {
		if now >= self.deadline {
			return Err(timeout);
		}
		if now < self.next_probe {
			return Ok(false);
		}
		self.next_probe = now + Duration::from_secs(2);
		Ok(true)
	}
}
fn probe_address(socket: &UdpSocket, ssrc: u32, totals: &mut PacketTotals) {
	let mut probe = [0; 74];
	probe[..4].copy_from_slice(&[0, 1, 0, 70]);
	probe[4..8].copy_from_slice(&ssrc.to_be_bytes());
	if let Ok(sent) = socket.try_send(&probe) {
		totals.add(sent);
	}
}
fn discovery(packet: &[u8], ssrc: u32) -> Result<(IpAddr, u16), &'static str> {
	if packet.len() != 74 || packet[..4] != [0, 2, 0, 70] || packet[4..8] != ssrc.to_be_bytes() {
		return Err("Invalid voice UDP discovery reply");
	}
	let end = packet[8..72]
		.iter()
		.position(|b| *b == 0)
		.ok_or("Invalid voice discovery address")?;
	let address = std::str::from_utf8(&packet[8..8 + end])
		.map_err(|_| "Invalid voice discovery address")?
		.parse()
		.map_err(|_| "Invalid voice discovery address")?;
	let port = u16::from_be_bytes([packet[72], packet[73]]);
	if port == 0 {
		return Err("Invalid voice discovery port");
	}
	Ok((address, port))
}

/// Drop the control sender or abort this future to stop the socket, UDP, codecs and ephemeral keys.
/// PCM queues must contain at most eight 20ms mono48k frames each. No audio device opens here.
#[allow(clippy::too_many_arguments)] // Every media input of one call.
pub async fn run(
	credentials: VoiceConnection,
	capture: Receiver<CapturedFrame>,
	playback: SyncSender<Frame>,
	controls: watch::Receiver<Controls>,
	camera: Option<tokio::sync::mpsc::Receiver<crate::camera_video::Frame>>,
	remote_video: Option<VideoSink>,
	stream_audio: Option<[Receiver<crate::StreamFrame>; crate::MAX_WATCHED_STREAMS]>,
	effects: Option<crate::Effects>,
	emit: impl Fn(Status) -> Result<(), ()> + Send + 'static,
) -> Result<(), &'static str> {
	run_with_identity(
		credentials,
		capture,
		playback,
		controls,
		camera,
		remote_video,
		stream_audio,
		effects,
		emit,
		Identity::generate(),
	)
	.await
}
/// Run voice media using a call-scoped identity shared with active Go Live streams.
#[allow(clippy::too_many_arguments)] // Every media input of one call plus its identity.
pub async fn run_with_identity(
	credentials: VoiceConnection,
	capture: Receiver<CapturedFrame>,
	playback: SyncSender<Frame>,
	controls: watch::Receiver<Controls>,
	camera: Option<tokio::sync::mpsc::Receiver<crate::camera_video::Frame>>,
	remote_video: Option<VideoSink>,
	stream_audio: Option<[Receiver<crate::StreamFrame>; crate::MAX_WATCHED_STREAMS]>,
	effects: Option<crate::Effects>,
	emit: impl Fn(Status) -> Result<(), ()> + Send + 'static,
	identity: Arc<Identity>,
) -> Result<(), &'static str> {
	let url = endpoint(&credentials.endpoint)?;
	crate::timer::isolated("serein-voice", move || {
		run_inner(
			credentials,
			capture,
			playback,
			controls,
			camera,
			remote_video,
			stream_audio,
			effects,
			emit,
			identity,
			url,
			false,
		)
	})
	.await
}
#[allow(clippy::too_many_arguments)] // Public media inputs plus the loopback-only test endpoint.
async fn run_inner(
	credentials: VoiceConnection,
	capture: Receiver<CapturedFrame>,
	playback: SyncSender<Frame>,
	mut controls: watch::Receiver<Controls>,
	mut camera: Option<tokio::sync::mpsc::Receiver<crate::camera_video::Frame>>,
	remote_video: Option<VideoSink>,
	stream_audio: Option<[Receiver<crate::StreamFrame>; crate::MAX_WATCHED_STREAMS]>,
	effects: Option<crate::Effects>,
	emit: impl Fn(Status) -> Result<(), ()>,
	identity: Arc<Identity>,
	url: String,
	local_test: bool,
) -> Result<(), &'static str> {
	let stage = credentials.mode == client_core::voice::MediaMode::Stage;
	if stage && (credentials.guild.is_none() || credentials.peer.is_some()) {
		return Err("Stage transport requires a guild channel");
	}
	let mut stage_sources = Vec::<u64>::with_capacity(client_core::voice::MAX_PARTICIPANTS);
	let video_capable = camera.is_some() || remote_video.is_some();
	// Preference edits apply to the next call, never the active encrypted session.
	let video_settings = controls.borrow().video;
	let outgoing_codec = video_settings.codec;
	let (decoder, lost) = match remote_video
		.map(|sink| {
			spawn_decoder_with_hardware(
				sink,
				controls.borrow().video_adapter,
				video_settings.hardware_decode,
			)
		})
		.transpose()?
	{
		Some((decoder, lost)) => (Some(decoder), Some(lost)),
		None => (None, None),
	};
	let mut receivers = Receivers::default();
	let mut next_pli = Instant::now();
	let mut next_camera_keyframe = Instant::now();
	let mut watch = VideoWatch::new();
	let mut metrics = crate::diagnostics::Metrics::new(crate::diagnostics::Scope::Transport);
	let mut connection = Connection::new(&url, ConnectionKind::Call, std::time::Instant::now());
	emit(Status::Connecting).map_err(|_| "Call interface closed")?;
	let config = WebSocketConfig::default()
		.max_message_size(Some(MAX_SIGNAL))
		.max_frame_size(Some(MAX_SIGNAL))
		.write_buffer_size(0)
		.max_write_buffer_size(MAX_SIGNAL * 2);
	let (mut ws, _) = timeout(
		Duration::from_secs(15),
		tokio_tungstenite::connect_async_with_config(&url, Some(config), false),
	)
	.await
	.map_err(|_| "Voice connection timed out")?
	.map_err(|_| "Voice TLS connection failed")?;
	// Only voice-scoped credentials go to this validated endpoint; no account Authorization header.
	json_send(&mut ws,json!({"op":0,"d":{"server_id":credentials.guild.unwrap_or(credentials.channel).to_string(),"user_id":credentials.user.to_string(),"session_id":credentials.session.expose(),"token":credentials.token.expose(),"video":video_capable,"streams":if camera.is_some(){vec![json!({"type":"video","rid":"100","quality":100})]}else{vec![]},"max_dave_protocol_version":if stage{0}else{1}}})).await?;
	let (ws_sink, mut ws_rx) = ws.split();
	let mut ws_tx = WsWriter::new(ws_sink);
	let mut dave = Dave::with_identity(
		credentials.user.0,
		credentials.peer.map(|peer| peer.0),
		credentials.channel.0,
		identity,
	)?;
	let mut encryption: Option<Encryption> = None;
	// The roster message normally follows the session key within milliseconds; only after
	// this grace does a sole member conclude nobody else is in the call.
	let mut secured_at: Option<Instant> = None;
	let mut udp: Option<UdpSocket> = None;
	let mut next_udp_ping = Instant::now();
	let mut udp_ping_sequence = 0;
	let mut udp_failures = UdpFailures::default();
	let mut probing: Option<DiscoveryWindow> = None;
	let mut ssrc = 0u32;
	let mut video = crate::camera_video::Sender::new(video_settings);
	let mut mixer = crate::mixer::Mixer::default();
	let mut stream_playout = crate::stream_playout::StreamAudioBus::default();
	let mut seq_ack: i64 = -1;
	let mut heartbeat_ms: Option<u64> = None;
	let mut heartbeat_at = Instant::now();
	let mut awaiting_ack = None;
	let mut heartbeat_nonce = 0u64;
	let mut missed_acks = 0u8;
	// Set when the signaling socket died or went silent; the next loop turn resumes it.
	let mut reconnect: Option<&'static str> = None;
	let mut deadline = Some(Instant::now() + Duration::from_secs(90));
	let mut ready_announced = false;
	let mut waiting_announced = false;
	let mut resuming = false;
	let mut resume_attempts = 0u8;
	let mut heard = false;
	let mut speaking = false;
	let mut speaking_flags = 0u8;
	let initial_controls = *controls.borrow();
	let mut disable_incoming_video = initial_controls.disable_incoming_video;
	let mut disabled_video = initial_controls.disabled_video_users;
	let mut sink_wants_dirty = false;
	let mut next_call_sink_wants = Instant::now();
	let mut last_call_sink_wants: Option<Value> = None;
	let mut silence = 0u8;
	// Capture is mono; a mono stream halves Opus work and decodes identically on stereo receivers.
	let mut encoder = Encoder::new(48_000, Channels::Mono, Application::Voip)
		.map_err(|_| "Opus encoder initialization failed")?;
	encoder
		.set_bitrate(Bitrate::Bits(64_000))
		.map_err(|_| "Opus bitrate configuration failed")?;
	let mut random = [0; 6];
	getrandom::fill(&mut random).map_err(|_| "Voice random initialization failed")?;
	let mut sequence = u16::from_be_bytes([random[0], random[1]]);
	let mut timestamp = u32::from_be_bytes(random[2..].try_into().unwrap());
	let mut packet = [0u8; MAX_PACKET + 1];
	let mut encoded = [0u8; 1275];
	let mut mono = [0.0f32; 960];
	let mut tick = tokio::time::interval(Duration::from_millis(20));
	tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
	let mut signal_window = Instant::now();
	let mut signal_count = 0u16;
	let mut capture_pacer = crate::capture::CapturePacer::default();
	let mut capture_at = Instant::now();
	let mut capture_enabled = false;
	let mut capture_reset = true;
	let mut local_activity = 0;
	let mut last_speakers = [0; 64];
	let mut speakers_at = Instant::now();
	loop {
		if let Some(reason) = reconnect.take() {
			// A Stage rejoins with fresh authenticated state and microphone consent. Ordinary
			// DAVE calls retain their existing bounded WebSocket Resume behavior.
			if stage {
				return Err("Stage connection changed; rejoining as audience");
			}
			if encryption.is_none() || resume_attempts >= 2 {
				return Err(reason);
			}
			video.clear();
			video.announced = false;
			resume_attempts += 1;
			resuming = true;
			ready_announced = false;
			waiting_announced = false;
			capture_reset = true;
			emit(Status::Securing).map_err(|_| "Call interface closed")?;
			deadline = Some(Instant::now() + Duration::from_secs(30));
			heartbeat_ms = None;
			connection.reset_latency();
			awaiting_ack = None;
			missed_acks = 0;
			let config = WebSocketConfig::default()
				.max_message_size(Some(MAX_SIGNAL))
				.max_frame_size(Some(MAX_SIGNAL))
				.write_buffer_size(0)
				.max_write_buffer_size(MAX_SIGNAL * 2);
			let (mut replacement, _) = timeout(
				Duration::from_secs(15),
				tokio_tungstenite::connect_async_with_config(&url, Some(config), false),
			)
			.await
			.map_err(|_| "Voice resume timed out; rejoin the call")?
			.map_err(|_| "Voice resume failed; rejoin the call")?;
			json_send(&mut replacement,json!({"op":7,"d":{"server_id":credentials.guild.unwrap_or(credentials.channel).to_string(),"session_id":credentials.session.expose(),"token":credentials.token.expose(),"seq_ack":seq_ack}})).await?;
			let (ws_sink, next_rx) = replacement.split();
			ws_tx = WsWriter::new(ws_sink);
			ws_rx = next_rx;
		}
		tokio::select! {
			result = ws_tx.drive(), if ws_tx.has_work() => {
				if let Err(reason) = result {
					reconnect = Some(reason);
					continue;
				}
			},
			changed=controls.changed()=>{ if changed.is_err(){return Ok(());} video.set_generation(controls.borrow().camera); },
			// Camera pictures wake their own bounded receive path. Consuming them on
			// the 20 ms audio tick would cap a selected 60 fps stream at 50 fps.
			frame=async {
				match camera.as_mut() {
					Some(camera)=>camera.recv().await,
					None=>std::future::pending().await,
				}
			}, if camera.is_some() && video.is_empty()=>{
				let Some(frame)=frame else {camera=None;video.clear();continue;};
				let now=Instant::now();
				let control=*controls.borrow();
				let enabled=(stage || (dave.ready && dave.pending.is_none() && dave.session.is_ready())) && encryption.is_some() && udp.is_some() && probing.is_none() && !resuming
					&& video.available() && control.camera!=0 && (!stage || control.stage_speaker);
				video.set_generation(control.camera);
				video.set_ready(enabled);
				if video.stale(now) {video.clear();}
				let observed=frame.generation==control.camera && video.observe(&frame);
				if enabled && frame.generation==control.camera && video.is_empty()
					&& frame.codec==outgoing_codec
					&& frame.data.len()<=crate::camera_video::MAX_FRAME_BYTES && observed && video.accept(&frame) {
					if !video.announced {
						ws_tx.push_json(video.announcement(ssrc,true))?;
						video.announced=true;
					}
					let normalized=crate::video::prepare_source(&frame.data,outgoing_codec)?;
					let encrypted=if stage {normalized}else{dave.session.encrypt(davey::MediaType::VIDEO,crate::video::dave_codec(outgoing_codec),&normalized).map_err(|_|"DAVE camera encryption failed")?};
					video.packetize(&encrypted,frame.timestamp,frame.keyframe,now)?;
				} else if enabled {frame.keyframe_request.store(true,Ordering::Release);}
			},
			_=tokio::time::sleep_until(video.deadline()), if !video.is_empty()=>{
				let generation=controls.borrow().camera;
				if (!stage && (!dave.ready || dave.pending.is_some() || !dave.session.is_ready())) || resuming || generation==0 || generation!=video.generation {video.clear();}
				else if let Some(socket)=&udp {
					let crypto=encryption.as_mut().ok_or("Missing camera transport key")?;
					for packet in video.next_batch(Instant::now(),crypto)? {
						udp_failures.send(socket,&packet,"Camera UDP send failed")?;
					}
				} else {video.clear();}
			},
			_=tick.tick()=>{
				let now=Instant::now();
				if deadline.is_some_and(|d|now>=d) {return Err(negotiation_timeout(heartbeat_ms.is_some(),udp.is_some(),encryption.is_some(),&dave,resuming));}
				if let (Some(window),Some(socket))=(&mut probing,&udp) && window.due(now,"Discord voice UDP discovery timed out; check the network firewall")? {probe_address(socket,ssrc,&mut udp_failures.1);}
				if probing.is_none() && now>=next_udp_ping && let Some(socket)=&udp {
					let sent = udp_failures.1.packets;
					let sent_at = std::time::Instant::now();
					udp_keepalive(socket,&mut udp_failures,&mut udp_ping_sequence)?;
					if udp_failures.1.packets != sent { connection.udp_sent(udp_ping_sequence, sent_at); }
					next_udp_ping=now+Duration::from_secs(5);
				}
				if let Some(interval)=heartbeat_ms && now>=heartbeat_at {
					// A delayed wake can find the acknowledgement still unread; only a second
					// silent interval marks the socket as zombied, and Discord expects a resume.
					if awaiting_ack.is_some() {
						missed_acks+=1;
						if missed_acks>=2 {reconnect=Some("Discord voice heartbeat was not acknowledged; rejoin the call");continue;}
					}
					heartbeat_nonce=heartbeat_nonce.wrapping_add(1);
					let sent_at = std::time::Instant::now();
					ws_tx.push_json(json!({"op":3,"d":{"t":heartbeat_nonce,"seq_ack":seq_ack}}))?;
					connection.websocket_sent(heartbeat_nonce, sent_at);
					awaiting_ack=Some(heartbeat_nonce);heartbeat_at=now+Duration::from_millis(interval);
				}
				if !stage && secured_at.is_some_and(|at| now>=at+PEER_GRACE) && probing.is_none() && !resuming && dave.should_wait_for_peer() {let _=dave.enter_sole_member_waiting()?;}
				let enabled=(stage || dave.ready) && encryption.is_some() && probing.is_none() && !resuming;
				let waiting=!stage && dave.waiting && !dave.transitioning() && encryption.is_some() && probing.is_none() && !resuming;
				let configuration = (controls.borrow().camera != 0 && video.available()).then(|| {
					let (width, height) = video_settings.camera_resolution.camera_dimensions();
					VideoConfiguration { codec: outgoing_codec, width, height, fps: video_settings.camera_frame_rate.fps(), target_bitrate: video_settings.bandwidth.rates(width, height, video_settings.camera_frame_rate.fps()).average }
				});
				if let Some(mut snapshot) = connection.snapshot(now.into_std(), udp_failures.1, udp_failures.2, metrics.connection_counters(), configuration, enabled) {
					snapshot.participants = connection.participants(&mixer, &receivers, decoder.as_ref(), now.into_std());
					snapshot.video_decoder = snapshot_video_decoder(decoder.as_ref(), &snapshot.participants);
					let _ = emit(Status::Diagnostics(Arc::new(snapshot)));
				}
				if (!enabled && ready_announced) || (!waiting && waiting_announced) {ready_announced=false;waiting_announced=false;emit(Status::Securing).map_err(|_|"Call interface closed")?;}
				if waiting && !waiting_announced {deadline=None;waiting_announced=true;emit(Status::WaitingForPeer).map_err(|_|"Call interface closed")?;}
				if !waiting {waiting_announced=false;}
				if enabled && !ready_announced {
					if stage || (!dave.transitioning() && !dave.awaiting_group_sync()) {
						deadline=None;
					}
					ready_announced=true;
					emit(Status::Ready{privacy_code:if stage {String::new()}else{dave.session.voice_privacy_code().unwrap_or_default().into()}}).map_err(|_|"Call interface closed")?;
				}
				if !stage && !waiting && (!enabled || dave.transitioning() || dave.awaiting_group_sync()) {
					deadline.get_or_insert(now+Duration::from_secs(30));
				}
				let control=*controls.borrow();
				if control.disable_incoming_video != disable_incoming_video {
					let was_disabled = disable_incoming_video;
					disable_incoming_video = control.disable_incoming_video;
					sink_wants_dirty = true;
					let users: Vec<u64> = receivers.users().collect();
					if disable_incoming_video {
						for user in users {
							if let Some(decoder) = &decoder { remove_decoder(decoder, user); }
							receivers.clear_user_buffers(user);
						}
					} else if was_disabled {
						for user in users {
							if !control.disabled_video_users.contains(&user) {
								receivers.require_keyframe(user);
							}
						}
						next_pli = now;
					}
				}
				if control.disabled_video_users != disabled_video {
					let previous = disabled_video;
					disabled_video = control.disabled_video_users;
					sink_wants_dirty = true;
					for user in disabled_video {
						if user != 0 && !previous.contains(&user) {
							if let Some(decoder) = &decoder { remove_decoder(decoder, user); }
							receivers.clear_user_buffers(user);
						}
					}
					let mut reenabled = false;
					for user in previous {
						if user != 0 && !disabled_video.contains(&user) && !disable_incoming_video {
							receivers.require_keyframe(user);
							reenabled = true;
						}
					}
					if reenabled {
						next_pli = now;
					}
				}
				if !stage && decoder.is_some() && encryption.is_some() && probing.is_none() && !resuming
					&& sink_wants_dirty && now >= next_call_sink_wants
				{
					let desired = call_sink_wants(disable_incoming_video, &disabled_video, &receivers);
					if last_call_sink_wants.as_ref() != Some(&desired) {
						ws_tx.push_json(desired.clone())?;
						metrics.signal(Signal::SinkWantsSent, 1);
						last_call_sink_wants = Some(desired);
						next_call_sink_wants = now + Duration::from_millis(100);
					}
					sink_wants_dirty = false;
				}
				watch.tick_filtered(&mut metrics,&mut receivers,decoder.as_ref(),now,|user| disable_incoming_video || disabled_video.contains(&user));
				if let Some(decoder)=&decoder && let Ok(mut failures)=decoder.counters.failures.lock() {
					for (user,error) in failures.drain(..) {receivers.remove(user);remove_decoder(decoder,user);emit(Status::RemoteVideoFailed{user,error}).map_err(|_|"Call interface closed")?;}
				}
				if enabled && !disable_incoming_video && decoder.is_some()
					&& let Some(crypto)=encryption.as_mut()
					&& let Some(socket)=&udp
				{
					for (media, seqs) in receivers.due_nacks(now.into_std(), |user| disabled_video.contains(&user)) {
						if let Some((header, body)) = nack(ssrc, media, &seqs) {
							udp_failures.send(socket, &crypto.seal_rtcp(&header, &body)?, "Voice RTCP send failed")?;
						}
					}
				}
				// Lost or stalled pictures stay frozen until the sender refreshes; ask twice a second at most.
				if enabled && now>=next_pli && let Some(lost)=&lost && let Some(crypto)=encryption.as_mut() && let Some(socket)=&udp {
					if let Ok(mut lost) = lost.try_lock() {
						for user in lost.drain(..) {
							if !disable_incoming_video && !disabled_video.contains(&user) {
								receivers.require_keyframe(user);
							}
						}
					}
					let requests:Vec<u32>=if disable_incoming_video {
						Vec::new()
					} else {
						receivers.keyframe_requests()
							.filter(|&media| receivers.user(media).is_some_and(|user| !disabled_video.contains(&user)))
							.collect()
					};
					metrics.video(Video::PliSent,requests.len() as u64);
					for media in requests {let (header,body)=pli(ssrc,media);udp_failures.send(socket,&crypto.seal_rtcp(&header,&body)?,"Voice RTCP send failed")?;}
					next_pli=now+Duration::from_millis(500);
				}
				// Keep camera announced across brief DAVE pending transitions (member joins) while
				// pausing packet emission until the new epoch executes, so viewers never see a
				// spurious camera off/on blink on every guild voice join.
				let camera_active=enabled && camera.is_some() && udp.is_some() && video.available() && control.camera!=0 && (!stage || control.stage_speaker);
				let camera_enabled=camera_active && (stage || (dave.pending.is_none() && dave.session.is_ready()));
				video.set_generation(control.camera);
				video.set_ready(camera_enabled);
				if video.stale(now) {video.clear();}
				if video.announced && !camera_active {
					ws_tx.push_json(video.announcement(ssrc,false))?;
					video.announced=false;
				}
				// Preserve ordinary callback batches. Only a real stall (four packet
				// intervals) discards queued speech; mute/security gates always flush.
				// Ready can synchronously enqueue the first frame after a delayed tick.
				let resumed_capture = enabled && (!capture_enabled || capture_reset);
				let stalled = !resumed_capture && now.duration_since(capture_at) >= Duration::from_millis(80);
				capture_at = now;
				capture_enabled = enabled;
				capture_reset = false;
				let mut latest=if waiting {
					capture_pacer.preview(&capture,control.capture_generation)
				} else {
					capture_pacer.next(&capture,enabled && !control.muted && !control.deafened && (!stage || control.stage_speaker),stalled,control.capture_generation)
				};
				local_activity=if (enabled || waiting) && !control.muted && !control.deafened && (!stage || control.stage_speaker) && !stalled {
					crate::activity::hold_at(latest.as_ref().map_or(0.0, |frame| frame.iter().filter(|s| s.is_finite()).map(|s| s*s).sum()),local_activity,control.activity_threshold_db)
				} else {0};
				let mut active=enabled && !control.muted && !control.deafened && (!stage || control.stage_speaker) && latest.is_some();
				let desired_flags = if control.priority_speaking { 5u8 } else { 1u8 };
				if active && (!speaking || speaking_flags != desired_flags) {ws_tx.push_json(json!({"op":5,"d":{"speaking":desired_flags,"delay":0,"ssrc":ssrc}}))?;speaking=true;speaking_flags=desired_flags;}
				let current=*controls.borrow();
				if current.capture_generation!=control.capture_generation || current.muted || current.deafened || (stage && !current.stage_speaker) {
					active=false;latest=None;local_activity=0;
					let _=capture_pacer.next(&capture,false,false,current.capture_generation);
				}
				if stage && !current.stage_speaker && speaking {ws_tx.push_json(json!({"op":5,"d":{"speaking":0,"delay":0,"ssrc":ssrc}}))?;speaking=false;speaking_flags=0;silence=0;}
				if !active && speaking && silence==0 {silence=5;}
				if enabled && (active || silence>0) && (!stage || current.stage_speaker) {
					let start = metrics.start();
					let data=if active {
						let frame=latest.unwrap();
						for (sample,out) in frame.iter().zip(mono.iter_mut()) {*out=if sample.is_finite(){sample.clamp(-1.0,1.0)}else{0.0};}
						let length=encoder.encode_float(&mono,&mut encoded).map_err(|_|"Opus encoding failed")?;
						if stage {encoded[..length].to_vec()}else{dave.session.encrypt_opus(&encoded[..length]).map_err(|_|"DAVE audio encryption failed")?.into_owned()}
					} else {silence-=1;davey::OPUS_SILENCE_PACKET.to_vec()};
					let mut header=[0;12];header[0]=0x80;header[1]=120;header[2..4].copy_from_slice(&sequence.to_be_bytes());header[4..8].copy_from_slice(&timestamp.to_be_bytes());header[8..12].copy_from_slice(&ssrc.to_be_bytes());
					let wire=encryption.as_mut().ok_or("Missing voice transport key")?.seal(&header,&data)?;
					metrics.finish(crate::diagnostics::Stage::Encode, start);
					if let Some(socket)=&udp {udp_failures.send(socket,&wire,"Voice UDP send failed")?;}
					sequence=sequence.wrapping_add(1);
					if !active && silence==0 {ws_tx.push_json(json!({"op":5,"d":{"speaking":0,"delay":0,"ssrc":ssrc}}))?;speaking=false;speaking_flags=0;}
					if active {silence=0;}
				}
				timestamp=timestamp.wrapping_add(960);
				let mut drops = 0;
				let mut frame = None;
				let mut aux_duck = 1.0f32;
				if enabled && !control.deafened {
					if stalled {mixer.clear();}
					let start = metrics.start();
					let local_speaking = local_activity > 0;
					let local_priority = local_speaking && control.priority_speaking;
					let (mixed,remote_audio,duck)=mixer.pop_with_attenuation(&control.user_volumes,local_speaking,local_priority,control.attenuation);
					frame = mixed;
					aux_duck = duck;
					metrics.finish(crate::diagnostics::Stage::Mix, start);
					if !heard && remote_audio {heard=true;emit(Status::RemoteAudio).map_err(|_|"Call interface closed")?;}
				} else {
					mixer.clear();
				}
				for retired in mixer.prune_retired() {
					stage_sources.retain(|id| *id != retired);
				}
				if !control.deafened {
					// Watched streams own their independent DAVE transports and continue playing
					// across parent-call rekeys; deafen still silences and drains them.
					let mut aux_frame = stream_audio
						.as_ref()
						.and_then(|aux| stream_playout.next(aux, &control.stream_volumes, true, stalled));
					if let Some(effects) = &effects {
						effects.mix(&mut aux_frame);
					}
					if let Some(mut aux_frame) = aux_frame {
						mixer.ramp_aux_duck(&mut aux_frame, aux_duck);
						match &mut frame {
							Some(mixed) => for (out, sample) in mixed.iter_mut().zip(aux_frame.iter()) {
								*out = (*out + sample).clamp(-1.0, 1.0);
							},
							None => frame = Some(aux_frame),
						}
					} else {
						mixer.step_aux_duck(aux_duck);
					}
					if let Some(frame) = frame {
						drops = u64::from(playback.try_send(frame).is_err());
					}
				} else {
					if let Some(aux) = &stream_audio {
						let _ = stream_playout.next(aux, &[crate::StreamAudioControl::default(); crate::MAX_WATCHED_STREAMS], false, false);
					}
					if let Some(effects) = &effects {
						effects.clear();
					}
				}
				metrics.poll(false, drops, stalled, 0);
				if now >= speakers_at {
					let mut users=[0;64];
					users[0]=if local_activity>0 {credentials.user.0} else {0};
					for (slot,user) in users[1..].iter_mut().zip(mixer.speaking()) {*slot=user;}
					if users != last_speakers {
						emit(Status::Speaking(Box::new(users))).map_err(|_|"Call interface closed")?;
						last_speakers=users;
					}
					speakers_at=now+Duration::from_millis(100);
				}
			},
			result=async {match &udp {Some(socket)=>socket.recv(&mut packet).await,None=>std::future::pending().await}}=>{
				let length=match result {Ok(length)=>length,Err(error) if transient_receive(&error)=>continue,Err(_)=>return Err("Voice UDP receive failed")};
				connection.received(length);
				if probing.is_none() && connection.udp_echo(&packet[..length], std::time::Instant::now()) { continue; }
				if length>MAX_PACKET {continue;}
				if probing.is_some() {
					// RTP, stale probes, and keepalives cannot select a route or extend the deadline.
					let Ok((address,port))=discovery(&packet[..length],ssrc) else {continue;};
					ws_tx.push_json(json!({"op":1,"d":{"protocol":"udp","data":{"address":address.to_string(),"port":port,"mode":MODE},"codecs":offered_codecs(camera.as_ref().map(|_|outgoing_codec),decoder.is_some())}}))?;
					probing=None;continue;
				}
				let Some(crypto)=&encryption else{continue;};
				if let Some(feedback)=crypto.feedback(&packet[..length],video.media_ssrc()) {
					let now=Instant::now();
					connection.loss(feedback.loss, now.into_std());
					if video.media_ssrc()!=0 && (stage || (dave.ready && dave.pending.is_none() && dave.session.is_ready())) && !resuming && controls.borrow().camera!=0 && now>=next_camera_keyframe
						&& (feedback.keyframe || !feedback.nacks.is_empty()) {
						video.request_keyframe();
						next_camera_keyframe=now+Duration::from_millis(500);
					}
					continue;
				}
				// Drop incoming camera video packets before AEAD decryption when globally disabled.
				if disable_incoming_video
					&& length >= 2
					&& (packet[0] >> 6) == 2
					&& matches!(packet[1] & 0x7f, 101 | 102 | 103 | 104 | 109 | 110)
				{
					continue;
				}
				let start = metrics.start();
				let Some(mut rtp)=crypto.open(&packet[..length]) else{metrics.video(Video::OpenFailed,1);continue;};
				if matches!(rtp.payload_type,102|104|110) {
					if disable_incoming_video || receivers.rtx_user(rtp.ssrc).is_some_and(|u| disabled_video.contains(&u)) {
						continue;
					}
					metrics.video(Video::Rtx,1);
					let Some((media,sequence))=receivers.restore_rtx(rtp.ssrc,&mut rtp.payload) else{continue;};
					rtp.ssrc=media;rtp.sequence=sequence;rtp.payload_type-=1;
				}
				if matches!(rtp.payload_type,101|103|109) {
					if disable_incoming_video || receivers.user(rtp.ssrc).is_some_and(|u| disabled_video.contains(&u)) {
						continue;
					}
					metrics.video(Video::Packets,1);
					let Some(decoder)=&decoder else{continue;};
					if !stage && !dave.ready {metrics.video(Video::NotReady,1);continue;}
					let codec=receive_codec(rtp.payload_type).expect("video payload");
					connection.received_video_codec=Some(codec);
					let Some((user,frame))=receivers.push_codec(rtp.ssrc,rtp.sequence,rtp.timestamp,rtp.marker,&rtp.payload,codec) else{continue;};
					if disable_incoming_video || disabled_video.contains(&user) {continue;}
					if !stage && !dave.contains(user) {metrics.video(Video::NotReady,1);continue;}
					let Ok(data)=(if stage {Ok(frame)}else{dave.session.decrypt(user,davey::MediaType::VIDEO,&frame)}) else{receivers.require_keyframe(user);metrics.video(Video::DecryptFailed,1);continue;};
					let Ok(data)=crate::video::prepare_received(data,codec) else{if let Some(error)=malformed_video(&mut receivers,decoder,user){emit(Status::RemoteVideoFailed{user,error}).map_err(|_|"Call interface closed")?;}metrics.video(Video::Rejected,1);continue;};
					let keyframe=crate::video::is_keyframe_for_codec(&data,codec);
					if keyframe {metrics.video(Video::Keyframes,1);metrics.video(Video::KeyframesWithoutParams,u64::from(!crate::video::has_parameter_sets_for_codec(&data,codec)));}
					if !receivers.accept(user,keyframe) {metrics.video(Video::Gated,1);continue;}
					match admit(decoder,Encoded{ssrc:rtp.ssrc,user,data,keyframe,codec,timestamp:rtp.timestamp})? {
						Admission::Queued => receivers.admitted(user),
						Admission::Congested => {receivers.queue_drop(user);receivers.require_keyframe(user);metrics.video(Video::QueueFull,1);},
						Admission::Malformed => {if let Some(error)=malformed_video(&mut receivers,decoder,user){emit(Status::RemoteVideoFailed{user,error}).map_err(|_|"Call interface closed")?;}metrics.video(Video::Rejected,1);},
						Admission::Unsupported(error) => {receivers.remove(user);remove_decoder(decoder,user);emit(Status::RemoteVideoFailed{user,error}).map_err(|_|"Call interface closed")?;metrics.video(Video::Rejected,1);},
					}
					continue;
				}
				if rtp.payload_type!=120 {continue;}
				let (source,seq,frame)=(rtp.ssrc,rtp.sequence,rtp.payload);
				let Some(user)=mixer.user(source) else{continue;};
				if (!stage && (!dave.ready || !dave.contains(user))) || (stage && !stage_sources.contains(&user)) || controls.borrow().deafened {continue;}
				mixer.received(source,seq,rtp.timestamp,length,std::time::Instant::now());
				let Ok(opus)=(if stage {Ok(frame)}else{dave.session.decrypt(user,davey::MediaType::AUDIO,&frame)}) else{continue;};
				mixer.push(source,seq,opus);
				metrics.finish(crate::diagnostics::Stage::Receive, start);
			},
			event=ws_rx.next()=>{
				// Signaling transitions can begin and end between audio ticks.
				// Bind the current worker before invalidating its pending pictures.
				video.set_generation(controls.borrow().camera);
				let event=match event {
					// A server crash preserves the voice session. Other close codes remain terminal.
					Some(Ok(message)) if !matches!(&message, Message::Close(Some(frame)) if u16::from(frame.code)==4015)=>message,
					_=>{reconnect=Some("Voice socket failed; rejoin the call");continue;}
				};
				if signal_window.elapsed()>Duration::from_secs(1){signal_window=Instant::now();signal_count=0;}
				signal_count+=1;if signal_count>256{return Err("Voice signaling exceeded the bounded processing rate");}
				match event {
					Message::Text(text)=>{
						let mut event:Value=serde_json::from_str(&text).map_err(|_|"Invalid voice JSON")?;
						if let Some(seq)=event["seq"].as_i64(){seq_ack=seq;}
						let op=number(&event,"op")?;let data=&mut event["d"];
						if stage && (21..=31).contains(&op) {return Err("Unexpected DAVE signaling in a Stage transport");}
						metrics.signal(Signal::Text,1);
						metrics.signal(signal_of(op),1);
						match op {
							8=>{
								let interval=data["heartbeat_interval"].as_f64().filter(|v|v.is_finite() && *v>=100.0 && *v<=120_000.0).ok_or("Invalid voice heartbeat interval")? as u64;
								if !(100..=120000).contains(&interval) || heartbeat_ms.is_some(){return Err("Invalid voice heartbeat negotiation");}
								heartbeat_ms=Some(interval.min(5000));heartbeat_at=Instant::now();
							},
							6=>if acknowledges(awaiting_ack,missed_acks,data["t"].as_u64()) {
								connection.websocket_ack(data["t"].as_u64(), std::time::Instant::now());
								awaiting_ack=None;missed_acks=0;
								// A healthy resumed socket renews the consecutive resume budget.
								if !resuming {resume_attempts=0;}
							},
							2=>{
								if udp.is_some(){return Err("Unexpected voice transport replacement; rejoin the call");}
								ssrc=u32::try_from(number(data,"ssrc")?).map_err(|_|"Invalid voice SSRC")?;
								video.configure(data,ssrc);
								// Video-capable clients announce their audio SSRC even with the camera off.
								if camera.is_some() {ws_tx.push_json(video.announcement(ssrc,false))?;}
								let address:IpAddr=data["ip"].as_str().ok_or("Missing voice server address")?.parse().map_err(|_|"Invalid voice server address")?;
								if !public_ip(address) && !(cfg!(test) && local_test && address.is_loopback()){return Err("Voice server advertised a nonpublic address");}
								let port=u16::try_from(number(data,"port")?).ok().filter(|p|*p>0).ok_or("Invalid voice server port")?;
								if !data["modes"].as_array().is_some_and(|m|m.iter().any(|m|m.as_str()==Some(MODE))){return Err("Required voice transport encryption is unavailable");}
								let socket=UdpSocket::bind(if address.is_ipv4(){"0.0.0.0:0"}else{"[::]:0"}).await.map_err(|_|"Could not bind voice UDP socket")?;
								socket.connect(SocketAddr::new(address,port)).await.map_err(|_|"Could not connect voice UDP socket")?;
								udp=Some(socket);probing=Some(DiscoveryWindow::new(Instant::now()));
								emit(Status::Discovering).map_err(|_|"Call interface closed")?;
							},
							4=>{
								if encryption.is_some() || udp.is_none() || probing.is_some() {return Err("Unexpected voice session description");}
								if !accepted_media_mode(credentials.mode,data) {return Err("The channel did not negotiate its required encrypted media mode");}
								let values=data["secret_key"].take();let values=values.as_array().ok_or("Missing voice transport key")?;
								if values.len()!=32{return Err("Invalid voice transport key");}
								let mut key=Zeroizing::new([0;32]);for (out,v) in key.iter_mut().zip(values){*out=v.as_u64().and_then(|v|u8::try_from(v).ok()).ok_or("Invalid voice transport key")?;}
								encryption=Some(Encryption::new(&key));secured_at=Some(Instant::now());
								// Register the audio SSRC without opening a microphone or sending media.
								ws_tx.push_json(json!({"op":5,"d":{"speaking":0,"delay":0,"ssrc":ssrc}}))?;
								video.negotiated=video_negotiated(data,outgoing_codec);
								if camera.is_some(){emit(Status::CameraAvailable(video.available())).map_err(|_|"Call interface closed")?;}
								if !stage {ws_tx.push(Message::Binary(dave.key_package()?.into()))?;}
								last_call_sink_wants = None;
								sink_wants_dirty = !stage && decoder.is_some();
								next_call_sink_wants = Instant::now();
								emit(Status::TransportReady).map_err(|_|"Call interface closed")?;
								emit(Status::Securing).map_err(|_|"Call interface closed")?;
							},
							5=>{
								let user=id(data,"user_id")?;
								if user!=credentials.user.0 && (stage || dave.contains(user)) {
									let speaking_bits = data["speaking"].as_u64().unwrap_or(0);
									if stage {
										let speaking=number(data,"speaking")?;if speaking>7{return Err("Invalid Stage speaking flags");}
										if speaking==0 {
											mixer.retire(user);
											for retired in mixer.prune_retired() {
												stage_sources.retain(|id| *id != retired);
											}
											if mixer.ssrc(user).is_none() {
												stage_sources.retain(|id| *id != user);
											}
											continue;
										}
										admit_stage_source(&mut stage_sources,user)?;
									}
									let value=u32::try_from(number(data,"ssrc")?).map_err(|_|"Invalid voice SSRC")?;
									if value != 0 {
										mixer.announce(user,value)?;
									}
									mixer.set_priority(user, (speaking_bits & 4) != 0);
								}
							},
							11=>{
								let ids=data["user_ids"].as_array().ok_or("Missing voice participants")?;
								if stage {if ids.len()>client_core::voice::MAX_ROSTER || ids.iter().any(|v|v.as_str().and_then(|s|s.parse::<u64>().ok()).is_none_or(|id|id==0)){return Err("Stage participant announcement exceeded safe bounds");}continue;}
								if ids.len()>crate::crypto::MAX_PARTICIPANTS {return Err("Voice channel exceeds the 64 participant limit");}
								let ids=ids.iter().map(|v|v.as_str().and_then(|v|v.parse::<u64>().ok()).filter(|v|*v!=0).ok_or("Malformed voice participant")).collect::<Result<Vec<_>,_>>()?;
								let was_ready=dave.ready;
								if dave.connect(&ids)? {
									if was_ready {
										dave.ready=true;
										if dave.transitioning() || dave.awaiting_group_sync() {
											deadline.get_or_insert(Instant::now()+Duration::from_secs(30));
										}
									} else {
										video.clear();
										deadline.get_or_insert(Instant::now()+Duration::from_secs(90));
										capture_reset=true;
										mixer.clear();
									}
								}
							},
							13=>{
								let user=id(data,"user_id")?;mixer.remove(user);receivers.remove(user);if let Some(decoder)=decoder.as_ref(){remove_decoder(decoder,user);}
								// Own removal: only the Gateway can say whether it was deliberate.
								if user==credentials.user.0 {return Err(CONNECTION_CLOSED);}
								if !stage && decoder.is_some() {sink_wants_dirty = true;}
								if stage {stage_sources.retain(|id|*id!=user);continue;}
								let was_group_member=dave.is_group_member(user);
								let was_ready=dave.ready;
								if dave.disconnect(user)? {
									if dave.alone() {
										video.clear();
										capture_reset=true;
										mixer.clear();
										if dave.enter_sole_member_waiting()? {
											deadline=None;
											waiting_announced=true;
											ready_announced=false;
											emit(Status::WaitingForPeer).map_err(|_|"Call interface closed")?;
										}
									} else if was_group_member {
										dave.ready=false;
										video.clear();
										deadline=Some(Instant::now()+Duration::from_secs(30));
										capture_reset=true;
										mixer.clear();
									} else if was_ready {
										dave.ready=true;
										if dave.transitioning() || dave.awaiting_group_sync() {
											deadline.get_or_insert(Instant::now()+Duration::from_secs(30));
										} else {
											deadline=None;
										}
									}
								}
							},
							21=>{
								video.clear();
								if number(data,"protocol_version")?!=1 {return Err("Discord requested a voice encryption downgrade; call stopped");}
								capture_reset=true;
								let id = transition(data)?;
								dave.prepare_protocol(id);
								if id == 0 {
									if dave.session.is_ready(){
										dave.execute(0)?;
										if (dave.ready || dave.waiting) && !dave.transitioning() && !dave.awaiting_group_sync() {
											deadline=None;
										} else {
											deadline.get_or_insert(Instant::now()+Duration::from_secs(30));
										}
									} else if dave.alone() && dave.enter_sole_member_waiting()? {
										deadline=None;
										waiting_announced=true;
										ready_announced=false;
										emit(Status::WaitingForPeer).map_err(|_|"Call interface closed")?;
									} else {
										dave.pending_protocol=None;dave.ready=false;
										deadline.get_or_insert(Instant::now()+Duration::from_secs(30));
									}
								} else {
									deadline.get_or_insert(Instant::now()+Duration::from_secs(30));
									ws_tx.push_json(json!({"op":23,"d":{"transition_id":id}}))?;
								}
							},
							22=>{
								video.clear();
								dave.execute(transition(data)?)?;
								if (dave.ready || dave.waiting) && !dave.transitioning() && !dave.awaiting_group_sync() {
									deadline=None;
								} else {
									deadline.get_or_insert(Instant::now()+Duration::from_secs(30));
								}
							},
							24=>{
								video.clear();
								if number(data,"protocol_version")?!=1 {return Err("Unsupported DAVE protocol version; call stopped");}
								if number(data,"epoch")?==1 {capture_reset=true;dave.reinitialize()?;deadline=Some(Instant::now()+Duration::from_secs(30));ws_tx.push(Message::Binary(dave.key_package()?.into()))?;}
							},
							9=>{
								if !resuming{return Err("Unexpected voice resumption");}
								video.clear();
								if camera.is_some(){ws_tx.push_json(video.announcement(ssrc,false))?;}
								ws_tx.push_json(json!({"op":5,"d":{"speaking":0,"delay":0,"ssrc":ssrc}}))?;
								speaking=false;silence=0;
								resuming=false;
								last_call_sink_wants = None;
								sink_wants_dirty = !stage && decoder.is_some();
								next_call_sink_wants = Instant::now();
							},
							12=>{
								let user=id(data,"user_id")?;
								if user!=credentials.user.0 && (stage || dave.contains(user)) {
									// Audience source metadata does not allocate audio decoders. Stage
									// audio is admitted only by an active speaking announcement above.
									if !stage && let Some(value)=data["audio_ssrc"].as_u64().and_then(|v|u32::try_from(v).ok()).filter(|v|*v!=0) {mixer.announce(user,value)?;}
									if let Some(decoder) = decoder.as_ref() {
										announce_video(&mut receivers,decoder,user,data)?;
										if disable_incoming_video || disabled_video.contains(&user) {
											receivers.clear_keyframe_request(user);
											remove_decoder(decoder, user);
										}
										if !stage {sink_wants_dirty = true;}
									}
								}
							},
							14..=20=>{},
							_=>return Err("Unsupported voice signaling opcode; call stopped"),
						}
					},
					Message::Binary(bytes)=>{
						if stage {return Err("Unexpected binary DAVE signaling in a Stage transport");}
						if bytes.len()<3 {return Err("Truncated DAVE signaling");}
						seq_ack=i64::from(u16::from_be_bytes([bytes[0],bytes[1]]));
						let opcode=bytes[2];let data=&bytes[3..];

						match opcode {
							25=>dave.session.set_external_sender(data).map_err(|_|"DAVE external sender validation failed")?,
							27=>{
								if let Some(response)=dave.proposals(data)? {ws_tx.push(Message::Binary(response.into()))?;}
							},
							29|30=>{
								video.clear();
								ready_announced=false;waiting_announced=false;
								match dave.group_changed(opcode,data){
									Ok(id)=>{if id!=0 {ws_tx.push_json(json!({"op":23,"d":{"transition_id":id}}))?;}},
									Err(_)=>{
										if data.len()<2 {return Err("Truncated DAVE transition");}
										let id=u16::from_be_bytes([data[0],data[1]]);
										ws_tx.push_json(json!({"op":31,"d":{"transition_id":id}}))?;
										dave.reset()?;ws_tx.push(Message::Binary(dave.key_package()?.into()))?;
									}
								}
								// A live call only re-announces Ready with the new privacy code.
								if dave.ready {
									if dave.transitioning() || dave.awaiting_group_sync() {
										deadline.get_or_insert(Instant::now()+Duration::from_secs(30));
									} else {
										deadline=None;
									}
								} else if dave.waiting && !dave.transitioning() {
									capture_reset=true;mixer.clear();
									deadline=None;
									waiting_announced=true;
									emit(Status::WaitingForPeer).map_err(|_|"Call interface closed")?;
								} else {
									capture_reset=true;mixer.clear();
									deadline=Some(Instant::now()+Duration::from_secs(30));
									emit(Status::Securing).map_err(|_|"Call interface closed")?;
								}
							},
							_=>return Err("Unsupported DAVE opcode; call stopped"),
						}
					},
					Message::Ping(data)=>ws_tx.push(Message::Pong(data))?,
					// Rate limited or call terminated: Discord says not to reconnect. Any other
					// close, 4014 included, ends the call only if the Gateway removed this account.
					Message::Close(Some(frame)) if matches!(u16::from(frame.code),4021|4022)=>return Err(DISCONNECTED_BY_DISCORD),
					Message::Close(_)=>return Err(CONNECTION_CLOSED),
					Message::Pong(_)=>{},
					_=>return Err("Unsupported voice websocket frame"),
				}
			}
		}
	}
}

struct StreamReady(Arc<AtomicBool>);
impl StreamReady {
	fn new(ready: Arc<AtomicBool>) -> Self {
		ready.store(false, Ordering::Release);
		Self(ready)
	}
	fn set(&self, value: bool) {
		self.0.store(value, Ordering::Release);
	}
}
impl Drop for StreamReady {
	fn drop(&mut self) {
		self.set(false);
	}
}
const STREAM_AUDIO_FRAME: usize = 1920;
// 100 ms stereo PCM, reserved once (38,400 bytes); trim before extending.
const STREAM_AUDIO_PENDING: usize = STREAM_AUDIO_FRAME * 5;

struct StreamAudio {
	encoder: Encoder,
	pending: Vec<f32>,
	speaking: bool,
	last_tick: Instant,
}
impl StreamAudio {
	fn new() -> Result<Self, &'static str> {
		let mut encoder = Encoder::new(48_000, Channels::Stereo, Application::Audio)
			.map_err(|_| "Stream audio encoder initialization failed; sharing video only")?;
		encoder
			.set_bitrate(Bitrate::Bits(128_000))
			.map_err(|_| "Stream audio bitrate configuration failed; sharing video only")?;
		Ok(Self {
			encoder,
			pending: Vec::with_capacity(STREAM_AUDIO_PENDING),
			speaking: false,
			last_tick: Instant::now(),
		})
	}
	fn clear(&mut self) {
		self.pending.clear();
		self.speaking = false;
	}
	fn next(
		&mut self,
		source: &mut tokio::sync::mpsc::Receiver<crate::screen::AudioChunk>,
		epoch: u64,
		secure: bool,
		now: Instant,
	) -> Option<[f32; STREAM_AUDIO_FRAME]> {
		let enabled = secure && now.duration_since(self.last_tick) < Duration::from_millis(100);
		self.last_tick = now;
		if !enabled {
			self.clear();
		}
		// Snapshot the queue length: a busy capture producer cannot starve signaling.
		for _ in 0..source.len().min(source.max_capacity()) {
			let Ok(chunk) = source.try_recv() else { break };
			if chunk.epoch != epoch {
				continue;
			}
			let chunk = chunk.samples;
			if !enabled
				|| chunk.is_empty()
				|| chunk.len() > crate::screen::MAX_AUDIO_SAMPLES
				|| !chunk.len().is_multiple_of(2)
				|| !chunk.iter().all(|sample| sample.is_finite())
			{
				continue;
			}
			let chunk = &chunk[chunk.len().saturating_sub(STREAM_AUDIO_PENDING)..];
			let excess = (self.pending.len() + chunk.len()).saturating_sub(STREAM_AUDIO_PENDING);
			self.pending.drain(..excess);
			self.pending
				.extend(chunk.iter().map(|sample| sample.clamp(-1.0, 1.0)));
		}
		if self.pending.len() < STREAM_AUDIO_FRAME {
			return None;
		}
		let frame = std::array::from_fn(|i| self.pending[i]);
		self.pending.drain(..STREAM_AUDIO_FRAME);
		Some(frame)
	}
}

fn soundshare_announcement(
	audio: &mut Option<StreamAudio>,
	ssrc: u32,
	active: bool,
) -> Option<Value> {
	if !active {
		return None;
	}
	let audio = audio.as_mut()?;
	audio.speaking = true;
	Some(json!({"op":5,"d":{"speaking":2,"delay":0,"ssrc":ssrc}}))
}

fn soundshare_unavailable(audio: &mut Option<StreamAudio>, ssrc: u32) -> Option<Value> {
	let audio = audio.as_mut()?;
	let was_speaking = audio.speaking;
	audio.clear();
	was_speaking.then(|| json!({"op":5,"d":{"speaking":0,"delay":0,"ssrc":ssrc}}))
}

/// Discord ended this device's place in the call on purpose (rate limited, or the call was
/// terminated); rejoining automatically is wrong.
pub const DISCONNECTED_BY_DISCORD: &str = "Discord disconnected this device from the call";
/// Why joined media dropped when the voice server closed it. Discord also closes it (4014)
/// when it replaces the server or ends the Gateway session, so only the Gateway can say the
/// account was removed.
pub const CONNECTION_CLOSED: &str = "Discord voice connection closed; rejoin the call";

/// Whether a heartbeat acknowledgement names the latest outstanding nonce or one of the
/// `missed` heartbeats sent before it; a late acknowledgement still proves liveness.
/// Others are stale duplicates of an already answered heartbeat and are ignored.
fn acknowledges(awaiting: Option<u64>, missed: u8, nonce: Option<u64>) -> bool {
	awaiting
		.zip(nonce)
		.is_some_and(|(latest, nonce)| latest.wrapping_sub(nonce) <= u64::from(missed))
}

/// Maps a voice signaling opcode to its diagnostics slot. Opcodes without a dedicated slot
/// are counted together; no signaling contents are recorded.
fn signal_of(op: u64) -> Signal {
	match op {
		2 => Signal::Ready,
		4 => Signal::Session,
		11 => Signal::Clients,
		12 => Signal::Sender,
		21 => Signal::PrepareTransition,
		22 => Signal::ExecuteTransition,
		24 => Signal::PrepareEpoch,
		_ => Signal::Other,
	}
}

/// Video stops that no loss explains still need a keyframe request, so recovery cannot depend
/// on the depacketizer noticing a gap. Ask again after this long without a decoded picture.
const VIDEO_STALL: Duration = Duration::from_secs(1);
/// Discord stops forwarding video when a viewer's sink wants lapse, so refresh them while
/// watching, and sooner while video is stalled.
const SINK_WANTS_INTERVAL: Duration = Duration::from_secs(5);
const SINK_WANTS_STALLED_INTERVAL: Duration = Duration::from_secs(1);

/// Folds remote video state into the diagnostics report once per tick.
struct VideoWatch {
	sources: Vec<PictureWatch>,
	pictures: u64,
	errors: u64,
	stale: u64,
}

struct PictureWatch {
	user: u64,
	lifetime: Option<Arc<SourceLifetime>>,
	pictures: u64,
	last_picture_at: Instant,
}

impl VideoWatch {
	fn new() -> Self {
		Self {
			sources: Vec::with_capacity(MAX_SOURCES),
			pictures: 0,
			errors: 0,
			stale: 0,
		}
	}

	/// Returns true while any announced sender is stalled. Progress from another sender
	/// cannot hide its stall; only that user's current lifetime resets its picture deadline.
	#[cfg(test)]
	fn tick(
		&mut self,
		metrics: &mut crate::diagnostics::Metrics,
		receivers: &mut Receivers,
		decoder: Option<&DecoderQueue>,
		now: Instant,
	) -> bool {
		self.tick_filtered(metrics, receivers, decoder, now, |_| false)
	}

	fn tick_filtered(
		&mut self,
		metrics: &mut crate::diagnostics::Metrics,
		receivers: &mut Receivers,
		decoder: Option<&DecoderQueue>,
		now: Instant,
		mut is_disabled: impl FnMut(u64) -> bool,
	) -> bool {
		let stats = receivers.take_stats();
		metrics.video(Video::UnknownSsrc, stats.unknown_ssrc);
		metrics.video(Video::Incomplete, stats.incomplete);
		metrics.video(Video::Complete, stats.complete);
		metrics.video(Video::AwaitingTicks, u64::from(receivers.awaiting()));
		let Some(decoder) = decoder else { return false };
		metrics.decoder_counts(
			decoder.counters.hardware.load(Ordering::Relaxed),
			decoder.counters.software.load(Ordering::Relaxed),
		);
		metrics.video_max(
			Video::DecodeQueueMs,
			decoder.counters.queue_ms.swap(0, Ordering::Relaxed),
		);
		let stale = decoder.counters.stale.load(Ordering::Relaxed);
		metrics.video(Video::StaleFrames, stale.wrapping_sub(self.stale));
		self.stale = stale;
		let pictures = decoder
			.counters
			.pictures
			.load(std::sync::atomic::Ordering::Relaxed);
		if pictures != self.pictures {
			metrics.video(Video::Pictures, pictures.wrapping_sub(self.pictures));
			self.pictures = pictures;
		}
		let errors = decoder
			.counters
			.errors
			.load(std::sync::atomic::Ordering::Relaxed);
		metrics.video(Video::DecoderErrors, errors.wrapping_sub(self.errors));
		self.errors = errors;
		if !receivers.has_sources() {
			self.sources.clear();
			return false;
		}
		self.sources.retain(|source| {
			!is_disabled(source.user) && receivers.users().any(|user| user == source.user)
		});
		for user in receivers.users() {
			if is_disabled(user) {
				continue;
			}
			let lifetime = decoder.source_lifetime(user);
			let pictures = lifetime
				.as_ref()
				.map_or(0, |lifetime| lifetime.pictures.load(Ordering::Relaxed));
			if let Some(source) = self.sources.iter_mut().find(|source| source.user == user) {
				let unchanged = match (&source.lifetime, &lifetime) {
					(Some(previous), Some(current)) => Arc::ptr_eq(previous, current),
					(None, None) => true,
					_ => false,
				};
				if !unchanged || pictures != source.pictures {
					source.last_picture_at = now;
				}
				source.lifetime = lifetime;
				source.pictures = pictures;
			} else if self.sources.len() < MAX_SOURCES {
				self.sources.push(PictureWatch {
					user,
					lifetime,
					pictures,
					last_picture_at: now,
				});
			}
		}
		// A clean stop leaves nothing marked lost, so only elapsed time can reveal it.
		let mut stalled = false;
		for source in &self.sources {
			if is_disabled(source.user) {
				continue;
			}
			let gap = now.saturating_duration_since(source.last_picture_at);
			if source.pictures > 0 {
				metrics.video_max(
					Video::PictureGapMs,
					gap.as_millis().min(u128::from(u64::MAX)) as u64,
				);
			}
			if gap >= VIDEO_STALL {
				receivers.require_keyframe(source.user);
				stalled = true;
			}
		}
		if stalled {
			metrics.video(Video::StallTicks, 1);
		}
		stalled
	}
}

fn invalidate_stream(video: &mut Option<crate::screen::Video>, audio: &mut Option<StreamAudio>) {
	if let Some(audio) = audio {
		audio.clear();
	}
	if let Some(video) = video {
		video.ready.store(false, Ordering::Release);
		let _ = video
			.audio_epoch
			.fetch_update(Ordering::AcqRel, Ordering::Acquire, |epoch| {
				epoch.checked_add(1)
			});
		video.keyframe.store(true, Ordering::Release);
		for _ in 0..video.frames.len() {
			let _ = video.frames.try_recv();
		}
		if let Some(source) = &mut video.audio {
			for _ in 0..source.len() {
				let _ = source.try_recv();
			}
		}
	}
}

fn screen_frame_current(video: &crate::screen::Video, frame: &crate::screen::EncodedFrame) -> bool {
	let reset = video.audio_epoch.load(Ordering::Acquire);
	reset != u64::MAX
		&& frame.reset_generation == reset
		&& video
			.output()
			.is_some_and(|output| frame.geometry_generation == output.generation)
}

fn screen_announcement(
	output: crate::screen::Output,
	audio_ssrc: u32,
	video_ssrc: u32,
	rtx_ssrc: u32,
) -> serde_json::Value {
	let settings = output.settings;
	json!({"op":12,"d":{"audio_ssrc":audio_ssrc,"video_ssrc":video_ssrc,"rtx_ssrc":rtx_ssrc,
		"streams":[{"type":"video","rid":"100","ssrc":video_ssrc,"active":true,"quality":100,
		"rtx_ssrc":rtx_ssrc,"max_bitrate":output.rates.maximum,"max_framerate":settings.fps,
		"max_resolution":{"type":"fixed","width":settings.width,"height":settings.height}}]}})
}

/// Observe video independently of the native worker and of audio/keepalive traffic.
/// A static source with no accepted input is idle, not a stalled encoder.
const STREAM_VIDEO_TIMEOUT: Duration = Duration::from_secs(15);
#[derive(Default)]
struct StreamSendWatch {
	keyframe_since: Option<Instant>,
	packets_since: Option<Instant>,
}
impl StreamSendWatch {
	fn announced(&mut self, now: Instant) {
		// Geometry/security can be replaced and re-enabled within one transport
		// tick. Give that new configuration its own clock even without a disabled
		// observation; ordinary keyframe retries must retain their original deadline.
		*self = Self {
			keyframe_since: Some(now),
			packets_since: None,
		};
	}

	fn check(
		&mut self,
		enabled: bool,
		awaiting_keyframe: bool,
		progress: Option<crate::screen::ProgressSnapshot>,
		packets_pending: bool,
		now: Instant,
	) -> Result<(), &'static str> {
		if !enabled {
			*self = Self::default();
			return Ok(());
		}
		if awaiting_keyframe {
			if now.duration_since(*self.keyframe_since.get_or_insert(now)) >= STREAM_VIDEO_TIMEOUT {
				return Err("Screen video did not produce and send a keyframe within 15 seconds");
			}
		} else {
			self.keyframe_since = None;
		}
		if packets_pending {
			if now.duration_since(*self.packets_since.get_or_insert(now)) >= STREAM_VIDEO_TIMEOUT {
				return Err("Screen video transmission stopped making progress for 15 seconds");
			}
		} else {
			self.packets_since = None;
		}
		if let Some(progress) = progress {
			let blocked = progress.operation.map(|(_, started)| started);
			let pending = progress.pending_since.map(|started| {
				progress
					.last_output
					.map_or(started, |output| output.max(started))
			});
			if blocked.into_iter().chain(pending).any(|started| {
				now.saturating_duration_since(Instant::from_std(started)) >= STREAM_VIDEO_TIMEOUT
			}) {
				return Err("Screen video encoding stopped making progress for 15 seconds");
			}
		}
		Ok(())
	}

	fn complete_picture(
		&mut self,
		had_picture: bool,
		packets_pending: bool,
		sent: Datagram,
	) -> bool {
		let complete = had_picture && !packets_pending && sent == Datagram::Sent;
		if complete {
			self.packets_since = None;
		}
		complete
	}
}

/// Once any fragment is lost locally, later predicted frames cannot repair that
/// access unit. Retire it and its repair history before requesting a fresh epoch.
fn send_stream_batch(
	outgoing: &mut crate::video::Pacer,
	history: &mut crate::video::History,
	now: Instant,
	bitrate: u32,
	remember: bool,
	mut send: impl FnMut(&crate::video::Packet) -> Result<Datagram, &'static str>,
) -> Result<Datagram, &'static str> {
	let mut result = Datagram::Sent;
	for packet in outgoing.next_batch(now, bitrate) {
		if send(&packet)? == Datagram::Dropped {
			result = Datagram::Dropped;
			break;
		}
		if remember {
			history.remember(packet, now);
		}
	}
	if result == Datagram::Dropped {
		outgoing.clear();
		history.clear();
	}
	Ok(result)
}

fn request_stream_recovery(video: &mut Option<crate::screen::Video>) {
	if let Some(video) = video {
		for _ in 0..video.frames.len() {
			let _ = video.frames.try_recv();
		}
		video.keyframe.store(true, Ordering::Release);
	}
}

/// Send one unofficial Discord Go Live stream on its own voice gateway.
/// Outgoing H265/AV1 require compatible FFmpeg hardware. Incoming video
/// supports H264/H265/AV1. Synthetic fixtures cover DAVE/RTP framing; current-head
/// native Discord interoperability still needs owner-controlled verification.
///
/// `credentials.guild` is the stream RTC server ID and `credentials.channel` is
/// its RTC channel ID. Discord has not documented the stream MLS group mapping;
/// the `rtc_server_id - 1` mapping is public implementation evidence only.
pub async fn run_stream(
	credentials: VoiceConnection,
	identity: Arc<Identity>,
	video: crate::screen::Video,
	emit: impl Fn(Status) -> Result<(), ()> + Send + 'static,
) -> Result<(), &'static str> {
	let url = endpoint(&credentials.endpoint)?;
	crate::timer::isolated("serein-stream", move || {
		run_stream_inner(
			credentials,
			identity,
			None,
			Some(video),
			None,
			None,
			None,
			true,
			None,
			emit,
			url,
			false,
		)
	})
	.await
}
/// Watch another participant's Go Live stream on its own voice gateway; decoded frames
/// reach `sink` from a dedicated thread. Same unofficial identifiers as `run_stream`.
pub async fn watch_stream(
	credentials: VoiceConnection,
	identity: Arc<Identity>,
	sink: VideoSink,
	audio: Option<crate::StreamAudioSink>,
	emit: impl Fn(Status) -> Result<(), ()> + Send + 'static,
) -> Result<(), &'static str> {
	watch_stream_on_adapter(credentials, identity, sink, audio, None, emit).await
}

pub async fn watch_stream_on_adapter(
	credentials: VoiceConnection,
	identity: Arc<Identity>,
	sink: VideoSink,
	audio: Option<crate::StreamAudioSink>,
	adapter: Option<model::VideoAdapter>,
	emit: impl Fn(Status) -> Result<(), ()> + Send + 'static,
) -> Result<(), &'static str> {
	watch_stream_with_hardware(credentials, identity, sink, audio, adapter, true, emit).await
}

pub async fn watch_stream_with_hardware(
	credentials: VoiceConnection,
	identity: Arc<Identity>,
	sink: VideoSink,
	audio: Option<crate::StreamAudioSink>,
	adapter: Option<model::VideoAdapter>,
	prefer_hardware: bool,
	emit: impl Fn(Status) -> Result<(), ()> + Send + 'static,
) -> Result<(), &'static str> {
	watch_stream_controlled(
		credentials,
		identity,
		None,
		sink,
		audio,
		adapter,
		prefer_hardware,
		None,
		emit,
	)
	.await
}

#[allow(clippy::too_many_arguments)]
pub async fn watch_stream_controlled(
	credentials: VoiceConnection,
	identity: Arc<Identity>,
	streamer: Option<model::Id>,
	sink: VideoSink,
	audio: Option<crate::StreamAudioSink>,
	adapter: Option<model::VideoAdapter>,
	prefer_hardware: bool,
	paused: Option<Arc<AtomicBool>>,
	emit: impl Fn(Status) -> Result<(), ()> + Send + 'static,
) -> Result<(), &'static str> {
	let url = endpoint(&credentials.endpoint)?;
	crate::timer::isolated("serein-watch", move || {
		run_stream_inner(
			credentials,
			identity,
			streamer,
			None,
			Some(sink),
			audio,
			adapter,
			prefer_hardware,
			paused,
			emit,
			url,
			false,
		)
	})
	.await
}
#[allow(clippy::too_many_arguments)] // Media inputs plus the loopback-only test endpoint.
async fn run_stream_inner(
	credentials: VoiceConnection,
	identity: Arc<Identity>,
	streamer: Option<model::Id>,
	mut video: Option<crate::screen::Video>,
	sink: Option<VideoSink>,
	audio: Option<crate::StreamAudioSink>,
	adapter: Option<model::VideoAdapter>,
	prefer_hardware: bool,
	paused: Option<Arc<AtomicBool>>,
	emit: impl Fn(Status) -> Result<(), ()>,
	url: String,
	local_test: bool,
) -> Result<(), &'static str> {
	const STREAM_RECEIVE_QUEUE_BYTES: usize = 16 * 1024 * 1024;
	let video_settings = video
		.as_ref()
		.map_or_else(VideoSettings::default, |video| video.video_settings);
	let outgoing_codec = video_settings.codec;
	let mut connection = Connection::new(
		&url,
		if video.is_some() {
			ConnectionKind::ScreenSend
		} else {
			ConnectionKind::ScreenReceive
		},
		std::time::Instant::now(),
	);
	if video.is_none() {
		connection.streamer = streamer;
	}
	let timing = Arc::new(crate::stream_sync::StreamSync::default());
	let sink = sink.map(|sink| {
		let timing = timing.clone();
		Arc::new(move |mut frame: crate::RemoteFrame<'_>| {
			if let Some(timestamp) = frame.picture.timestamp() {
				let (generation, plan) = timing.plan_presentation(frame.user, timestamp);
				match plan {
					crate::stream_sync::Presentation::Drop => return,
					crate::stream_sync::Presentation::Now => {
						frame.present_at = None;
						frame.sync_generation = generation;
					}
					crate::stream_sync::Presentation::At(deadline) => {
						frame.present_at = Some(deadline);
						frame.sync_generation = generation;
					}
				}
			}
			sink(frame);
		}) as VideoSink
	});

	let (decoder, lost) = match sink
		.map(|sink| {
			spawn_decoder_with_budget(sink, adapter, prefer_hardware, STREAM_RECEIVE_QUEUE_BYTES)
		})
		.transpose()?
	{
		Some((decoder, lost)) => (Some(decoder), Some(lost)),
		None => (None, None),
	};
	let _timing_scope = StreamTiming(timing.clone());
	let mut receivers = Receivers::default();
	let mut metrics = crate::diagnostics::Metrics::new(if video.is_some() {
		crate::diagnostics::Scope::StreamSend
	} else {
		crate::diagnostics::Scope::StreamReceive
	});
	let mut next_keyframe = Instant::now();
	let mut mixer = crate::mixer::Mixer::default();
	let mut next_pli = Instant::now();
	let mut next_sink_wants = Instant::now();
	let mut watch = VideoWatch::new();
	let mut receive_tick = Instant::now();
	// Captured source audio: 20 ms stereo Opus frames on the stream's own audio SSRC.
	let mut share_audio = if let Some(video) = video.as_mut().filter(|video| video.audio.is_some())
	{
		match StreamAudio::new() {
			Ok(audio) => Some(audio),
			Err(reason) => {
				if let Ok(mut status) = video.audio_status.lock() {
					*status = crate::screen::AudioStatus::Unavailable(reason);
				}
				video.audio = None;
				None
			}
		}
	} else {
		None
	};
	// Audio has its own RTP sequence space; the video SSRC keeps `sequence`.
	let mut audio_encoded = [0u8; 1275];
	getrandom::fill(&mut audio_encoded[..2]).map_err(|_| "Stream random initialization failed")?;
	let mut audio_sequence = u16::from_be_bytes([audio_encoded[0], audio_encoded[1]]);
	let mut audio_timestamp = 0u32;
	let stream_server = credentials
		.guild
		.ok_or("Stream is missing its RTC server")?
		.0;
	let group = stream_server
		.checked_sub(1)
		.filter(|id| *id != 0)
		.ok_or("Unsupported Discord stream media-session identifier")?;
	let _ready = video
		.as_ref()
		.map(|video| StreamReady::new(video.ready.clone()));
	emit(Status::Connecting).map_err(|_| "Stream interface closed")?;
	let config = WebSocketConfig::default()
		.max_message_size(Some(MAX_SIGNAL))
		.max_frame_size(Some(MAX_SIGNAL))
		.write_buffer_size(0)
		.max_write_buffer_size(MAX_SIGNAL * 2);
	let (mut ws, _) = timeout(
		Duration::from_secs(15),
		tokio_tungstenite::connect_async_with_config(&url, Some(config), false),
	)
	.await
	.map_err(|_| "Stream connection timed out")?
	.map_err(|_| "Stream TLS connection failed")?;
	json_send(
		&mut ws,
		json!({"op":0,"d":{
			"server_id":stream_server.to_string(),"user_id":credentials.user.to_string(),
			"session_id":credentials.session.expose(),"token":credentials.token.expose(),
			"video":true,"streams":if video.is_some(){vec![json!({"type":"video","rid":"100","quality":100})]}else{vec![]},
			"max_dave_protocol_version":1
		}}),
	)
	.await?;
	let (ws_sink, mut ws_rx) = ws.split();
	let mut ws_tx = WsWriter::new(ws_sink);
	let mut dave = Dave::with_identity(
		credentials.user.0,
		credentials.peer.map(|id| id.0),
		group,
		identity,
	)?;
	let mut encryption: Option<Encryption> = None;
	let mut secured_at: Option<Instant> = None;
	let mut udp: Option<UdpSocket> = None;
	let mut next_udp_ping = Instant::now();
	let mut udp_ping_sequence = 0;
	let mut udp_failures = UdpFailures::default();
	let mut probing: Option<DiscoveryWindow> = None;
	let mut audio_ssrc = 0u32;
	let mut video_ssrc = 0u32;
	let mut rtx_ssrc = 0u32;
	let mut random = [0; 4];
	getrandom::fill(&mut random).map_err(|_| "Stream random initialization failed")?;
	let mut sequence = u16::from_be_bytes([random[0], random[1]]);
	let mut rtx_sequence = u16::from_be_bytes([random[2], random[3]]);
	let mut history = crate::video::History::default();
	let mut rate = crate::video::Rate::new(
		video
			.as_ref()
			.and_then(|video| video.output())
			.map_or(model::voice_settings::VideoBitrate::MINIMUM, |output| {
				output.rates.maximum
			}),
		Instant::now(),
	);
	let mut heartbeat_ms = None;
	let mut heartbeat_at = Instant::now();
	let mut heartbeat_nonce = 0u64;
	let mut missed_acks = 0u8;
	let mut awaiting_ack = None;
	let mut seq_ack = -1i64;
	let mut reconnect: Option<&'static str> = None;
	let mut resuming = false;
	let mut resume_attempts = 0u8;
	let mut deadline = Some(Instant::now() + Duration::from_secs(90));
	let mut announced = false;
	let mut announced_output = None;
	let mut waiting_announced = false;
	let mut awaiting_keyframe = true;
	let mut outgoing = crate::video::Pacer::new();
	let mut outgoing_keyframe = false;
	let mut outgoing_generation = None;
	let mut outgoing_epoch: Option<u64> = None;
	let mut minimum_encoder_epoch: Option<u64> = None;
	let mut encoder_was_secure = false;
	let mut send_watch = StreamSendWatch::default();
	let report_progress =
		std::env::var_os("SEREIN_VOICE_DIAGNOSTICS").is_some_and(|value| value == "1");
	let mut progress_reports = (0u8, Instant::now() + Duration::from_secs(5));
	let mut signal_window = Instant::now();
	let mut signal_count = 0u16;
	let mut packet = [0u8; MAX_PACKET + 1];
	let mut wire = Vec::with_capacity(MAX_PACKET);
	let mut tick = tokio::time::interval(Duration::from_millis(20));
	tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
	let mut sync_secure = false;
	let mut was_paused = false;
	loop {
		if let Some(reason) = reconnect.take() {
			if encryption.is_none() || resume_attempts >= 2 {
				return Err(reason);
			}
			resume_attempts += 1;
			resuming = true;
			announced = false;
			awaiting_keyframe = true;
			waiting_announced = false;
			outgoing.clear();
			history.clear();
			outgoing_keyframe = false;
			outgoing_generation = None;
			invalidate_stream(&mut video, &mut share_audio);
			emit(Status::Securing).map_err(|_| "Stream interface closed")?;
			deadline = Some(Instant::now() + Duration::from_secs(30));
			heartbeat_ms = None;
			connection.reset_latency();
			awaiting_ack = None;
			missed_acks = 0;
			let config = WebSocketConfig::default()
				.max_message_size(Some(MAX_SIGNAL))
				.max_frame_size(Some(MAX_SIGNAL))
				.write_buffer_size(0)
				.max_write_buffer_size(MAX_SIGNAL * 2);
			let (mut replacement, _) = timeout(
				Duration::from_secs(15),
				tokio_tungstenite::connect_async_with_config(&url, Some(config), false),
			)
			.await
			.map_err(|_| "Stream resume timed out")?
			.map_err(|_| "Stream resume failed")?;
			json_send(
				&mut replacement,
				json!({"op":7,"d":{"server_id":stream_server.to_string(),"session_id":credentials.session.expose(),"token":credentials.token.expose(),"seq_ack":seq_ack}}),
			)
			.await?;
			let (ws_sink, next_rx) = replacement.split();
			ws_tx = WsWriter::new(ws_sink);
			ws_rx = next_rx;
		}
		let current_secure =
			dave.ready && dave.session.is_ready() && !dave.transitioning() && !resuming;
		if sync_secure && !current_secure {
			timing.reset();
			mixer.clear();
			let users: Vec<_> = receivers.users().collect();
			for user in users {
				if let Some(decoder) = &decoder {
					remove_decoder(decoder, user);
				}
				receivers.require_keyframe(user);
			}
		}
		sync_secure = current_secure;
		let encoder_secure = announced
			&& !resuming
			&& dave.ready
			&& dave.pending.is_none()
			&& dave.session.is_ready()
			&& video
				.as_ref()
				.is_some_and(|video| video.ready.load(Ordering::Acquire));
		if encoder_was_secure && !encoder_secure {
			minimum_encoder_epoch = outgoing_epoch.map(|epoch| epoch.saturating_add(1));
		}
		encoder_was_secure = encoder_secure;
		// A transition must discard the rest of an access unit encrypted with the old
		// epoch before any further packet is sent, including between paced batches.
		if !announced
			|| resuming
			|| !dave.ready
			|| dave.transitioning()
			|| !dave.session.is_ready()
			|| video
				.as_ref()
				.is_none_or(|video| !video.ready.load(Ordering::Acquire))
		{
			outgoing.clear();
			history.clear();
			outgoing_keyframe = false;
			outgoing_generation = None;
		}
		if outgoing.stale(Instant::now()) {
			minimum_encoder_epoch = outgoing_epoch.map(|epoch| epoch.saturating_add(1));
			outgoing.clear();
			history.clear();
			outgoing_keyframe = false;
			outgoing_generation = None;
			awaiting_keyframe = true;
			request_stream_recovery(&mut video);
		}
		tokio::select! {
			result = ws_tx.drive(), if ws_tx.has_work() => {
				if let Err(reason) = result {
					reconnect = Some(reason);
					continue;
				}
			},
			_=tokio::time::sleep_until(outgoing.deadline), if !outgoing.is_empty() || history.has_pending()=>{
				let crypto=encryption.as_mut().ok_or("Missing stream transport key")?;
				let socket=udp.as_ref().ok_or("Missing stream UDP socket")?;
				let start=metrics.start();
				let now=Instant::now();
				if history.has_pending() && outgoing.allow_repair(now,rate.target)
					&& let Some(packet)=history.repair(rtx_ssrc,&mut rtx_sequence,now) {
					// The original DAVE ciphertext is reused; the transport nonce is always fresh.
					crypto.seal_into(&packet.header,&packet.payload,&mut wire)?;
					udp_failures.send(socket,&wire,"Stream retransmission failed")?;
				}
				let had_picture=!outgoing.is_empty();
				let sent=send_stream_batch(&mut outgoing,&mut history,now,rate.target,rtx_ssrc!=0,|packet| {
					crypto.seal_into(&packet.header,&packet.payload,&mut wire)?;
					udp_failures.send(socket,&wire,"Stream UDP send failed")
				})?;
				metrics.finish(crate::diagnostics::Stage::VideoSend,start);
				if sent==Datagram::Dropped {
					minimum_encoder_epoch=outgoing_epoch.map(|epoch|epoch.saturating_add(1));
					outgoing_keyframe=false;outgoing_generation=None;awaiting_keyframe=true;
					request_stream_recovery(&mut video);
				} else if send_watch.complete_picture(had_picture,!outgoing.is_empty(),sent) {
					if let (Some(video),Some(generation))=(&video,outgoing_generation.take()) {video.progress.transmitted(generation);}
					if outgoing_keyframe {
						if awaiting_keyframe {emit(Status::Ready{privacy_code:dave.session.voice_privacy_code().unwrap_or_default().into()}).map_err(|_|"Stream interface closed")?;}
						awaiting_keyframe=false;
						outgoing_keyframe=false;
					}
				}
			},
			_=tick.tick()=>{
				let now=Instant::now();
				history.expire(now);
				if deadline.is_some_and(|at| now>=at) {return Err(negotiation_timeout(heartbeat_ms.is_some(),udp.is_some(),encryption.is_some(),&dave,resuming));}
				if let (Some(window),Some(socket))=(&mut probing,&udp) && window.due(now,"Discord stream UDP discovery timed out")? {probe_address(socket,audio_ssrc,&mut udp_failures.1);}
				if probing.is_none() && now>=next_udp_ping && let Some(socket)=&udp {
					let sent = udp_failures.1.packets;
					let sent_at = std::time::Instant::now();
					udp_keepalive(socket,&mut udp_failures,&mut udp_ping_sequence)?;
					if udp_failures.1.packets != sent { connection.udp_sent(udp_ping_sequence, sent_at); }
					next_udp_ping=now+Duration::from_secs(5);
				}
				if let Some(interval)=heartbeat_ms && now>=heartbeat_at {
					if awaiting_ack.is_some() {
						missed_acks+=1;
						if missed_acks>=2 {reconnect=Some("Discord stream heartbeat was not acknowledged");continue;}
					}
					heartbeat_nonce=heartbeat_nonce.wrapping_add(1);
					let sent_at = std::time::Instant::now();
					ws_tx.push_json(json!({"op":3,"d":{"t":heartbeat_nonce,"seq_ack":seq_ack}}))?;
					connection.websocket_sent(heartbeat_nonce, sent_at);
					awaiting_ack=Some(heartbeat_nonce); heartbeat_at=now+Duration::from_millis(interval);
				}
				if secured_at.is_some_and(|at| now>=at+PEER_GRACE) && probing.is_none() && !resuming && dave.should_wait_for_peer() {let _=dave.enter_sole_member_waiting()?;}
				let waiting=dave.waiting && !dave.transitioning() && encryption.is_some() && probing.is_none() && !resuming;
				let configuration = video.as_ref().and_then(|video| video.output()).map(|output| VideoConfiguration { codec: outgoing_codec, width: output.settings.width, height: output.settings.height, fps: output.settings.fps, target_bitrate: output.rates.limited_to(rate.target).average });
				if let Some(mut snapshot) = connection.snapshot(now.into_std(), udp_failures.1, udp_failures.2, metrics.connection_counters(), configuration, dave.ready && dave.session.is_ready() && !dave.transitioning() && encryption.is_some() && probing.is_none() && !resuming && announced) {
					snapshot.participants = connection.participants(&mixer, &receivers, decoder.as_ref(), now.into_std());
					snapshot.video_decoder = snapshot_video_decoder(decoder.as_ref(), &snapshot.participants);
					let _ = emit(Status::Diagnostics(Arc::new(snapshot)));
				}
				if waiting {deadline=None;}
				if waiting!=waiting_announced {
					emit(if waiting {Status::WaitingForPeer} else {Status::Securing}).map_err(|_|"Stream interface closed")?;
					waiting_announced=waiting;
				}
				let secure=dave.ready&&dave.session.is_ready()&&!dave.transitioning()&&encryption.is_some()&&probing.is_none()&&!resuming;
				let resolved=video.as_ref().and_then(|video|video.output());
				if announced && video.is_some() && resolved!=announced_output {
					announced=false; awaiting_keyframe=true; outgoing.clear(); history.clear(); outgoing_keyframe=false;outgoing_generation=None;
					invalidate_stream(&mut video, &mut share_audio);
				}
				// Capture owns bounded picker/first-frame deadlines; signaling and heartbeat
				// processing must continue while approved source geometry is still unknown.
				if secure && video.is_some() && resolved.is_none() {deadline=None;}
				// A rekey can begin after initial readiness cleared the allocation deadline.
				if (!secure || dave.awaiting_group_sync()) && !waiting {deadline.get_or_insert(now+Duration::from_secs(30));}
				if secure && let Some(video)=&video && let Some(target)=rate.tick(now) {
					video.bitrate.store(target,Ordering::Release);
				}
				if secure && !announced && (video.is_none() || resolved.is_some()) {
					invalidate_stream(&mut video, &mut share_audio);
					if let Some(video)=&video {
						if let Some(event)=soundshare_announcement(&mut share_audio,audio_ssrc,video.audio_status().active()) {ws_tx.push_json(event)?;}
						let output=resolved.ok_or("Screen dimensions are unresolved")?;
						ws_tx.push_json(screen_announcement(output,audio_ssrc,video_ssrc,rtx_ssrc))?;
						if announced_output!=Some(output) {rate=crate::video::Rate::new(output.rates.maximum,now);video.bitrate.store(output.rates.maximum,Ordering::Release);}
						if !video.enable_output(output) {continue;}
						send_watch.announced(Instant::now());
						announced_output=Some(output);awaiting_keyframe=true;
					} else {
						ws_tx.push_json(json!({"op":12,"d":{"audio_ssrc":audio_ssrc,"video_ssrc":0,"rtx_ssrc":0,"streams":[]}}))?;
						metrics.signal(Signal::SubscribeSent,1);
						let initially_paused = paused.as_ref().is_some_and(|flag| flag.load(Ordering::Acquire));
						was_paused = initially_paused;
						ws_tx.push_json(json!({"op":15,"d":{"any":if initially_paused { 0 } else { 100 }}}))?;
						metrics.signal(Signal::SinkWantsSent,1);
						next_sink_wants=now+SINK_WANTS_INTERVAL;
						emit(Status::Ready{privacy_code:dave.session.voice_privacy_code().unwrap_or_default().into()}).map_err(|_|"Stream interface closed")?;
					}
					announced=true;
					if !dave.awaiting_group_sync() {deadline=None;}
				}
				if !secure && announced {announced=false;awaiting_keyframe=true;invalidate_stream(&mut video, &mut share_audio);emit(Status::Securing).map_err(|_|"Stream interface closed")?;}
				let encoder_enabled=secure && announced && video.as_ref().is_some_and(|video|video.ready.load(Ordering::Acquire));
				let progress=video.as_ref().map(|video|video.progress.snapshot());
				if report_progress && progress_reports.0<8 && now>=progress_reports.1 && let Some(progress)=progress {
					let operation=progress.operation.map(|(operation,_)|operation);
					let operation_ms=progress.operation.map_or(0,|(_,started)|now.saturating_duration_since(Instant::from_std(started)).as_millis());
					eprintln!("[Serein voice ScreenProgress] captured={} accepted={} encoded={} sent={} operation={operation:?} operation_ms={operation_ms}",progress.captured,progress.accepted,progress.produced,progress.sent);
					progress_reports.0+=1;progress_reports.1=now+Duration::from_secs(5);
				}
				let progress=progress.filter(|progress|video.as_ref().is_some_and(|video|progress.generation==video.audio_epoch.load(Ordering::Acquire)));
				send_watch.check(encoder_enabled,awaiting_keyframe,progress,!outgoing.is_empty(),Instant::now())?;
				metrics.stream_state([
					encryption.is_some() && probing.is_none(), dave.ready, dave.session.is_ready(),
					dave.transitioning(), waiting, announced,
					video.as_ref().is_some_and(|video|video.ready.load(Ordering::Acquire)),
					share_audio.is_some() || audio.is_some(),
				], video.as_ref().and_then(|video|video.audio.as_ref()).map_or(0,|source|source.len()));
				if let Some(audio)=&audio {
					if now.saturating_duration_since(receive_tick)>=Duration::from_millis(80) {mixer.clear();timing.reset();}
					receive_tick=now;
					if secure {
						let start=metrics.start();
						if let (Some(frame),_,clock)=mixer.pop_timed() {
							let dropped=audio.sender.try_send(crate::StreamFrame {
								streamer: audio.streamer,
								epoch: audio.epoch,
								pcm: frame,
							}).is_err();
							if !dropped { if let Some((user,timestamp))=clock { timing.audio(user,timestamp,now.into_std()+PLAYOUT_OFFSET); } else { timing.mixed_audio(); } }
							metrics.finish(crate::diagnostics::Stage::Mix,start);
							metrics.poll(false,u64::from(dropped),false,0);
						}
					} else {mixer.clear();timing.reset();}
				}
				let is_paused = video.is_none() && paused.as_ref().is_some_and(|flag| flag.load(Ordering::Acquire));
				if is_paused != was_paused {
					was_paused = is_paused;
					let users: Vec<u64> = receivers.users().collect();
					if is_paused {
						for user in users {
							if let Some(decoder) = &decoder { remove_decoder(decoder, user); }
							receivers.clear_user_buffers(user);
						}
					} else {
						for user in users {
							receivers.require_keyframe(user);
						}
						next_pli = now;
					}
					if secure && announced && video.is_none() {
						ws_tx.push_json(json!({"op":15,"d":{"any":if is_paused { 0 } else { 100 }}}))?;
						metrics.signal(Signal::SinkWantsSent,1);
						next_sink_wants=now+SINK_WANTS_INTERVAL;
					}
				}
				let stalled=watch.tick_filtered(&mut metrics,&mut receivers,decoder.as_ref(),now,|_| is_paused);
				if let Some(decoder)=&decoder && let Ok(mut failures)=decoder.counters.failures.lock() && let Some((_,error))=failures.pop() {return Err(error);}
				// A viewer's subscription lapses silently and video stops with no loss to
				// observe; refresh the sink wants while watching, and sooner while stalled.
				if secure && announced && video.is_none() && now>=next_sink_wants {
					ws_tx.push_json(json!({"op":15,"d":{"any":if is_paused { 0 } else { 100 }}}))?;
					metrics.signal(Signal::SinkWantsSent,1);
					next_sink_wants=now+if stalled && !is_paused {SINK_WANTS_STALLED_INTERVAL} else {SINK_WANTS_INTERVAL};
				}
				if secure && !is_paused && decoder.is_some()
					&& let Some(crypto)=encryption.as_mut()
					&& let Some(socket)=&udp
				{
					for (media, seqs) in receivers.due_nacks(now.into_std(), |_| false) {
						if let Some((header, body)) = nack(audio_ssrc, media, &seqs) {
							udp_failures.send(socket, &crypto.seal_rtcp(&header, &body)?, "Stream RTCP send failed")?;
						}
					}
				}
				if secure && !is_paused && now>=next_pli && let Some(lost)=&lost && let Some(crypto)=encryption.as_mut() && let Some(socket)=&udp {
					receivers.absorb(lost);
					let requests:Vec<u32>=receivers.keyframe_requests().collect();
					metrics.video(Video::PliSent,requests.len() as u64);
					for media in requests {let (header,body)=pli(audio_ssrc,media);udp_failures.send(socket,&crypto.seal_rtcp(&header,&body)?,"Stream RTCP send failed")?;}
					next_pli=now+Duration::from_millis(500);
				}
				let audio_active=video.as_ref().is_some_and(|video|video.audio_status().active());
				if !audio_active && let Some(event)=soundshare_unavailable(&mut share_audio,audio_ssrc) {ws_tx.push_json(event)?;}
				if let Some(shared)=&mut share_audio
					&& let Some(video)=video.as_mut()
					&& let Some(source)=video.audio.as_mut()
					&& let Some(frame)=shared.next(source,video.audio_epoch.load(Ordering::Acquire),audio_active && secure && video.ready.load(Ordering::Acquire),Instant::now()) {
					if !shared.speaking {
						shared.encoder.reset_state().map_err(|_|"Stream audio encoder reset failed")?;
						ws_tx.push_json(json!({"op":5,"d":{"speaking":2,"delay":0,"ssrc":audio_ssrc}}))?;
						shared.speaking=true;
					}
					let start=metrics.start();
					let length=shared.encoder.encode_float(&frame,&mut audio_encoded).map_err(|_|"Stream audio encoding failed")?;
					let data=dave.session.encrypt_opus(&audio_encoded[..length]).map_err(|_|"DAVE stream audio encryption failed")?.into_owned();
					let mut header=[0;12];header[0]=0x80;header[1]=120;header[2..4].copy_from_slice(&audio_sequence.to_be_bytes());header[4..8].copy_from_slice(&audio_timestamp.to_be_bytes());header[8..12].copy_from_slice(&audio_ssrc.to_be_bytes());
					let crypto=encryption.as_mut().ok_or("Missing stream transport key")?;
					let socket=udp.as_ref().ok_or("Missing stream UDP socket")?;
					crypto.seal_soundshare_into(&header,&data,&mut wire)?;
					udp_failures.send(socket,&wire,"Stream audio UDP send failed")?;
					metrics.finish(crate::diagnostics::Stage::Encode,start);
					audio_sequence=audio_sequence.wrapping_add(1);
				}
				audio_timestamp=audio_timestamp.wrapping_add(960);
				metrics.poll(false,0,false,0);
			},
			frame=async {match video.as_mut() {Some(video)=>video.frames.recv().await,None=>std::future::pending().await}}, if outgoing.is_empty()=>{
				let Some(frame)=frame else {return Ok(());};
				if frame.codec!=outgoing_codec {return Err("Stream encoder codec differs from the negotiated codec");}
				if frame.data.len()>2*1024*1024 {return Err("Encoded stream frame exceeds the sharing limit");}
				let secure=announced&&!resuming&&dave.ready&&dave.session.is_ready()&&!dave.transitioning()&&encryption.is_some()&&probing.is_none()&&video.as_ref().is_some_and(|video|video.ready.load(Ordering::Acquire));
				if !secure {awaiting_keyframe=true;invalidate_stream(&mut video, &mut share_audio);continue;}
				if !screen_frame_current(video.as_ref().expect("outgoing screen video"), &frame) {continue;}
				if minimum_encoder_epoch.is_some_and(|epoch|frame.epoch<epoch)
					|| outgoing_epoch.is_some_and(|epoch|frame.epoch<epoch) {
					if let Some(video)=&video {video.keyframe.store(true,Ordering::Release);}
					continue;
				}
				if outgoing_epoch!=Some(frame.epoch) {awaiting_keyframe=true;history.clear();outgoing_epoch=Some(frame.epoch);}
				if awaiting_keyframe && !frame.keyframe {continue;}
				let start=metrics.start();
				let normalized=crate::video::prepare_source(&frame.data,outgoing_codec)?;
				let encrypted=dave.session.encrypt(davey::MediaType::VIDEO,crate::video::dave_codec(outgoing_codec),&normalized).map_err(|_|"DAVE stream video encryption failed")?;
				let packets=crate::video::packetize_for_codec(&encrypted,outgoing_codec,&mut sequence,frame.timestamp,video_ssrc,frame.keyframe)?;
				outgoing.queue(packets,Instant::now());
				outgoing_keyframe=frame.keyframe;
				outgoing_generation=Some(frame.reset_generation);
				metrics.finish(crate::diagnostics::Stage::VideoSend,start);
			},
			result=async {match &udp {Some(socket)=>socket.recv(&mut packet).await,_=>std::future::pending().await}}=>{
				let length=match result {Ok(length)=>length,Err(error) if transient_receive(&error)=>continue,Err(_)=>return Err("Stream UDP receive failed")};
				connection.received(length);
				if probing.is_some() {
					// RTP, stale probes, and keepalives cannot select a route or extend the deadline.
					let Ok((address,port))=discovery(&packet[..length],audio_ssrc) else {continue;};
					ws_tx.push_json(json!({"op":1,"d":{"protocol":"udp","data":{"address":address.to_string(),"port":port,"mode":MODE},"codecs":offered_codecs(video.as_ref().map(|_|outgoing_codec),decoder.is_some())}}))?;
					probing=None;
					continue;
				}
				if probing.is_none() && connection.udp_echo(&packet[..length], std::time::Instant::now()) { continue; }
				if length>MAX_PACKET {continue;}
				let Some(crypto)=&encryption else {continue;};
				if let Some(feedback)=crypto.feedback(&packet[..length],video_ssrc) {
					if dave.ready && !dave.transitioning() && dave.session.is_ready() {
						for report in &feedback.sender_reports {
							let source = match (mixer.user(report.ssrc),receivers.user(report.ssrc)) {
								(Some(user),None)=>Some((user,crate::stream_sync::Kind::Audio)),
								(None,Some(user))=>Some((user,crate::stream_sync::Kind::Video)),
								_=>None,
							};
							if let Some((user,kind))=source && dave.contains(user) {
								timing.report(user,kind,report.ssrc,report.timestamp,report.ntp,Instant::now().into_std());
							}
						}
					}
					if let Some(video)=&video && announced && !resuming && dave.ready && !dave.transitioning() && video.ready.load(Ordering::Acquire) {
						let now=Instant::now();
						rate.observe(feedback.loss,feedback.bitrate);
						connection.loss(feedback.loss, now.into_std());
						let missing=if rtx_ssrc!=0 {history.request(&feedback.nacks,now)} else {!feedback.nacks.is_empty()};
						if (feedback.keyframe || missing) && now>=next_keyframe {
							video.keyframe.store(true,Ordering::Release);
							next_keyframe=now+Duration::from_millis(500);
						}
					}
					continue;
				}
				// Drop incoming stream video RTP early while locally paused.
				if video.is_none()
					&& (was_paused || paused.as_ref().is_some_and(|flag| flag.load(Ordering::Acquire)))
					&& length >= 2
					&& (packet[0] >> 6) == 2
					&& matches!(packet[1] & 0x7f, 101 | 102 | 103 | 104 | 109 | 110)
				{
					continue;
				}
				let Some(mut rtp)=crypto.open(&packet[..length]) else {metrics.video(Video::OpenFailed,1);continue;};
				if matches!(rtp.payload_type,102|104|110) {metrics.video(Video::Rtx,1);let Some((media,sequence))=receivers.restore_rtx(rtp.ssrc,&mut rtp.payload) else{continue;};rtp.ssrc=media;rtp.sequence=sequence;rtp.payload_type-=1;}
				if matches!(rtp.payload_type,101|103|109) {metrics.video(Video::Packets,1);}
				if !dave.ready {if matches!(rtp.payload_type,101|103|109) {metrics.video(Video::NotReady,1);}continue;}
				if rtp.payload_type==120 {
					if audio.is_none() {continue;}
					let Some(user)=mixer.user(rtp.ssrc) else {continue;};
					if !dave.contains(user) {continue;}
					let start=metrics.start();
					mixer.received(rtp.ssrc,rtp.sequence,rtp.timestamp,length,std::time::Instant::now());
					let Ok(opus)=dave.session.decrypt(user,davey::MediaType::AUDIO,&rtp.payload) else {metrics.poll(false,1,false,0);continue;};
					metrics.finish(crate::diagnostics::Stage::Receive,start);
					mixer.push_timed(rtp.ssrc,rtp.sequence,rtp.timestamp,opus);
					continue;
				}
				let Some(decoder)=&decoder else {continue;};
				if !matches!(rtp.payload_type,101|103|109) {continue;}
				let codec=receive_codec(rtp.payload_type).expect("video payload");
					connection.received_video_codec=Some(codec);
					let Some((user,frame))=receivers.push_codec(rtp.ssrc,rtp.sequence,rtp.timestamp,rtp.marker,&rtp.payload,codec) else {continue;};
				if !dave.contains(user) {metrics.video(Video::NotReady,1);continue;}
				let start=metrics.start();
				let Ok(data)=dave.session.decrypt(user,davey::MediaType::VIDEO,&frame) else {receivers.require_keyframe(user);metrics.poll(false,1,false,0);metrics.video(Video::DecryptFailed,1);continue;};
				let Ok(data)=crate::video::prepare_received(data,codec) else{if let Some(error)=malformed_video(&mut receivers,decoder,user){return Err(error);}metrics.video(Video::Rejected,1);continue;};
					let keyframe=crate::video::is_keyframe_for_codec(&data,codec);
				if keyframe {metrics.video(Video::Keyframes,1);metrics.video(Video::KeyframesWithoutParams,u64::from(!crate::video::has_parameter_sets_for_codec(&data,codec)));}
				if !receivers.accept(user,keyframe) {metrics.video(Video::Gated,1);continue;}
				match admit(decoder,Encoded{ssrc:rtp.ssrc,user,data,keyframe,codec,timestamp:rtp.timestamp})? {
					Admission::Queued => {receivers.admitted(user);metrics.finish(crate::diagnostics::Stage::VideoReceive,start);},
					Admission::Congested => {receivers.queue_drop(user);receivers.require_keyframe(user);metrics.video(Video::QueueFull,1);},
					Admission::Malformed => {if let Some(error)=malformed_video(&mut receivers,decoder,user){return Err(error);}metrics.video(Video::Rejected,1);},
					Admission::Unsupported(error) => return Err(error),
				}
			},
			event=ws_rx.next()=>{
				let event=match event {
					// A server crash (4015) or dropped socket resumes the existing UDP/DAVE session.
					Some(Ok(message)) if !matches!(&message, Message::Close(Some(frame)) if u16::from(frame.code)==4015)=>message,
					_=>{reconnect=Some("Discord stream socket failed");continue;}
				};
				if signal_window.elapsed()>Duration::from_secs(1){signal_window=Instant::now();signal_count=0;}
				signal_count+=1;if signal_count>256{return Err("Stream signaling exceeded the bounded processing rate");}
				match event {
					Message::Text(text)=>{
						let mut event:Value=serde_json::from_str(&text).map_err(|_|"Invalid stream JSON")?;
						if let Some(seq)=event["seq"].as_i64(){seq_ack=seq;}
						let op=number(&event,"op")?;
						let data=&mut event["d"];
						metrics.signal(Signal::Text,1);
						metrics.signal(signal_of(op),1);
						match op {
							8=>{
								let interval=data["heartbeat_interval"].as_f64().filter(|v|v.is_finite()&&*v>=100.&&*v<=120000.).ok_or("Invalid stream heartbeat")? as u64;
								if heartbeat_ms.is_some() {return Err("Invalid stream heartbeat");}
								heartbeat_ms=Some(interval.min(5000));heartbeat_at=Instant::now();
							},
							6=>if acknowledges(awaiting_ack,missed_acks,data["t"].as_u64()) {
								connection.websocket_ack(data["t"].as_u64(), std::time::Instant::now());
								awaiting_ack=None;missed_acks=0;
								if !resuming {resume_attempts=0;}
							},
							2=>{
								if udp.is_some(){return Err("Unexpected stream transport replacement");}
								audio_ssrc=u32::try_from(number(data,"ssrc")?).ok().filter(|ssrc|*ssrc!=0).ok_or("Invalid stream SSRC")?;
								if video.is_some() {
									let stream=data["streams"].as_array().and_then(|v|v.first()).ok_or("Discord did not assign a stream SSRC")?;
									video_ssrc=u32::try_from(number(stream,"ssrc")?).map_err(|_|"Invalid stream video SSRC")?;
									rtx_ssrc=stream.get("rtx_ssrc").map(|value|value.as_u64().and_then(|value|u32::try_from(value).ok()).ok_or("Invalid stream retransmission SSRC")).transpose()?.unwrap_or(0);
									if video_ssrc==0 || video_ssrc==audio_ssrc || (rtx_ssrc!=0 && (rtx_ssrc==video_ssrc || rtx_ssrc==audio_ssrc)) {return Err("Invalid stream video SSRC assignment");}
								}
								let address:IpAddr=data["ip"].as_str().ok_or("Missing stream server address")?.parse().map_err(|_|"Invalid stream server address")?;
								if !public_ip(address) && !(cfg!(test) && local_test && address.is_loopback()){return Err("Stream server advertised a nonpublic address");}
								let port=u16::try_from(number(data,"port")?).ok().filter(|port|*port>0).ok_or("Invalid stream server port")?;
								if !data["modes"].as_array().is_some_and(|m|m.iter().any(|mode|mode.as_str()==Some(MODE))){return Err("Required stream transport encryption is unavailable");}
								let socket=UdpSocket::bind(if address.is_ipv4(){"0.0.0.0:0"}else{"[::]:0"}).await.map_err(|_|"Could not bind stream UDP socket")?;
								socket.connect(SocketAddr::new(address,port)).await.map_err(|_|"Could not connect stream UDP socket")?;
								udp=Some(socket);probing=Some(DiscoveryWindow::new(Instant::now()));emit(Status::Discovering).map_err(|_|"Stream interface closed")?;
							},
							4=>{
								if encryption.is_some()||udp.is_none()||probing.is_some(){return Err("Unexpected stream session description");}
								if data["mode"].as_str()!=Some(MODE)||data["dave_protocol_version"].as_u64()!=Some(1){return Err("The stream did not negotiate its required encrypted media mode");}
								// Receive-only viewers identify incoming video codec per RTP payload type;
								// Discord may omit or report a non-H264/H265/AV1 outgoing video_codec on Op 4.
								if video.is_some() && !video_negotiated(data,outgoing_codec) {return Err(codec_negotiation_error(outgoing_codec));}
								let values=data["secret_key"].take();let values=values.as_array().ok_or("Missing stream transport key")?;if values.len()!=32{return Err("Invalid stream transport key");}
								let mut key=Zeroizing::new([0;32]);for(out,value)in key.iter_mut().zip(values){*out=value.as_u64().and_then(|value|u8::try_from(value).ok()).ok_or("Invalid stream transport key")?;}
								encryption=Some(Encryption::new(&key));secured_at=Some(Instant::now());ws_tx.push(Message::Binary(dave.key_package()?.into()))?;metrics.signal(Signal::KeyPackageSent,1);emit(Status::TransportReady).map_err(|_|"Stream interface closed")?;emit(Status::Securing).map_err(|_|"Stream interface closed")?;
							},
							9=>{
								if !resuming {return Err("Unexpected stream resumption");}
								resuming=false;
								announced=false;
								awaiting_keyframe=true;
								invalidate_stream(&mut video, &mut share_audio);
							},
							11=>{let ids=data["user_ids"].as_array().ok_or("Missing stream participants")?;if ids.len()>crate::crypto::MAX_PARTICIPANTS{return Err("Too many stream participants");}let ids=ids.iter().map(|value|value.as_str().and_then(|value|value.parse().ok()).filter(|id|*id!=0).ok_or("Malformed stream participant")).collect::<Result<Vec<_>,_>>()?;let was_ready=dave.ready;if dave.connect(&ids)?{if was_ready{dave.ready=true;}else{deadline=Some(Instant::now()+Duration::from_secs(90));announced=false;awaiting_keyframe=true;invalidate_stream(&mut video, &mut share_audio);}}},
							5=>{let user=id(data,"user_id")?;if user!=credentials.user.0 && audio.is_some() && dave.contains(user) {let value=u32::try_from(number(data,"ssrc")?).ok().filter(|ssrc|*ssrc!=0).ok_or("Invalid stream SSRC")?;if mixer.ssrc(user)!=Some(value) {timing.remove(user);}mixer.announce(user,value)?;}},
							12=>{
								let user=id(data,"user_id")?;
								if user!=credentials.user.0 && dave.contains(user) {
									timing.remove(user);
									if let Some(decoder) = decoder.as_ref() {announce_video(&mut receivers,decoder,user,data)?;}
									if audio.is_some() && let Some(value)=data["audio_ssrc"].as_u64().and_then(|v|u32::try_from(v).ok()).filter(|v|*v!=0) {mixer.announce(user,value)?;}
								}
							},
							13=>{let user=id(data,"user_id")?;timing.remove(user);receivers.remove(user);if let Some(decoder)=decoder.as_ref(){remove_decoder(decoder,user);}mixer.remove(user);let was_group_member=dave.is_group_member(user);let was_ready=dave.ready;if dave.disconnect(user)?{if dave.alone(){announced=false;awaiting_keyframe=true;invalidate_stream(&mut video, &mut share_audio);if dave.enter_sole_member_waiting()?{deadline=None;}}else if was_group_member{deadline=Some(Instant::now()+Duration::from_secs(30));announced=false;awaiting_keyframe=true;invalidate_stream(&mut video, &mut share_audio);}else if was_ready{dave.ready=true;deadline=None;}}},
							21=>{if number(data,"protocol_version")?!=1{return Err("Discord requested a stream encryption downgrade");}announced=false;awaiting_keyframe=true;invalidate_stream(&mut video, &mut share_audio);let id=transition(data)?;dave.prepare_protocol(id);if id==0{if dave.session.is_ready(){dave.execute(0)?;if (dave.ready||dave.waiting)&&!dave.transitioning()&&!dave.awaiting_group_sync(){deadline=None;}}else if dave.alone() && dave.enter_sole_member_waiting()?{deadline=None;}else{dave.pending_protocol=None;dave.ready=false;}}else{ws_tx.push_json(json!({"op":23,"d":{"transition_id":id}}))?;}},
							22=>{dave.execute(transition(data)?)?;},
							24=>{if number(data,"protocol_version")?!=1{return Err("Unsupported stream DAVE version");}
							if number(data,"epoch")?==1{announced=false;awaiting_keyframe=true;invalidate_stream(&mut video, &mut share_audio);dave.reinitialize()?;ws_tx.push(Message::Binary(dave.key_package()?.into()))?;}},
							// Watching a stream receives signaling the sender never does; unknown
							// opcodes are ignored under the bounded rate above, never fatal.
							_=>{},
						}
					},
					Message::Binary(bytes)=>{if bytes.len()<3{return Err("Truncated stream DAVE signaling");}seq_ack=i64::from(u16::from_be_bytes([bytes[0],bytes[1]]));metrics.signal(Signal::Binary,1);metrics.signal(match bytes[2]{25=>Signal::ExternalSender,27=>Signal::Proposals,29|30=>Signal::Commit,_=>Signal::Other},1);match bytes[2]{25=>dave.session.set_external_sender(&bytes[3..]).map_err(|_|"Stream DAVE external sender validation failed")?,27=>if let Some(response)=dave.proposals(&bytes[3..])?{ws_tx.push(Message::Binary(response.into()))?;},29|30=>{announced=false;awaiting_keyframe=true;invalidate_stream(&mut video, &mut share_audio);match dave.group_changed(bytes[2],&bytes[3..]){Ok(id)=>if id!=0{ws_tx.push_json(json!({"op":23,"d":{"transition_id":id}}))?;metrics.signal(Signal::TransitionReadySent,1);},Err(_)=>{if bytes.len()<5{return Err("Truncated stream DAVE transition");}let id=u16::from_be_bytes([bytes[3],bytes[4]]);ws_tx.push_json(json!({"op":31,"d":{"transition_id":id}}))?;dave.reset()?;ws_tx.push(Message::Binary(dave.key_package()?.into()))?;metrics.signal(Signal::KeyPackageSent,1);}}},_=>return Err("Unsupported stream DAVE opcode")}},
					Message::Ping(data)=>ws_tx.push(Message::Pong(data))?, Message::Close(_)=>return Err("Discord stream connection closed"), _=>{}
				}
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	#[tokio::test]
	async fn voice_handshake_rejects_stage_dave_confusion_without_microphone_or_key_package() {
		use client_core::voice::{MediaMode, Secret};
		use model::Id;
		timeout(Duration::from_secs(45),async {
			for (mode,version) in [(MediaMode::Stage,1),(MediaMode::Dave,0)] {
				let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();let address=listener.local_addr().unwrap();let udp=UdpSocket::bind("127.0.0.1:0").await.unwrap();let port=udp.local_addr().unwrap().port();
				let (client_finished, terminal_observed) = tokio::sync::oneshot::channel();
				let server=tokio::spawn(async move {
					let(tcp,_)=listener.accept().await.unwrap();let mut ws=tokio_tungstenite::accept_async(tcp).await.unwrap();let identify:Value=serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();assert_eq!(identify["d"]["max_dave_protocol_version"],if mode==MediaMode::Stage{0}else{1});
					ws.send(Message::Text(json!({"op":8,"d":{"heartbeat_interval":2000}}).to_string().into())).await.unwrap();ws.send(Message::Text(json!({"op":2,"d":{"ssrc":42,"ip":"127.0.0.1","port":port,"modes":[MODE]}}).to_string().into())).await.unwrap();
					let mut packet=[0;4096];let(n,client)=udp.recv_from(&mut packet).await.unwrap();assert_eq!(n,74);packet[..4].copy_from_slice(&[0,2,0,70]);packet[8..17].copy_from_slice(b"127.0.0.1");packet[72..74].copy_from_slice(&client.port().to_be_bytes());udp.send_to(&packet[..74],client).await.unwrap();
					loop {let value:Value=serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();if value["op"]==3{ws.send(Message::Text(json!({"op":6,"d":{"t":value["d"]["t"]}}).to_string().into())).await.unwrap();continue;}assert_eq!(value["op"],1);break;}
					ws.send(Message::Text(json!({"op":4,"d":{"mode":MODE,"secret_key":vec![7;32],"dave_protocol_version":version}}).to_string().into())).await.unwrap();
					// Do not drop TCP until the client consumes the deliberately invalid mode.
					terminal_observed.await.unwrap();
				});
				let credentials=VoiceConnection{mode,channel:Id(3),guild:Some(Id(30)),user:Id(1),peer:None,session:Secret::new("synthetic-session".into()).unwrap(),token:Secret::new("synthetic-token".into()).unwrap(),endpoint:"unused-in-loopback".into(),request:1};let(_capture_send,capture)=std::sync::mpsc::sync_channel(1);let(playback,_playback)=std::sync::mpsc::sync_channel(1);let(_controls,control)=watch::channel(Controls::default());
				let result = run_inner(credentials,capture,playback,control,None,None,None,None,|_|Ok(()),Identity::generate(),format!("ws://{address}/?v=8"),true).await;
				let _ = client_finished.send(());
				assert_eq!(result,Err("The channel did not negotiate its required encrypted media mode"));server.await.unwrap();
			}
		}).await.unwrap();
	}
	#[test]
	fn stage_transport_mode_never_downgrades_ordinary_voice_and_bounds_sources() {
		use client_core::voice::MediaMode;
		for mode in [MediaMode::Dave, MediaMode::Stage] {
			for version in [0, 1, 2] {
				assert_eq!(
					accepted_media_mode(
						mode,
						&json!({"mode":MODE,"dave_protocol_version":version})
					),
					version == if mode == MediaMode::Stage { 0 } else { 1 }
				);
			}
			assert!(!accepted_media_mode(
				mode,
				&json!({"mode":"xsalsa20_poly1305","dave_protocol_version":0})
			));
			assert!(!accepted_media_mode(mode, &json!({"mode":MODE})));
		}
		let mut sources = Vec::with_capacity(client_core::voice::MAX_PARTICIPANTS);
		for user in 1..=63 {
			admit_stage_source(&mut sources, user).unwrap();
		}
		assert!(admit_stage_source(&mut sources, 64).is_err());
		assert!(admit_stage_source(&mut sources, 0).is_err());
		admit_stage_source(&mut sources, 1).unwrap();
		assert_eq!(sources.len(), 63);
	}
	#[tokio::test]
	async fn stage_websocket_udp_aead_playback_and_explicit_speaker_gate_without_devices() {
		use client_core::voice::{MediaMode, Secret};
		use model::Id;
		timeout(Duration::from_secs(10),async {
			let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();let address=listener.local_addr().unwrap();let udp=UdpSocket::bind("127.0.0.1:0").await.unwrap();let port=udp.local_addr().unwrap().port();
			let (audience_done,audience_wait)=tokio::sync::oneshot::channel();let (sent,received)=tokio::sync::oneshot::channel();let (finish,finished)=tokio::sync::oneshot::channel();
			let server=tokio::spawn(async move {
				let(tcp,_)=listener.accept().await.unwrap();let mut ws=tokio_tungstenite::accept_async(tcp).await.unwrap();let identify:Value=serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();assert_eq!(identify["d"]["max_dave_protocol_version"],0);assert_eq!(identify["d"]["server_id"],"30");
				ws.send(Message::Text(json!({"op":8,"d":{"heartbeat_interval":2000}}).to_string().into())).await.unwrap();
				ws.send(Message::Text(json!({"op":2,"d":{"ssrc":42,"ip":"127.0.0.1","port":port,"modes":[MODE]}}).to_string().into())).await.unwrap();
				let mut packet=[0;4096];let(n,client)=udp.recv_from(&mut packet).await.unwrap();assert_eq!(n,74);packet[..4].copy_from_slice(&[0,2,0,70]);packet[8..17].copy_from_slice(b"127.0.0.1");packet[72..74].copy_from_slice(&client.port().to_be_bytes());udp.send_to(&packet[..74],client).await.unwrap();
				loop {let event:Value=serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();if event["op"]==3{ws.send(Message::Text(json!({"op":6,"d":{"t":event["d"]["t"]}}).to_string().into())).await.unwrap();continue;}assert_eq!(event["op"],1);assert_eq!(event["d"]["data"]["mode"],MODE);break;}
				ws.send(Message::Text(json!({"op":4,"d":{"mode":MODE,"secret_key":vec![7;32],"dave_protocol_version":0}}).to_string().into())).await.unwrap();
				ws.send(Message::Text(json!({"op":11,"d":{"user_ids":(1..=100).map(|id|id.to_string()).collect::<Vec<_>>()}}).to_string().into())).await.unwrap();
				for user in 10..110 {ws.send(Message::Text(json!({"op":5,"d":{"user_id":user.to_string(),"ssrc":user+1000,"speaking":0}}).to_string().into())).await.unwrap();ws.send(Message::Text(json!({"op":12,"d":{"user_id":user.to_string(),"audio_ssrc":user+1000,"video_ssrc":0,"streams":[]}}).to_string().into())).await.unwrap();}
				ws.send(Message::Text(json!({"op":5,"d":{"user_id":"2","ssrc":44,"speaking":1}}).to_string().into())).await.unwrap();
				let mut encryption=Encryption::new(&[7;32]);let mut encoder=Encoder::new(48000,Channels::Mono,Application::Voip).unwrap();let pcm:Frame=std::array::from_fn(|i|(i as f32*0.03).sin()*0.2);let mut encoded=[0;1275];let length=encoder.encode_float(&pcm,&mut encoded).unwrap();
				let mut sequence=0u16;let until=Instant::now()+Duration::from_millis(180);let mut tick=tokio::time::interval(Duration::from_millis(20));
				while Instant::now()<until {tokio::select! {
					_=tick.tick()=>{let mut header=[0;12];header[0]=0x80;header[1]=120;header[2..4].copy_from_slice(&sequence.to_be_bytes());header[4..8].copy_from_slice(&(u32::from(sequence)*960).to_be_bytes());header[8..12].copy_from_slice(&44u32.to_be_bytes());let wire=encryption.seal(&header,&encoded[..length]).unwrap();udp.send_to(&wire,client).await.unwrap();sequence+=1;},
					received_packet=udp.recv_from(&mut packet)=>{let(n,_)=received_packet.unwrap();assert!(n==8 || encryption.open(&packet[..n]).is_none(),"audience transmitted microphone RTP");},
					message=ws.next()=>{let message=message.unwrap().unwrap();assert!(!message.is_binary(),"Stage sent a DAVE key package");let value:Value=serde_json::from_str(message.to_text().unwrap()).unwrap();if value["op"]==3{ws.send(Message::Text(json!({"op":6,"d":{"t":value["d"]["t"]}}).to_string().into())).await.unwrap();}}
				}}
				audience_done.send(()).unwrap();
				let mut decoder=Decoder::new(48000,Channels::Mono).unwrap();loop {let(n,_)=udp.recv_from(&mut packet).await.unwrap();let Some(rtp)=encryption.open(&packet[..n])else{continue;};if rtp.payload_type!=120{continue;}let mut decoded=[0f32;960];let count=decoder.decode_float(&rtp.payload,&mut decoded,false).unwrap();assert!(count>0&&decoded[..count].iter().any(|v|v.abs()>0.001));break;}
				sent.send(()).unwrap();finished.await.unwrap();
			});
			let credentials=VoiceConnection{mode:MediaMode::Stage,channel:Id(3),guild:Some(Id(30)),user:Id(1),peer:None,session:Secret::new("synthetic-stage-session".into()).unwrap(),token:Secret::new("synthetic-stage-token".into()).unwrap(),endpoint:"unused-in-loopback".into(),request:1};
			let(capture_send,capture)=std::sync::mpsc::sync_channel(8);capture_send.try_send(CapturedFrame{generation:0,pcm:[0.75;960]}).unwrap();let(playback,playback_receive)=std::sync::mpsc::sync_channel(16);let(controls,control)=watch::channel(Controls{muted:false,stage_speaker:false,..Default::default()});let(status,mut statuses)=tokio::sync::mpsc::channel(32);
			let worker=tokio::spawn(run_inner(credentials,capture,playback,control,None,None,None,None,move|event|status.try_send(event).map_err(|_|()),Identity::generate(),format!("ws://{address}/?v=8"),true));
			audience_wait.await.unwrap();let mut ready=false;while let Ok(status)=statuses.try_recv(){if let Status::Ready{privacy_code}=status{assert!(privacy_code.is_empty());ready=true;}}assert!(ready);assert!(playback_receive.try_iter().any(|pcm|pcm.iter().any(|v|v.abs()>0.001)),"Stage audience must receive AEAD-encrypted remote audio");
			controls.send_modify(|c|{c.stage_speaker=true;c.capture_generation=1;});capture_send.try_send(CapturedFrame{generation:1,pcm:std::array::from_fn(|i|(i as f32*0.04).sin()*0.25)}).unwrap();received.await.unwrap();drop(controls);assert!(worker.await.unwrap().is_ok());finish.send(()).unwrap();server.await.unwrap();
		}).await.unwrap();
	}

	use crate::video_receive::Receivers;
	use opus2::Decoder;

	#[tokio::test]
	async fn disabled_camera_frames_do_not_repeat_keyframe_requests() {
		use client_core::voice::Secret;
		use model::Id;
		use std::sync::atomic::AtomicU64;
		let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
		let address = listener.local_addr().unwrap();
		let (identified, identify) = tokio::sync::oneshot::channel();
		let server = tokio::spawn(async move {
			let (tcp, _) = listener.accept().await.unwrap();
			let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
			let message = ws.next().await.unwrap().unwrap();
			let data: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
			assert_eq!(data["op"], 0);
			identified.send(()).unwrap();
			while ws.next().await.is_some() {}
		});
		let credentials = VoiceConnection {
			mode: Default::default(),
			channel: Id(3),
			user: Id(1),
			peer: Some(Id(2)),
			guild: None,
			session: Secret::new("synthetic-session".into()).unwrap(),
			token: Secret::new("synthetic-token".into()).unwrap(),
			endpoint: "not-used-in-test".into(),
			request: 1,
		};
		let (_capture_tx, capture) = std::sync::mpsc::sync_channel(1);
		let (playback, _playback_rx) = std::sync::mpsc::sync_channel(1);
		let (controls, control) = watch::channel(Controls {
			camera: 1,
			..Default::default()
		});
		let (frames, camera) = tokio::sync::mpsc::channel(1);
		let task = tokio::spawn(run_inner(
			credentials,
			capture,
			playback,
			control,
			Some(camera),
			None,
			None,
			None,
			|_| Ok(()),
			Identity::generate(),
			format!("ws://{address}"),
			true,
		));
		timeout(Duration::from_secs(5), identify)
			.await
			.unwrap()
			.unwrap();
		let request = Arc::new(AtomicBool::new(false));
		let reset = Arc::new(AtomicU64::new(0));
		for signal in [reset.clone(), reset.clone(), Arc::new(AtomicU64::new(0))] {
			frames
				.send(crate::camera_video::Frame {
					generation: 1,
					timestamp: 0,
					codec: model::voice_settings::VideoCodec::H264,
					data: vec![0, 0, 0, 1, 0x65, 7],
					keyframe: true,
					epoch: 0,
					keyframe_request: request.clone(),
					reset_generation: signal.load(Ordering::Acquire),
					reset: signal,
				})
				.await
				.unwrap();
			timeout(Duration::from_secs(5), async {
				while Arc::strong_count(&request) != 1 {
					tokio::task::yield_now().await;
				}
			})
			.await
			.unwrap();
			assert!(!request.load(Ordering::Acquire));
		}
		assert_eq!(reset.load(Ordering::Acquire), 1);
		drop(controls);
		assert_eq!(
			timeout(Duration::from_secs(5), task)
				.await
				.unwrap()
				.unwrap(),
			Ok(())
		);
		server.abort();
	}

	#[tokio::test]
	async fn connection_diagnostics_measure_real_loopback_replies_without_blocking_call_control() {
		use client_core::voice::{MediaMode, Secret};
		use model::Id;
		timeout(Duration::from_secs(30), async {
			let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
			let address = listener.local_addr().unwrap();
			let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
			let port = udp.local_addr().unwrap().port();
			let server = tokio::spawn(async move {
				let (tcp, _) = listener.accept().await.unwrap();
				let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
				let identify: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
				assert_eq!(identify["d"]["max_dave_protocol_version"], 0);
				ws.send(Message::Text(json!({"op":8,"d":{"heartbeat_interval":100}}).to_string().into())).await.unwrap();
				ws.send(Message::Text(json!({"op":2,"d":{"ssrc":42,"ip":"127.0.0.1","port":port,"modes":[MODE]}}).to_string().into())).await.unwrap();
				let mut packet = [0; 4096];
                let mut client = None;
                let mut encryption = Encryption::new(&[7;32]);
                let mut sequence = 0u16;
                let mut media = tokio::time::interval(Duration::from_millis(20));
                media.set_missed_tick_behavior(MissedTickBehavior::Skip);
				loop {
					tokio::select! {
						event = ws.next() => {
                            let Some(Ok(Message::Text(event))) = event else { break; };
							let event: Value = serde_json::from_str(&event).unwrap();
							match event["op"].as_u64().unwrap() {
								1 => {
                                    ws.send(Message::Text(json!({"op":4,"d":{"mode":MODE,"secret_key":vec![7;32],"dave_protocol_version":0}}).to_string().into())).await.unwrap();
                                    for (user, source) in [(2,77), (3,88)] { ws.send(Message::Text(json!({"op":5,"d":{"user_id":user.to_string(),"ssrc":source,"speaking":1}}).to_string().into())).await.unwrap(); }
                                },
								3 => ws.send(Message::Text(json!({"op":6,"d":{"t":event["d"]["t"]}}).to_string().into())).await.unwrap(),
								5 | 12 => {},
								op => panic!("unexpected test signaling opcode {op}"),
							}
						},
                        _ = media.tick(), if client.is_some() => {
                            for source in [77u32,88] {
                                if source == 88 && !sequence.is_multiple_of(2) { continue; }
                                let mut header = [0;12]; header[0]=0x80;header[1]=120;
                                header[2..4].copy_from_slice(&(if source==88 {sequence/2} else {sequence}).to_be_bytes());
                                header[4..8].copy_from_slice(&(u32::from(sequence)*960).to_be_bytes());
                                header[8..12].copy_from_slice(&source.to_be_bytes());
                                let wire=encryption.seal(&header,&davey::OPUS_SILENCE_PACKET).unwrap();
                                udp.send_to(&wire,client.unwrap()).await.unwrap();
                            }
                            sequence=sequence.wrapping_add(1);
                        },
						received = udp.recv_from(&mut packet) => {
							let (length, address) = received.unwrap();
                            client = Some(address);
							if length == 74 {
								packet[..4].copy_from_slice(&[0, 2, 0, 70]);
								packet[8..17].copy_from_slice(b"127.0.0.1");
								packet[72..74].copy_from_slice(&address.port().to_be_bytes());
							}
							udp.send_to(&packet[..length], address).await.unwrap();
						}
					}
				}
			});
			let credentials = VoiceConnection { mode: MediaMode::Stage, channel: Id(3), guild: Some(Id(30)), user: Id(1), peer: None,
				session: Secret::new("synthetic-session".into()).unwrap(), token: Secret::new("synthetic-token".into()).unwrap(), endpoint: "unused-in-loopback".into(), request: 1 };
			let (_capture, capture) = std::sync::mpsc::sync_channel(1);
			let (playback, _output) = std::sync::mpsc::sync_channel(1);
			let (controls, receive) = watch::channel(Controls { muted: true, ..Default::default() });
			let (send, measured) = tokio::sync::oneshot::channel();
			let send = std::sync::Mutex::new(Some(send));
			let client = tokio::spawn(run_inner(credentials, capture, playback, receive, None, None, None, None, move |status| {
				if let Status::Diagnostics(snapshot) = status {
					if snapshot.secure && snapshot.udp_ping.is_some() && snapshot.websocket_ping.is_some()
                        && snapshot.participants.len()==2 && snapshot.participants.iter().all(|p| p.audio.is_some_and(|a| a.decoded>0))
						&& let Some(send) = send.lock().unwrap().take() { let _ = send.send(snapshot); }
					// Failure to consume an advisory snapshot must not end a healthy call.
					return Err(());
				}
				Ok(())
			}, Identity::generate(), format!("ws://{address}/?v=8"), true));
			let snapshot = measured.await.unwrap();
			assert_eq!(snapshot.kind, ConnectionKind::Call);
			assert!(snapshot.sent.packets >= 2 && snapshot.received.packets >= 2);
			assert!(snapshot.sent.bytes >= 82 && snapshot.received.bytes >= 82);
			assert!(snapshot.udp_ping.unwrap().fresh(std::time::Instant::now()).is_some());
			assert!(snapshot.websocket_ping.unwrap().fresh(std::time::Instant::now()).is_some());
			assert_eq!(snapshot.media.authentication_failures, 0);
			assert!(snapshot.reported_loss.is_none());
            let first = snapshot.participants.iter().find(|p|p.user==2).unwrap().audio.unwrap();
            let second = snapshot.participants.iter().find(|p|p.user==3).unwrap().audio.unwrap();
            assert!(first.packets.received.packets>=second.packets.received.packets && second.packets.received.packets>0);
            assert!(first.packets.bitrate>0 && second.packets.bitrate>0);
            assert_eq!(first.decoder_errors+second.decoder_errors,0);
			drop(controls);
			assert_eq!(client.await.unwrap(), Ok(()));
			server.abort();
		}).await.unwrap();
	}

	#[test]
	fn screen_announcements_publish_selected_peak_and_resolved_geometry() {
		use model::voice_settings::VideoBandwidth;
		let settings = crate::screen::Settings {
			source: crate::screen::SourceId::Display(1),
			width: 2560,
			height: 1440,
			fps: 60,
			cursor: true,
			audio: false,
		};
		for bandwidth in VideoBandwidth::ALL {
			let output = crate::screen::publish_output(
				&std::sync::Mutex::new(None),
				settings,
				(3840, 2160),
				&AtomicBool::new(true),
				&AtomicBool::new(false),
				&std::sync::atomic::AtomicU32::new(0),
				bandwidth,
			)
			.unwrap();
			let announcement = screen_announcement(output, 1, 2, 3);
			let stream = &announcement["d"]["streams"][0];
			assert_eq!(
				stream["max_bitrate"],
				bandwidth.rates(2560, 1440, 60).maximum
			);
			assert_eq!(stream["max_resolution"]["width"], 2560);
			assert_eq!(stream["max_resolution"]["height"], 1440);
			assert_eq!(stream["max_framerate"], 60);
		}
	}

	#[tokio::test]
	async fn udp_send_errors_drop_datagrams_without_waiting_and_recover() {
		let receiver = UdpSocket::bind("127.0.0.1:0").await.unwrap();
		let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
		sender
			.connect(receiver.local_addr().unwrap())
			.await
			.unwrap();
		sender.writable().await.unwrap();
		let mut failures = UdpFailures::default();
		// An oversized datagram gives a real socket error without needing a live outage.
		let invalid = vec![0; 65_536];
		assert_eq!(
			failures.send(&sender, &invalid, "outage"),
			Ok(Datagram::Dropped)
		);
		assert!(failures.0.is_some());
		failures.0 = Some(Instant::now() - UDP_OUTAGE);
		assert_eq!(failures.send(&sender, &invalid, "outage"), Err("outage"));
		assert_eq!(
			failures.send(&sender, b"recovered", "outage"),
			Ok(Datagram::Sent)
		);
		assert!(failures.0.is_none());
		let mut packet = [0; 16];
		let length = timeout(Duration::from_secs(1), receiver.recv(&mut packet))
			.await
			.unwrap()
			.unwrap();
		assert_eq!(&packet[..length], b"recovered");
	}

	#[test]
	fn a_locally_dropped_fragment_retires_the_incomplete_picture_and_repairs() {
		for dropped in 0..3 {
			let now = Instant::now();
			let mut outgoing = crate::video::Pacer::new();
			let mut history = crate::video::History::default();
			let packets = (0..3u16)
				.map(|sequence| {
					let mut header = [0; 12];
					header[2..4].copy_from_slice(&sequence.to_be_bytes());
					crate::video::Packet {
						header,
						payload: vec![0; 100],
					}
				})
				.collect();
			outgoing.queue(packets, now);
			let progress = crate::screen::Progress::default();
			let mut watch = StreamSendWatch::default();
			let had_picture = !outgoing.is_empty();
			let mut calls = 0;
			let result =
				send_stream_batch(&mut outgoing, &mut history, now, 4_000_000, true, |_| {
					let result = if calls == dropped {
						Datagram::Dropped
					} else {
						Datagram::Sent
					};
					calls += 1;
					Ok(result)
				})
				.unwrap();
			assert_eq!(result, Datagram::Dropped);
			if watch.complete_picture(had_picture, !outgoing.is_empty(), result) {
				progress.transmitted(0);
			}
			assert_eq!(progress.snapshot().sent, 0);
			assert_eq!(calls, dropped + 1);
			assert!(outgoing.is_empty());
			assert!(
				history.request(&[0, 1, 2], now),
				"all retired fragments must require a fresh keyframe"
			);
			assert!(!history.has_pending());
		}
	}

	#[test]
	fn sender_watch_bounds_first_keyframe_and_outstanding_work_but_allows_quiet_sources() {
		let now = Instant::now();
		let mut watch = StreamSendWatch::default();
		assert!(watch.check(true, true, None, false, now).is_ok());
		assert!(
			watch
				.check(true, true, None, false, now + STREAM_VIDEO_TIMEOUT)
				.is_err()
		);
		// An unfinished picker or security transition has its own clock.
		assert!(
			watch
				.check(false, true, None, false, now + STREAM_VIDEO_TIMEOUT)
				.is_ok()
		);
		let later = now + STREAM_VIDEO_TIMEOUT * 2;
		assert!(watch.check(true, true, None, false, later).is_ok());
		assert!(
			watch
				.check(true, false, None, false, later + STREAM_VIDEO_TIMEOUT * 10)
				.is_ok()
		);
		let pending = crate::screen::ProgressSnapshot {
			accepted: 2,
			produced: 1,
			pending_since: Some(now.into_std()),
			last_output: Some((later - Duration::from_secs(1)).into_std()),
			..Default::default()
		};
		// Continued output advances the watchdog even while lookahead remains queued.
		assert!(
			watch
				.check(true, false, Some(pending), false, later)
				.is_ok()
		);
		assert!(
			watch
				.check(
					true,
					false,
					Some(pending),
					false,
					later + STREAM_VIDEO_TIMEOUT
				)
				.is_err()
		);
		let blocked = crate::screen::ProgressSnapshot {
			operation: Some((crate::screen::NativeOperation::Encoding, now.into_std())),
			..Default::default()
		};
		assert!(
			watch
				.check(
					true,
					false,
					Some(blocked),
					false,
					now + STREAM_VIDEO_TIMEOUT
				)
				.is_err()
		);
		// A displayed static picture may leave priming duplicates in lookahead.
		// Counts alone must not turn that quiet source into a stalled stream.
		assert!(
			watch
				.check(
					true,
					false,
					Some(crate::screen::ProgressSnapshot {
						accepted: 5,
						produced: 1,
						last_output: Some(now.into_std()),
						..Default::default()
					}),
					false,
					later + STREAM_VIDEO_TIMEOUT * 100
				)
				.is_ok()
		);
		let mut wire = StreamSendWatch::default();
		assert!(wire.check(true, false, None, true, now).is_ok());
		assert!(
			wire.check(true, false, None, true, now + STREAM_VIDEO_TIMEOUT)
				.is_err()
		);
		assert!(wire.complete_picture(true, false, Datagram::Sent));
		assert!(
			wire.check(true, false, None, true, now + STREAM_VIDEO_TIMEOUT)
				.is_ok()
		);
	}

	#[test]
	fn sender_watch_restarts_at_announcements_but_not_at_keyframe_retries() {
		let now = Instant::now();
		let mut watch = StreamSendWatch::default();
		watch.announced(now);
		assert!(
			watch
				.check(true, true, None, false, now + Duration::from_secs(14))
				.is_ok()
		);
		// Both a resize and a completed security transition may be re-announced
		// before the timer sees enabled=false. Each new configuration gets 15s.
		for offset in [14, 30] {
			let changed = now + Duration::from_secs(offset);
			watch.announced(changed);
			for retry in [0, 5, 14] {
				assert!(!watch.complete_picture(true, false, Datagram::Dropped));
				assert!(
					watch
						.check(
							true,
							true,
							None,
							false,
							changed + Duration::from_secs(retry)
						)
						.is_ok()
				);
			}
			assert!(
				watch
					.check(true, true, None, false, changed + STREAM_VIDEO_TIMEOUT)
					.is_err()
			);
		}
	}

	#[test]
	fn transmission_progress_counts_only_complete_current_pictures() {
		let progress = crate::screen::Progress::default();
		progress.reset(7);
		let mut watch = StreamSendWatch::default();
		for (had_picture, pending, sent, generation, expected) in [
			(false, false, Datagram::Sent, 7, 0), // RTX-only wake.
			(true, true, Datagram::Sent, 7, 0),   // Part of a paced picture.
			(true, false, Datagram::Dropped, 7, 0),
			(true, false, Datagram::Sent, 6, 0), // Retired security generation.
			(true, false, Datagram::Sent, 7, 1),
		] {
			if watch.complete_picture(had_picture, pending, sent) {
				progress.transmitted(generation);
			}
			assert_eq!(progress.snapshot().sent, expected);
		}
	}

	#[test]
	fn decoder_cleanup_announcement_preserves_streams_and_partial_updates() {
		let (decoder, _) = spawn_decoder(Arc::new(|_| {})).unwrap();
		let mut receivers = Receivers::default();
		let streams = json!({"video_ssrc": 0, "streams": [
			{"ssrc": 700, "rtx_ssrc": 701},
			{"ssrc": 710, "rtx_ssrc": 711}
		]});
		announce_video(&mut receivers, &decoder, 7, &streams).unwrap();
		assert!(receivers.has_sources());
		assert_eq!(
			receivers.push(700, 1, 90, true, &[0x65, 1]),
			Some((7, vec![0, 0, 0, 1, 0x65, 1]))
		);
		// An absent list is a partial update, so other sources stay bound.
		announce_video(
			&mut receivers,
			&decoder,
			7,
			&json!({"video_ssrc": 710, "rtx_ssrc": 711}),
		)
		.unwrap();
		assert!(receivers.push(700, 2, 180, true, &[0x65, 3]).is_some());
		assert_eq!(
			receivers.restore_rtx(711, &mut vec![0, 4, 0x65]),
			Some((710, 4))
		);
		assert_eq!(
			receivers.restore_rtx(701, &mut vec![0, 4, 0x65]),
			Some((700, 4))
		);
		assert!(
			receivers
				.push(710, 1, 90, false, &[0x7c, 0x85, 1])
				.is_none()
		);
		announce_video(
			&mut receivers,
			&decoder,
			7,
			&json!({"video_ssrc": 710, "streams": [{"ssrc": 710, "rtx_ssrc": 711}]}),
		)
		.unwrap();
		assert!(receivers.push(700, 3, 270, true, &[0x65, 4]).is_none());
		assert!(receivers.restore_rtx(701, &mut vec![0, 4, 0x65]).is_none());
		assert_eq!(
			receivers.push(710, 2, 90, true, &[0x7c, 0x45, 2]),
			Some((7, vec![0, 0, 0, 1, 0x65, 1, 2]))
		);
		assert_eq!(receivers.keyframe_requests().collect::<Vec<_>>(), vec![710]);
		announce_video(
			&mut receivers,
			&decoder,
			7,
			&json!({"video_ssrc": 720, "streams": []}),
		)
		.unwrap();
		assert!(receivers.push(710, 3, 180, true, &[0x65, 4]).is_none());
		assert_eq!(receivers.keyframe_requests().collect::<Vec<_>>(), vec![720]);
		announce_video(
			&mut receivers,
			&decoder,
			7,
			&json!({"video_ssrc": 0, "streams": []}),
		)
		.unwrap();
		assert!(!receivers.has_sources());
		assert!(receivers.push(710, 5, 270, true, &[0x65, 4]).is_none());
	}

	#[test]
	fn a_stall_asks_every_announced_sender_for_a_keyframe() {
		let mut metrics =
			crate::diagnostics::Metrics::new(crate::diagnostics::Scope::StreamReceive);
		let mut watch = VideoWatch::new();
		let mut receivers = Receivers::default();
		let (decoder, _lost) =
			crate::video_receive::spawn_decoder(std::sync::Arc::new(|_| {})).expect("decoder");
		let later = Instant::now() + VIDEO_STALL * 2;
		// No announced source yet: elapsed time alone must not manufacture a request.
		assert!(!watch.tick(&mut metrics, &mut receivers, Some(&decoder), later));
		assert!(!receivers.awaiting());
		// Without a decoder there is nothing to keep alive, so no request is made either.
		receivers.announce(9, 900).unwrap();
		assert!(!watch.tick(&mut metrics, &mut receivers, None, later));
		receivers.remove(9);
		receivers.announce(7, 700).unwrap();
		receivers.announce(8, 800).unwrap();
		// A delivered keyframe from each sender clears what announce owed.
		for ssrc in [700, 800] {
			assert!(receivers.push(ssrc, 1, 900, true, &[0x65, 1]).is_some());
		}
		assert!(receivers.accept(7, true) && receivers.accept(8, true));
		assert!(!receivers.awaiting());
		assert!(!watch.tick(&mut metrics, &mut receivers, Some(&decoder), later));
		// Video stops with nothing marked lost; only the elapsed-time path can recover it.
		assert!(watch.tick(
			&mut metrics,
			&mut receivers,
			Some(&decoder),
			later + VIDEO_STALL * 2
		));
		assert_eq!(
			receivers.keyframe_requests().collect::<Vec<_>>(),
			vec![700, 800]
		);
	}

	#[test]
	fn an_active_camera_does_not_mask_another_senders_stall() {
		let mut metrics = crate::diagnostics::Metrics::new(crate::diagnostics::Scope::Transport);
		let mut watch = VideoWatch::new();
		let mut receivers = Receivers::default();
		let (decoder, _) = spawn_decoder(Arc::new(|_| {})).unwrap();
		for (user, ssrc) in [(7, 700), (8, 800)] {
			receivers.announce(user, ssrc).unwrap();
			assert!(receivers.accept(user, true));
		}
		retain_sources(&decoder, &receivers);
		let alice = decoder.source_lifetime(7).unwrap();
		let bob = decoder.source_lifetime(8).unwrap();
		alice.pictures.store(1, Ordering::Relaxed);
		bob.pictures.store(1, Ordering::Relaxed);
		decoder.counters.pictures.store(2, Ordering::Relaxed);
		let start = Instant::now();
		assert!(!watch.tick(&mut metrics, &mut receivers, Some(&decoder), start));
		for step in 1..=10 {
			bob.pictures.fetch_add(1, Ordering::Relaxed);
			decoder.counters.pictures.fetch_add(1, Ordering::Relaxed);
			let stalled = watch.tick(
				&mut metrics,
				&mut receivers,
				Some(&decoder),
				start + Duration::from_millis(step * 500),
			);
			assert_eq!(stalled, step >= 2);
			assert_eq!(
				receivers.keyframe_requests().collect::<Vec<_>>(),
				if step >= 2 { vec![700] } else { vec![] }
			);
		}
		assert!(receivers.accept(7, true));
		alice.pictures.fetch_add(1, Ordering::Relaxed);
		bob.pictures.fetch_add(1, Ordering::Relaxed);
		decoder.counters.pictures.fetch_add(2, Ordering::Relaxed);
		assert!(!watch.tick(
			&mut metrics,
			&mut receivers,
			Some(&decoder),
			start + Duration::from_secs(6)
		));
		assert!(!receivers.awaiting());
	}

	#[test]
	fn source_replacement_and_removal_retire_old_picture_progress() {
		let mut metrics = crate::diagnostics::Metrics::new(crate::diagnostics::Scope::Transport);
		let mut watch = VideoWatch::new();
		let mut receivers = Receivers::default();
		let (decoder, _) = spawn_decoder(Arc::new(|_| {})).unwrap();
		for (user, ssrc) in [(7, 700), (8, 800)] {
			announce_video(
				&mut receivers,
				&decoder,
				user,
				&json!({"video_ssrc":ssrc,"streams":[]}),
			)
			.unwrap();
			assert!(receivers.accept(user, true));
		}
		let queue = &decoder;
		let bob = queue.source_lifetime(8).unwrap();
		let mut alice = queue.source_lifetime(7).unwrap();
		let mut now = Instant::now();
		assert!(!watch.tick(&mut metrics, &mut receivers, Some(queue), now));
		for ssrc in 701..=732 {
			announce_video(
				&mut receivers,
				&decoder,
				7,
				&json!({"video_ssrc":ssrc,"streams":[]}),
			)
			.unwrap();
			let replacement = queue.source_lifetime(7).unwrap();
			assert!(!Arc::ptr_eq(&alice, &replacement));
			assert_eq!(replacement.pictures.load(Ordering::Relaxed), 0);
			assert!(receivers.accept(7, true));
			// A callback retained by the old decoder must not count for the new source.
			alice.pictures.fetch_add(100, Ordering::Relaxed);
			bob.pictures.fetch_add(1, Ordering::Relaxed);
			now += VIDEO_STALL * 2;
			assert!(!watch.tick(&mut metrics, &mut receivers, Some(queue), now));
			assert_eq!(watch.sources.len(), 2);
			bob.pictures.fetch_add(1, Ordering::Relaxed);
			now += VIDEO_STALL;
			assert!(watch.tick(&mut metrics, &mut receivers, Some(queue), now));
			assert_eq!(
				receivers.keyframe_requests().collect::<Vec<_>>(),
				vec![ssrc]
			);
			alice = replacement;
		}
		receivers.remove(7);
		retain_sources(queue, &receivers);
		assert!(queue.source_lifetime(7).is_none());
		bob.pictures.fetch_add(1, Ordering::Relaxed);
		now += VIDEO_STALL;
		assert!(!watch.tick(&mut metrics, &mut receivers, Some(queue), now));
		assert_eq!(watch.sources.len(), 1);
		announce_video(
			&mut receivers,
			&decoder,
			7,
			&json!({"video_ssrc":732,"streams":[]}),
		)
		.unwrap();
		assert!(!Arc::ptr_eq(&alice, &queue.source_lifetime(7).unwrap()));
		assert!(receivers.accept(7, true));
		bob.pictures.fetch_add(1, Ordering::Relaxed);
		now += VIDEO_STALL;
		assert!(!watch.tick(&mut metrics, &mut receivers, Some(queue), now));
		assert_eq!(watch.sources.len(), 2);
	}

	async fn receive_media(socket: &UdpSocket, packet: &mut [u8]) -> (usize, SocketAddr) {
		loop {
			let received = socket.recv_from(packet).await.unwrap();
			if received.0 != 8 {
				return received;
			}
			assert_eq!(&packet[..4], &[0x13, 0x37, 0xca, 0xfe]);
		}
	}
	#[test]
	fn unavailable_source_audio_discards_queued_and_retained_samples_before_reactivation() {
		use crate::screen::AudioStatus;
		for status in [
			AudioStatus::Disabled,
			AudioStatus::Pending,
			AudioStatus::Unavailable("Synthetic isolation failure"),
		] {
			let mut shared = StreamAudio::new().unwrap();
			let (send, mut receive) = tokio::sync::mpsc::channel(2);
			let now = Instant::now();
			shared
				.pending
				.extend_from_slice(&[0.75; STREAM_AUDIO_FRAME]);
			send.try_send(crate::screen::AudioChunk {
				samples: vec![0.75; STREAM_AUDIO_FRAME],
				epoch: 0,
			})
			.unwrap();
			assert!(shared.next(&mut receive, 0, status.active(), now).is_none());
			assert!(shared.pending.is_empty() && receive.is_empty());
			assert!(
				shared
					.next(&mut receive, 1, true, now + Duration::from_millis(20))
					.is_none()
			);
			send.try_send(crate::screen::AudioChunk {
				samples: vec![0.25; STREAM_AUDIO_FRAME],
				epoch: 1,
			})
			.unwrap();
			assert_eq!(
				shared.next(&mut receive, 1, true, now + Duration::from_millis(40)),
				Some([0.25; STREAM_AUDIO_FRAME])
			);
		}
	}

	#[test]
	fn stream_audio_is_bounded_paced_and_cleared_on_rekey_or_stall() {
		let start = Instant::now();
		let mut shared = StreamAudio {
			encoder: Encoder::new(48_000, Channels::Stereo, Application::Audio).unwrap(),
			pending: Vec::with_capacity(STREAM_AUDIO_PENDING),
			speaking: true,
			last_tick: start,
		};
		let (send, mut receive) = tokio::sync::mpsc::channel(16);
		let enqueue = |samples| {
			send.try_send(crate::screen::AudioChunk { samples, epoch: 0 })
				.unwrap()
		};
		// Preserve a batched callback in 20 ms frames instead of sending a burst.
		enqueue(
			[
				vec![0.25; STREAM_AUDIO_FRAME],
				vec![0.5; STREAM_AUDIO_FRAME],
			]
			.concat(),
		);
		assert_eq!(
			shared.next(&mut receive, 0, true, start).unwrap(),
			[0.25; STREAM_AUDIO_FRAME]
		);
		assert_eq!(
			shared
				.next(&mut receive, 0, true, start + Duration::from_millis(20))
				.unwrap(),
			[0.5; STREAM_AUDIO_FRAME]
		);
		assert!(
			shared
				.next(&mut receive, 0, true, start + Duration::from_millis(40))
				.is_none()
		);
		// Reject invalid PCM before it can reach Opus or grow the pending allocation.
		for chunk in [
			vec![0.0; 3],
			vec![f32::NAN; 2],
			vec![f32::INFINITY; 2],
			vec![0.0; crate::screen::MAX_AUDIO_SAMPLES + 2],
		] {
			enqueue(chunk);
		}
		assert!(
			shared
				.next(&mut receive, 0, true, start + Duration::from_millis(60))
				.is_none()
		);
		for _ in 0..16 {
			enqueue(vec![2.0; crate::screen::MAX_AUDIO_SAMPLES]);
		}
		assert_eq!(
			shared
				.next(&mut receive, 0, true, start + Duration::from_millis(80))
				.unwrap(),
			[1.0; STREAM_AUDIO_FRAME]
		);
		assert_eq!(
			shared.pending.len(),
			STREAM_AUDIO_PENDING - STREAM_AUDIO_FRAME
		);
		assert_eq!(shared.pending.capacity(), STREAM_AUDIO_PENDING);
		enqueue(vec![0.75; STREAM_AUDIO_FRAME]);
		assert!(
			shared
				.next(&mut receive, 0, true, start + Duration::from_millis(180))
				.is_none()
		);
		assert!(shared.pending.is_empty());
		assert!(receive.is_empty());
		assert!(!shared.speaking);
		enqueue(vec![0.75; STREAM_AUDIO_FRAME]);
		assert!(
			shared
				.next(&mut receive, 0, false, start + Duration::from_millis(200))
				.is_none()
		);
		assert!(receive.is_empty());
		// No tick is required between invalidation and the next secure epoch.
		shared
			.pending
			.extend_from_slice(&[0.75; STREAM_AUDIO_FRAME]);
		shared.speaking = true;
		enqueue(vec![0.75; STREAM_AUDIO_FRAME]);
		let (frames_send, frames) = tokio::sync::mpsc::channel(3);
		let mut video = Some(crate::screen::Video {
			progress: Arc::default(),
			video_settings: VideoSettings::default(),
			output: Arc::new(std::sync::Mutex::new(Some(crate::screen::Output {
				source_dimensions: (1280, 720),
				rates: model::voice_settings::VideoBitrate::for_dimensions(1280, 720),
				settings: crate::screen::Settings {
					source: crate::screen::SourceId::Display(1),
					width: 1280,
					height: 720,
					fps: 30,
					cursor: true,
					audio: true,
				},
				generation: 0,
			}))),
			frames,
			ready: Arc::new(AtomicBool::new(true)),
			keyframe: Arc::new(AtomicBool::new(false)),
			bitrate: Arc::new(std::sync::atomic::AtomicU32::new(4_000_000)),
			audio_epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
			audio_status: Arc::new(std::sync::Mutex::new(crate::screen::AudioStatus::System)),
			audio: Some(receive),
		});
		let mut shared = Some(shared);
		invalidate_stream(&mut video, &mut shared);
		let video = video.as_mut().unwrap();
		assert!(!video.ready.load(Ordering::Acquire));
		assert!(video.keyframe.load(Ordering::Acquire));
		let shared = shared.as_mut().unwrap();
		assert!(shared.pending.is_empty());
		assert!(!shared.speaking);
		assert!(video.audio.as_ref().unwrap().is_empty());
		let epoch = video.audio_epoch.load(Ordering::Acquire);
		assert_eq!(epoch, 1);
		// An in-flight capture can finish after the flush and readiness resumes.
		video.ready.store(true, Ordering::Release);
		// A delayed IDR can complete after the queue flush, including one already
		// restarted for a PLI before this security transition.
		frames_send
			.try_send(crate::screen::EncodedFrame {
				data: vec![0, 0, 1, 0x65, 7],
				timestamp: 9000,
				keyframe: true,
				codec: VideoCodec::H264,
				epoch: 1,
				reset_generation: 0,
				geometry_generation: 0,
			})
			.unwrap();
		let mut delayed = video.frames.try_recv().unwrap();
		assert!(!screen_frame_current(video, &delayed));
		delayed.reset_generation = epoch;
		delayed.epoch = 2;
		assert!(screen_frame_current(video, &delayed));
		let old = video.output().unwrap();
		video.output.lock().unwrap().as_mut().unwrap().generation = old.generation + 1;
		assert!(!screen_frame_current(video, &delayed));
		delayed.geometry_generation = old.generation + 1;
		assert!(screen_frame_current(video, &delayed));
		video.output.lock().unwrap().as_mut().unwrap().generation = old.generation + 2;
		assert!(!screen_frame_current(video, &delayed)); // Returning to the same dimensions is still a new generation.

		enqueue(vec![0.75; STREAM_AUDIO_FRAME]);
		assert!(
			shared
				.next(
					video.audio.as_mut().unwrap(),
					epoch,
					true,
					start + Duration::from_millis(220)
				)
				.is_none()
		);
		send.try_send(crate::screen::AudioChunk {
			samples: vec![0.25; STREAM_AUDIO_FRAME],
			epoch,
		})
		.unwrap();
		assert_eq!(
			shared
				.next(
					video.audio.as_mut().unwrap(),
					epoch,
					true,
					start + Duration::from_millis(240)
				)
				.unwrap(),
			[0.25; STREAM_AUDIO_FRAME]
		);

		{
			let mut audio = Some(StreamAudio {
				encoder: Encoder::new(48_000, Channels::Stereo, Application::Audio).unwrap(),
				pending: Vec::with_capacity(STREAM_AUDIO_PENDING),
				speaking: false,
				last_tick: Instant::now(),
			});
			assert!(soundshare_announcement(&mut audio, 42, false).is_none());
			let event = soundshare_announcement(&mut audio, 42, true).unwrap();
			assert_eq!(
				event,
				json!({"op":5,"d":{"speaking":2,"delay":0,"ssrc":42}})
			);
			assert!(audio.as_ref().unwrap().speaking);
			let stopped = soundshare_unavailable(&mut audio, 42).unwrap();
			assert_eq!(
				stopped,
				json!({"op":5,"d":{"speaking":0,"delay":0,"ssrc":42}})
			);
			assert!(!audio.as_ref().unwrap().speaking);
			assert!(audio.as_ref().unwrap().pending.is_empty());
			assert!(soundshare_unavailable(&mut audio, 42).is_none());
		}
	}
	#[test]
	fn discovery_probes_have_a_fixed_budget_without_catch_up() {
		let start = Instant::now();
		let mut w = DiscoveryWindow::new(start);
		for (ms, expected) in [
			(0, true),
			(1, false),
			(2000, true),
			(5999, true),
			(6000, false),
			(7999, true),
		] {
			assert_eq!(
				w.due(start + Duration::from_millis(ms), "timeout"),
				Ok(expected)
			);
		}
		assert_eq!(
			w.due(start + Duration::from_secs(8), "timeout"),
			Err("timeout")
		);
	}
	#[test]
	fn validated_endpoints_discovery_and_real_opus() {
		assert_eq!(
			endpoint("voice-1.discord.media:443").as_deref(),
			Ok("wss://voice-1.discord.media/?v=8")
		);
		assert_eq!(
			endpoint("wss://voice-1.discord.media:443/").as_deref(),
			Ok("wss://voice-1.discord.media/?v=8")
		);
		assert_eq!(
			endpoint("rtc.discord.media:443/synthetic-room-path").as_deref(),
			Ok("wss://rtc.discord.media/synthetic-room-path?v=8")
		);
		assert_eq!(
			endpoint("//voice-1.discord.media:443/").as_deref(),
			Ok("wss://voice-1.discord.media/?v=8")
		);
		assert_eq!(
			endpoint("wss://voice-1.discord.media:8443/voice%2Fsession").as_deref(),
			Ok("wss://voice-1.discord.media:8443/voice%2Fsession?v=8")
		);
		for bad in [
			"",
			"   ",
			"127.0.0.1",
			"discord.media",
			".discord.media",
			"a..discord.media",
			"/voice.discord.media",
			"voice.discord.media.evil.test",
			"evil.test/voice.discord.media",
			"//voice.discord.media.evil.test/voice",
			"ws://voice.discord.media/voice",
			"https://voice.discord.media/voice",
			"voice.dis\ncord.media/voice",
			"voice.discord.media\\voice",
			"token@voice.discord.media",
			"voice.discord.media?token=x",
			"voice.discord.media/voice#fragment",
		] {
			assert!(endpoint(bad).is_err(), "{bad:?} should be rejected");
		}
		assert!(endpoint(&format!("voice.discord.media/{}", "a".repeat(256))).is_err());
		assert!(!public_ip("127.0.0.1".parse().unwrap()));
		assert!(!public_ip("192.168.1.1".parse().unwrap()));
		let mut reply = [0; 74];
		reply[..4].copy_from_slice(&[0, 2, 0, 70]);
		reply[4..8].copy_from_slice(&42u32.to_be_bytes());
		reply[8..17].copy_from_slice(b"127.0.0.1");
		reply[72..].copy_from_slice(&1234u16.to_be_bytes());
		assert_eq!(discovery(&reply, 42).unwrap().1, 1234);
		assert!(discovery(&reply, 43).is_err());
		let mut encoder = Encoder::new(48_000, Channels::Stereo, Application::Voip).unwrap();
		let mut decoder = Decoder::new(48_000, Channels::Mono).unwrap();
		let input = std::array::from_fn::<_, 1920, _>(|i| ((i / 2) as f32 * 0.06).sin() * 0.2);
		let mut encoded = [0; 1275];
		let length = encoder.encode_float(&input, &mut encoded).unwrap();
		let mut output = [0.0; 960];
		assert_eq!(
			decoder
				.decode_float(&encoded[..length], &mut output, false)
				.unwrap(),
			960
		);
		assert!(output.iter().any(|sample| sample.abs() > 0.01));

		{
			assert!(video_negotiated(
				&json!({"video_codec":"H264"}),
				VideoCodec::H264
			));
			assert!(!video_negotiated(
				&json!({"video_codec":"VP8"}),
				VideoCodec::H264
			));
			assert!(!video_negotiated(
				&json!({"sdp":"a=rtpmap:101 H264/90000\\r\\n"}),
				VideoCodec::H264
			));
		}
	}
	#[tokio::test]
	async fn local_voice_websocket_udp_dave_and_opus_exchange() {
		local_voice_exchange(false).await;
	}
	#[test]
	fn outgoing_codec_offers_never_claim_unsupported_decoders_or_h264_fallback() {
		for codec in [VideoCodec::H264, VideoCodec::H265, VideoCodec::Av1] {
			let send_only = offered_codecs(Some(codec), false);
			assert_eq!(send_only.len(), 2);
			assert_eq!(send_only[1]["name"], crate::video::codec_name(codec));
			assert_eq!(send_only[1]["encode"], true);
			assert_eq!(send_only[1]["decode"], false);
			let duplex = offered_codecs(Some(codec), true);
			assert_eq!(duplex[1]["decode"], true);
			assert_eq!(duplex.len(), 4);
			if codec != VideoCodec::H264 {
				assert_eq!(duplex.len(), 4);
				assert_eq!(duplex[2]["name"], "H264");
				assert_eq!(duplex[2]["encode"], false);
				assert_eq!(duplex[2]["decode"], true);
				assert!(!video_negotiated(&json!({"video_codec":"H264"}), codec));
			}
			assert!(video_negotiated(
				&json!({"video_codec":crate::video::codec_name(codec)}),
				codec
			));
			assert!(!video_negotiated(&json!({}), codec));
		}
		let receive_only = offered_codecs(None, true);
		assert_eq!(receive_only.len(), 4);
		assert_eq!(receive_only[1]["name"], "H264");
		assert_eq!(receive_only[1]["encode"], false);
		assert_eq!(receive_only[1]["decode"], true);
		assert_eq!(offered_codecs(None, false).len(), 1);
	}
	#[tokio::test]
	async fn local_guild_voice_waiting_mixed_audio_and_resume() {
		local_voice_exchange(true).await;
	}
	async fn local_voice_exchange(guild: bool) {
		use client_core::voice::Secret;
		use model::Id;
		use tokio::net::TcpListener;
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let address = listener.local_addr().unwrap();
		let mut routed =
			url::Url::parse(&endpoint("rtc.discord.media:443/synthetic-room-path").unwrap())
				.unwrap();
		// Redirect only the synthetic socket's authority to loopback. Keep the
		// production normalizer's path/query through both Identify and Resume.
		routed.set_scheme("ws").unwrap();
		routed.set_host(Some("127.0.0.1")).unwrap();
		routed.set_port(Some(address.port())).unwrap();
		let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
		let port = udp.local_addr().unwrap().port();
		let (done_tx, done_rx) = tokio::sync::oneshot::channel();
		let (captured_tx, mut captured_rx) = tokio::sync::oneshot::channel();
		let (waiting_tx, waiting_rx) = tokio::sync::oneshot::channel();
		let (heard_tx, heard_rx) = tokio::sync::oneshot::channel();
		let (resumed_tx, resumed_rx) = tokio::sync::oneshot::channel();
		let server = tokio::spawn(async move {
			#[allow(clippy::result_large_err)]
			// Tungstenite fixes this callback's error response type.
			let check_route =
				|request: &tokio_tungstenite::tungstenite::handshake::server::Request,
				 response: tokio_tungstenite::tungstenite::handshake::server::Response| {
					assert_eq!(request.uri().path(), "/synthetic-room-path");
					assert_eq!(request.uri().query(), Some("v=8"));
					Ok(response)
				};
			let (tcp, _) = listener.accept().await.unwrap();
			let mut ws = tokio_tungstenite::accept_hdr_async(tcp, check_route)
				.await
				.unwrap();
			let identify = ws.next().await.unwrap().unwrap().into_text().unwrap();
			let identify: Value = serde_json::from_str(&identify).unwrap();
			assert_eq!(identify["op"], 0);
			assert_eq!(identify["d"]["server_id"], if guild { "30" } else { "3" });
			assert_eq!(identify["d"]["max_dave_protocol_version"], 1);
			assert_eq!(identify["d"]["video"], true);
			ws.send(Message::Text(
				json!({"op":8,"d":{"heartbeat_interval":5000}})
					.to_string()
					.into(),
			))
			.await
			.unwrap();
			ws.send(Message::Text(
				json!({"op":2,"d":{"ssrc":42,"ip":"127.0.0.1","port":port,"modes":[MODE]}})
					.to_string()
					.into(),
			))
			.await
			.unwrap();
			loop {
				let event: Value =
					serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap())
						.unwrap();
				if event["op"] == 3 {
					ws.send(Message::Text(
						json!({"op":6,"d":{"t":event["d"]["t"]}}).to_string().into(),
					))
					.await
					.unwrap();
					continue;
				}
				assert_eq!(event["op"], 12);
				assert_eq!(event["d"]["audio_ssrc"], 42);
				assert_eq!(event["d"]["video_ssrc"], 0);
				assert_eq!(event["d"]["streams"], json!([]));
				break;
			}
			let mut probe = [0; 4096];
			let (n, client) = udp.recv_from(&mut probe).await.unwrap();
			assert_eq!(n, 74);
			if guild {
				// Drop the first discovery request and race unrelated UDP ahead of the reply.
				let original = probe[..74].to_vec();
				udp.send_to(&[0; 8], client).await.unwrap();
				let (n, peer) = udp.recv_from(&mut probe).await.unwrap();
				assert_eq!((peer, &probe[..n]), (client, original.as_slice()));
			}
			probe[..4].copy_from_slice(&[0, 2, 0, 70]);
			probe[8..17].copy_from_slice(b"127.0.0.1");
			probe[72..74].copy_from_slice(&client.port().to_be_bytes());
			udp.send_to(&probe[..74], client).await.unwrap();
			let delivery = crate::test_mls::Delivery::new();
			let mut bob = Dave::new(2, (!guild).then_some(1), 3).unwrap();
			bob.session.set_external_sender(&delivery.external).unwrap();
			let mut charlie = Dave::new(4, None, 3).unwrap();
			if guild {
				bob.connect(&[1, 2, 4]).unwrap();
				charlie
					.session
					.set_external_sender(&delivery.external)
					.unwrap();
				charlie.connect(&[1, 2, 4]).unwrap();
				let (commit, welcome) = delivery.add(&mut bob, &charlie.key_package().unwrap());
				bob.group_changed(29, &[&[0, 0], commit.as_slice()].concat())
					.unwrap();
				charlie
					.group_changed(30, &[&[0, 0], welcome.as_slice()].concat())
					.unwrap();
			}
			loop {
				let message = ws.next().await.unwrap().unwrap();
				let event: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
				if event["op"] == 3 {
					ws.send(Message::Text(
						json!({"op":6,"d":{"t":event["d"]["t"]}}).to_string().into(),
					))
					.await
					.unwrap();
					continue;
				}
				assert_eq!(event["op"], 1);
				assert_eq!(event["d"]["data"]["mode"], MODE);
				break;
			}
			let mut external = vec![0, 1, 25];
			external.extend(&delivery.external);
			ws.send(Message::Binary(external.into())).await.unwrap();
			ws.send(Message::Text(
				json!({"op":4,"d":{"mode":MODE,"secret_key":vec![7;32],"dave_protocol_version":1}})
					.to_string()
					.into(),
			))
			.await
			.unwrap();
			if !guild {
				// Discord announces the already connected DM peer to the joiner before any welcome.
				ws.send(Message::Text(
					json!({"op":11,"d":{"user_ids":["1","2"]}})
						.to_string()
						.into(),
				))
				.await
				.unwrap();
			}
			let mut audio_announced = false;
			let package = loop {
				match ws.next().await.unwrap().unwrap() {
					Message::Binary(bytes) => {
						assert!(audio_announced);
						break bytes;
					}
					Message::Text(text) => {
						let value: Value = serde_json::from_str(&text).unwrap();
						if value["op"] == 5 {
							assert_eq!(value["d"]["speaking"], 0);
							assert_eq!(value["d"]["ssrc"], 42);
							audio_announced = true;
							continue;
						}
						assert_eq!(value["op"], 3);
						ws.send(Message::Text(
							json!({"op":6,"d":{"t":value["d"]["t"]}}).to_string().into(),
						))
						.await
						.unwrap();
					}
					_ => panic!("unexpected test client frame"),
				}
			};
			assert_eq!(package[0], 26);
			if guild {
				ws.send(Message::Text(
					json!({"op":21,"d":{"protocol_version":1,"transition_id":0}})
						.to_string()
						.into(),
				))
				.await
				.unwrap();
				waiting_rx.await.unwrap();
				// Even queued synthetic capture cannot leave while the empty room lacks media keys.
				assert!(
					timeout(Duration::from_millis(80), receive_media(&udp, &mut probe))
						.await
						.is_err()
				);
				ws.send(Message::Text(
					json!({"op":11,"d":{"user_ids":["1","2","4"]}})
						.to_string()
						.into(),
				))
				.await
				.unwrap();
				let proposal = delivery.add_proposal(&bob, &package);
				charlie.proposals(&proposal).unwrap();
			}
			let (commit, welcome) = delivery.add(&mut bob, &package);
			let mut committed = vec![0, 0];
			committed.extend(commit);
			bob.group_changed(29, &committed).unwrap();
			if guild {
				charlie.group_changed(29, &committed).unwrap();
			}
			assert!(bob.ready);
			let mut welcome_frame = vec![0, 2, 30, 0, 0];
			welcome_frame.extend(welcome);
			ws.send(Message::Binary(welcome_frame.into()))
				.await
				.unwrap();
			// Exercise media readiness after a scheduling gap while the fixture
			// supplies continuous capture and fences signaling before UDP.
			std::thread::sleep(Duration::from_millis(100));
			ws.send(Message::Text(
				json!({"op":5,"seq":3,"d":{"user_id":"2","ssrc":43,"speaking":1}})
					.to_string()
					.into(),
			))
			.await
			.unwrap();
			if guild {
				ws.send(Message::Text(
					json!({"op":5,"seq":4,"d":{"user_id":"4","ssrc":44,"speaking":1}})
						.to_string()
						.into(),
				))
				.await
				.unwrap();
			}
			// Fence the SSRC announcements before UDP can race ahead of signaling.
			ws.send(Message::Ping(b"announced".to_vec().into()))
				.await
				.unwrap();
			loop {
				match ws.next().await.unwrap().unwrap() {
					Message::Pong(data) if data.as_ref() == b"announced" => break,
					Message::Text(text) => {
						let event: Value = serde_json::from_str(&text).unwrap();
						if event["op"] == 3 {
							ws.send(Message::Text(
								json!({"op":6,"d":{"t":event["d"]["t"]}}).to_string().into(),
							))
							.await
							.unwrap();
						} else {
							assert_eq!(event["op"], 5);
						}
					}
					_ => panic!("unexpected test client frame before SSRC acknowledgement"),
				}
			}
			let (length, _) = receive_media(&udp, &mut probe).await;
			let mut transport = Encryption::new(&[7; 32]);
			let opened = transport.open(&probe[..length]).unwrap();
			let (ssrc, ciphertext) = (opened.ssrc, opened.payload);
			assert_eq!(ssrc, 42);
			let encoded = bob
				.session
				.decrypt(1, davey::MediaType::AUDIO, &ciphertext)
				.unwrap();
			let mut decoder = Decoder::new(48_000, Channels::Mono).unwrap();
			let mut out = [0.0; 960];
			assert_eq!(
				decoder.decode_float(&encoded, &mut out, false).unwrap(),
				960
			);
			assert!(out.iter().any(|s| s.abs() > 0.01));
			captured_tx.send(()).unwrap();
			let mut encoder = Encoder::new(48_000, Channels::Mono, Application::Voip).unwrap();
			let mut encoded = [0; 1275];
			let length = encoder.encode_float(&out, &mut encoded).unwrap();
			let encrypted = bob.session.encrypt_opus(&encoded[..length]).unwrap();
			let header = [0x80, 120, 0, 1, 0, 0, 0, 1, 0, 0, 0, 43];
			let packet = transport.seal(&header, &encrypted).unwrap();
			udp.send_to(&packet, client).await.unwrap();
			if guild {
				let encrypted = charlie.session.encrypt_opus(&encoded[..length]).unwrap();
				let mut header = header;
				header[11] = 44;
				let packet = transport.seal(&header, &encrypted).unwrap();
				udp.send_to(&packet, client).await.unwrap();
			}
			// Resume only after the client has actually played the initial remote audio.
			heard_rx.await.unwrap();
			if guild {
				ws.send(Message::Close(Some(
					tokio_tungstenite::tungstenite::protocol::CloseFrame {
						code: 4015.into(),
						reason: "synthetic server restart".into(),
					},
				)))
				.await
				.unwrap();
			}
			drop(ws);
			let (tcp, _) = listener.accept().await.unwrap();
			let mut ws = tokio_tungstenite::accept_hdr_async(tcp, check_route)
				.await
				.unwrap();
			let resume: Value =
				serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
			assert_eq!(resume["op"], 7);
			assert_eq!(resume["d"]["seq_ack"], if guild { 4 } else { 3 });
			assert_eq!(resume["d"]["server_id"], if guild { "30" } else { "3" });
			ws.send(Message::Text(
				json!({"op":8,"d":{"heartbeat_interval":5000}})
					.to_string()
					.into(),
			))
			.await
			.unwrap();
			ws.send(Message::Text(json!({"op":9,"d":null}).to_string().into()))
				.await
				.unwrap();
			resumed_rx.await.unwrap();
			// A new encrypted frame after resume reuses the live MLS group, never its old nonce.
			let encrypted = bob.session.encrypt_opus(&encoded[..length]).unwrap();
			let mut header = header;
			header[3] = 2;
			let packet = transport.seal(&header, &encrypted).unwrap();
			udp.send_to(&packet, client).await.unwrap();
			done_rx.await.unwrap();
			if guild {
				ws.send(Message::Close(Some(
					tokio_tungstenite::tungstenite::protocol::CloseFrame {
						code: 4014.into(),
						reason: "synthetic terminal disconnect".into(),
					},
				)))
				.await
				.unwrap();
				// A terminal disconnect must never attempt another connection.
				assert!(
					timeout(Duration::from_millis(100), listener.accept())
						.await
						.is_err()
				);
			}
		});
		let credentials = VoiceConnection {
			mode: Default::default(),
			channel: Id(3),
			user: Id(1),
			peer: (!guild).then_some(Id(2)),
			guild: guild.then_some(Id(30)),
			session: Secret::new("synthetic-session".into()).unwrap(),
			token: Secret::new("synthetic-token".into()).unwrap(),
			endpoint: "not-used-in-test".into(),
			request: 1,
		};
		let (capture_tx, capture) = std::sync::mpsc::sync_channel(8);
		capture_tx
			.try_send(CapturedFrame {
				generation: 0,
				pcm: [0.25; 960],
			})
			.unwrap();
		let (playback, playback_rx) = std::sync::mpsc::sync_channel(8);
		let (control_tx, control_rx) = watch::channel(Controls::default());
		let (_camera_tx, camera_rx) = tokio::sync::mpsc::channel(1);
		let (status_tx, mut status_rx) = tokio::sync::mpsc::channel(8);
		let task = tokio::spawn(run_inner(
			credentials,
			capture,
			playback,
			control_rx,
			Some(camera_rx),
			None,
			None,
			None,
			move |status| match status {
				// Production hosts use a separate latest-value channel for diagnostics.
				Status::Diagnostics(_) => Ok(()),
				status => status_tx.try_send(status).map_err(|_| ()),
			},
			Identity::generate(),
			routed.into(),
			true,
		));
		let pcm = timeout(Duration::from_secs(10), async {
			assert!(matches!(
				status_rx.recv().await.unwrap(),
				Status::Connecting
			));
			assert!(matches!(
				status_rx.recv().await.unwrap(),
				Status::Discovering
			));
			assert!(matches!(status_rx.recv().await.unwrap(), Status::CameraAvailable(false)));
			assert!(matches!(
				status_rx.recv().await.unwrap(),
				Status::TransportReady
			));
			assert!(matches!(status_rx.recv().await.unwrap(), Status::Securing));
			let mut ready = 0;
			let mut heard = false;
			let mut waiting = false;
			let mut captured = false;
			let mut resumed_pcm = None;
			let mut waiting_tx = Some(waiting_tx);
			let mut heard_tx = Some(heard_tx);
			let mut resumed_tx = Some(resumed_tx);
			let mut capture_tick = tokio::time::interval(Duration::from_millis(20));
			capture_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
			loop {
				tokio::select! {
					status = status_rx.recv() => match status.unwrap() {
						Status::Ready { .. } => {
							ready += 1;
							if ready == 2 {
								// Discard first-session playback before allowing the peer's new frame.
								for _ in 0..8 {
									if playback_rx.try_recv().is_err() { break; }
								}
								resumed_tx.take().unwrap().send(()).unwrap();
							}
						}
						Status::RemoteAudio => {
							heard = true;
							if let Some(sender) = heard_tx.take() { sender.send(()).unwrap(); }
						}
						Status::WaitingForPeer => {
							waiting = true;
							if let Some(sender) = waiting_tx.take() { sender.send(()).unwrap(); }
						}
						Status::Connecting | Status::Discovering | Status::Securing
						| Status::TransportReady | Status::Speaking(_) | Status::CameraAvailable(_) | Status::Diagnostics(_) => {}
                        Status::RemoteVideoFailed { error, .. } => panic!("remote video: {error}"),
					},
					result = &mut captured_rx, if !captured => {
						result.unwrap();
						captured = true;
					},
					_ = capture_tick.tick(), if ready > 0 => {
						// Model a bounded continuous microphone, not one frame discarded by a stall.
						if !captured {
							match capture_tx.try_send(CapturedFrame { generation: 0, pcm: std::array::from_fn(|i| (i as f32 * 0.06).sin() * 0.3) }) {
								Ok(()) | Err(std::sync::mpsc::TrySendError::Full(_)) => {}
								Err(std::sync::mpsc::TrySendError::Disconnected(_)) => panic!("test capture stopped before peer receipt"),
							}
						}
						if ready == 2 {
							resumed_pcm = playback_rx.try_recv().ok();
						}
					}
				}
				if ready == 2 && heard && captured && let Some(pcm) = resumed_pcm.take() {
					assert_eq!(waiting, guild);
					break pcm;
				}
			}
		})
		.await
		.unwrap();
		assert!(pcm.iter().any(|s| s.abs() > 0.01));
		if guild {
			done_tx.send(()).unwrap();
			assert_eq!(
				timeout(Duration::from_secs(2), task)
					.await
					.unwrap()
					.unwrap(),
				Err(CONNECTION_CLOSED)
			);
			drop(control_tx);
		} else {
			drop(control_tx);
			assert!(task.await.unwrap().is_ok());
			done_tx.send(()).unwrap();
		}
		server.await.unwrap();
	}

	#[tokio::test]
	async fn voice_close_4021_4022_are_terminal_and_own_opcode_13_is_close() {
		use client_core::voice::Secret;
		use model::Id;
		use tokio::net::TcpListener;
		enum Event {
			Close(u16),
			OwnDisconnect,
		}
		for (event, expected) in [
			(Event::Close(4021), DISCONNECTED_BY_DISCORD),
			(Event::Close(4022), DISCONNECTED_BY_DISCORD),
			(Event::Close(4014), CONNECTION_CLOSED),
			(Event::OwnDisconnect, CONNECTION_CLOSED),
		] {
			let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
			let address = listener.local_addr().unwrap();
			let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
			let port = udp.local_addr().unwrap().port();
			let (done_tx, done_rx) = tokio::sync::oneshot::channel();
			let server = tokio::spawn(async move {
				let (tcp, _) = listener.accept().await.unwrap();
				let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
				let _identify = ws.next().await.unwrap().unwrap();
				ws.send(Message::Text(
					json!({"op":8,"d":{"heartbeat_interval":5000}})
						.to_string()
						.into(),
				))
				.await
				.unwrap();
				ws.send(Message::Text(
					json!({"op":2,"d":{"ssrc":42,"ip":"127.0.0.1","port":port,"modes":[MODE]}})
						.to_string()
						.into(),
				))
				.await
				.unwrap();
				match event {
					Event::Close(code) => {
						ws.send(Message::Close(Some(
							tokio_tungstenite::tungstenite::protocol::CloseFrame {
								code: code.into(),
								reason: "synthetic close".into(),
							},
						)))
						.await
						.unwrap();
					}
					Event::OwnDisconnect => {
						ws.send(Message::Text(
							json!({"op":13,"d":{"user_id":"1"}}).to_string().into(),
						))
						.await
						.unwrap();
					}
				}
				let _ = done_rx.await;
			});
			let credentials = VoiceConnection {
				mode: Default::default(),
				channel: Id(3),
				user: Id(1),
				peer: None,
				guild: Some(Id(30)),
				session: Secret::new("synthetic-session".into()).unwrap(),
				token: Secret::new("synthetic-token".into()).unwrap(),
				endpoint: "not-used-in-test".into(),
				request: 1,
			};
			let (_capture_tx, capture) = std::sync::mpsc::sync_channel(1);
			let (playback, _playback_rx) = std::sync::mpsc::sync_channel(1);
			let (_control_tx, control_rx) = watch::channel(Controls::default());
			let result = timeout(
				Duration::from_secs(5),
				run_inner(
					credentials,
					capture,
					playback,
					control_rx,
					None,
					None,
					None,
					None,
					|_| Ok(()),
					Identity::generate(),
					format!("ws://{address}"),
					true,
				),
			)
			.await
			.unwrap();
			let _ = done_tx.send(());
			assert_eq!(result, Err(expected));
			server.await.unwrap();
		}
	}

	#[tokio::test]
	async fn local_voice_peer_disconnect_enters_waiting_without_timeout() {
		use client_core::voice::Secret;
		use model::Id;
		use tokio::net::TcpListener;
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let address = listener.local_addr().unwrap();
		let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
		let port = udp.local_addr().unwrap().port();
		let (waiting_peer_tx, waiting_peer_rx) = tokio::sync::oneshot::channel();
		let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();

		let server = tokio::spawn(async move {
			let (tcp, _) = listener.accept().await.unwrap();
			let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
			let _identify = ws.next().await.unwrap().unwrap();
			ws.send(Message::Text(
				json!({"op":8,"d":{"heartbeat_interval":5000}})
					.to_string()
					.into(),
			))
			.await
			.unwrap();
			ws.send(Message::Text(
				json!({"op":2,"d":{"ssrc":42,"ip":"127.0.0.1","port":port,"modes":[MODE]}})
					.to_string()
					.into(),
			))
			.await
			.unwrap();
			loop {
				let event: Value =
					serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap())
						.unwrap();
				if event["op"] == 3 {
					ws.send(Message::Text(
						json!({"op":6,"d":{"t":event["d"]["t"]}}).to_string().into(),
					))
					.await
					.unwrap();
					continue;
				}
				break;
			}
			let mut probe = [0; 4096];
			let (n, client) = udp.recv_from(&mut probe).await.unwrap();
			assert_eq!(n, 74);
			probe[..4].copy_from_slice(&[0, 2, 0, 70]);
			probe[8..17].copy_from_slice(b"127.0.0.1");
			probe[72..74].copy_from_slice(&client.port().to_be_bytes());
			udp.send_to(&probe[..74], client).await.unwrap();

			let delivery = crate::test_mls::Delivery::new();
			let mut bob = Dave::new(2, Some(1), 3).unwrap();
			bob.session.set_external_sender(&delivery.external).unwrap();

			loop {
				let message = ws.next().await.unwrap().unwrap();
				let event: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
				if event["op"] == 3 {
					ws.send(Message::Text(
						json!({"op":6,"d":{"t":event["d"]["t"]}}).to_string().into(),
					))
					.await
					.unwrap();
					continue;
				}
				break;
			}
			let mut external = vec![0, 1, 25];
			external.extend(&delivery.external);
			ws.send(Message::Binary(external.into())).await.unwrap();
			ws.send(Message::Text(
				json!({"op":4,"d":{"mode":MODE,"secret_key":vec![7;32],"dave_protocol_version":1}})
					.to_string()
					.into(),
			))
			.await
			.unwrap();
			ws.send(Message::Text(
				json!({"op":11,"d":{"user_ids":["1","2"]}})
					.to_string()
					.into(),
			))
			.await
			.unwrap();

			let package = loop {
				match ws.next().await.unwrap().unwrap() {
					Message::Binary(bytes) => break bytes,
					Message::Text(text) => {
						let value: Value = serde_json::from_str(&text).unwrap();
						if value["op"] == 3 {
							ws.send(Message::Text(
								json!({"op":6,"d":{"t":value["d"]["t"]}}).to_string().into(),
							))
							.await
							.unwrap();
						}
					}
					_ => {}
				}
			};
			let (commit, welcome) = delivery.add(&mut bob, &package);
			let mut committed = vec![0, 0];
			committed.extend(commit);
			bob.group_changed(29, &committed).unwrap();
			assert!(bob.ready);
			let mut welcome_frame = vec![0, 2, 30, 0, 0];
			welcome_frame.extend(welcome);
			ws.send(Message::Binary(welcome_frame.into()))
				.await
				.unwrap();

			// Wait until the client has reached Ready.
			ready_rx.await.unwrap();

			// Bob departs (leaves the DM call). Serein is now the sole member.
			ws.send(Message::Text(
				json!({"op":13,"d":{"user_id":"2"}}).to_string().into(),
			))
			.await
			.unwrap();

			// Wait until client transitions to WaitingForPeer.
			waiting_peer_rx.await.unwrap();

			// Also send an Opcode 11 and 13 for an unannounced / non-MLS participant (e.g. quick connect/disconnect)
			// to verify it does not trigger a negotiation timeout or crash.
			ws.send(Message::Text(
				json!({"op":13,"d":{"user_id":"999"}}).to_string().into(),
			))
			.await
			.unwrap();
		});

		let credentials = VoiceConnection {
			mode: Default::default(),
			channel: Id(3),
			user: Id(1),
			peer: Some(Id(2)),
			guild: None,
			session: Secret::new("synthetic-session".into()).unwrap(),
			token: Secret::new("synthetic-token".into()).unwrap(),
			endpoint: "not-used-in-test".into(),
			request: 1,
		};
		let (_capture_tx, capture) = std::sync::mpsc::sync_channel(8);
		let (playback, _playback_rx) = std::sync::mpsc::sync_channel(8);
		let (control_tx, control_rx) = watch::channel(Controls::default());
		let (_camera_tx, camera_rx) = tokio::sync::mpsc::channel(1);
		let (status_tx, mut status_rx) = tokio::sync::mpsc::channel(8);
		let task = tokio::spawn(run_inner(
			credentials,
			capture,
			playback,
			control_rx,
			Some(camera_rx),
			None,
			None,
			None,
			move |status| status_tx.try_send(status).map_err(|_| ()),
			Identity::generate(),
			format!("ws://{address}"),
			true,
		));

		let test = timeout(Duration::from_secs(5), async {
			let mut ready_sent = false;
			let mut ready_tx = Some(ready_tx);
			let mut waiting_peer_tx = Some(waiting_peer_tx);
			while let Some(status) = status_rx.recv().await {
				match status {
					Status::Ready { .. } => {
						if !ready_sent {
							ready_sent = true;
							ready_tx.take().unwrap().send(()).unwrap();
						}
					}
					Status::WaitingForPeer => {
						if let Some(tx) = waiting_peer_tx.take() {
							tx.send(()).unwrap();
							break;
						}
					}
					_ => {}
				}
			}
		});
		test.await.unwrap();
		drop(control_tx);
		let res = task.await.unwrap();
		assert!(res.is_ok());
		server.await.unwrap();
	}

	#[derive(Clone, Copy)]
	enum RekeyCase {
		DepartedMemberWithheldCommit,
		DepartedMemberWithheldExecute,
		DepartedMemberRekeyCompleted,
		UngroupedPeerWithheldCommit,
		UngroupedPeerDisconnectedBeforeJoin,
		PrepareProtocolWithheldExecute,
		PrepareProtocolExecuted,
	}

	#[tokio::test]
	async fn guild_departed_member_pauses_media_and_bounds_rekey_or_recovers() {
		for case in [
			RekeyCase::DepartedMemberWithheldCommit,
			RekeyCase::DepartedMemberWithheldExecute,
			RekeyCase::DepartedMemberRekeyCompleted,
		] {
			run_guild_rekey_case(case).await;
		}
	}

	#[tokio::test]
	async fn guild_pending_member_and_protocol_transitions_enforce_and_clear_deadlines() {
		for case in [
			RekeyCase::UngroupedPeerWithheldCommit,
			RekeyCase::UngroupedPeerDisconnectedBeforeJoin,
			RekeyCase::PrepareProtocolWithheldExecute,
			RekeyCase::PrepareProtocolExecuted,
		] {
			run_guild_rekey_case(case).await;
		}
	}

	async fn run_guild_rekey_case(case: RekeyCase) {
		use client_core::voice::Secret;
		use model::Id;
		use tokio::net::TcpListener;

		async fn fence_ws(ws: &mut WebSocketStream<TcpStream>, tag: &[u8]) {
			ws.send(Message::Ping(tag.to_vec().into())).await.unwrap();
			loop {
				match ws.next().await.unwrap().unwrap() {
					Message::Pong(data) if data.as_ref() == tag => break,
					Message::Text(text) => {
						let value: Value = serde_json::from_str(&text).unwrap();
						if value["op"] == 3 {
							ws.send(Message::Text(
								json!({"op":6,"d":{"t":value["d"]["t"]}}).to_string().into(),
							))
							.await
							.unwrap();
						}
					}
					_ => {}
				}
			}
		}

		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let address = listener.local_addr().unwrap();
		let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
		let port = udp.local_addr().unwrap().port();

		let credentials = VoiceConnection {
			mode: Default::default(),
			channel: Id(3),
			user: Id(1),
			peer: None,
			guild: Some(Id(30)),
			session: Secret::new("synthetic-session".into()).unwrap(),
			token: Secret::new("synthetic-token".into()).unwrap(),
			endpoint: "not-used-in-test".into(),
			request: 1,
		};
		let (capture_tx, capture) = std::sync::mpsc::sync_channel(8);
		let (playback, _playback_rx) = std::sync::mpsc::sync_channel(8);
		let (control_tx, control_rx) = watch::channel(Controls::default());
		let (status_tx, mut status_rx) = tokio::sync::mpsc::channel(32);
		let mut task = tokio::spawn(run_inner(
			credentials,
			capture,
			playback,
			control_rx,
			None,
			None,
			None,
			None,
			move |status| match status {
				Status::Diagnostics(_) => Ok(()),
				other => status_tx.try_send(other).map_err(|_| ()),
			},
			Identity::generate(),
			format!("ws://{address}"),
			true,
		));

		let (tcp, _) = listener.accept().await.unwrap();
		let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
		let _identify = ws.next().await.unwrap().unwrap();
		ws.send(Message::Text(
			json!({"op":8,"d":{"heartbeat_interval":5000}})
				.to_string()
				.into(),
		))
		.await
		.unwrap();
		ws.send(Message::Text(
			json!({"op":2,"d":{"ssrc":42,"ip":"127.0.0.1","port":port,"modes":[MODE]}})
				.to_string()
				.into(),
		))
		.await
		.unwrap();

		let mut probe = [0u8; 4096];
		let (n, client) = udp.recv_from(&mut probe).await.unwrap();
		assert_eq!(n, 74);
		probe[..4].copy_from_slice(&[0, 2, 0, 70]);
		probe[8..17].copy_from_slice(b"127.0.0.1");
		probe[72..74].copy_from_slice(&client.port().to_be_bytes());
		udp.send_to(&probe[..74], client).await.unwrap();

		loop {
			let frame = ws.next().await.unwrap().unwrap();
			let event: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
			if event["op"] == 3 {
				ws.send(Message::Text(
					json!({"op":6,"d":{"t":event["d"]["t"]}}).to_string().into(),
				))
				.await
				.unwrap();
				continue;
			}
			assert_eq!(event["op"], 1);
			break;
		}

		let delivery = crate::test_mls::Delivery::new();
		let mut bob = Dave::new(2, None, 3).unwrap();
		let mut charlie = Dave::new(4, None, 3).unwrap();
		for peer in [&mut bob, &mut charlie] {
			peer.session
				.set_external_sender(&delivery.external)
				.unwrap();
			peer.connect(&[1, 2, 4]).unwrap();
		}
		let (commit_bc, welcome_c) = delivery.add(&mut bob, &charlie.key_package().unwrap());
		bob.group_changed(29, &[&[0, 0], commit_bc.as_slice()].concat())
			.unwrap();
		charlie
			.group_changed(30, &[&[0, 0], welcome_c.as_slice()].concat())
			.unwrap();

		let mut external = vec![0, 1, 25];
		external.extend(&delivery.external);
		ws.send(Message::Binary(external.into())).await.unwrap();
		ws.send(Message::Text(
			json!({"op":4,"d":{"mode":MODE,"secret_key":vec![7;32],"dave_protocol_version":1}})
				.to_string()
				.into(),
		))
		.await
		.unwrap();
		ws.send(Message::Text(
			json!({"op":11,"d":{"user_ids":["1","2","4"]}})
				.to_string()
				.into(),
		))
		.await
		.unwrap();

		let package = loop {
			match ws.next().await.unwrap().unwrap() {
				Message::Binary(bytes) => break bytes,
				Message::Text(text) => {
					let value: Value = serde_json::from_str(&text).unwrap();
					if value["op"] == 3 {
						ws.send(Message::Text(
							json!({"op":6,"d":{"t":value["d"]["t"]}}).to_string().into(),
						))
						.await
						.unwrap();
					}
				}
				_ => {}
			}
		};
		let prop_a = delivery.add_proposal(&bob, &package);
		charlie.proposals(&prop_a).unwrap();
		let (commit_a, welcome_a) = delivery.add(&mut bob, &package);
		bob.group_changed(29, &[&[0, 0], commit_a.as_slice()].concat())
			.unwrap();
		charlie
			.group_changed(29, &[&[0, 0], commit_a.as_slice()].concat())
			.unwrap();

		let mut welcome_frame = vec![0, 2, 30, 0, 0];
		welcome_frame.extend(welcome_a);
		ws.send(Message::Binary(welcome_frame.into()))
			.await
			.unwrap();

		timeout(Duration::from_secs(5), async {
			while let Some(status) = status_rx.recv().await {
				if matches!(status, Status::Ready { .. }) {
					break;
				}
			}
		})
		.await
		.unwrap();

		let expect_cleared_deadline = match case {
			RekeyCase::DepartedMemberWithheldCommit
			| RekeyCase::DepartedMemberWithheldExecute
			| RekeyCase::DepartedMemberRekeyCompleted => {
				// Group member 4 departs: call must immediately pause media and emit Securing.
				ws.send(Message::Text(
					json!({"op":13,"d":{"user_id":"4"}}).to_string().into(),
				))
				.await
				.unwrap();
				timeout(Duration::from_secs(5), async {
					while let Some(status) = status_rx.recv().await {
						if matches!(status, Status::Securing) {
							break;
						}
					}
				})
				.await
				.expect("departed MLS member must pause readiness and emit Securing");

				// Ensure queued microphone audio is not encrypted/transmitted under the departed member's epoch.
				capture_tx
					.try_send(CapturedFrame {
						generation: 0,
						pcm: [0.4; 960],
					})
					.unwrap();
				assert!(
					timeout(Duration::from_millis(60), receive_media(&udp, &mut probe))
						.await
						.is_err(),
					"media must not transmit before the departed member is removed"
				);

				if matches!(case, RekeyCase::DepartedMemberWithheldCommit) {
					tokio::time::pause();
					tokio::time::advance(Duration::from_secs(31)).await;
					tokio::time::resume();
					assert_eq!(
						task.await.unwrap(),
						Err(
							"Discord DAVE group negotiation timed out; no accepted commit or welcome was received"
						)
					);
					return;
				}

				bob.disconnect(4).unwrap();
				let remove = delivery.remove_proposal(&bob, 4);
				let mut proposal_frame = vec![0, 3, 27];
				proposal_frame.extend_from_slice(&remove);
				ws.send(Message::Binary(proposal_frame.into()))
					.await
					.unwrap();
				loop {
					match ws.next().await.unwrap().unwrap() {
						Message::Binary(bytes) => {
							assert_eq!(bytes.first().copied(), Some(28));
							break;
						}
						Message::Text(text) => {
							let value: Value = serde_json::from_str(&text).unwrap();
							if value["op"] == 3 {
								ws.send(Message::Text(
									json!({"op":6,"d":{"t":value["d"]["t"]}}).to_string().into(),
								))
								.await
								.unwrap();
							}
						}
						_ => {}
					}
				}
				let committed = bob.proposals(&remove).unwrap().unwrap();
				let (commit_rm, welcome_rm) = crate::test_mls::Delivery::split(&committed);
				assert!(welcome_rm.is_empty());
				bob.group_changed(29, &[&[0, 8], commit_rm.as_slice()].concat())
					.unwrap();
				bob.execute(8).unwrap();

				let mut commit_frame = vec![0, 4, 29, 0, 8];
				commit_frame.extend(commit_rm);
				ws.send(Message::Binary(commit_frame.into())).await.unwrap();

				loop {
					let frame = ws.next().await.unwrap().unwrap();
					let value: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
					if value["op"] == 3 {
						ws.send(Message::Text(
							json!({"op":6,"d":{"t":value["d"]["t"]}}).to_string().into(),
						))
						.await
						.unwrap();
						continue;
					}
					assert_eq!(value, json!({"op":23,"d":{"transition_id":8}}));
					break;
				}

				if matches!(case, RekeyCase::DepartedMemberWithheldExecute) {
					tokio::time::pause();
					tokio::time::advance(Duration::from_secs(31)).await;
					tokio::time::resume();
					assert_eq!(
						task.await.unwrap(),
						Err("Discord DAVE transition execution timed out; no audio was enabled")
					);
					return;
				}

				ws.send(Message::Text(
					json!({"op":22,"d":{"transition_id":8}}).to_string().into(),
				))
				.await
				.unwrap();
				timeout(Duration::from_secs(5), async {
					while let Some(status) = status_rx.recv().await {
						if matches!(status, Status::Ready { .. }) {
							break;
						}
					}
				})
				.await
				.unwrap();
				true
			}
			RekeyCase::UngroupedPeerWithheldCommit
			| RekeyCase::UngroupedPeerDisconnectedBeforeJoin => {
				ws.send(Message::Text(
					json!({"op":11,"d":{"user_ids":["5"]}}).to_string().into(),
				))
				.await
				.unwrap();
				fence_ws(&mut ws, b"op11").await;

				if matches!(case, RekeyCase::UngroupedPeerWithheldCommit) {
					tokio::time::pause();
					tokio::time::advance(Duration::from_secs(31)).await;
					tokio::time::resume();
					assert_eq!(
						task.await.unwrap(),
						Err(
							"Discord DAVE group negotiation timed out; no accepted commit or welcome was received"
						)
					);
					return;
				}

				ws.send(Message::Text(
					json!({"op":13,"d":{"user_id":"5"}}).to_string().into(),
				))
				.await
				.unwrap();
				fence_ws(&mut ws, b"op13-ungrouped").await;
				true
			}
			RekeyCase::PrepareProtocolWithheldExecute | RekeyCase::PrepareProtocolExecuted => {
				ws.send(Message::Text(
					json!({"op":21,"d":{"protocol_version":1,"transition_id":9}})
						.to_string()
						.into(),
				))
				.await
				.unwrap();
				loop {
					let frame = ws.next().await.unwrap().unwrap();
					let value: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
					if value["op"] == 3 {
						ws.send(Message::Text(
							json!({"op":6,"d":{"t":value["d"]["t"]}}).to_string().into(),
						))
						.await
						.unwrap();
						continue;
					}
					assert_eq!(value, json!({"op":23,"d":{"transition_id":9}}));
					break;
				}

				if matches!(case, RekeyCase::PrepareProtocolWithheldExecute) {
					tokio::time::pause();
					tokio::time::advance(Duration::from_secs(31)).await;
					tokio::time::resume();
					assert_eq!(
						task.await.unwrap(),
						Err("Discord DAVE transition execution timed out; no audio was enabled")
					);
					return;
				}

				ws.send(Message::Text(
					json!({"op":22,"d":{"transition_id":9}}).to_string().into(),
				))
				.await
				.unwrap();
				fence_ws(&mut ws, b"op22-proto").await;
				true
			}
		};

		assert!(expect_cleared_deadline);
		for step in 0..11u8 {
			tokio::time::pause();
			tokio::time::advance(Duration::from_secs(3)).await;
			tokio::time::resume();
			fence_ws(&mut ws, &[b'k', step]).await;
			assert!(
				!task.is_finished(),
				"completed transition must clear the 30s negotiation deadline"
			);
		}
		drop(control_tx);
		assert_eq!(
			timeout(Duration::from_secs(5), &mut task)
				.await
				.unwrap()
				.unwrap(),
			Ok(())
		);
	}

	#[tokio::test]
	async fn pre_op25_waiting_and_sole_member_rekey_stay_in_sync() {
		use client_core::voice::Secret;
		use model::Id;
		use tokio::net::TcpListener;

		async fn fence_ws(ws: &mut WebSocketStream<TcpStream>, tag: &[u8]) {
			ws.send(Message::Ping(tag.to_vec().into())).await.unwrap();
			loop {
				match ws.next().await.unwrap().unwrap() {
					Message::Pong(data) if data.as_ref() == tag => break,
					Message::Text(text) => {
						let value: Value = serde_json::from_str(&text).unwrap();
						assert_ne!(value["op"], 31, "unexpected DAVE Op 31 recovery");
						if value["op"] == 3 {
							ws.send(Message::Text(
								json!({"op":6,"d":{"t":value["d"]["t"]}}).to_string().into(),
							))
							.await
							.unwrap();
						}
					}
					_ => {}
				}
			}
		}

		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let address = listener.local_addr().unwrap();
		let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
		let port = udp.local_addr().unwrap().port();

		let credentials = VoiceConnection {
			mode: Default::default(),
			channel: Id(3),
			user: Id(1),
			peer: None,
			guild: Some(Id(30)),
			session: Secret::new("synthetic-session".into()).unwrap(),
			token: Secret::new("synthetic-token".into()).unwrap(),
			endpoint: "not-used-in-test".into(),
			request: 1,
		};
		let (_capture_tx, capture) = std::sync::mpsc::sync_channel(8);
		let (playback, _playback_rx) = std::sync::mpsc::sync_channel(8);
		let (control_tx, control_rx) = watch::channel(Controls::default());
		let (status_tx, mut status_rx) = tokio::sync::mpsc::channel(32);
		let mut task = tokio::spawn(run_inner(
			credentials,
			capture,
			playback,
			control_rx,
			None,
			None,
			None,
			None,
			move |status| match status {
				Status::Diagnostics(_) => Ok(()),
				other => status_tx.try_send(other).map_err(|_| ()),
			},
			Identity::generate(),
			format!("ws://{address}"),
			true,
		));

		let (tcp, _) = listener.accept().await.unwrap();
		let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
		let _identify = ws.next().await.unwrap().unwrap();
		ws.send(Message::Text(
			json!({"op":8,"d":{"heartbeat_interval":5000}})
				.to_string()
				.into(),
		))
		.await
		.unwrap();
		ws.send(Message::Text(
			json!({"op":2,"d":{"ssrc":42,"ip":"127.0.0.1","port":port,"modes":[MODE]}})
				.to_string()
				.into(),
		))
		.await
		.unwrap();

		let mut probe = [0u8; 4096];
		let (n, client) = udp.recv_from(&mut probe).await.unwrap();
		assert_eq!(n, 74);
		probe[..4].copy_from_slice(&[0, 2, 0, 70]);
		probe[8..17].copy_from_slice(b"127.0.0.1");
		probe[72..74].copy_from_slice(&client.port().to_be_bytes());
		udp.send_to(&probe[..74], client).await.unwrap();

		loop {
			let frame = ws.next().await.unwrap().unwrap();
			let event: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
			if event["op"] == 3 {
				ws.send(Message::Text(
					json!({"op":6,"d":{"t":event["d"]["t"]}}).to_string().into(),
				))
				.await
				.unwrap();
				continue;
			}
			assert_eq!(event["op"], 1);
			break;
		}

		// Send Op 4 before Op 25 so the client emits its Op 26 KeyPackage while group() is None.
		ws.send(Message::Text(
			json!({"op":4,"d":{"mode":MODE,"secret_key":vec![7;32],"dave_protocol_version":1}})
				.to_string()
				.into(),
		))
		.await
		.unwrap();
		let package = loop {
			match ws.next().await.unwrap().unwrap() {
				Message::Binary(bytes) => break bytes,
				Message::Text(text) => {
					let value: Value = serde_json::from_str(&text).unwrap();
					if value["op"] == 3 {
						ws.send(Message::Text(
							json!({"op":6,"d":{"t":value["d"]["t"]}}).to_string().into(),
						))
						.await
						.unwrap();
					}
				}
				_ => {}
			}
		};
		assert_eq!(package[0], 26);

		// Pre-Op-25 Op 11 + Op 13 and Op 21 (transition_id=0) must neither crash nor wipe KeyPackage.
		ws.send(Message::Text(
			json!({"op":11,"d":{"user_ids":["1","2"]}})
				.to_string()
				.into(),
		))
		.await
		.unwrap();
		ws.send(Message::Text(
			json!({"op":13,"d":{"user_id":"2"}}).to_string().into(),
		))
		.await
		.unwrap();
		ws.send(Message::Text(
			json!({"op":21,"d":{"protocol_version":1,"transition_id":0}})
				.to_string()
				.into(),
		))
		.await
		.unwrap();
		fence_ws(&mut ws, b"pre-op25").await;
		assert!(!task.is_finished());

		// Now deliver Op 25 + Op 11 + Op 30 Welcome using the original pre-Op-25 KeyPackage.
		let delivery = crate::test_mls::Delivery::new();
		let mut bob = Dave::new(2, None, 3).unwrap();
		bob.session.set_external_sender(&delivery.external).unwrap();
		bob.connect(&[1, 2]).unwrap();
		let (commit_a, welcome_a) = delivery.add(&mut bob, &package);
		bob.group_changed(29, &[&[0, 0], commit_a.as_slice()].concat())
			.unwrap();

		let mut external = vec![0, 1, 25];
		external.extend(&delivery.external);
		ws.send(Message::Binary(external.into())).await.unwrap();
		ws.send(Message::Text(
			json!({"op":11,"d":{"user_ids":["1","2"]}})
				.to_string()
				.into(),
		))
		.await
		.unwrap();
		let mut welcome_frame = vec![0, 2, 30, 0, 0];
		welcome_frame.extend(welcome_a);
		ws.send(Message::Binary(welcome_frame.into()))
			.await
			.unwrap();

		timeout(Duration::from_secs(5), async {
			while let Some(status) = status_rx.recv().await {
				if matches!(status, Status::Ready { .. }) {
					break;
				}
			}
		})
		.await
		.unwrap();

		// Bob departs, leaving the client alone; it must enter WaitingForPeer without wiping epoch 1.
		ws.send(Message::Text(
			json!({"op":13,"d":{"user_id":"2"}}).to_string().into(),
		))
		.await
		.unwrap();
		timeout(Duration::from_secs(5), async {
			while let Some(status) = status_rx.recv().await {
				if matches!(status, Status::WaitingForPeer) {
					break;
				}
			}
		})
		.await
		.unwrap();

		// Server sends Op 27 Remove(2) for the active epoch-1 group.
		let remove = delivery.remove_proposal(&bob, 2);
		let mut proposal_frame = vec![0, 3, 27];
		proposal_frame.extend_from_slice(&remove);
		ws.send(Message::Binary(proposal_frame.into()))
			.await
			.unwrap();
		let commit_welcome = loop {
			match ws.next().await.unwrap().unwrap() {
				Message::Binary(bytes) => {
					assert_eq!(bytes.first().copied(), Some(28));
					break bytes;
				}
				Message::Text(text) => {
					let value: Value = serde_json::from_str(&text).unwrap();
					assert_ne!(value["op"], 31, "unexpected DAVE Op 31 recovery");
					if value["op"] == 3 {
						ws.send(Message::Text(
							json!({"op":6,"d":{"t":value["d"]["t"]}}).to_string().into(),
						))
						.await
						.unwrap();
					}
				}
				_ => {}
			}
		};
		let (commit_rm, welcome_rm) = crate::test_mls::Delivery::split(&commit_welcome);
		assert!(welcome_rm.is_empty());

		let mut commit_frame = vec![0, 4, 29, 0, 8];
		commit_frame.extend(commit_rm);
		ws.send(Message::Binary(commit_frame.into())).await.unwrap();
		loop {
			let frame = ws.next().await.unwrap().unwrap();
			let value: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
			assert_ne!(value["op"], 31, "unexpected DAVE Op 31 recovery");
			if value["op"] == 3 {
				ws.send(Message::Text(
					json!({"op":6,"d":{"t":value["d"]["t"]}}).to_string().into(),
				))
				.await
				.unwrap();
				continue;
			}
			assert_eq!(value, json!({"op":23,"d":{"transition_id":8}}));
			break;
		}
		ws.send(Message::Text(
			json!({"op":22,"d":{"transition_id":8}}).to_string().into(),
		))
		.await
		.unwrap();
		timeout(Duration::from_secs(5), async {
			while let Some(status) = status_rx.recv().await {
				if matches!(status, Status::WaitingForPeer) {
					break;
				}
			}
		})
		.await
		.unwrap();

		for step in 0..11u8 {
			tokio::time::pause();
			tokio::time::advance(Duration::from_secs(3)).await;
			tokio::time::resume();
			fence_ws(&mut ws, &[b'w', step]).await;
			assert!(
				!task.is_finished(),
				"sole-member waiting after Op 27/29/22 removal must not time out"
			);
		}
		drop(control_tx);
		assert_eq!(
			timeout(Duration::from_secs(5), &mut task)
				.await
				.unwrap()
				.unwrap(),
			Ok(())
		);
	}

	#[test]
	fn call_sink_wants_encodes_global_per_user_and_enabled_states() {
		let mut receivers = Receivers::default();
		receivers.announce(42, 1111).unwrap();
		receivers.announce(42, 2222).unwrap();
		receivers.announce(99, 3333).unwrap();
		let none = [0u64; 64];
		assert_eq!(
			call_sink_wants(true, &none, &receivers),
			json!({"op": 15, "d": {"any": 0}})
		);
		assert_eq!(
			call_sink_wants(false, &none, &receivers),
			json!({"op": 15, "d": {"any": 100}})
		);
		let mut disabled = [0u64; 64];
		disabled[0] = 42;
		assert_eq!(
			call_sink_wants(false, &disabled, &receivers),
			json!({"op": 15, "d": {"any": 100, "1111": 0, "2222": 0}})
		);
	}

	#[test]
	fn video_watch_tick_filtered_suppresses_pli_for_disabled_users() {
		let mut receivers = Receivers::default();
		receivers.announce(42, 1111).unwrap();
		receivers.clear_keyframe_request(42);
		let (decoder, _lost) = crate::video_receive::spawn_decoder(Arc::new(|_| {})).unwrap();
		let mut watch = VideoWatch::new();
		let mut metrics = crate::diagnostics::Metrics::new(crate::diagnostics::Scope::Transport);
		let start = Instant::now();
		assert!(
			!watch.tick_filtered(&mut metrics, &mut receivers, Some(&decoder), start, |u| u
				== 42)
		);
		// Even after VIDEO_STALL elapses, a disabled camera must never trigger a PLI request.
		let later = start + Duration::from_secs(5);
		assert!(
			!watch.tick_filtered(&mut metrics, &mut receivers, Some(&decoder), later, |u| u
				== 42)
		);
		assert!(receivers.keyframe_requests().next().is_none());
		// Once re-enabled, VideoWatch tracks the user from a fresh stall window and then triggers PLI.
		let reenabled = later + Duration::from_secs(2);
		assert!(!watch.tick_filtered(
			&mut metrics,
			&mut receivers,
			Some(&decoder),
			reenabled,
			|_| false
		));
		assert!(watch.tick_filtered(
			&mut metrics,
			&mut receivers,
			Some(&decoder),
			reenabled + Duration::from_secs(2),
			|_| false
		));
		assert_eq!(
			receivers.keyframe_requests().collect::<Vec<_>>(),
			vec![1111]
		);
	}
}

#[cfg(test)]
#[path = "test_stream.rs"]
mod test_stream;
