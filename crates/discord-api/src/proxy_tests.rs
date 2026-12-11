use super::*;
use proxy::ApiProxy;
use tokio::{
	io::{AsyncReadExt, AsyncWriteExt},
	net::{TcpListener, TcpStream},
	sync::watch,
	time::timeout,
};

async fn headers(stream: &mut TcpStream) -> String {
	let mut bytes = Vec::new();
	while !bytes.ends_with(b"\r\n\r\n") {
		assert!(bytes.len() < 4096);
		bytes.push(stream.read_u8().await.unwrap());
	}
	String::from_utf8(bytes).unwrap()
}
async fn read_request(stream: &mut TcpStream) -> (String, Vec<u8>) {
	let head = headers(stream).await;
	let length = head
		.lines()
		.find_map(|line| {
			let (name, value) = line.split_once(':')?;
			name.eq_ignore_ascii_case("content-length")
				.then(|| value.trim().parse::<usize>().unwrap())
		})
		.unwrap_or(0);
	assert!(length <= 64 * 1024);
	let mut body = vec![0u8; length];
	if length > 0 {
		stream.read_exact(&mut body).await.unwrap();
	}
	(head, body)
}
fn api(receiver: watch::Receiver<Option<ApiProxy>>) -> DiscordApi {
	DiscordApi::with_proxy(
		Arc::new(SessionSecret::from_owner_input("SYNTHETIC_PROXY_TOKEN".into()).unwrap()),
		receiver,
	)
	.unwrap()
}

#[tokio::test]
async fn paused_route_rechecks_stop_before_dispatch() {
	let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let (route, receive) = watch::channel(None);
	let mut api = api(receive);
	api.base = format!("http://{}", origin.local_addr().unwrap());
	let pending = api.request(Method::POST, "/synthetic", None);
	tokio::pin!(pending);
	assert!(
		timeout(Duration::from_millis(25), &mut pending)
			.await
			.is_err()
	);
	assert!(
		api.proxy.try_lock().is_err(),
		"request is awaiting its route"
	);
	api.stop();
	route.send_replace(Some(ApiProxy::Direct));
	assert_eq!(
		timeout(Duration::from_secs(1), pending).await.unwrap(),
		Err(Failure::Expired)
	);
	assert!(
		timeout(Duration::from_millis(25), origin.accept())
			.await
			.is_err()
	);
}

#[tokio::test]
async fn paused_route_obeys_cooldown_added_before_unpause() {
	let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let (route, receive) = watch::channel(None);
	let mut api = api(receive);
	api.base = format!("http://{}", origin.local_addr().unwrap());
	let pending = api.request(Method::POST, "/synthetic", None);
	tokio::pin!(pending);
	assert!(
		timeout(Duration::from_millis(25), &mut pending)
			.await
			.is_err()
	);
	assert!(
		api.proxy.try_lock().is_err(),
		"request is awaiting its route"
	);
	let deadline = Instant::now() + Duration::from_millis(100);
	api.cooldown.lock().await.global = deadline;
	route.send_replace(Some(ApiProxy::Direct));
	let server = tokio::spawn(async move {
		let (mut stream, _) = origin.accept().await.unwrap();
		assert!(
			Instant::now() >= deadline,
			"unpause must not bypass cooldown"
		);
		assert!(
			headers(&mut stream)
				.await
				.starts_with("POST /synthetic HTTP/1.1\r\n")
		);
		stream
			.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
			.await
			.unwrap();
	});
	assert_eq!(
		timeout(Duration::from_secs(1), pending)
			.await
			.unwrap()
			.unwrap(),
		b"{}"
	);
	server.await.unwrap();
}

