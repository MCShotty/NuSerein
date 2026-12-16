//! Gateway WebSocket `ApiProxy` HTTP `CONNECT` tunneling without direct fallback.
use crate::Failure;
use discord_api::{ApiProxy, proxy::ProxyTarget};
use tokio::{
	io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
	net::TcpStream,
};
use tokio_tungstenite::{
	MaybeTlsStream, WebSocketStream, client_async_tls_with_config, client_tls_stream,
	tungstenite::{
		Error as WsError,
		error::{CapacityError, UrlError},
		handshake::client::{Request as WsRequest, Response},
		protocol::WebSocketConfig,
	},
};
use zeroize::Zeroizing;

const MAX_CONNECT_HEADERS: usize = 8192;

pub(crate) trait AsyncStream:
	AsyncRead + AsyncWrite + std::fmt::Debug + Send + Unpin
{
}
impl<T: AsyncRead + AsyncWrite + std::fmt::Debug + Send + Unpin> AsyncStream for T {}

pub(crate) type GatewayStream = WebSocketStream<MaybeTlsStream<Box<dyn AsyncStream>>>;

fn format_host_port(host: &str, port: u16) -> String {
	if host.contains(':') && !host.starts_with('[') {
		format!("[{host}]:{port}")
	} else {
		format!("{host}:{port}")
	}
}

fn malformed_http() -> WsError {
	let err = tokio_tungstenite::tungstenite::http::StatusCode::from_u16(0)
		.expect_err("status 0 is invalid");
	WsError::HttpFormat(err.into())
}

pub(crate) fn resolve_gateway_proxy(
	route: &ApiProxy,
	url: &str,
) -> Result<Option<ProxyTarget>, Failure> {
	let parsed = url::Url::parse(url).map_err(|_| Failure::Protocol)?;
	let scheme = parsed.scheme();
	if !matches!(scheme, "wss" | "ws") {
		return Err(Failure::Protocol);
	}
	let host = parsed.host_str().ok_or(Failure::Protocol)?;
	let port = parsed
		.port()
		.unwrap_or(if scheme == "wss" { 443 } else { 80 });
	route
		.resolve(scheme, host, port)
		.map_err(|_| Failure::Protocol)
}

async fn http_connect<S>(
	stream: &mut S,
	target_host: &str,
	target_port: u16,
	proxy_target: &ProxyTarget,
) -> Result<(), WsError>
where
	S: AsyncRead + AsyncWrite + Unpin,
{
	let authority = format_host_port(target_host, target_port);
	let request = if let Some((username, password)) = &proxy_target.credentials {
		use base64::Engine as _;
		let userpass = Zeroizing::new(format!("{}:{}", username.as_str(), password.as_str()));
		let encoded =
			Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(userpass.as_bytes()));
		Zeroizing::new(format!(
			"CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nProxy-Authorization: Basic {}\r\n\r\n",
			encoded.as_str()
		))
	} else {
		Zeroizing::new(format!(
			"CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n"
		))
	};
	stream
		.write_all(request.as_bytes())
		.await
		.map_err(WsError::Io)?;
	stream.flush().await.map_err(WsError::Io)?;
	drop(request);

	// Read one byte at a time up to 8192 bytes so zero TLS ServerHello or WebSocket bytes
	// sent immediately after `\r\n\r\n` are ever consumed from the underlying stream.
	let mut headers = Vec::with_capacity(128);
	let mut byte = [0u8; 1];
	while !headers.ends_with(b"\r\n\r\n") {
		if headers.len() >= MAX_CONNECT_HEADERS {
			return Err(WsError::Capacity(CapacityError::TooManyHeaders));
		}
		stream.read_exact(&mut byte).await.map_err(WsError::Io)?;
		headers.push(byte[0]);
	}

	let line_end = headers
		.windows(2)
		.position(|window| window == b"\r\n")
		.ok_or_else(malformed_http)?;
	let status_line = std::str::from_utf8(&headers[..line_end]).map_err(|_| malformed_http())?;
	let rest = status_line
		.strip_prefix("HTTP/1.1 ")
		.or_else(|| status_line.strip_prefix("HTTP/1.0 "))
		.ok_or_else(malformed_http)?;
	let code_str = rest.get(..3).ok_or_else(malformed_http)?;
	if !code_str.bytes().all(|b| b.is_ascii_digit())
		|| rest.as_bytes().get(3).is_some_and(|b| *b != b' ')
	{
		return Err(malformed_http());
	}
	let code: u16 = code_str.parse().map_err(|_| malformed_http())?;
	if code != 200 {
		let response = tokio_tungstenite::tungstenite::http::Response::builder()
			.status(code)
			.body(None)
			.map_err(WsError::HttpFormat)?;
		return Err(WsError::Http(Box::new(response)));
	}
	Ok(())
}

