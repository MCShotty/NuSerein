use crate::{DiscordApi, Failure};
use model::{Id, forum::Page};
use reqwest::Method;

const FORUM_MESSAGE_LIMIT: usize = 50;

impl DiscordApi {
	pub(super) async fn forum_summary(
		&self,
		channel: Id,
	) -> Result<model::forum::Summary, Failure> {
		if channel.0 == 0 {
			return Err(Failure::Protocol);
		}

		let bytes = self
			.request_limited(
				Method::GET,
				&format!("/channels/{channel}/messages?limit={FORUM_MESSAGE_LIMIT}"),
				None,
				discord_protocol::forum::MAX_WIRE,
			)
			.await?;

		let recent = discord_protocol::decode::<discord_protocol::forum::Recent>(&bytes)
			.map_err(|_| Failure::Protocol)?;

		recent.into_summary(channel).map_err(|_| Failure::Protocol)
	}

	/// Active posts of one forum. The gateway only syncs joined threads, so the list is fetched.
	///
	/// The per-forum search route and `sort_by=`/`name=`/`tag=`/`tag_setting=` query params are
	/// unofficial normal-account client behavior.
	#[allow(clippy::too_many_arguments)]
	pub(super) async fn forum_posts(
		&self,
		parent: Id,
		guild: Id,
		offset: usize,
		sort: model::forum::Sort,
		name: Option<&str>,
		tags: &[Id],
		match_all: bool,
	) -> Result<Page, Failure> {
		if parent.0 == 0
			|| guild.0 == 0
			|| offset > model::forum::MAX_POSTS
			|| name.is_some_and(|n| n.chars().count() > 100 || n.chars().any(char::is_control))
			|| tags.len() > model::forum::MAX_APPLIED_TAGS
			|| tags.iter().any(|t| t.0 == 0)
		{
			return Err(Failure::Protocol);
		}

		self.searched_posts(parent, guild, offset, sort, name, tags, match_all)
			.await
	}

	#[allow(clippy::too_many_arguments)]
	async fn searched_posts(
		&self,
		parent: Id,
		guild: Id,
		offset: usize,
		sort: model::forum::Sort,
		name: Option<&str>,
		tags: &[Id],
		match_all: bool,
	) -> Result<Page, Failure> {
		let sort_by = match sort {
			model::forum::Sort::Activity => "last_message_time",
			model::forum::Sort::Created => "creation_time",
		};
		let mut path = format!(
			"/channels/{parent}/threads/search?archived=false&sort_by={sort_by}&sort_order=desc&limit={}&offset={offset}",
			model::forum::PAGE_SIZE
		);
		if let Some(name) = name.map(str::trim).filter(|s| !s.is_empty()) {
			path.push_str("&name=");
			percent_encode_query(&mut path, name);
		}
		for tag in tags {
			path.push_str(&format!("&tag={tag}"));
		}
		if match_all && tags.len() > 1 {
			path.push_str("&tag_setting=match_all");
		}

		let bytes = self
			.request_limited(Method::GET, &path, None, discord_protocol::forum::MAX_WIRE)
			.await?;
		let status: discord_protocol::search::Reply =
			discord_protocol::decode(&bytes).map_err(|_| Failure::Protocol)?;
		if status
			.code
			.is_some_and(|code| (110_000..120_000).contains(&code))
		{
			let delay = crate::safe_delay(status.retry_after)?;
			self.cooldown.lock().await.observe(
				&crate::rate_limits::Route::new(&Method::GET, &path),
				None,
				Some(delay),
				false,
			)?;
			return Err(Failure::RateLimited);
		}
		if status.code.is_some() {
			return Err(Failure::Protocol);
		}

		let reply = discord_protocol::decode::<discord_protocol::forum::Reply>(&bytes)
			.map_err(|_| Failure::Protocol)?;

		reply
			.into_page(parent, guild)
			.map_err(|_| Failure::Protocol)
	}
}

