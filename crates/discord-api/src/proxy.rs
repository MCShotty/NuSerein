//! Explicit REST routing. Automatic reads environment proxies, not browser PAC scripts.
use reqwest::{ClientBuilder, Proxy, Url};
use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum ApiProxy {
	Direct,
	Automatic,
	Url {
		url: String,
	},
	// Host-only credentials: never part of the plugin wire format or ordinary storage.
	#[serde(skip)]
	Authenticated {
		url: String,
		username: std::sync::Arc<zeroize::Zeroizing<String>>,
		password: std::sync::Arc<zeroize::Zeroizing<String>>,
	},
}

// Internally tagged unit variants ignore extra fields in serde; empty structs enforce the schema.
impl<'de> Deserialize<'de> for ApiProxy {
	fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		#[derive(Deserialize)]
		#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
		enum Wire {
			Direct {},
			Automatic {},
			Url { url: String },
		}
		Ok(match Wire::deserialize(deserializer)? {
			Wire::Direct {} => Self::Direct,
			Wire::Automatic {} => Self::Automatic,
			Wire::Url { url } => Self::Url { url },
		})
	}
}

fn validate_url(value: &str) -> Result<(), &'static str> {
	if value.len() > 2048
		|| value.contains('@')
		|| value
			.bytes()
			.any(|b| b.is_ascii_whitespace() || b.is_ascii_control() || b == b'\\')
	{
		return Err("API proxy URL rejected");
	}
	// Check the raw suffix too: URL normalization could turn /a/.. into an allowed root.
	let (_, address) = value.split_once("://").ok_or("API proxy URL rejected")?;
	if let Some(suffix) = address.find(['/', '?', '#'])
		&& &address[suffix..] != "/"
	{
		return Err("Use an HTTP(S) proxy address without credentials, path, query or fragment");
	}
	let url = Url::parse(value).map_err(|_| "API proxy URL rejected")?;
	if !matches!(url.scheme(), "http" | "https")
		|| url.host_str().is_none()
		|| !url.username().is_empty()
		|| url.password().is_some()
		|| url.path() != "/"
		|| url.query().is_some()
		|| url.fragment().is_some()
	{
		return Err("Use an HTTP(S) proxy address without credentials, path, query or fragment");
	}
	Ok(())
}

pub type ProxyCredentials = (
	std::sync::Arc<zeroize::Zeroizing<String>>,
	std::sync::Arc<zeroize::Zeroizing<String>>,
);

#[derive(Clone, PartialEq, Eq)]
pub struct ProxyTarget {
	pub tls: bool,
	pub host: String,
	pub port: u16,
	pub credentials: Option<ProxyCredentials>,
}

impl std::fmt::Debug for ProxyTarget {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("ProxyTarget")
			.field("tls", &self.tls)
			.field("host", &self.host)
			.field("port", &self.port)
			.field("authenticated", &self.credentials.is_some())
			.finish()
	}
}

fn parse_proxy_target(
	value: &str,
	credentials: Option<ProxyCredentials>,
) -> Result<ProxyTarget, &'static str> {
	validate_url(value)?;
	let parsed = Url::parse(value).map_err(|_| "API proxy URL rejected")?;
	let raw_host = parsed.host_str().ok_or("API proxy URL rejected")?;
	let host = raw_host
		.strip_prefix('[')
		.and_then(|h| h.strip_suffix(']'))
		.unwrap_or(raw_host)
		.to_owned();
	if host.is_empty() {
		return Err("API proxy URL rejected");
	}
	let port = parsed
		.port_or_known_default()
		.ok_or("API proxy URL rejected")?;
	Ok(ProxyTarget {
		tls: parsed.scheme() == "https",
		host,
		port,
		credentials,
	})
}

fn strip_brackets(host: &str) -> &str {
	host.strip_prefix('[')
		.and_then(|h| h.strip_suffix(']'))
		.unwrap_or(host)
}

