//! One explicitly authorized, bounded roster refresh. Results never enter the account event queue.
use crate::{Failure, Frame, Id};
use client_core::force_sync_apply::RosterPermit;
use discord_protocol::MemberDto;
use model::{GlobalNameUpdate, Member};
use serde::{
	Deserialize,
	de::{Error, SeqAccess, Visitor},
};
use std::{
	collections::VecDeque,
	fmt,
	sync::{Arc, Mutex},
	time::Duration,
};
use tokio::{sync::watch, time::Instant};

const QUEUE_ITEMS: usize = 8;
const QUEUE_BYTES: usize = 8 * 1024 * 1024;
const CHUNK_BYTES: usize = 4 * 1024 * 1024;
const MAX_MEMBERS: usize = 250_000;
const MAX_CHUNKS: usize = MAX_MEMBERS;
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const BACKPRESSURE_TIMEOUT: Duration = Duration::from_secs(30);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
	pub guild: Id,
	pub job: u64,
}
impl Request {
	fn nonce(self) -> String {
		format!("serein-sync-{}", self.job)
	}
}

pub enum Event {
	Chunk {
		request: Request,
		index: usize,
		total: usize,
		members: Vec<Member>,
		nick_unknown: Vec<Id>,
		global_names: Vec<(Id, GlobalNameUpdate)>,
	},
	Finished {
		request: Request,
		users: Vec<Id>,
	},
	Failed {
		request: Request,
		failure: Failure,
	},
}
impl Event {
	fn bytes(&self) -> usize {
		size_of::<Self>()
			+ match self {
				Self::Chunk {
					members,
					nick_unknown,
					global_names,
					..
				} => {
					members.capacity() * size_of::<Member>()
						+ nick_unknown.capacity() * size_of::<Id>()
						+ global_names.capacity() * size_of::<(Id, GlobalNameUpdate)>()
						+ members
							.iter()
							.map(|m| m.bytes().saturating_sub(size_of::<Member>()))
							.sum::<usize>()
				}
				Self::Finished { users, .. } => users.capacity() * size_of::<Id>(),
				_ => 0,
			}
	}
}
#[derive(Default)]
struct Queue {
	request: Option<Request>,
	rows: VecDeque<Event>,
	bytes: usize,
	terminal: Option<Event>,
}

enum PushOutcome {
	Pushed,
	Full(Event),
	Closed,
}

