//! Exhaustive command dispatch under the existing read and MFA scopes.
use super::{
	ADMIN_READ, Command, DiscordApi, Duration, Event, Failure, Id, Instant, MAX_RATE_LIMIT_WAIT,
	Method, PROFILE_EXTRAS, SPECULATIVE, allowed_mentions, mfa, rate_limits, reaction_emoji_path,
	reaction_path, reaction_user_path, reaction_users_path, stream_preview_url,
};
use discord_protocol::{MessageDto, UserDto, decode, profile};

impl DiscordApi {
	/// Runs one typed command and returns its typed event.
	/// [`Self::execute`] for the write queue. Like the official client, a message Discord
	/// rate-limits (documented: a 429 request is not processed, so nothing was created) stays
	/// pending and is resent with the same nonce once the service's wait has passed; `execute`
	/// sleeps out that shared cooldown first. `throttled` hears each wait. Ambiguous outcomes are
	/// never resent.
	pub async fn execute_write(&self, command: Command, mut throttled: impl FnMut(&str)) -> Event {
		/// Resends of one message, each after the wait Discord asked for.
		const MAX_SEND_RETRIES: usize = 30;
		let resend = match &command {
			Command::Send {
				sticker,
				channel,
				content,
				nonce,
				reply,
				tts,
			} => Some((
				*sticker,
				*channel,
				content.clone(),
				nonce.clone(),
				*reply,
				*tts,
			)),
			_ => None,
		};
		let mut event = self.execute(command).await;
		let Some((sticker, channel, content, nonce, reply, tts)) = resend else {
			return event;
		};
		let route =
			rate_limits::Route::new(&Method::POST, &format!("/channels/{channel}/messages"));
		for _ in 0..MAX_SEND_RETRIES {
			if !matches!(
				event,
				Event::SendResult {
					result: Err(Failure::RateLimited),
					..
				}
			) || self.stopped()
			{
				break;
			}
			let waitable = self
				.cooldown
				.lock()
				.await
				.deadline(&route)
				.is_ok_and(|next| next <= Instant::now() + MAX_RATE_LIMIT_WAIT);
			if !waitable {
				break;
			}
			throttled(&nonce);
			event = self
				.execute(Command::Send {
					sticker,
					channel,
					content: content.clone(),
					nonce: nonce.clone(),
					reply,
					tts,
				})
				.await;
		}
		event
	}
	pub async fn execute(&self, command: Command) -> Event {
		if client_core::server_admin::ReadKey::of(&command, 0).is_some() {
			ADMIN_READ.scope((), self.execute_scoped(command)).await
		} else {
			self.execute_scoped(command).await
		}
	}
	pub(super) async fn execute_scoped(&self, command: Command) -> Event {
		if let Some(target) = client_core::mfa::Target::from_command(&command) {
			mfa::OPERATION
				.scope(target, self.execute_unscoped(command))
				.await
		} else {
			self.execute_unscoped(command).await
		}
	}
	pub(super) async fn execute_unscoped(&self, command: Command) -> Event {
		match command {
			Command::ChannelPreferences(request) => {
				Event::ChannelPreferences(client_core::preferences_sync::Finished {
					generation: request.generation,
					guild: request.guild,
					request: request.request,
					result: self.channel_preferences(&request).await,
				})
			}
			Command::Mfa(request) => Event::Mfa(self.mfa_request(*request).await),
			Command::Report(request) => Event::Report(client_core::reporting::Event {
				target: request.target,
				request: request.request,
				result: self.report(&request).await,
			}),
			Command::FirstDirectMessage { channel, request } => {
				self.first_direct_message(channel, request).await
			}
			Command::CancelAutocomplete => Event::Autocomplete(
				client_core::application_commands::CompletionEvent::Submitted {
					nonce: String::new(),
					result: Ok(()),
				},
			),
			Command::Autocomplete(request) => Event::Autocomplete(
				client_core::application_commands::CompletionEvent::Submitted {
					result: self.interaction(&request, None).await,
					nonce: request.nonce,
				},
			),

			Command::InboxAction { request, action } => Event::InboxAction {
				request,
				result: self.inbox_action(&action).await,
			},
			Command::Mentions {
				before,
				filter,
				request,
			} => Event::Mentions {
				request,
				result: self.mentions(before, filter).await,
			},
			Command::UnreadPreview { channel, request } => {
				self.unread_preview(channel, request).await
			}
			Command::ApplicationCommands {
				channel,
				guild,
				context,
				request,
			} => Event::ApplicationCommands {
				channel,
				request,
				result: self.application_commands(channel, guild, context).await,
			},
			Command::Interaction(request) => {
				Event::Interaction(client_core::interactions::Event::Submitted {
					result: self.interaction(&request, None).await,
					nonce: request.nonce,
				})
			}
			Command::MessagingPermissions { request, change } => Event::MessagingPermissions {
				request,
				result: self.account_messaging_permissions(change).await,
			},
			Command::Community {
				guild,
				user,
				request,
				action,
				..
			} => Event::Community(self.community(guild, user, request, &action).await),
			Command::ServerAdmin {
				guild,
				request,
				action,
			} => Event::ServerAdmin(self.server_admin(guild, request, &action).await),
			Command::ServerSettings {
				guild,
				request,
				edit,
			} => Event::ServerSettings(self.server_settings(guild, request, edit).await),
			Command::MemberGuide {
				guild,
				user,
				request,
				action,
			} => Event::MemberGuide(self.member_guide(guild, user, request, action).await),
			Command::Onboarding {
				guild,
				request,
				action,
			} => Event::Onboarding(self.onboarding(guild, request, action).await),
			Command::SendServerInvite {
				guild,
				user,
				code,
				nonce,
				request,
			} => Event::ServerAction(client_core::server_actions::Event::InviteSent {
				guild,
				user,
				request,
				result: self
					.send_server_invite(user, &code, &nonce)
					.await
					.map(Box::new),
			}),
			Command::GroupAction { action, request } => {
				if let client_core::group_actions::Action::Create(users) = action {
					return Event::GroupAction(client_core::group_actions::Event::Created {
						request,
						result: self.create_group(users).await,
					});
				}
				if let client_core::group_actions::Action::TransferOwner { channel, user } = action
				{
					return Event::GroupAction(client_core::group_actions::Event::MembersLoaded {
						channel,
						request,
						result: self.transfer_group_owner(channel, user).await,
					});
				}
				if let client_core::group_actions::Action::LoadMembers(channel) = action {
					return Event::GroupAction(client_core::group_actions::Event::MembersLoaded {
						channel,
						request,
						result: self.group_members(channel).await,
					});
				}
				if let client_core::group_actions::Action::CreateInvite {
					channel,
					max_age,
					max_uses,
				} = action
				{
					return Event::GroupAction(client_core::group_actions::Event::InviteCreated {
						channel,
						request,
						result: self.create_group_invite(channel, max_age, max_uses).await,
					});
				}
				Event::GroupAction(client_core::group_actions::Event::Written {
					channel: action.channel(),
					request,
					result: self.group_action(action).await,
				})
			}
			Command::JoinInvite {
				code,
				request,
				captcha,
			} => self.join_invite(&code, request, captcha).await,
			Command::CreateGuild { request, sequence } => Event::GuildCreated {
				sequence,
				result: self.create_guild(&request).await,
			},
			Command::GuildFolders(settings) => Event::GuildFolders(match settings {
				Some((base, settings)) => self.save_guild_folders(base, settings).await,
				None => self.guild_folders().await,
			}),
			Command::ChannelAction {
				guild,
				channel,
				request,
				action,
			} => Event::ChannelAction(client_core::channel_actions::Event::Finished {
				guild,
				channel,
				request,
				result: self.channel_action(guild, channel, &action).await,
			}),
			Command::ServerAction { action, request } => {
				let result = self.server_action(action.clone()).await;
				Event::ServerAction(client_core::server_actions::Event::Written {
					action,
					request,
					result,
				})
			}
			Command::UserAction {
				action,
				request,
				captcha,
			} => {
				if let client_core::user_actions::Action::OpenDm(user) = action {
					let mut challenge = None;
					let result = self
						.open_dm(user, captcha.as_deref(), Some(&mut challenge))
						.await;
					if let Some(challenge) = challenge {
						return Event::UserAction(client_core::user_actions::Event::Challenge {
							action,
							request,
							challenge: Box::new(challenge),
						});
					}
					return Event::UserAction(client_core::user_actions::Event::DmOpened {
						user,
						request,
						result: result.map(Box::new),
					});
				}
				if let client_core::user_actions::Action::LoadNote(user) = action {
					return Event::UserAction(client_core::user_actions::Event::NoteLoaded {
						user,
						request,
						result: self.user_note(user).await,
					});
				}
				let mut challenge = None;
				let slot =
					client_core::user_actions::challengeable(&action).then_some(&mut challenge);
				let result = self.user_action(&action, captcha.as_deref(), slot).await;
				if let Some(challenge) = challenge {
					return Event::UserAction(client_core::user_actions::Event::Challenge {
						action,
						request,
						challenge: Box::new(challenge),
					});
				}
				Event::UserAction(client_core::user_actions::Event::Written {
					action,
					request,
					result,
				})
			}
			Command::Invite { code } => {
				let result = self.invite(&code).await.map(Box::new);
				Event::Invite { code, result }
			}
			Command::CreatePost {
				parent,
				guild,
				title,
				content,
				attachments,
				tags,
				request,
			} => {
				// Files are staged by the upload worker, which owns the whole post request.
				let result = if attachments.is_empty() {
					self.create_post(parent, guild, (&title, &tags), &content, None)
						.await
				} else {
					Err(Failure::ProtocolAt(
						"Upload unavailable; reselect the file to retry",
					))
				};
				Event::PostCreated {
					parent,
					request,
					result,
				}
			}
			Command::ForumSummaries { channels, request } => {
				Event::ForumSummaries {
					request,
					results: futures_util::future::join_all(channels.into_iter().map(
						|channel| async move { (channel, self.forum_summary(channel).await) },
					))
					.await,
				}
			}
			Command::ForumPosts {
				parent,
				guild,
				offset,
				sort,
				name,
				tags,
				match_all,
				request,
			} => {
				let result = self
					.forum_posts(
						parent,
						guild,
						offset,
						sort,
						name.as_deref(),
						&tags,
						match_all,
					)
					.await;
				Event::ForumPosts {
					parent,
					request,
					result,
				}
			}
			Command::Archives {
				parent,
				guild,
				kind,
				before,
				request,
			} => {
				let result = self.archives(parent, guild, kind, before).await;
				Event::Archives {
					parent,
					request,
					result,
				}
			}
			Command::ThreadStarter {
				thread,
				parent,
				request,
			} => {
				// Normal-user sessions read a message through history, not the bot-only
				// single-message endpoint; a thread shares its id with its starter.
				// Never accept a neighbouring message when the starter was deleted.
				let result = self
					.request(
						Method::GET,
						&format!("/channels/{parent}/messages?limit=1&around={thread}"),
						None,
					)
					.await
					.and_then(|bytes| {
						let [dto] =
							decode::<[MessageDto; 1]>(&bytes).map_err(|_| Failure::Protocol)?;
						if dto.id != thread || dto.channel_id != parent {
							return Err(Failure::Protocol);
						}
						Ok(dto.into_model())
					});
				Event::ThreadStarter {
					thread,
					request,
					result,
				}
			}
			Command::Pins {
				channel,
				before,
				request,
			} => {
				let result = self.pins(channel, before).await;
				Event::Search {
					channel,
					request,
					result,
				}
			}
			Command::Search {
				channel,
				guild,
				query,
				before,
				offset,
				sort,
				include_nsfw,
				request,
			} => {
				let result = self
					.search(channel, guild, &query, before, offset, sort, include_nsfw)
					.await;
				Event::Search {
					channel,
					request,
					result,
				}
			}
			Command::CancelSearch | Command::CancelMentions | Command::CancelReplyPreviews => {
				Event::Failure(Failure::Protocol)
			}
			Command::Gifs { query, request } => Event::Gifs {
				request,
				result: self.gifs(query.as_deref()).await,
			},
			Command::CancelGifs => Event::Failure(Failure::Protocol),
			Command::GifFavorites { request, change } => Event::GifFavorites {
				request,
				result: self.gif_favorites(change).await,
			},
			Command::ReactionPreferences { request } => Event::ReactionPreferences {
				request,
				result: self.reaction_preferences().await,
			},
			Command::MarkRead {
				channel,
				message,
				request,
				manual,
				mention_count,
			} => {
				let result = self
					.mark_read(channel, message, manual, mention_count)
					.await;
				Event::ReadState(client_core::read_state::Event::Result {
					channel,
					message,
					request,
					result,
				})
			}
			Command::MarkGuildRead { guild, request } => {
				let result = self.mark_guild_read(guild).await;
				Event::ReadState(client_core::read_state::Event::GuildAck {
					guild,
					request,
					result,
				})
			}
			Command::MarkAllRead { request, channels } => {
				let (acked, result) = self.mark_all_read(&channels).await;
				Event::ReadState(client_core::read_state::Event::AllAck {
					request,
					acked,
					result,
				})
			}
			Command::SetVoiceStatus {
				channel,
				status,
				request,
			} => {
				// Unofficial normal-account voice channel status route; live acceptance unverified.
				let result = if channel == Id(0)
					|| status.chars().count() > 500
					|| status.chars().any(char::is_control)
				{
					Err(Failure::Protocol)
				} else {
					self.request(
						Method::PUT,
						&format!("/channels/{channel}/voice-status"),
						Some(serde_json::json!({ "status": status })),
					)
					.await
					.map(|_| ())
				};
				Event::VoiceStatusSet {
					channel,
					status,
					request,
					result,
				}
			}
			Command::Polls(command) => {
				use client_core::polls::{Action, Event as E};
				let channel = command.channel;
				let message = command.message;
				if let Action::Voters { answer, after } = command.action {
					let result = async {
						let id = message.filter(|id| *id != Id(0)).ok_or(Failure::Protocol)?;
						if channel == Id(0) || answer == 0 {
							return Err(Failure::Protocol);
						}
						// Documented Get Answer Voters route, bounded to 100 users per page.
						let mut path = format!(
							"/channels/{channel}/polls/{id}/answers/{answer}?limit={}",
							client_core::polls::MAX_VOTERS
						);
						if let Some(after) = after.filter(|id| id.0 != 0) {
							path.push_str(&format!("&after={after}"));
						}
						let bytes = self.request(Method::GET, &path, None).await?;
						#[derive(serde::Deserialize)]
						struct VotersDto {
							#[serde(default)]
							users: Vec<discord_protocol::UserDto>,
						}
						let dto = decode::<VotersDto>(&bytes).map_err(|_| Failure::Protocol)?;
						Ok(dto
							.users
							.into_iter()
							.take(client_core::polls::MAX_VOTERS)
							.map(discord_protocol::UserDto::into_model)
							.collect())
					}
					.await;
					return Event::Polls(E::Voters {
						channel,
						message: message.unwrap_or(Id(0)),
						answer,
						request: command.request,
						result,
					});
				}
				let result = async {
					if channel == Id(0) {
						return Err(Failure::Protocol);
					}
					let bytes = match command.action {
						Action::Create(create) => {
							if message.is_some() || !create.valid() {
								return Err(Failure::Protocol);
							}
							let answers: Vec<_> = create
								.answers
								.iter()
								.map(|a| {
									let emoji = a.emoji.as_ref().map(|e| match e.id {
										Some(id) => serde_json::json!({"id": id.to_string()}),
										None => serde_json::json!({"name": e.name}),
									});
									let mut media = serde_json::json!({"text":a.text});
									if let Some(emoji) = emoji {
										media["emoji"] = emoji;
									}
									serde_json::json!({"poll_media":media})
								})
								.collect();
							self.request(
								Method::POST,
								&format!("/channels/{channel}/messages"),
								Some(serde_json::json!({
									"poll":{"question":{"text":create.question},"answers":answers,"duration":create.duration,
									"allow_multiselect":create.multiselect,"layout_type":1}, "nonce":command.nonce,
									"allowed_mentions":{"parse":[],"replied_user":false}
								})),
							)
							.await?
						}
						action => {
							let id = message.filter(|id| *id != Id(0)).ok_or(Failure::Protocol)?;
							let wrote = match action {
								Action::End => {
									return self
										.request(
											Method::POST,
											&format!("/channels/{channel}/polls/{id}/expire"),
											None,
										)
										.await
										.and_then(|bytes| {
											let dto = decode::<MessageDto>(&bytes)
												.map_err(|_| Failure::Ambiguous)?;
											if dto.id != id || dto.channel_id != channel {
												return Err(Failure::Ambiguous);
											}
											Ok(dto.into_model())
										});
								}
								Action::Vote(answers) => {
									if answers.len() > model::polls::MAX_ANSWERS
										|| answers
											.iter()
											.enumerate()
											.any(|(i, a)| *a == 0 || answers[..i].contains(a))
									{
										return Err(Failure::Protocol);
									}
									self.request(
										Method::PUT,
										&format!("/channels/{channel}/polls/{id}/answers/@me"),
										Some(serde_json::json!({"answer_ids":answers})),
									)
									.await?;
									true
								}
								Action::Read => false,
								Action::Create(_) | Action::Voters { .. } => unreachable!(),
							};
							let read_err = |failure: Failure| {
								if wrote && !failure.ends_session() {
									Failure::Ambiguous
								} else {
									failure
								}
							};
							let bytes = self
								.request(
									Method::GET,
									&format!("/channels/{channel}/messages?limit=1&around={id}"),
									None,
								)
								.await
								.map_err(read_err)?;
							let [dto] = decode::<[MessageDto; 1]>(&bytes)
								.map_err(|_| read_err(Failure::Protocol))?;
							if dto.id != id || dto.channel_id != channel {
								return Err(read_err(Failure::Protocol));
							}
							return Ok(dto.into_model());
						}
					};
					let dto = decode::<MessageDto>(&bytes).map_err(|_| Failure::Ambiguous)?;
					if dto.channel_id != channel {
						return Err(Failure::Ambiguous);
					}
					Ok(dto.into_model())
				}
				.await;
				Event::Polls(E::Result {
					channel,
					message,
					request: command.request,
					result: result.map(Box::new),
				})
			}
			Command::Reactions(command) => {
				use client_core::reactions::{Command as R, Event as E};
				Event::Reactions(match command {
					R::Read {
						channel,
						message,
						request,
					} => {
						let result = self
							.request(
								Method::GET,
								&format!("/channels/{channel}/messages?limit=1&around={message}"),
								None,
							)
							.await
							.and_then(|bytes| {
								// Normal-user sessions read a message through history, not
								// the bot-only single-message endpoint. Never use a neighbor.
								let [dto] = decode::<[MessageDto; 1]>(&bytes)
									.map_err(|_| Failure::Protocol)?;
								if dto.id != message || dto.channel_id != channel {
									return Err(Failure::Protocol);
								}
								Ok(dto.into_model().reactions.unwrap_or_default())
							});
						E::Read {
							channel,
							message,
							request,
							result,
						}
					}
					R::Set {
						channel,
						message,
						emoji,
						add,
						burst,
						request,
					} => {
						let result = match reaction_path(channel, message, &emoji, burst) {
							Some(path) => self
								.request(
									if add { Method::PUT } else { Method::DELETE },
									&path,
									None,
								)
								.await
								.map(|_| ()),
							None => Err(Failure::Protocol),
						};
						E::Written {
							channel,
							message,
							request,
							result,
						}
					}
					R::RemoveAll {
						channel,
						message,
						request,
					} => {
						// Documented: DELETE /channels/{c}/messages/{m}/reactions (MANAGE_MESSAGES).
						let result = if channel.0 == 0 || message.0 == 0 {
							Err(Failure::Protocol)
						} else {
							self.request(
								Method::DELETE,
								&format!("/channels/{channel}/messages/{message}/reactions"),
								None,
							)
							.await
							.map(|_| ())
						};
						E::Written {
							channel,
							message,
							request,
							result,
						}
					}
					R::RemoveEmoji {
						channel,
						message,
						emoji,
						request,
					} => {
						// Documented: DELETE /channels/{c}/messages/{m}/reactions/{emoji} (MANAGE_MESSAGES).
						let result = match reaction_emoji_path(channel, message, &emoji) {
							Some(path) => {
								self.request(Method::DELETE, &path, None).await.map(|_| ())
							}
							None => Err(Failure::Protocol),
						};
						E::Written {
							channel,
							message,
							request,
							result,
						}
					}
					R::RemoveUser {
						channel,
						message,
						emoji,
						user,
						request,
					} => {
						// Documented: DELETE /channels/{c}/messages/{m}/reactions/{emoji}/{user} (MANAGE_MESSAGES).
						let result = match reaction_user_path(channel, message, &emoji, user) {
							Some(path) => {
								self.request(Method::DELETE, &path, None).await.map(|_| ())
							}
							None => Err(Failure::Protocol),
						};
						E::Written {
							channel,
							message,
							request,
							result,
						}
					}
					R::Users {
						channel,
						message,
						emoji,
						burst,
						after,
						request,
					} => {
						let result =
							match reaction_users_path(channel, message, &emoji, burst, after) {
								Some(path) => self
									.request(Method::GET, &path, None)
									.await
									.and_then(|bytes| {
										let users = decode::<Vec<UserDto>>(&bytes)
											.map_err(|_| Failure::Protocol)?;
										if users.len() > client_core::reactions::REACTION_USER_PAGE
										{
											return Err(Failure::Protocol);
										}
										Ok(users.into_iter().map(UserDto::into_model).collect())
									}),
								None => Err(Failure::Protocol),
							};
						E::Users {
							channel,
							message,
							emoji,
							burst,
							request,
							result,
						}
					}
				})
			}
			Command::Profile {
				user,
				guild,
				request,
				with_mutuals,
				cosmetics,
			} => {
				let mut path = format!(
					"/users/{user}/profile?with_mutual_guilds={with_mutuals}&with_mutual_friends={with_mutuals}&with_mutual_friends_count=false"
				);
				if let Some(guild) = guild {
					path.push_str(&format!("&guild_id={guild}"));
				}
				let result = async {
					let bytes = self
						.request_limited(Method::GET, &path, None, profile::MAX_PROFILE_WIRE)
						.await?;
					let mut profile = profile::decode_profile(&bytes, guild, with_mutuals)
						.map_err(|_| Failure::Protocol)?;
					if profile.user.id != user {
						return Err(Failure::Protocol);
					}
					// Optional names/artwork must not hold the entire profile behind slow reads
					// or a shared service cooldown. Dropping these reads is safe: they never write.
					let effect = profile.effect_sku.filter(|_| cosmetics.effects);
					let frame = profile.frame_sku.filter(|_| cosmetics.frames);
					let (board, catalog, badges) = tokio::join!(
						tokio::time::timeout(
							PROFILE_EXTRAS,
							self.load_profile_board_games(&mut profile),
						),
						tokio::time::timeout(
							PROFILE_EXTRAS,
							self.load_profile_collectibles(effect, frame),
						),
						// Only the account's own profile is requested without mutuals.
						tokio::time::timeout(
							Duration::from_secs(2),
							self.load_badge_catalog(user, !with_mutuals)
						),
					);
					if let Ok(result) = board {
						result?;
					}
					if let Ok(result) = badges {
						profile.badge_catalog = result?.map(Box::new);
						if !profile.valid() {
							profile.badge_catalog = None;
						}
					}
					if let Ok(result) = catalog {
						let (effect, frame) = result?;
						profile.effect = effect.map(Box::new);
						profile.frame = frame.map(Box::new);
						// Artwork that would exceed the profile bound is dropped, not the profile.
						if !profile.valid() {
							profile.effect = None;
							profile.frame = None;
						}
					}
					Ok(Box::new(profile))
				}
				.await;
				Event::Profile {
					user,
					guild,
					request,
					result,
				}
			}
			Command::BadgeSettings { request, settings } => Event::BadgeSettings {
				request,
				result: self.save_badge_settings(settings).await,
			},
			Command::StreamPreview {
				guild,
				channel,
				user,
				request,
			} => {
				let key = format!("guild:{guild}:{channel}:{user}");
				let result = self
					.request_limited(Method::GET, &format!("/streams/{key}/preview"), None, 4096)
					.await
					.and_then(|bytes| stream_preview_url(&bytes, &key));
				Event::StreamPreview {
					guild,
					channel,
					user,
					request,
					result,
				}
			}
			Command::EditProfile {
				user,
				request,
				changes,
			} => Event::ProfileEdited {
				user,
				request,
				result: self.edit_profile(user, changes).await,
			},
			Command::AccountOverview { user, request } => Event::AccountOverview {
				user,
				request,
				result: self.account_overview(user).await,
			},
			Command::OwnedCosmetics {
				user,
				guild,
				request,
				change,
				nitro,
			} => Event::OwnedCosmetics(client_core::owned_cosmetics::Event {
				user,
				guild,
				request,
				result: self.owned_cosmetics(user, guild, change, nitro).await,
			}),
			Command::AccountConnections {
				user,
				request,
				change,
			} => Event::AccountConnections {
				user,
				request,
				result: if user.0 == 0 {
					Err(Failure::Protocol)
				} else {
					self.account_connections(change).await
				},
			},
			Command::AuthorizedApps {
				user,
				request,
				revoke,
			} => Event::AuthorizedApps {
				user,
				request,
				result: if user.0 == 0 {
					Err(Failure::Protocol)
				} else {
					self.authorized_apps(revoke).await
				},
			},
			Command::AuthSessions {
				user,
				request,
				logout,
			} => Event::AuthSessions {
				user,
				request,
				result: if user.0 == 0 {
					Err(Failure::Protocol)
				} else {
					self.auth_sessions(logout).await
				},
			},
			Command::SetPrimaryGuild {
				user,
				request,
				guild,
			} => Event::PrimaryGuildUpdated {
				user,
				request,
				guild,
				result: if user.0 == 0 {
					Err(Failure::Protocol)
				} else {
					self.set_primary_guild(user, guild).await
				},
			},
			Command::ServerProfile {
				user,
				guild,
				request,
				edit,
			} => Event::ServerProfile(client_core::server_profile::Event {
				user,
				guild,
				request,
				result: self.own_server_profile(user, guild, edit).await,
			}),
			Command::CancelProfile => Event::Failure(Failure::Protocol),
			Command::MemberSearch(_)
			| Command::MemberSearchLocal(_)
			| Command::Voice(_)
			| Command::Members { .. } => Event::Failure(Failure::Protocol),
			Command::History {
				channel,
				before,
				after,
				request,
			} => self.history(channel, before, after, request).await,
			Command::HistoryAround {
				channel,
				target,
				request,
			} => self.history_around(channel, target, request).await,
			Command::ReplyPreview {
				channel,
				message,
				request,
			} => self.reply_preview(channel, message, request).await,
			// The same request a click sends, but it gives way: without spare capacity or during
			// a cooldown it fails with Capacity at once, and a click that adopted it sends its own.
			Command::Prefetch(command) => {
				Box::pin(SPECULATIVE.scope((), self.execute(*command))).await
			}
			Command::Soundboard(command) => {
				use client_core::soundboard::{Event as E, Request as R};
				Event::Soundboard(match command {
					R::Settings(work) => E::Settings {
						work,
						result: self.soundboard_settings(work).await,
					},
					R::Default { request } => E::Default {
						request,
						result: self.soundboard_catalog(None).await,
					},
					R::Guild { guild, request } | R::ExternalGuild { guild, request } => E::Guild {
						request,
						guild,
						result: self.soundboard_catalog(Some(guild)).await,
					},
					R::Send {
						request,
						channel,
						sound,
						source_guild,
						..
					}
					| R::SendEntrance {
						request,
						channel,
						sound,
						source_guild,
						..
					} => E::Sent {
						request,
						channel,
						sound,
						result: if channel.0 == 0
							|| sound.0 == 0 || source_guild.is_some_and(|id| id.0 == 0)
						{
							Err(Failure::Protocol)
						} else {
							let mut body = serde_json::json!({"sound_id": sound});
							if let Some(guild) = source_guild {
								body["source_guild_id"] = serde_json::json!(guild);
							}
							self.request_limited(
								Method::POST,
								&format!("/channels/{channel}/send-soundboard-sound"),
								Some(body),
								4096,
							)
							.await
							.map_err(|failure| {
								if matches!(
									failure,
									Failure::Network | Failure::Protocol | Failure::Capacity
								) {
									Failure::Ambiguous
								} else {
									failure
								}
							})
							.and_then(|body| {
								if body.is_empty() {
									Ok(())
								} else {
									Err(Failure::Ambiguous)
								}
							})
						},
					},
					// Unofficial normal-account voice reaction route; documented payload shape.
					R::SendEmojiEffect {
						request,
						channel,
						emoji_id,
						emoji_name,
						animation_type,
						animation_id,
						..
					} => E::EmojiSent {
						request,
						channel,
						result: if channel.0 == 0
							|| emoji_name.is_empty()
							|| emoji_name.len() > 64
							|| emoji_name.chars().any(char::is_control)
							|| emoji_id.is_some_and(|id| id.0 == 0)
						{
							Err(Failure::Protocol)
						} else {
							let body = serde_json::json!({
								"emoji_id": emoji_id,
								"emoji_name": emoji_name,
								"animation_type": animation_type,
								"animation_id": animation_id,
							});
							self.request_limited(
								Method::POST,
								&format!("/channels/{channel}/voice-channel-effects"),
								Some(body),
								4096,
							)
							.await
							.map(|_| ())
						},
					},
				})
			}
			Command::StickerPacks => Event::StickerPacks(
				self.request_limited(
					Method::GET,
					"/sticker-packs",
					None,
					client_core::stickers::MAX_PACK_BYTES,
				)
				.await
				.and_then(|b| {
					discord_protocol::stickers::sticker_packs(&b).map_err(|_| Failure::Protocol)
				}),
			),
			Command::Sticker(id) => Event::Sticker {
				id,
				result: if id.0 == 0 {
					Err(Failure::Protocol)
				} else {
					self.request_limited(Method::GET, &format!("/stickers/{id}"), None, 16 * 1024)
						.await
						.and_then(|b| {
							discord_protocol::stickers::sticker(&b).map_err(|_| Failure::Protocol)
						})
				},
			},
			Command::Forward {
				source,
				message,
				guild,
				channel,
				nonce,
			} => {
				let result = if source.0 == 0
					|| message.0 == 0
					|| channel.0 == 0
					|| guild.is_some_and(|id| id.0 == 0)
				{
					Err(Failure::Protocol)
				} else {
					let mut reference =
						serde_json::json!({"type":1,"channel_id":source,"message_id":message});
					if let Some(guild) = guild {
						reference["guild_id"] = serde_json::json!(guild);
					}
					self.request(Method::POST, &format!("/channels/{channel}/messages"), Some(serde_json::json!({
						"message_reference":reference,"nonce":nonce,"allowed_mentions":{"parse":[],"replied_user":false}
					}))).await.and_then(|bytes| {
						let message = decode::<MessageDto>(&bytes).map_err(|_| Failure::Ambiguous)?;
						if message.channel_id != channel { return Err(Failure::Ambiguous); }
						Ok(message.into_model())
					})
				};
				Event::SendResult { nonce, result }
			}
			Command::Send {
				sticker,
				channel,
				content,
				nonce,
				reply,
				tts,
			} => {
				self.send_text(channel, &content, nonce, reply, sticker, tts, None)
					.await
			}
			Command::VerifiedSend {
				sticker,
				channel,
				content,
				nonce,
				reply,
				tts,
				captcha,
			} => {
				let target = client_core::captcha::Target::Message {
					channel,
					nonce: nonce.clone(),
				};
				if captcha.matches_target(&target) {
					self.send_text(
						channel,
						&content,
						nonce,
						reply,
						sticker,
						tts,
						Some(&captcha),
					)
					.await
				} else {
					Event::SendResult {
						nonce,
						result: Err(Failure::ProtocolAt(
							"Verification expired; retry the message",
						)),
					}
				}
			}
			Command::Edit {
				request,
				channel,
				message,
				content,
			} => {
				if content.trim().is_empty()
					|| content.chars().count() > client_core::MAX_PREMIUM_CONTENT
				{
					return Event::Edited {
						request,
						channel,
						message,
						result: Err(Failure::Capacity),
					};
				}
				let body = serde_json::json!({"content": content, "allowed_mentions": allowed_mentions(&content, None)});
				let result = self
					.request(
						Method::PATCH,
						&format!("/channels/{channel}/messages/{message}"),
						Some(body),
					)
					.await
					.and_then(|bytes| {
						decode::<MessageDto>(&bytes)
							.map(MessageDto::into_model)
							.map_err(|_| Failure::Ambiguous)
					});
				Event::Edited {
					request,
					channel,
					message,
					result,
				}
			}
			Command::Delete { channel, message } => {
				match self
					.request(
						Method::DELETE,
						&format!("/channels/{channel}/messages/{message}"),
						None,
					)
					.await
				{
					Ok(_) => Event::Delete {
						channel,
						id: message,
					},
					Err(f) => Event::Failure(f),
				}
			}
			Command::Pin {
				request,
				channel,
				message,
				pinned,
			} => {
				// Documented message pin routes; a failed pin never affects channel access.
				let result = self
					.request(
						if pinned { Method::PUT } else { Method::DELETE },
						&format!("/channels/{channel}/messages/pins/{message}"),
						None,
					)
					.await
					.map(|_| ());
				Event::Pinned {
					request,
					channel,
					message,
					pinned,
					result,
				}
			}
			Command::SuppressEmbeds {
				channel,
				message,
				flags,
			} => {
				// Documented: `PATCH /channels/{c}/messages/{m}` with `flags` sets `SUPPRESS_EMBEDS` (1 << 2).
				let body = serde_json::json!({ "flags": flags | 4 });
				match self
					.request(
						Method::PATCH,
						&format!("/channels/{channel}/messages/{message}"),
						Some(body),
					)
					.await
					.and_then(|bytes| {
						decode::<MessageDto>(&bytes)
							.map(MessageDto::into_model)
							.map_err(|_| Failure::Ambiguous)
					}) {
					Ok(updated) => Event::Patch(model::MessagePatch {
						id: updated.id,
						channel: updated.channel,
						flags: model::Patch::Value(updated.flags),
						embeds: model::Patch::Value(updated.embeds),
						embeds_suppressed: model::Patch::Value(updated.embeds_suppressed),
						poll: model::Patch::Absent,
						sticker_items: model::Patch::Absent,
						components: model::Patch::Absent,
						application_id: model::Patch::Absent,
						extra_content: Default::default(),
						reactions: model::Patch::Absent,
						content: model::Patch::Absent,
						mentions: model::Patch::Absent,
						edited: model::Patch::Absent,
						call: model::Patch::Absent,
						attachments: model::Patch::Absent,
					}),
					Err(failure) => Event::Failure(failure),
				}
			}
			Command::SendTyping(channel) => match self.send_typing(channel).await {
				Err(failure) if failure.ends_session() => Event::Failure(failure),
				_ => Event::Typing(client_core::typing::Signal {
					channel: Id(0),
					user: Id(0),
					timestamp: 0,
					member: None,
				}),
			},
			Command::SetCallRegion { channel, region } => {
				match self.set_call_region(channel, region.as_deref()).await {
					Err(failure) if failure.ends_session() => Event::Failure(failure),
					_ => Event::Typing(client_core::typing::Signal {
						channel: Id(0),
						user: Id(0),
						timestamp: 0,
						member: None,
					}),
				}
			}
		}
	}
}