#[tokio::test]
async fn waits_for_configuration_then_routes_future_requests_and_rejects_invalid_changes() {
	let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let (route, receive) = watch::channel(None);
	let mut api = api(receive);
	api.base = "http://synthetic-api.invalid/api/v10".into();
	assert!(
		timeout(Duration::from_millis(25), api.rest_client())
			.await
			.is_err()
	);
	route.send_replace(Some(ApiProxy::Url {
		url: format!("http://{}", proxy.local_addr().unwrap()),
	}));
	let server = tokio::spawn(async move {
		let (mut stream, _) = proxy.accept().await.unwrap();
		let request = headers(&mut stream).await;
		assert!(
			request.starts_with("GET http://synthetic-api.invalid/api/v10/synthetic HTTP/1.1\r\n")
		);
		assert!(
			request
				.to_ascii_lowercase()
				.contains("authorization: synthetic_proxy_token\r\n")
		);
		stream
			.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
			.await
			.unwrap();
	});
	assert_eq!(
		api.request(Method::GET, "/synthetic", None).await.unwrap(),
		b"{}"
	);
	server.await.unwrap();
	route.send_replace(Some(ApiProxy::Url {
		url: "http://user:secret@proxy.invalid".into(),
	}));
	assert!(api.rest_client().await.is_err());
	// Rejected settings cannot reuse the old connection; disabling restores direct routing.
	route.send_replace(Some(ApiProxy::Direct));
	let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
	api.base = format!("http://{}", origin.local_addr().unwrap());
	let server = tokio::spawn(async move {
		let (mut stream, _) = origin.accept().await.unwrap();
		assert!(
			headers(&mut stream)
				.await
				.starts_with("GET /synthetic HTTP/1.1\r\n")
		);
		stream
			.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
			.await
			.unwrap();
	});
	assert_eq!(
		api.request(Method::GET, "/synthetic", None).await.unwrap(),
		b"{}"
	);
	server.await.unwrap();
}

#[tokio::test]
async fn rejected_connect_does_not_expose_discord_token_or_fall_back_direct() {
	let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let (_, receive) = watch::channel(Some(ApiProxy::Url {
		url: format!("http://{}", proxy.local_addr().unwrap()),
	}));
	let mut api = api(receive);
	api.base = format!("https://{}", origin.local_addr().unwrap());
	let server = tokio::spawn(async move {
		let (mut stream, _) = proxy.accept().await.unwrap();
		let request = headers(&mut stream).await;
		assert!(request.starts_with("CONNECT 127.0.0.1:"));
		assert!(!request.to_ascii_lowercase().contains("authorization:"));
		assert!(!request.contains("SYNTHETIC_PROXY_TOKEN"));
		stream.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
	});
	assert_eq!(
		timeout(
			Duration::from_secs(3),
			api.request(Method::GET, "/synthetic", None)
		)
		.await
		.unwrap(),
		Err(Failure::Network)
	);
	server.await.unwrap();
	assert!(
		timeout(Duration::from_millis(50), origin.accept())
			.await
			.is_err()
	);
}

#[tokio::test]
async fn authenticated_connect_sends_only_proxy_credentials_and_never_falls_back() {
	let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let (_, receive) = watch::channel(Some(ApiProxy::Authenticated {
		url: format!("http://{}", proxy.local_addr().unwrap()),
		username: std::sync::Arc::new(zeroize::Zeroizing::new("owner".into())),
		password: std::sync::Arc::new(zeroize::Zeroizing::new("synthetic-password".into())),
	}));
	let mut api = api(receive);
	api.base = format!("https://{}", origin.local_addr().unwrap());
	let server = tokio::spawn(async move {
		let (mut stream, _) = proxy.accept().await.unwrap();
		let request = headers(&mut stream).await;
		assert!(request.starts_with("CONNECT 127.0.0.1:"));
		assert!(
			request
				.to_ascii_lowercase()
				.contains("proxy-authorization: basic b3duzxi6c3ludghldgljlxbhc3n3b3jk\r\n")
		);
		assert!(!request.to_ascii_lowercase().contains("\r\nauthorization:"));
		assert!(!request.contains("SYNTHETIC_PROXY_TOKEN"));
		stream.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
	});
	assert_eq!(
		timeout(
			Duration::from_secs(3),
			api.request(Method::GET, "/synthetic", None)
		)
		.await
		.unwrap(),
		Err(Failure::Network)
	);
	server.await.unwrap();
	assert!(
		timeout(Duration::from_millis(50), origin.accept())
			.await
			.is_err()
	);
}