fn cidr_matches(network: &str, prefix_str: &str, target: std::net::IpAddr) -> bool {
	let Ok(prefix) = prefix_str.parse::<u32>() else {
		return false;
	};
	match (strip_brackets(network).parse::<std::net::IpAddr>(), target) {
		(Ok(std::net::IpAddr::V4(net)), std::net::IpAddr::V4(addr)) if prefix <= 32 => {
			if prefix == 0 {
				true
			} else {
				let mask = u32::MAX << (32 - prefix);
				(u32::from(net) & mask) == (u32::from(addr) & mask)
			}
		}
		(Ok(std::net::IpAddr::V6(net)), std::net::IpAddr::V6(addr)) if prefix <= 128 => {
			if prefix == 0 {
				true
			} else {
				let mask = u128::MAX << (128 - prefix);
				(u128::from(net) & mask) == (u128::from(addr) & mask)
			}
		}
		_ => false,
	}
}

pub fn no_proxy_matches(no_proxy: &str, target_host: &str, target_port: u16) -> bool {
	let target_host = strip_brackets(target_host).trim_end_matches('.');
	if target_host.is_empty() {
		return false;
	}
	let target_ip = target_host.parse::<std::net::IpAddr>().ok();
	for raw_entry in no_proxy.split(',').map(str::trim) {
		if raw_entry.is_empty() {
			continue;
		}
		if raw_entry == "*" {
			return true;
		}
		if let Some((net, prefix)) = raw_entry.split_once('/') {
			if let Some(ip) = target_ip
				&& cidr_matches(net.trim(), prefix.trim(), ip)
			{
				return true;
			}
			continue;
		}
		let (entry_host, entry_port) = if let Some(rest) = raw_entry.strip_prefix('[') {
			let Some((v6, after)) = rest.split_once(']') else {
				continue;
			};
			if after.is_empty() {
				(v6, None)
			} else if let Some(port_str) = after.strip_prefix(':') {
				let Ok(port) = port_str.parse::<u16>() else {
					continue;
				};
				(v6, Some(port))
			} else {
				continue;
			}
		} else if raw_entry.parse::<std::net::IpAddr>().is_ok() {
			(raw_entry, None)
		} else if let Some((h, p)) = raw_entry.rsplit_once(':')
			&& !h.contains(':')
			&& let Ok(port) = p.parse::<u16>()
		{
			(h, Some(port))
		} else {
			(raw_entry, None)
		};
		if entry_port.is_some_and(|port| port != target_port) {
			continue;
		}
		if let (Ok(entry_ip), Some(ip)) = (entry_host.parse::<std::net::IpAddr>(), target_ip) {
			if entry_ip == ip {
				return true;
			}
			continue;
		}
		if target_ip.is_some() {
			continue;
		}
		let pattern = entry_host.trim_start_matches('.').trim_end_matches('.');
		if pattern.is_empty() {
			continue;
		}
		if target_host.eq_ignore_ascii_case(pattern) {
			return true;
		}
		if target_host.len() > pattern.len()
			&& target_host
				.as_bytes()
				.get(target_host.len() - pattern.len() - 1)
				== Some(&b'.')
			&& target_host
				.get(target_host.len() - pattern.len()..)
				.is_some_and(|suffix| suffix.eq_ignore_ascii_case(pattern))
		{
			return true;
		}
	}
	false
}