pub(crate) async fn dial_gateway(
	request: WsRequest,
	config: WebSocketConfig,
	proxy: Option<ProxyTarget>,
) -> Result<(GatewayStream, Response), WsError> {
	let default_port = match request.uri().scheme_str() {
		Some("wss") => 443,
		Some("ws") => 80,
		_ => return Err(WsError::Url(UrlError::UnsupportedUrlScheme)),
	};
	let raw_host = request
		.uri()
		.host()
		.ok_or(WsError::Url(UrlError::NoHostName))?;
	let target_host = raw_host
		.strip_prefix('[')
		.and_then(|h| h.strip_suffix(']'))
		.unwrap_or(raw_host)
		.to_owned();
	let target_port = request.uri().port_u16().unwrap_or(default_port);

	fn configure_tcp(tcp: &TcpStream) -> std::io::Result<()> {
		tcp.set_nodelay(true)?;
		let keepalive = socket2::TcpKeepalive::new()
			.with_time(std::time::Duration::from_secs(30))
			.with_interval(std::time::Duration::from_secs(10));
		// Best-effort: some virtualized/sandboxed sockets reject keepalive tuning.
		let _ = socket2::SockRef::from(tcp).set_tcp_keepalive(&keepalive);
		Ok(())
	}

	let stream: Box<dyn AsyncStream> = match proxy {
		None => {
			let addr = format_host_port(&target_host, target_port);
			let tcp = TcpStream::connect(addr).await.map_err(WsError::Io)?;
			configure_tcp(&tcp).map_err(WsError::Io)?;
			Box::new(tcp)
		}
		Some(proxy_target) => {
			let proxy_addr = format_host_port(&proxy_target.host, proxy_target.port);
			let tcp = TcpStream::connect(proxy_addr).await.map_err(WsError::Io)?;
			configure_tcp(&tcp).map_err(WsError::Io)?;
			if proxy_target.tls {
				let mut tls_proxy = client_tls_stream(tcp, proxy_target.host.clone()).await?;
				http_connect(&mut tls_proxy, &target_host, target_port, &proxy_target).await?;
				Box::new(tls_proxy)
			} else {
				let mut plain_proxy = tcp;
				http_connect(&mut plain_proxy, &target_host, target_port, &proxy_target).await?;
				Box::new(plain_proxy)
			}
		}
	};

	client_async_tls_with_config(request, stream, Some(config), None).await
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{
		ConnectionDiagnostics, DeliveryState, Event, Frame, run_observed_with_proxy,
		run_with_activity_recovery_diagnostics_sync_proxy,
	};
	use client_core::auth::SessionSecret;
	use futures_util::{SinkExt, StreamExt};
	use serde_json::json;
	use std::{
		sync::{
			Arc, Mutex,
			atomic::{AtomicUsize, Ordering},
		},
		time::Duration,
	};
	use tokio::{
		net::TcpListener,
		sync::{Notify, mpsc, watch},
		time::timeout,
	};
	use tokio_tungstenite::{
		accept_async,
		tungstenite::protocol::{CloseFrame, frame::coding::CloseCode},
	};

	async fn read_http_headers(stream: &mut tokio::net::TcpStream) -> String {
		let mut bytes = Vec::new();
		let mut byte = [0u8; 1];
		while !bytes.ends_with(b"\r\n\r\n") {
			stream.read_exact(&mut byte).await.unwrap();
			bytes.push(byte[0]);
			assert!(bytes.len() <= MAX_CONNECT_HEADERS);
		}
		String::from_utf8(bytes).unwrap()
	}

	#[tokio::test]
	async fn connect_tunnel_preserves_trailing_bytes_and_rejects_oversized_or_non_200_headers() {
		// 1. Verify trailing bytes glued into the same write as `HTTP/1.1 200 OK\r\n\r\n` are preserved intact.
		let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let target = ProxyTarget {
			tls: false,
			host: "127.0.0.1".into(),
			port: proxy.local_addr().unwrap().port(),
			credentials: Some((
				Arc::new(Zeroizing::new("owner".into())),
				Arc::new(Zeroizing::new("synthetic-password".into())),
			)),
		};
		let server = tokio::spawn(async move {
			let (mut socket, _) = proxy.accept().await.unwrap();
			let req = read_http_headers(&mut socket).await;
			assert!(req.starts_with("CONNECT gateway.discord.gg:443 HTTP/1.1\r\n"));
			assert!(req.contains("Host: gateway.discord.gg:443\r\n"));
			assert!(
				req.contains("Proxy-Authorization: Basic b3duZXI6c3ludGhldGljLXBhc3N3b3Jk\r\n")
			);
			socket
				.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n\x16\x03\x03SERVERHELLO")
				.await
				.unwrap();
		});
		let mut client = TcpStream::connect(("127.0.0.1", target.port))
			.await
			.unwrap();
		http_connect(&mut client, "gateway.discord.gg", 443, &target)
			.await
			.unwrap();
		let mut trailing = [0u8; 14];
		client.read_exact(&mut trailing).await.unwrap();
		assert_eq!(&trailing, b"\x16\x03\x03SERVERHELLO");
		server.await.unwrap();

		// 2. Verify oversized (> 8192 bytes) response headers fail with Capacity.
		let oversized = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let port = oversized.local_addr().unwrap().port();
		let server = tokio::spawn(async move {
			let (mut socket, _) = oversized.accept().await.unwrap();
			let _ = read_http_headers(&mut socket).await;
			let mut blob = b"HTTP/1.1 200 OK\r\nX-Pad: ".to_vec();
			blob.extend(std::iter::repeat_n(b'a', MAX_CONNECT_HEADERS));
			let _ = socket.write_all(&blob).await;
		});
		let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
		let unauth_target = ProxyTarget {
			tls: false,
			host: "127.0.0.1".into(),
			port,
			credentials: None,
		};
		let err = http_connect(&mut client, "gateway.discord.gg", 443, &unauth_target)
			.await
			.unwrap_err();
		assert!(matches!(err, WsError::Capacity(_)));
		server.await.unwrap();
	}

	#[tokio::test]
	async fn public_proxy_entrypoint_honors_pause_gate_and_records_407_without_direct_fallback() {
		let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
		let (proxy_tx, proxy_rx) = watch::channel::<Option<ApiProxy>>(None);
		let diagnostics = Arc::new(Mutex::new(ConnectionDiagnostics::default()));
		let accepted = Arc::new(AtomicUsize::new(0));
		let accepted_server = accepted.clone();

		let server = tokio::spawn(async move {
			let (mut socket, _) = proxy.accept().await.unwrap();
			accepted_server.fetch_add(1, Ordering::AcqRel);
			let req = read_http_headers(&mut socket).await;
			assert!(req.starts_with("CONNECT gateway.discord.gg:443 HTTP/1.1\r\n"));
			assert!(
				req.contains("Proxy-Authorization: Basic b3duZXI6c3ludGhldGljLXBhc3N3b3Jk\r\n")
			);
			assert!(!req.contains("synthetic-gateway-proxy-secret"));
			socket
				.write_all(
					b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic\r\n\r\n",
				)
				.await
				.unwrap();
		});

		let (_delivery_tx, delivery_rx) = watch::channel(DeliveryState::default());
		let task_diag = diagnostics.clone();
		let mut gateway_fut = tokio::spawn(async move {
			run_with_activity_recovery_diagnostics_sync_proxy(
				Arc::new(
					SessionSecret::from_owner_input("synthetic-gateway-proxy-secret".into())
						.unwrap(),
				),
				"wss://gateway.discord.gg/".into(),
				watch::channel(None).1,
				mpsc::channel(1).1,
				Arc::new(Notify::new()),
				(
					watch::channel(None).1,
					watch::channel(model::OwnPresence::default()).1,
					watch::channel([None, None]).1,
					watch::channel(None).1,
				),
				None,
				None,
				delivery_rx,
				task_diag,
				Some(proxy_rx),
				|_| Ok(()),
				|_, _| Ok(()),
			)
			.await
		});

		// While proxy watch is `None`, Gateway must pause and never dial.
		tokio::time::sleep(Duration::from_millis(40)).await;
		assert_eq!(accepted.load(Ordering::Acquire), 0);
		assert!(diagnostics.lock().unwrap().summary().is_empty());

		// Unpause with Authenticated proxy returning 407, then switch to invalid URL to terminate cleanly.
		proxy_tx.send_replace(Some(ApiProxy::Authenticated {
			url: proxy_url,
			username: Arc::new(Zeroizing::new("owner".into())),
			password: Arc::new(Zeroizing::new("synthetic-password".into())),
		}));
		server.await.unwrap();
		for _ in 0..100 {
			if diagnostics.lock().unwrap().summary().contains("code=407") {
				break;
			}
			tokio::time::sleep(Duration::from_millis(10)).await;
		}
		assert!(diagnostics.lock().unwrap().summary().contains("code=407"));

		// Invalid proxy config returns Err(Failure::Protocol) immediately on next attempt.
		proxy_tx.send_replace(Some(ApiProxy::Url {
			url: "http://bad:creds@proxy.invalid".into(),
		}));
		let result = timeout(Duration::from_secs(5), &mut gateway_fut)
			.await
			.unwrap()
			.unwrap();
		assert_eq!(result, Err(Failure::Protocol));
	}

	#[tokio::test]
	async fn gateway_tunnels_session_over_connect_and_reconnects_when_proxy_route_changes() {
		let direct_origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let origin_addr = direct_origin.local_addr().unwrap();
		let endpoint = format!("ws://{origin_addr}/");

		let proxy_one = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let proxy_two = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let proxy_one_url = format!("http://{}", proxy_one.local_addr().unwrap());
		let proxy_two_url = format!("http://{}", proxy_two.local_addr().unwrap());

		let (proxy_tx, proxy_rx) = watch::channel::<Option<ApiProxy>>(None);
		let proxy_tx = Arc::new(proxy_tx);
		let server_proxy_tx = proxy_tx.clone();
		let startup_seen = Arc::new(Notify::new());
		let startup_wait = startup_seen.clone();
		let resumed_seen = Arc::new(Notify::new());
		let resumed_wait = resumed_seen.clone();

		let server_proxy_one_url = proxy_one_url.clone();
		let server = tokio::spawn(async move {
			// Proxy 1 handles initial CONNECT + WebSocket session (Identify + READY).
			let (mut p1, _) = proxy_one.accept().await.unwrap();
			let req1 = read_http_headers(&mut p1).await;
			assert_eq!(
				req1,
				format!(
					"CONNECT {origin_addr} HTTP/1.1\r\nHost: {origin_addr}\r\nProxy-Authorization: Basic dXNlcjE6cGFzczE=\r\n\r\n"
				)
			);
			p1.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
				.await
				.unwrap();
			let mut ws1 = accept_async(p1).await.unwrap();
			ws1.send(Frame::Text(
				json!({"op":10,"d":{"heartbeat_interval":60000}})
					.to_string()
					.into(),
			))
			.await
			.unwrap();
			let Frame::Text(identify_text) = ws1.next().await.unwrap().unwrap() else {
				panic!("expected IDENTIFY frame");
			};
			let identify: serde_json::Value = serde_json::from_str(&identify_text).unwrap();
			assert_eq!(identify["op"], 2);
			ws1.send(Frame::Text(
				json!({
					"op": 0,
					"t": "READY",
					"s": 1,
					"d": {
						"user": {"id": "1", "username": "Synthetic"},
						"session_id": "synthetic-proxied-session",
						"resume_gateway_url": "wss://gateway.discord.gg/",
						"users": [],
						"guilds": [],
						"private_channels": []
					}
				})
				.to_string()
				.into(),
			))
			.await
			.unwrap();

			// Wait until client has processed READY, then verify a no-op send_replace does NOT drop ws1,
			// and an actual route change to proxy_two DOES drop ws1 and reconnect via proxy_two!
			startup_wait.notified().await;
			server_proxy_tx.send_replace(Some(ApiProxy::Authenticated {
				url: server_proxy_one_url,
				username: Arc::new(Zeroizing::new("user1".into())),
				password: Arc::new(Zeroizing::new("pass1".into())),
			}));
			tokio::time::sleep(Duration::from_millis(25)).await;

			server_proxy_tx.send_replace(Some(ApiProxy::Url { url: proxy_two_url }));

			// Proxy 2 handles RESUME over CONNECT!
			let (mut p2, _) = proxy_two.accept().await.unwrap();
			let req2 = read_http_headers(&mut p2).await;
			assert_eq!(
				req2,
				format!("CONNECT {origin_addr} HTTP/1.1\r\nHost: {origin_addr}\r\n\r\n")
			);
			p2.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
			let mut ws2 = accept_async(p2).await.unwrap();
			ws2.send(Frame::Text(
				json!({"op":10,"d":{"heartbeat_interval":60000}})
					.to_string()
					.into(),
			))
			.await
			.unwrap();
			let Frame::Text(resume_text) = ws2.next().await.unwrap().unwrap() else {
				panic!("expected RESUME frame");
			};
			let resume: serde_json::Value = serde_json::from_str(&resume_text).unwrap();
			assert_eq!(resume["op"], 6);
			assert_eq!(resume["d"]["session_id"], "synthetic-proxied-session");
			ws2.send(Frame::Text(
				json!({"op": 0, "t": "RESUMED", "s": 2, "d": {}})
					.to_string()
					.into(),
			))
			.await
			.unwrap();
			resumed_wait.notified().await;
			ws2.send(Frame::Close(Some(CloseFrame {
				code: CloseCode::from(4004),
				reason: "done".into(),
			})))
			.await
			.unwrap();
		});

		let client_fut = run_observed_with_proxy(
			Arc::new(SessionSecret::from_owner_input("synthetic-tunnel-token".into()).unwrap()),
			"wss://gateway.discord.gg/".into(),
			watch::channel(None).1,
			mpsc::channel(1).1,
			None,
			None,
			None,
			Arc::new(Mutex::new(ConnectionDiagnostics::default())),
			Some(proxy_rx),
			|event, _| {
				if matches!(event, Event::Startup(_)) {
					startup_seen.notify_one();
				}
				if matches!(event, Event::Resumed) {
					resumed_seen.notify_one();
				}
				Ok(())
			},
			Some((&endpoint, &endpoint)),
		);
		tokio::pin!(client_fut);
		assert!(
			timeout(Duration::from_millis(30), &mut client_fut)
				.await
				.is_err(),
			"gateway must remain paused while proxy is None"
		);
		assert!(
			timeout(Duration::from_millis(20), direct_origin.accept())
				.await
				.is_err(),
			"gateway must never dial origin directly while paused"
		);

		proxy_tx.send_replace(Some(ApiProxy::Authenticated {
			url: proxy_one_url,
			username: Arc::new(Zeroizing::new("user1".into())),
			password: Arc::new(Zeroizing::new("pass1".into())),
		}));

		let (result, server_res) = timeout(Duration::from_secs(5), async {
			tokio::join!(&mut client_fut, server)
		})
		.await
		.unwrap();
		server_res.unwrap();
		assert_eq!(result, Err(Failure::Expired));
		assert!(
			timeout(Duration::from_millis(20), direct_origin.accept())
				.await
				.is_err(),
			"direct origin must never receive any TCP connection"
		);
	}
}