pub struct RosterHandle {
	send: watch::Sender<Option<Request>>,
	queue: Arc<Mutex<Queue>>,
	drained: Arc<tokio::sync::Notify>,
}
#[derive(Clone)]
pub struct RosterInput {
	pub(super) receive: watch::Receiver<Option<Request>>,
	queue: Arc<Mutex<Queue>>,
	drained: Arc<tokio::sync::Notify>,
}
pub fn channel() -> (RosterHandle, RosterInput) {
	let (send, receive) = watch::channel(None);
	let queue = Arc::new(Mutex::new(Queue::default()));
	let drained = Arc::new(tokio::sync::Notify::new());
	(
		RosterHandle {
			send,
			queue: queue.clone(),
			drained: drained.clone(),
		},
		RosterInput {
			receive,
			queue,
			drained,
		},
	)
}
impl RosterHandle {
	/// The permit is issued only from current authenticated permission state.
	pub fn start_roster(&self, permit: RosterPermit, job: u64) -> Result<(), Failure> {
		if job == 0 {
			return Err(Failure::Protocol);
		}
		let request = Request {
			guild: permit.guild(),
			job,
		};
		let mut queue = self.queue.lock().map_err(|_| Failure::Busy)?;
		if queue.request == Some(request) {
			return Ok(());
		}
		if queue.request.is_some() {
			return Err(Failure::Busy);
		}
		*queue = Queue {
			request: Some(request),
			..Queue::default()
		};
		drop(queue);
		self.send.send_replace(Some(request));
		self.drained.notify_waiters();
		Ok(())
	}
	pub fn cancel(&self) {
		self.send.send_replace(None);
		if let Ok(mut queue) = self.queue.lock() {
			*queue = Queue::default();
		}
		self.drained.notify_waiters();
	}
	pub fn try_recv(&self) -> Option<Event> {
		let result = {
			let mut queue = self.queue.lock().ok()?;
			if let Some(event) = queue.rows.pop_front() {
				queue.bytes = queue.bytes.saturating_sub(event.bytes());
				Some(event)
			} else {
				let terminal = queue.terminal.take();
				if let Some(terminal) = &terminal {
					queue.bytes = queue.bytes.saturating_sub(terminal.bytes());
					queue.request = None;
				}
				terminal
			}
		};
		if result.is_some() {
			self.drained.notify_waiters();
		}
		result
	}
}
impl Drop for RosterHandle {
	fn drop(&mut self) {
		self.cancel();
	}
}
impl RosterInput {
	fn can_fit(&self, bytes: usize) -> bool {
		let Ok(queue) = self.queue.lock() else {
			return true;
		};
		if queue.request.is_none() || queue.terminal.is_some() {
			return true;
		}
		if queue.rows.is_empty() && queue.bytes == 0 {
			return true;
		}
		queue.rows.len() < QUEUE_ITEMS
			&& queue
				.bytes
				.saturating_add(bytes)
				.saturating_add(size_of::<Event>())
				<= QUEUE_BYTES
	}
	fn push(&self, request: Request, event: Event) -> PushOutcome {
		let Ok(mut queue) = self.queue.lock() else {
			return PushOutcome::Closed;
		};
		if queue.request != Some(request) || queue.terminal.is_some() {
			return PushOutcome::Closed;
		}
		let bytes = event.bytes();
		let empty_queue = queue.rows.is_empty() && queue.bytes == 0;
		if !empty_queue
			&& (queue.rows.len() == QUEUE_ITEMS
				|| queue
					.bytes
					.saturating_add(bytes)
					.saturating_add(size_of::<Event>())
					> QUEUE_BYTES)
		{
			return PushOutcome::Full(event);
		}
		queue.bytes += bytes;
		queue.rows.push_back(event);
		PushOutcome::Pushed
	}
	fn try_finish(&self, request: Request, users: Vec<Id>) -> Result<(), Vec<Id>> {
		let Ok(mut queue) = self.queue.lock() else {
			return Ok(());
		};
		if queue.request != Some(request) || queue.terminal.is_some() {
			return Ok(());
		}
		let event = Event::Finished { request, users };
		if queue.bytes.saturating_add(event.bytes()) > QUEUE_BYTES {
			let Event::Finished { users, .. } = event else {
				unreachable!();
			};
			return Err(users);
		}
		queue.bytes = queue.bytes.saturating_add(event.bytes());
		queue.terminal = Some(event);
		Ok(())
	}
	fn finish(&self, request: Request, result: Result<Vec<Id>, Failure>) {
		if let Ok(mut queue) = self.queue.lock()
			&& queue.request == Some(request)
			&& queue.terminal.is_none()
		{
			let event = match result {
				Err(failure) => Event::Failed { request, failure },
				Ok(users) => Event::Finished { request, users },
			};
			let terminal = if queue.bytes.saturating_add(event.bytes()) > QUEUE_BYTES {
				Event::Failed {
					request,
					failure: Failure::Busy,
				}
			} else {
				event
			};
			queue.bytes = queue.bytes.saturating_add(terminal.bytes());
			queue.terminal = Some(terminal);
		}
	}
}