#[tokio::test]
async fn upload_honors_proxy_pause_and_rebuilds_on_route_change_without_credentials() {
	let direct_storage = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let proxy_one = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let proxy_two = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let (route, receive) = watch::channel(None);
	let mut api = api(receive);
	api.base = "http://synthetic-upload-api.invalid/api/v10".into();
	let storage_addr = direct_storage.local_addr().unwrap();
	api.upload_origin = Some(storage_addr);
	assert!(
		timeout(Duration::from_millis(25), api.upload_client())
			.await
			.is_err()
	);

	for (index, proxy) in [(0usize, proxy_one), (1usize, proxy_two)] {
		route.send_replace(Some(ApiProxy::Url {
			url: format!("http://{}", proxy.local_addr().unwrap()),
		}));
		let upload_url = format!("http://{storage_addr}/signed-{index}");
		let server = tokio::spawn(async move {
			// 1. Attachment slot allocation POST via proxy
			let (mut s1, _) = proxy.accept().await.unwrap();
			let (req1, _) = read_request(&mut s1).await;
			assert!(req1.starts_with(
				"POST http://synthetic-upload-api.invalid/api/v10/channels/1/attachments HTTP/1.1\r\n"
			));
			let alloc_body = serde_json::json!({
				"attachments": [{"id": "0", "upload_url": upload_url, "upload_filename": "synthetic/emoji-7.png"}]
			})
			.to_string();
			s1.write_all(
				format!(
					"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{alloc_body}",
					alloc_body.len()
				)
				.as_bytes(),
			)
			.await
			.unwrap();
			let _ = s1.shutdown().await;

			// 2. Signed storage PUT via proxy (credential-free!)
			let (mut s2, _) = proxy.accept().await.unwrap();
			let (req2, body) = read_request(&mut s2).await;
			assert!(req2.starts_with(&format!(
				"PUT http://{storage_addr}/signed-{index} HTTP/1.1\r\n"
			)));
			assert!(!req2.to_ascii_lowercase().contains("authorization:"));
			assert!(!req2.contains("SYNTHETIC_PROXY_TOKEN"));
			assert_eq!(body.as_slice(), b"synthetic");
			s2.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
				.await
				.unwrap();
			let _ = s2.shutdown().await;

			// 3. Final message POST via proxy
			let (mut s3, _) = proxy.accept().await.unwrap();
			let (req3, _) = read_request(&mut s3).await;
			assert!(req3.starts_with(
				"POST http://synthetic-upload-api.invalid/api/v10/channels/1/messages HTTP/1.1\r\n"
			));
			let msg_body = r#"{"id":"3","channel_id":"1","author":{"id":"4","username":"Synthetic"},"nonce":"synthetic-upload"}"#;
			s3.write_all(
				format!(
					"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{msg_body}",
					msg_body.len()
				)
				.as_bytes(),
			)
			.await
			.unwrap();
			let _ = s3.shutdown().await;
		});
		let source = upload::Source::image_bytes("emoji-7.png".into(), b"synthetic".to_vec())
			.expect("valid image fixture");
		let (progress, _) = watch::channel(upload::Status::Preparing);
		let (_cancel, cancelled) = watch::channel(false);
		let command = Command::Send {
			sticker: None,
			channel: Id(1),
			content: String::new(),
			nonce: "synthetic-upload".into(),
			reply: None,
			tts: false,
		};
		let event = timeout(
			Duration::from_secs(5),
			api.upload_message(command, source, progress, cancelled),
		)
		.await
		.unwrap();
		match event {
			Event::SendResult {
				result: Ok(message),
				..
			} => assert_eq!(message.id, Id(3), "unexpected message id on route {index}"),
			Event::SendResult {
				result: Err(error), ..
			} => panic!("upload failed on route {index}: {error:?}"),
			_ => panic!("unexpected non-SendResult event on route {index}"),
		}
		server.await.unwrap();
		assert!(
			timeout(Duration::from_millis(25), direct_storage.accept())
				.await
				.is_err()
		);
	}
}