impl ApiProxy {
	pub fn validate(&self) -> Result<(), &'static str> {
		self.validate_with_env(|name| std::env::var(name))
	}

	fn validate_with_env<F>(&self, mut get_env: F) -> Result<(), &'static str>
	where
		F: FnMut(&str) -> Result<String, std::env::VarError>,
	{
		match self {
			Self::Direct => Ok(()),
			Self::Url { url } => validate_url(url),
			Self::Authenticated {
				url,
				username,
				password,
			} => {
				validate_url(url)?;
				if username.is_empty()
					|| username.len() > 256
					|| password.len() > 1024
					|| username.contains(':')
					|| username
						.chars()
						.chain(password.chars())
						.any(char::is_control)
				{
					return Err("Proxy credentials rejected");
				}
				Ok(())
			}
			Self::Automatic => {
				// Reject credentials even in an unused lowercase override; never echo environment values.
				for name in [
					"HTTP_PROXY",
					"http_proxy",
					"HTTPS_PROXY",
					"https_proxy",
					"ALL_PROXY",
					"all_proxy",
				] {
					match get_env(name) {
						Ok(value) if !value.is_empty() => validate_url(&value)?,
						Err(std::env::VarError::NotUnicode(_)) => {
							return Err("API proxy environment setting rejected");
						}
						_ => {}
					}
				}
				for name in ["NO_PROXY", "no_proxy"] {
					if matches!(get_env(name), Err(std::env::VarError::NotUnicode(_))) {
						return Err("API proxy environment setting rejected");
					}
				}
				Ok(())
			}
		}
	}

	/// Resolves the validated proxy target for a destination `(scheme, host, port)`.
	/// Returns `Ok(None)` when direct connection should be used (`Direct`, or `Automatic`
	/// with no matching proxy variable or a matching `NO_PROXY`/`no_proxy` exclusion).
	pub fn resolve(
		&self,
		scheme: &str,
		target_host: &str,
		target_port: u16,
	) -> Result<Option<ProxyTarget>, &'static str> {
		self.resolve_with_env(scheme, target_host, target_port, |name| std::env::var(name))
	}

	pub fn resolve_with_env<F>(
		&self,
		scheme: &str,
		target_host: &str,
		target_port: u16,
		mut get_env: F,
	) -> Result<Option<ProxyTarget>, &'static str>
	where
		F: FnMut(&str) -> Result<String, std::env::VarError>,
	{
		self.validate_with_env(&mut get_env)?;
		match self {
			Self::Direct => Ok(None),
			Self::Url { url } => parse_proxy_target(url, None).map(Some),
			Self::Authenticated {
				url,
				username,
				password,
			} => parse_proxy_target(url, Some((username.clone(), password.clone()))).map(Some),
			Self::Automatic => {
				let no_proxy = get_env("NO_PROXY")
					.ok()
					.filter(|v| !v.is_empty())
					.or_else(|| get_env("no_proxy").ok().filter(|v| !v.is_empty()));
				if let Some(no_proxy) = no_proxy
					&& no_proxy_matches(&no_proxy, target_host, target_port)
				{
					return Ok(None);
				}
				let candidates: &[&str] = match scheme {
					"wss" | "https" => &[
						"HTTPS_PROXY",
						"https_proxy",
						"ALL_PROXY",
						"all_proxy",
						"HTTP_PROXY",
						"http_proxy",
					],
					"ws" | "http" => &[
						"HTTP_PROXY",
						"http_proxy",
						"ALL_PROXY",
						"all_proxy",
						"HTTPS_PROXY",
						"https_proxy",
					],
					_ => return Err("Unsupported destination scheme"),
				};
				for name in candidates {
					if let Ok(value) = get_env(name)
						&& !value.is_empty()
					{
						return parse_proxy_target(&value, None).map(Some);
					}
				}
				Ok(None)
			}
		}
	}

	/// Explicit proxies have no direct fallback. Automatic retains reqwest's NO_PROXY handling.
	pub fn client_builder(&self, builder: ClientBuilder) -> Result<ClientBuilder, &'static str> {
		self.validate()?;
		Ok(match self {
			Self::Direct => builder.no_proxy(),
			Self::Automatic => builder,
			Self::Authenticated {
				url,
				username,
				password,
			} => builder.no_proxy().proxy(
				Proxy::all(url)
					.map_err(|_| "API proxy URL rejected")?
					.basic_auth(username.as_str(), password.as_str()),
			),
			Self::Url { url } => builder
				.no_proxy()
				.proxy(Proxy::all(url).map_err(|_| "API proxy URL rejected")?),
		})
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn accepts_only_bounded_credential_free_http_proxy_addresses() {
		for url in [
			"http://127.0.0.1:8080",
			"https://proxy.example/",
			"http://[::1]:8080/",
		] {
			assert!(ApiProxy::Url { url: url.into() }.validate().is_ok());
		}
		for url in [
			"",
			"socks5://proxy.example",
			"http://user:secret@proxy.example",
			"http://@proxy.example",
			"http://proxy.example/path",
			"http://proxy.example/a/..",
			"http://proxy.example/./",
			"http://proxy.example?token=secret",
			"http://proxy.example#fragment",
			"http://proxy.example\\evil",
			"http://proxy.example\n",
		] {
			assert!(ApiProxy::Url { url: url.into() }.validate().is_err());
		}
		assert!(
			ApiProxy::Url {
				url: format!("http://{}/", "x".repeat(2048))
			}
			.validate()
			.is_err()
		);
		let route: ApiProxy =
			serde_json::from_str(r#"{"mode":"url","url":"http://proxy.example:8080"}"#).unwrap();
		assert!(route.validate().is_ok());
		for value in [
			r#"{"mode":"direct","password":"secret"}"#,
			r#"{"mode":"automatic","url":"http://proxy.example"}"#,
			r#"{"mode":"url","url":"http://proxy.example","password":"secret"}"#,
		] {
			assert!(serde_json::from_str::<ApiProxy>(value).is_err());
		}
		assert!(matches!(
			serde_json::from_str::<ApiProxy>(r#"{"mode":"direct"}"#).unwrap(),
			ApiProxy::Direct
		));
		assert!(matches!(
			serde_json::from_str::<ApiProxy>(r#"{"mode":"automatic"}"#).unwrap(),
			ApiProxy::Automatic
		));
	}

	#[test]
	fn resolves_explicit_and_automatic_targets_and_honors_no_proxy() {
		assert_eq!(
			ApiProxy::Direct
				.resolve_with_env("wss", "gateway.discord.gg", 443, |_| {
					Err(std::env::VarError::NotPresent)
				})
				.unwrap(),
			None
		);
		let ipv6 = ApiProxy::Url {
			url: "https://[::1]:8443/".into(),
		}
		.resolve_with_env("wss", "gateway.discord.gg", 443, |_| {
			Err(std::env::VarError::NotPresent)
		})
		.unwrap()
		.unwrap();
		assert!(ipv6.tls);
		assert_eq!(ipv6.host, "::1");
		assert_eq!(ipv6.port, 8443);
		assert!(ipv6.credentials.is_none());

		let env_vars = [
			("HTTPS_PROXY", "http://127.0.0.1:9001"),
			("HTTP_PROXY", "http://127.0.0.1:9002"),
			("NO_PROXY", ".discord.gg, 127.0.0.0/8, [::1]:8080"),
		];
		let lookup = |key: &str| {
			env_vars
				.iter()
				.find(|(k, _)| *k == key)
				.map(|(_, v)| (*v).to_owned())
				.ok_or(std::env::VarError::NotPresent)
		};
		assert_eq!(
			ApiProxy::Automatic
				.resolve_with_env("wss", "gateway.discord.gg", 443, lookup)
				.unwrap(),
			None
		);
		assert_eq!(
			ApiProxy::Automatic
				.resolve_with_env("wss", "discord.gg", 443, lookup)
				.unwrap(),
			None
		);
		assert_eq!(
			ApiProxy::Automatic
				.resolve_with_env("ws", "127.0.0.1", 80, lookup)
				.unwrap(),
			None
		);
		assert_eq!(
			ApiProxy::Automatic
				.resolve_with_env("ws", "[::1]", 8080, lookup)
				.unwrap(),
			None
		);
		let non_excluded = ApiProxy::Automatic
			.resolve_with_env("wss", "notdiscord.gg", 443, lookup)
			.unwrap()
			.unwrap();
		assert_eq!(non_excluded.port, 9001);
		let ws_non_excluded = ApiProxy::Automatic
			.resolve_with_env("ws", "[::1]", 9999, lookup)
			.unwrap()
			.unwrap();
		assert_eq!(ws_non_excluded.port, 9002);
	}
}