#[derive(Deserialize)]
struct Chunk {
	guild_id: Id,
	nonce: Option<String>,
	chunk_index: usize,
	chunk_count: usize,
	#[serde(deserialize_with = "bounded_members")]
	members: Vec<MemberDto>,
}
fn bounded_members<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<MemberDto>, D::Error> {
	struct Members;
	impl<'de> Visitor<'de> for Members {
		type Value = Vec<MemberDto>;
		fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
			f.write_str("at most 1000 members")
		}
		fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
			let mut members = Vec::new();
			while let Some(member) = seq.next_element()? {
				if members.len() == 1000 {
					return Err(A::Error::custom("Roster chunk exceeds 1000 members"));
				}
				members.push(member);
			}
			Ok(members)
		}
	}
	d.deserialize_seq(Members)
}
struct Active {
	request: Request,
	queued: bool,
	sent: Option<Instant>,
	deadline: Option<Instant>,
	chunks: Vec<bool>,
	members: usize,
	users: Vec<Id>,
}
#[derive(Default)]
pub(super) struct Worker {
	input: Option<RosterInput>,
	active: Option<Active>,
	/// At most one parsed chunk held outside the queue while waiting for consumer drain.
	stalled: Option<(Request, Event, Instant)>,
	/// Completion token held until `stalled` (or byte capacity) clears.
	pending_finish: Option<(Request, Vec<Id>, Instant)>,
}
impl Worker {
	pub fn new(input: Option<RosterInput>) -> Self {
		Self {
			input,
			active: None,
			stalled: None,
			pending_finish: None,
		}
	}
	pub fn update(&mut self, request: Option<Request>) {
		if self.active.as_ref().map(|active| active.request) == request
			|| (request.is_some() && self.pending_finish.as_ref().map(|p| p.0) == request)
		{
			return;
		}
		self.stalled = None;
		self.pending_finish = None;
		self.active = request.map(|request| Active {
			request,
			queued: false,
			sent: None,
			deadline: None,
			chunks: vec![],
			members: 0,
			users: vec![],
		});
	}
	pub fn pending(&self) -> bool {
		self.active.as_ref().is_some_and(|active| !active.queued)
	}
	pub fn is_stalled(&self) -> bool {
		self.stalled.is_some() || self.pending_finish.is_some()
	}
	fn can_push_stalled(&self) -> bool {
		let Some(input) = &self.input else {
			return false;
		};
		if let Some((_, event, _)) = &self.stalled {
			input.can_fit(event.bytes())
		} else if let Some((_, users, _)) = &self.pending_finish {
			input.can_fit(size_of::<Event>() + users.capacity() * size_of::<Id>())
		} else {
			false
		}
	}
	/// Cancel-safe wait until the consumer drains queue space or cancels.
	pub async fn wait_for_space(&self) {
		if let Some(input) = &self.input
			&& self.is_stalled()
		{
			let notified = input.drained.notified();
			tokio::pin!(notified);
			notified.as_mut().enable();
			if self.can_push_stalled() {
				return;
			}
			notified.await;
		} else {
			std::future::pending::<()>().await;
		}
	}
	pub fn flush_stalled(&mut self) {
		let Some(input) = self.input.clone() else {
			self.stalled = None;
			self.pending_finish = None;
			return;
		};
		if let Some((request, event, deadline)) = self.stalled.take() {
			match input.push(request, event) {
				PushOutcome::Pushed => {}
				PushOutcome::Full(event) => {
					self.stalled = Some((request, event, deadline));
					return;
				}
				PushOutcome::Closed => {
					self.active = None;
					self.pending_finish = None;
					return;
				}
			}
		}
		if let Some((request, users, deadline)) = self.pending_finish.take()
			&& let Err(users) = input.try_finish(request, users)
		{
			self.pending_finish = Some((request, users, deadline));
		}
	}
	pub fn frame(&self) -> Option<Frame> {
		let active = self.active.as_ref().filter(|active| !active.queued)?;
		Some(Frame::Text(serde_json::json!({"op":8,"d":{"guild_id":active.request.guild.to_string(),"query":"","limit":0,"presences":false,"nonce":active.request.nonce()}}).to_string().into()))
	}
	pub fn queued(&mut self) {
		if let Some(active) = &mut self.active {
			active.queued = true;
		}
	}
	pub fn sent(&mut self, guild: Id, job: u64, sent: Instant) {
		if let Some(active) = &mut self.active
			&& active.request == (Request { guild, job })
			&& active.sent.is_none()
		{
			active.sent = Some(sent);
			active.deadline = Some(sent + IDLE_TIMEOUT);
		}
	}
	pub fn deadline(&self) -> Option<Instant> {
		let active_deadline = self
			.active
			.as_ref()
			.and_then(|active| Some(active.deadline?.min(active.sent? + TOTAL_TIMEOUT)));
		let stall_deadline = self
			.stalled
			.as_ref()
			.map(|(_, _, at)| *at)
			.or_else(|| self.pending_finish.as_ref().map(|(_, _, at)| *at));
		match (active_deadline, stall_deadline) {
			(Some(a), Some(b)) => Some(a.min(b)),
			(a, b) => a.or(b),
		}
	}
	pub fn expire(&mut self) {
		let now = Instant::now();
		if self
			.stalled
			.as_ref()
			.is_some_and(|(_, _, deadline)| *deadline <= now)
			|| self
				.pending_finish
				.as_ref()
				.is_some_and(|(_, _, deadline)| *deadline <= now)
		{
			let request = self
				.stalled
				.take()
				.map(|(request, _, _)| request)
				.or_else(|| self.pending_finish.take().map(|(request, _, _)| request));
			self.pending_finish = None;
			self.active = None;
			if let (Some(request), Some(input)) = (request, &self.input) {
				input.finish(request, Err(Failure::Busy));
			}
			return;
		}
		if self.deadline().is_some_and(|deadline| deadline <= now) {
			self.fail(Failure::ProtocolAt(
				"Member roster refresh timed out; retry to continue",
			));
		}
	}
	pub fn fail(&mut self, failure: Failure) {
		let stalled_request = self.stalled.take().map(|(request, _, _)| request);
		let pending_request = self.pending_finish.take().map(|(request, _, _)| request);
		let request = self
			.active
			.take()
			.map(|active| active.request)
			.or(stalled_request)
			.or(pending_request);
		if let (Some(request), Some(input)) = (request, &self.input) {
			input.finish(request, Err(failure));
		}
	}
	pub fn limited(&mut self, guild: Option<Id>, nonce: Option<&str>) {
		if self.active.as_ref().is_some_and(|active| {
			guild.is_none_or(|guild| guild == active.request.guild)
				&& nonce.is_none_or(|nonce| nonce == active.request.nonce())
		}) {
			self.fail(Failure::RateLimited);
		}
	}
	/// Returns true only for a matching refresh chunk; ordinary searches keep their own parser.
	pub fn chunk(&mut self, bytes: &[u8]) -> bool {
		self.flush_stalled();
		let Some(active) = &mut self.active else {
			return false;
		};
		// Inspect a small scope before parsing the potentially large member list.
		#[derive(Deserialize)]
		struct Scope {
			guild_id: Id,
			nonce: Option<String>,
		}
		let Ok(scope) = discord_protocol::decode::<Scope>(bytes) else {
			return false;
		};
		if scope.guild_id != active.request.guild
			|| scope.nonce.as_deref() != Some(active.request.nonce().as_str())
		{
			return false;
		}
		if self.stalled.is_some() {
			self.fail(Failure::Busy);
			return true;
		}
		if bytes.len() > CHUNK_BYTES {
			self.fail(Failure::ResponseLimit);
			return true;
		}
		let Ok(chunk) = discord_protocol::decode::<Chunk>(bytes) else {
			self.fail(Failure::Protocol);
			return true;
		};
		if chunk.guild_id != active.request.guild
			|| chunk.nonce != scope.nonce
			|| chunk.chunk_count == 0
			|| chunk.chunk_count > MAX_CHUNKS
			|| chunk.chunk_index >= chunk.chunk_count
			|| !active.chunks.is_empty() && active.chunks.len() != chunk.chunk_count
		{
			self.fail(Failure::ResponseLimit);
			return true;
		}
		if active.chunks.is_empty() {
			active.chunks.resize(chunk.chunk_count, false);
		}
		if active.chunks[chunk.chunk_index] {
			return true;
		}
		let mut members = Vec::with_capacity(chunk.members.len());
		let mut nick_unknown = Vec::new();
		let mut global_names = Vec::new();
		let mut bytes = 0_usize;
		let mut seen = std::collections::BTreeSet::new();
		for member in chunk.members {
			// Roles are required for a complete roster. A nickname may be omitted;
			// retain its presence separately so it cannot clear a known nickname.
			if !matches!(member.roles, model::Patch::Value(_)) {
				self.fail(Failure::ProtocolAt(
					"Member roster details incomplete; retry later",
				));
				return true;
			}
			let nick_known = !matches!(&member.nick, model::Patch::Absent);
			let global_name = GlobalNameUpdate::from_patch(&member.user.global_name);
			let Some(member) = member.into_guild_member(active.request.guild) else {
				self.fail(Failure::Protocol);
				return true;
			};
			bytes = bytes.saturating_add(member.bytes());
			if !member.valid()
				|| bytes > CHUNK_BYTES
				|| !seen.insert(member.user.id)
				|| active.users.binary_search(&member.user.id).is_ok()
			{
				self.fail(Failure::ResponseLimit);
				return true;
			}
			if !nick_known {
				nick_unknown.push(member.user.id);
			}
			if global_name != GlobalNameUpdate::Set {
				global_names.push((member.user.id, global_name));
			}
			members.push(member);
		}
		nick_unknown.sort_unstable();
		global_names.sort_unstable_by_key(|(id, _)| *id);
		if bytes
			.saturating_add(nick_unknown.capacity() * size_of::<Id>())
			.saturating_add(global_names.capacity() * size_of::<(Id, GlobalNameUpdate)>())
			> CHUNK_BYTES
		{
			self.fail(Failure::ResponseLimit);
			return true;
		}
		if active.members.saturating_add(members.len()) > MAX_MEMBERS {
			self.fail(Failure::ResponseLimit);
			return true;
		}
		active.members += members.len();
		active.users.reserve_exact(members.len());
		active
			.users
			.extend(members.iter().map(|member| member.user.id));
		active.users.sort_unstable();
		active.chunks[chunk.chunk_index] = true;
		active.deadline = Some(Instant::now() + IDLE_TIMEOUT);
		let request = active.request;
		let complete = active.chunks.iter().all(|seen| *seen);
		if let Some(input) = self.input.clone() {
			let event = Event::Chunk {
				request,
				index: chunk.chunk_index,
				total: chunk.chunk_count,
				members,
				nick_unknown,
				global_names,
			};
			match input.push(request, event) {
				PushOutcome::Pushed => {
					if complete {
						let users = self
							.active
							.take()
							.expect("completed roster is active")
							.users;
						if let Err(users) = input.try_finish(request, users) {
							self.pending_finish =
								Some((request, users, Instant::now() + BACKPRESSURE_TIMEOUT));
						}
					}
				}
				PushOutcome::Full(event) => {
					let deadline = Instant::now() + BACKPRESSURE_TIMEOUT;
					self.stalled = Some((request, event, deadline));
					if complete {
						let users = self
							.active
							.take()
							.expect("completed roster is active")
							.users;
						self.pending_finish = Some((request, users, deadline));
					}
				}
				PushOutcome::Closed => {
					self.active = None;
					self.stalled = None;
					self.pending_finish = None;
				}
			}
		}
		true
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;
	fn fixture() -> (RosterHandle, Worker, Request) {
		let (handle, input) = channel();
		let request = Request {
			guild: Id(9),
			job: 7,
		};
		handle.queue.lock().unwrap().request = Some(request);
		let mut worker = Worker::new(Some(input));
		worker.update(Some(request));
		(handle, worker, request)
	}
	fn chunk(request: Request, index: usize, total: usize, count: usize) -> Vec<u8> {
		json!({"guild_id":request.guild,"nonce":request.nonce(),"chunk_index":index,"chunk_count":total,
			"members":(0..count).map(|i|json!({"user":{"id":(index*1000+i+1).to_string(),"username":"Synthetic"},"nick":"Current nickname","roles":[]})).collect::<Vec<_>>()}).to_string().into_bytes()
	}
	#[test]
	fn roster_retains_missing_nickname_and_rejects_missing_roles() {
		let (handle, mut worker, request) = fixture();
		let member = json!({"user":{"id":"1","username":"Synthetic"},"nick":"Nickname"});
		let wire = json!({"guild_id":request.guild,"nonce":request.nonce(),"chunk_index":0,"chunk_count":1,"members":[member]});
		assert!(worker.chunk(&serde_json::to_vec(&wire).unwrap()));
		assert!(matches!(
			handle.try_recv(),
			Some(Event::Failed {
				failure: Failure::ProtocolAt("Member roster details incomplete; retry later"),
				..
			})
		));
		assert!(!worker.pending());
		let (handle, mut worker, request) = fixture();
		let wire = json!({"guild_id":request.guild,"nonce":request.nonce(),"chunk_index":0,"chunk_count":1,"members":[{"user":{"id":"1","username":"Synthetic"},"roles":[]}]});
		assert!(worker.chunk(&serde_json::to_vec(&wire).unwrap()));
		assert!(
			matches!(handle.try_recv(), Some(Event::Chunk { nick_unknown, .. }) if nick_unknown == vec![Id(1)])
		);
		assert!(matches!(handle.try_recv(), Some(Event::Finished { .. })));
		let (handle, mut worker, request) = fixture();
		let wire = json!({"guild_id":request.guild,"nonce":request.nonce(),"chunk_index":0,"chunk_count":1,"members":[{"user":{"id":"1","username":"Synthetic"},"nick":null,"roles":[]}]});
		assert!(worker.chunk(&serde_json::to_vec(&wire).unwrap()));
		assert!(
			matches!(handle.try_recv(), Some(Event::Chunk { nick_unknown, .. }) if nick_unknown.is_empty())
		);
		assert!(matches!(handle.try_recv(), Some(Event::Finished { .. })));
	}
	#[test]
	fn roster_keeps_omitted_and_cleared_global_names_distinct() {
		let (handle, mut worker, request) = fixture();
		let wire = json!({"guild_id":request.guild,"nonce":request.nonce(),"chunk_index":0,"chunk_count":1,"members":[
			{"user":{"id":"3","username":"third","global_name":"Display"},"nick":null,"roles":[]},
			{"user":{"id":"2","username":"second","global_name":null},"nick":null,"roles":[]},
			{"user":{"id":"1","username":"first"},"nick":null,"roles":[]}
		]});
		assert!(worker.chunk(&serde_json::to_vec(&wire).unwrap()));
		let Some(Event::Chunk {
			members,
			global_names,
			..
		}) = handle.try_recv()
		else {
			panic!("roster chunk")
		};
		assert_eq!(
			global_names,
			vec![
				(Id(1), GlobalNameUpdate::Unchanged),
				(Id(2), GlobalNameUpdate::Cleared)
			]
		);
		assert_eq!(members[0].user.name, "Display");
		assert!(matches!(handle.try_recv(), Some(Event::Finished { .. })));
	}
	#[test]
	fn thousand_member_chunks_stream_out_of_order_without_account_events() {
		let (handle, mut worker, request) = fixture();
		let frame = worker.frame().unwrap();
		let Frame::Text(text) = frame else { panic!() };
		let packet: serde_json::Value = serde_json::from_str(&text).unwrap();
		assert_eq!(packet["d"]["query"], "");
		assert_eq!(packet["d"]["limit"], 0);
		assert_eq!(packet["d"]["presences"], false);
		assert!(worker.chunk(&chunk(request, 1, 2, 1000)));
		assert!(
			worker.chunk(&chunk(request, 1, 2, 1000)),
			"duplicate index is ignored"
		);
		assert!(worker.chunk(&chunk(request, 0, 2, 1000)));
		for index in [1, 0] {
			let Some(Event::Chunk {
				members,
				index: actual,
				..
			}) = handle.try_recv()
			else {
				panic!()
			};
			assert_eq!(actual, index);
			assert_eq!(members.len(), 1000);
			assert_eq!(members[0].nick.as_deref(), Some("Current nickname"));
		}
		let Some(Event::Finished {
			request: done,
			users,
		}) = handle.try_recv()
		else {
			panic!()
		};
		assert_eq!(done, request);
		assert_eq!(users, (1..=2000).map(Id).collect::<Vec<_>>());
		assert_eq!(handle.queue.lock().unwrap().bytes, 0);
		assert!(handle.try_recv().is_none());
	}
	#[test]
	fn stale_chunks_and_cancelled_results_cannot_repopulate_queue() {
		let (handle, mut worker, request) = fixture();
		assert!(!worker.chunk(&chunk(Request { job: 6, ..request }, 0, 1, 1)));
		assert!(!worker.chunk(&chunk(
			Request {
				guild: Id(10),
				..request
			},
			0,
			1,
			1
		)));
		handle.cancel();
		worker.update(None);
		assert!(!worker.chunk(&chunk(request, 0, 1, 1)));
		assert!(handle.try_recv().is_none());
	}
	#[test]
	fn queue_applies_backpressure_and_delivers_all_chunks_on_drain() {
		let (handle, mut worker, request) = fixture();
		for index in 0..=QUEUE_ITEMS {
			assert!(worker.chunk(&chunk(request, index, 10, 1)));
		}
		assert!(worker.is_stalled());
		assert!(worker.stalled.is_some());
		for index in 0..QUEUE_ITEMS {
			assert!(matches!(
				handle.try_recv(),
				Some(Event::Chunk { index: actual, .. }) if actual == index
			));
		}
		worker.flush_stalled();
		assert!(!worker.is_stalled());
		assert!(worker.stalled.is_none());
		assert!(worker.chunk(&chunk(request, 9, 10, 1)));
		for index in QUEUE_ITEMS..10 {
			assert!(matches!(
				handle.try_recv(),
				Some(Event::Chunk { index: actual, .. }) if actual == index
			));
		}
		assert!(matches!(handle.try_recv(), Some(Event::Finished { .. })));
		assert!(!worker.pending());

		let (handle, mut worker, request) = fixture();
		for index in 0..=QUEUE_ITEMS {
			assert!(worker.chunk(&chunk(request, index, 10, 1)));
		}
		if let Some((_, _, deadline)) = worker.stalled.as_mut() {
			*deadline = Instant::now() - Duration::from_secs(1);
		}
		worker.expire();
		for _ in 0..QUEUE_ITEMS {
			assert!(matches!(handle.try_recv(), Some(Event::Chunk { .. })));
		}
		assert!(matches!(
			handle.try_recv(),
			Some(Event::Failed {
				failure: Failure::Busy,
				..
			})
		));
	}
	#[test]
	fn fail_delivers_error_when_final_chunk_is_in_pending_finish() {
		let (handle, mut worker, request) = fixture();
		let total = QUEUE_ITEMS + 1;
		for index in 0..total {
			assert!(worker.chunk(&chunk(request, index, total, 1)));
		}
		assert!(worker.active.is_none());
		assert!(worker.stalled.is_some());
		assert!(worker.pending_finish.is_some());
		worker.fail(Failure::Network);
		assert!(worker.stalled.is_none());
		assert!(worker.pending_finish.is_none());
		for index in 0..QUEUE_ITEMS {
			assert!(matches!(
				handle.try_recv(),
				Some(Event::Chunk { index: actual, .. }) if actual == index
			));
		}
		assert!(matches!(
			handle.try_recv(),
			Some(Event::Failed {
				request: failed_request,
				failure: Failure::Network,
			}) if failed_request == request
		));
	}
	#[test]
	fn empty_queue_accepts_single_chunk_even_above_queue_bytes() {
		let (handle, input) = channel();
		let request = Request {
			guild: Id(9),
			job: 7,
		};
		handle.queue.lock().unwrap().request = Some(request);
		let mut members = Vec::new();
		while members.capacity() * size_of::<Member>() <= QUEUE_BYTES {
			members.push(Member {
				user: model::User {
					kind: model::AccountKind::Human,
					webhook: false,
					id: Id(members.len() as u64 + 1),
					name: String::new(),
					username: None,
					avatar: None,
					member_avatar: None,
					discriminator: 0,
					primary_guild: None,
					cosmetics: None,
				},
				nick: None,
				roles: Vec::new(),
				status: None,
				custom_status: None,
				custom_status_emoji: None,
				activities: Vec::new(),
				clients: model::ClientPlatforms::default(),
			});
		}
		let oversized = Event::Chunk {
			request,
			index: 0,
			total: 1,
			members,
			nick_unknown: Vec::new(),
			global_names: Vec::new(),
		};
		assert!(oversized.bytes() > QUEUE_BYTES);
		assert!(input.can_fit(oversized.bytes()));
		assert!(matches!(
			input.push(request, oversized),
			PushOutcome::Pushed
		));
		assert!(matches!(handle.try_recv(), Some(Event::Chunk { .. })));
	}
	#[test]
	fn inconsistent_oversized_and_missing_chunks_fail_explicitly() {
		let (handle, mut worker, request) = fixture();
		assert!(worker.chunk(&chunk(request, 0, MAX_CHUNKS + 1, 1)));
		assert!(matches!(
			handle.try_recv(),
			Some(Event::Failed {
				failure: Failure::ResponseLimit,
				..
			})
		));
		let (handle, mut worker, request) = fixture();
		worker.queued();
		assert!(
			worker.deadline().is_none(),
			"rate admission does not start output timeout"
		);
		worker.sent(
			request.guild,
			request.job,
			Instant::now() - IDLE_TIMEOUT - Duration::from_secs(1),
		);
		worker.expire();
		assert!(matches!(
			handle.try_recv(),
			Some(Event::Failed {
				failure: Failure::ProtocolAt(_),
				..
			})
		));
		let (handle, mut worker, request) = fixture();
		assert!(worker.chunk(&chunk(request, 0, 2, 1)));
		assert!(worker.chunk(&chunk(request, 1, 3, 1)));
		assert!(matches!(handle.try_recv(), Some(Event::Chunk { .. })));
		assert!(matches!(handle.try_recv(), Some(Event::Failed { .. })));
	}

	#[test]
	fn terminal_roster_ids_are_moved_and_charged_and_cannot_exceed_queue_bytes() {
		let (handle, input) = channel();
		let request = Request {
			guild: Id(9),
			job: 7,
		};
		handle.queue.lock().unwrap().request = Some(request);
		let users = vec![Id(1), Id(2), Id(3)];
		let pointer = users.as_ptr();
		let expected = size_of::<Event>() + users.capacity() * size_of::<Id>();
		input.finish(request, Ok(users));
		assert_eq!(handle.queue.lock().unwrap().bytes, expected);
		let Some(Event::Finished { users, .. }) = handle.try_recv() else {
			panic!()
		};
		assert_eq!(users.as_ptr(), pointer);
		assert_eq!(handle.queue.lock().unwrap().bytes, 0);
		let (handle, input) = channel();
		{
			let mut queue = handle.queue.lock().unwrap();
			queue.request = Some(request);
			queue.bytes = QUEUE_BYTES - size_of::<Event>();
		}
		input.finish(request, Ok(vec![Id(1); 100]));
		assert!(handle.queue.lock().unwrap().bytes <= QUEUE_BYTES);
		assert!(matches!(
			handle.try_recv(),
			Some(Event::Failed {
				failure: Failure::Busy,
				..
			})
		));
	}

	#[tokio::test]
	async fn socket_refresh_uses_shared_writer_and_bypasses_search_result_limit() {
		use crate::tests::{packet, ready, send};
		use futures_util::SinkExt;
		use tokio_tungstenite::{
			accept_async,
			tungstenite::protocol::{CloseFrame, frame::coding::CloseCode},
		};
		tokio::time::timeout(Duration::from_secs(10), async {
			let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
			let endpoint = format!("ws://{}/", listener.local_addr().unwrap());
			let (handle, input) = channel();
			let request = Request {
				guild: Id(9),
				job: 42,
			};
			handle.queue.lock().unwrap().request = Some(request);
			handle.send.send_replace(Some(request));
			let account_search_events = std::sync::atomic::AtomicUsize::new(0);
			let client = crate::run_inner(
				Arc::new(
					client_core::auth::SessionSecret::from_owner_input(
						"synthetic-roster-token".into(),
					)
					.unwrap(),
				),
				"wss://gateway.discord.gg/".into(),
				watch::channel(None).1,
				tokio::sync::mpsc::channel(1).1,
				Some(crate::ActivityInput {
					receiver: watch::channel(None).1,
					own_presence: watch::channel(Default::default()).1,
					presence_ready: None,
					member_queries: watch::channel(Default::default()).1,
					member_watches: None,
					roster: Some(input),
					spotify: watch::channel(None).1,
					observe: &|_| Ok(()),
				}),
				|event| {
					if matches!(event, client_core::Event::MemberSearch { .. }) {
						account_search_events.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
					}
					Ok(())
				},
				Some(&endpoint),
			);
			let server = async {
				let (stream, _) = listener.accept().await.unwrap();
				let mut socket = accept_async(stream).await.unwrap();
				send(
					&mut socket,
					json!({"op":10,"d":{"heartbeat_interval":30000}}),
				)
				.await;
				assert_eq!(packet(&mut socket).await["op"], 2);
				send(&mut socket, ready(1, "synthetic-roster")).await;
				loop {
					let outgoing = packet(&mut socket).await;
					if outgoing["op"] == 8 {
						assert_eq!(outgoing["d"]["limit"], 0);
						assert_eq!(outgoing["d"]["nonce"], request.nonce());
						break;
					}
					if outgoing["op"] == 1 {
						send(&mut socket, json!({"op":11,"d":null})).await;
					}
				}
				let data: serde_json::Value =
					serde_json::from_slice(&chunk(request, 0, 1, 200)).unwrap();
				send(
					&mut socket,
					json!({"op":0,"t":"GUILD_MEMBERS_CHUNK","s":2,"d":data}),
				)
				.await;
				loop {
					if let Some(event) = handle.try_recv() {
						match event {
							Event::Chunk { members, .. } => assert_eq!(members.len(), 200),
							Event::Finished {
								request: done,
								users,
							} => {
								assert_eq!(done, request);
								assert_eq!(users, (1..=200).map(Id).collect::<Vec<_>>());
								break;
							}
							Event::Failed { failure, .. } => panic!("roster failed: {failure}"),
						}
					}
					tokio::task::yield_now().await;
				}
				socket
					.send(Frame::Close(Some(CloseFrame {
						code: CloseCode::from(4004),
						reason: "".into(),
					})))
					.await
					.unwrap();
			};
			let (result, ()) = tokio::join!(client, server);
			assert_eq!(result, Err(Failure::Expired));
			assert_eq!(
				account_search_events.load(std::sync::atomic::Ordering::Relaxed),
				0
			);
		})
		.await
		.unwrap();
	}
}
