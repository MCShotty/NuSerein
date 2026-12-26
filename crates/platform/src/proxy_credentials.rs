//! Proxy passwords live only in the OS credential store, never plugin storage.
use crate::{ACCOUNT, CredentialError, entry, forget_entry};
use std::sync::{
	Arc, OnceLock,
	atomic::{AtomicBool, Ordering},
	mpsc,
};
use std::time::Duration;
use zeroize::Zeroizing;

pub struct Credentials {
	pub endpoint: String,
	pub username: Zeroizing<String>,
	pub password: Zeroizing<String>,
}
impl std::fmt::Debug for Credentials {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str("ProxyCredentials([redacted])")
	}
}
impl Credentials {
	pub fn validate(&self) -> Result<(), CredentialError> {
		let url = url::Url::parse(&self.endpoint).map_err(|_| CredentialError::Invalid)?;
		if self.endpoint.len() > 2048
			|| !matches!(url.scheme(), "http" | "https")
			|| url.host_str().is_none()
			|| !url.username().is_empty()
			|| url.password().is_some()
			|| url.path() != "/"
			|| url.query().is_some()
			|| url.fragment().is_some()
			|| self.username.is_empty()
			|| self.username.len() > 256
			|| self.password.len() > 1024
			|| self.username.contains(':')
			|| self
				.username
				.chars()
				.chain(self.password.chars())
				.any(char::is_control)
		{
			return Err(CredentialError::Invalid);
		}
		Ok(())
	}
}

enum Operation {
	Load,
	Save(Zeroizing<String>),
	Forget,
}

type OpResult = Result<Option<Credentials>, CredentialError>;
type Job = (Operation, mpsc::SyncSender<OpResult>, Arc<AtomicBool>);

static WORKER: OnceLock<mpsc::SyncSender<Job>> = OnceLock::new();

fn start_worker(execute: impl Fn(Operation) -> OpResult + Send + 'static) -> mpsc::SyncSender<Job> {
	let (send, receive) = mpsc::sync_channel::<Job>(1);
	std::thread::Builder::new()
		.name("serein-proxy-keyring".into())
		.spawn(move || {
			while let Ok((operation, reply, cancelled)) = receive.recv() {
				if cancelled.load(Ordering::Acquire) {
					continue;
				}
				let _ = reply.send(execute(operation));
			}
		})
		.expect("spawn proxy keyring worker");
	send
}

fn worker() -> &'static mpsc::SyncSender<Job> {
	WORKER.get_or_init(|| {
		start_worker(|operation| match operation {
			Operation::Load => load_direct(),
			Operation::Save(raw) => save_direct(&raw).map(|()| None),
			Operation::Forget => forget_entry(&name()).map(|()| None),
		})
	})
}

fn request_with(send: &mpsc::SyncSender<Job>, operation: Operation, timeout: Duration) -> OpResult {
	let (reply, receive) = mpsc::sync_channel(1);
	let cancelled = Arc::new(AtomicBool::new(false));
	send.try_send((operation, reply, cancelled.clone()))
		.map_err(|_| CredentialError::Unavailable)?;
	let result = receive.recv_timeout(timeout);
	if result.is_err() {
		cancelled.store(true, Ordering::Release);
	}
	result.unwrap_or(Err(CredentialError::TimedOut))
}

fn request(operation: Operation) -> OpResult {
	request_with(worker(), operation, Duration::from_secs(5))
}

fn name() -> String {
	format!("{ACCOUNT}.api-proxy")
}

fn load_direct() -> OpResult {
	let raw = match entry(&name())?.get_password() {
		Ok(value) => Zeroizing::new(value),
		Err(keyring_core::Error::NoEntry) => return Ok(None),
		Err(_) => return Err(CredentialError::Unavailable),
	};
	if raw.len() > 8192 {
		return Err(CredentialError::Invalid);
	}
	let (endpoint, username, password): (String, String, String) =
		serde_json::from_str(&raw).map_err(|_| CredentialError::Invalid)?;
	let credentials = Credentials {
		endpoint,
		username: Zeroizing::new(username),
		password: Zeroizing::new(password),
	};
	credentials.validate()?;
	Ok(Some(credentials))
}

fn save_direct(raw: &Zeroizing<String>) -> Result<(), CredentialError> {
	entry(&name())?
		.set_password(raw)
		.map_err(|_| CredentialError::Unavailable)
}

pub fn load() -> OpResult {
	request(Operation::Load)
}

pub fn save(credentials: &Credentials) -> Result<(), CredentialError> {
	credentials.validate()?;
	let raw = Zeroizing::new(
		serde_json::to_string(&(
			&credentials.endpoint,
			credentials.username.as_str(),
			credentials.password.as_str(),
		))
		.map_err(|_| CredentialError::Invalid)?,
	);
	request(Operation::Save(raw)).map(|_| ())
}

pub fn forget() -> Result<(), CredentialError> {
	request(Operation::Forget).map(|_| ())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn credentials_are_bounded_and_debug_is_redacted() {
		let mut value = Credentials {
			endpoint: "http://localhost:8080/".into(),
			username: Zeroizing::new("owner".into()),
			password: Zeroizing::new("synthetic-password".into()),
		};
		assert!(value.validate().is_ok());
		assert!(!format!("{value:?}").contains("synthetic-password"));
		value.username = Zeroizing::new("bad:name".into());
		assert_eq!(value.validate(), Err(CredentialError::Invalid));
		value.username = Zeroizing::new("owner".into());
		value.password = Zeroizing::new("x".repeat(1025));
		assert_eq!(value.validate(), Err(CredentialError::Invalid));
	}

	#[test]
	fn stalled_proxy_keyring_work_times_out_and_skips_expired_jobs() {
		let (release, gate) = mpsc::sync_channel(1);
		let (started, starting) = mpsc::sync_channel(1);
		let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
		let count = calls.clone();
		let send = start_worker(move |_| {
			if count.fetch_add(1, Ordering::SeqCst) == 0 {
				started.send(()).unwrap();
				gate.recv().unwrap();
			}
			Ok(None)
		});
		let (reply, _) = mpsc::sync_channel(1);
		send.send((Operation::Load, reply, Arc::new(AtomicBool::new(false))))
			.unwrap();
		starting.recv_timeout(Duration::from_secs(1)).unwrap();
		assert_eq!(
			request_with(&send, Operation::Forget, Duration::from_millis(1)).err(),
			Some(CredentialError::TimedOut)
		);
		assert_eq!(
			request_with(&send, Operation::Load, Duration::from_millis(1)).err(),
			Some(CredentialError::Unavailable)
		);
		release.send(()).unwrap();
		let (reply, result) = mpsc::sync_channel(1);
		send.send((Operation::Load, reply, Arc::new(AtomicBool::new(false))))
			.unwrap();
		assert!(result.recv_timeout(Duration::from_secs(1)).unwrap().is_ok());
		assert_eq!(calls.load(Ordering::SeqCst), 2);
	}
}