fn percent_encode_query(out: &mut String, input: &str) {
	for &byte in input.as_bytes() {
		if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
			out.push(byte as char);
		} else {
			use std::fmt::Write;
			let _ = write!(out, "%{byte:02X}");
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use client_core::{Command, Event, auth::SessionSecret};
	use std::{sync::Arc, time::Duration};
	use tokio::{
		io::{AsyncReadExt, AsyncWriteExt},
		net::TcpListener,
	};

	async fn create_api(listener: &TcpListener) -> DiscordApi {
		let mut api = DiscordApi::new(Arc::new(
			SessionSecret::from_owner_input("SYNTHETIC_FORUM_TOKEN".into()).unwrap(),
		))
		.unwrap();

		api.base = format!("http://{}", listener.local_addr().unwrap());

		api
	}

	async fn respond(listener: &TcpListener, route: &str, status: &str, body: &str) {
		let (mut socket, _) = listener.accept().await.unwrap();

		let mut request = Vec::new();

		loop {
			let mut buffer = [0; 1024];
			let n = socket.read(&mut buffer).await.unwrap();

			assert!(n > 0);

			request.extend_from_slice(&buffer[..n]);

			assert!(request.len() < 4096);

			if request.windows(4).any(|window| window == b"\r\n\r\n") {
				break;
			}
		}

		let text = std::str::from_utf8(&request).unwrap();

		assert!(text.starts_with(&format!("GET {route} HTTP/1.1\r\n")));
		assert!(text.contains("SYNTHETIC_FORUM_TOKEN"));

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

	fn thread_row(guild: &str) -> String {
		format!(
			r#"{{"id":"9","guild_id":"{guild}","parent_id":"2","type":11,"name":"Synthetic","thread_metadata":{{"archived":false}}}}"#
		)
	}

	fn search_route(offset: usize) -> String {
		format!(
			"/channels/2/threads/search?archived=false&sort_by=last_message_time&sort_order=desc&limit={}&offset={offset}",
			model::forum::PAGE_SIZE
		)
	}

	#[tokio::test]
	async fn forum_posts_are_paginated() {
		tokio::time::timeout(Duration::from_secs(10), async {
			let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
			let api = create_api(&listener).await;

			let first_body = format!(
				r#"{{"threads":[{}],"members":[],"has_more":true,"total_results":2}}"#,
				thread_row("1")
			);

			let server = tokio::spawn(async move {
				respond(&listener, &search_route(0), "200 OK", &first_body).await;

				respond(
					&listener,
					&search_route(25),
					"200 OK",
					r#"{"threads":[],"members":[],"has_more":false}"#,
				)
				.await;
			});

			let Event::ForumPosts {
				parent: Id(2),
				request: 4,
				result: Ok(page),
			} = api.execute(Command::ForumPosts {
				parent: Id(2),
				guild: Id(1),
				offset: 0,
				sort: model::forum::Sort::Activity,
				name: None,
				tags: vec![],
				match_all: false,
				request: 4,
			})
			.await
			else {
				panic!()
			};

			assert_eq!(page.threads[0].id, Id(9));
			assert!(page.more);

			let exhausted = api
				.forum_posts(
					Id(2),
					Id(1),
					25,
					model::forum::Sort::Activity,
					None,
					&[],
					false,
				)
				.await
				.unwrap();

			assert!(exhausted.threads.is_empty());
			assert!(!exhausted.more);

			server.await.unwrap();
		})
		.await
		.unwrap();
	}

	#[tokio::test]
	async fn forum_posts_encode_creation_sort_multiple_tags_and_match_all() {
		tokio::time::timeout(Duration::from_secs(10), async {
			let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
			let api = create_api(&listener).await;
			let expected_route = format!(
				"/channels/2/threads/search?archived=false&sort_by=creation_time&sort_order=desc&limit={}&offset=0&name=ui%20bug&tag=10&tag=20&tag_setting=match_all",
				model::forum::PAGE_SIZE
			);
			let body = format!(
				r#"{{"threads":[{}],"members":[],"has_more":false}}"#,
				thread_row("1")
			);
			let server = tokio::spawn(async move {
				respond(&listener, &expected_route, "200 OK", &body).await;
			});

			let page = api
				.forum_posts(
					Id(2),
					Id(1),
					0,
					model::forum::Sort::Created,
					Some("ui bug"),
					&[Id(10), Id(20)],
					true,
				)
				.await
				.unwrap();
			assert_eq!(page.threads.len(), 1);
			server.await.unwrap();
		})
		.await
		.unwrap();
	}

	#[tokio::test]
	async fn forum_posts_report_indexing_without_calling_bot_only_endpoints() {
		tokio::time::timeout(Duration::from_secs(10), async {
			let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
			let api = create_api(&listener).await;

			let server = tokio::spawn(async move {
				respond(
					&listener,
					&search_route(0),
					"202 Accepted",
					r#"{"code":110000,"retry_after":1.5}"#,
				)
				.await;
			});

			assert!(matches!(
				api.forum_posts(
					Id(2),
					Id(1),
					0,
					model::forum::Sort::Activity,
					None,
					&[],
					false
				)
				.await,
				Err(Failure::RateLimited)
			));
			let route = crate::rate_limits::Route::new(&Method::GET, &search_route(0));
			assert!(
				api.cooldown.lock().await.deadline(&route).unwrap() > tokio::time::Instant::now()
			);

			server.await.unwrap();
		})
		.await
		.unwrap();
	}
	#[tokio::test]
	async fn forum_search_protocol_error_does_not_try_a_bot_only_route() {
		tokio::time::timeout(Duration::from_secs(5), async {
			let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
			let api = create_api(&listener).await;
			let server = tokio::spawn(async move {
				respond(
					&listener,
					&search_route(0),
					"404 Not Found",
					r#"{"code":0}"#,
				)
				.await;
			});
			assert!(matches!(
				api.forum_posts(
					Id(2),
					Id(1),
					0,
					model::forum::Sort::Activity,
					None,
					&[],
					false
				)
				.await,
				Err(Failure::Protocol)
			));
			server.await.unwrap();
		})
		.await
		.unwrap();
	}

	#[tokio::test]
	async fn forum_posts_reject_foreign_threads() {
		tokio::time::timeout(Duration::from_secs(10), async {
			let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
			let api = create_api(&listener).await;

			let body = format!(
				r#"{{"threads":[{}],"members":[],"has_more":false}}"#,
				thread_row("7")
			);

			let server = tokio::spawn(async move {
				respond(&listener, &search_route(25), "200 OK", &body).await;
			});

			assert!(matches!(
				api.forum_posts(
					Id(2),
					Id(1),
					25,
					model::forum::Sort::Activity,
					None,
					&[],
					false
				)
				.await,
				Err(Failure::Protocol)
			));

			server.await.unwrap();
		})
		.await
		.unwrap();
	}

	#[tokio::test]
	async fn forum_posts_propagate_forbidden() {
		tokio::time::timeout(Duration::from_secs(10), async {
			let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
			let api = create_api(&listener).await;

			let server = tokio::spawn(async move {
				respond(
					&listener,
					&search_route(0),
					"403 Forbidden",
					r#"{"code":50013}"#,
				)
				.await;
			});

			assert!(matches!(
				api.forum_posts(
					Id(2),
					Id(1),
					0,
					model::forum::Sort::Activity,
					None,
					&[],
					false
				)
				.await,
				Err(Failure::Forbidden)
			));

			server.await.unwrap();
		})
		.await
		.unwrap();
	}

	#[tokio::test]
	async fn forum_posts_reject_invalid_ids() {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let api = create_api(&listener).await;

		assert!(matches!(
			api.forum_posts(
				Id(0),
				Id(1),
				0,
				model::forum::Sort::Activity,
				None,
				&[],
				false
			)
			.await,
			Err(Failure::Protocol)
		));

		assert!(matches!(
			api.forum_posts(
				Id(2),
				Id(0),
				0,
				model::forum::Sort::Activity,
				None,
				&[],
				false
			)
			.await,
			Err(Failure::Protocol)
		));

		assert!(matches!(
			api.forum_posts(
				Id(2),
				Id(1),
				model::forum::MAX_POSTS + 1,
				model::forum::Sort::Activity,
				None,
				&[],
				false
			)
			.await,
			Err(Failure::Protocol)
		));
	}
}
