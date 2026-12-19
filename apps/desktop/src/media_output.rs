//! Media output device fallback. Device opening stays off rendering.
use cpal::traits::{DeviceTrait, HostTrait};

/// Opens an audio output stream on the selected Speakers device when available,
/// otherwise falls back to the OS default output and any remaining available output devices.
pub fn open_output_device<T>(
	host: &cpal::Host,
	selected: Option<&str>,
	still_active: impl Fn() -> bool,
	open: impl FnMut(&cpal::Device) -> Result<T, &'static str>,
) -> Result<T, &'static str> {
	discord_voice::audio::ensure_host_com();
	open_with_fallback(
		selected,
		still_active,
		|selected| {
			let id = selected.parse().ok()?;
			host.device_by_id(&id).filter(DeviceTrait::supports_output)
		},
		|| {
			host.default_output_device()
				.filter(DeviceTrait::supports_output)
		},
		|| {
			host.devices()
				.ok()
				.into_iter()
				.flatten()
				.take(64)
				.filter(DeviceTrait::supports_output)
				.collect()
		},
		|device| device.id().ok().map(|id| id.to_string()),
		open,
	)
}
fn open_with_fallback<D, T>(
	selected: Option<&str>,
	still_active: impl Fn() -> bool,
	lookup: impl FnOnce(&str) -> Option<D>,
	default: impl FnOnce() -> Option<D>,
	enumerate: impl FnOnce() -> Vec<D>,
	device_id: impl Fn(&D) -> Option<String>,
	mut open: impl FnMut(&D) -> Result<T, &'static str>,
) -> Result<T, &'static str> {
	if !still_active() {
		return Err("Audio output cancelled");
	}
	let mut tried_ids = Vec::<String>::with_capacity(16);
	let mut attempts = 0usize;
	let mut last_error = None;
	let mut try_device = |device: D| -> Result<Option<T>, &'static str> {
		if !still_active() {
			return Err("Audio output cancelled");
		}
		if attempts >= 16 {
			return Ok(None);
		}
		if let Some(id) = device_id(&device) {
			if tried_ids.iter().any(|seen| seen == &id) {
				return Ok(None);
			}
			tried_ids.push(id);
		}
		attempts += 1;
		match open(&device) {
			Ok(value) => Ok(Some(value)),
			Err(error) => {
				if !still_active() {
					return Err("Audio output cancelled");
				}
				last_error = Some(error);
				Ok(None)
			}
		}
	};
	if let Some(selected) = selected
		&& selected.len() <= 1024
		&& let Some(device) = lookup(selected)
		&& let Some(value) = try_device(device)?
	{
		return Ok(value);
	}
	if let Some(device) = default()
		&& let Some(value) = try_device(device)?
	{
		return Ok(value);
	}
	for device in enumerate() {
		if let Some(value) = try_device(device)? {
			return Ok(value);
		}
	}
	Err(last_error.unwrap_or("No audio output device"))
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn unavailable_or_failing_output_falls_back_to_default_and_available_devices() {
		// Selected working device succeeds without touching default or enumeration.
		assert_eq!(
			open_with_fallback(
				Some("selected"),
				|| true,
				|_| Some("selected"),
				|| panic!("unexpected default routing"),
				|| panic!("unexpected enumeration"),
				|d| Some((*d).to_owned()),
				|d| Ok(*d),
			),
			Ok("selected")
		);
		// Missing selected device falls back to default.
		assert_eq!(
			open_with_fallback(
				Some("missing"),
				|| true,
				|_| None::<&str>,
				|| Some("default-speakers"),
				|| panic!("unexpected enumeration"),
				|d| Some((*d).to_owned()),
				|d| Ok(*d),
			),
			Ok("default-speakers")
		);
		// Oversized invalid ID is skipped without calling lookup and falls back to first available.
		assert_eq!(
			open_with_fallback(
				Some(&"x".repeat(1025)),
				|| true,
				|_| panic!("unbounded ID reached lookup"),
				|| None::<&str>,
				|| vec!["enumerated-speakers"],
				|d| Some((*d).to_owned()),
				|d| Ok(*d),
			),
			Ok("enumerated-speakers")
		);
		// Failing selected and failing default deduplicate and fall back to first working output.
		let mut attempts = Vec::new();
		assert_eq!(
			open_with_fallback(
				Some("broken-selected"),
				|| true,
				|_| Some("broken-selected"),
				|| Some("broken-default"),
				|| vec!["broken-selected", "broken-default", "working-speakers"],
				|d| Some((*d).to_owned()),
				|d| {
					attempts.push(*d);
					if *d == "working-speakers" {
						Ok(*d)
					} else {
						Err("Audio output unavailable")
					}
				},
			),
			Ok("working-speakers")
		);
		assert_eq!(
			attempts,
			vec!["broken-selected", "broken-default", "working-speakers"]
		);
		// Cancellation stops fallback immediately.
		let active = std::cell::Cell::new(true);
		let mut tried = Vec::new();
		assert_eq!(
			open_with_fallback::<&str, &str>(
				Some("first"),
				|| active.get(),
				|_| Some("first"),
				|| Some("second"),
				|| vec!["third"],
				|d| Some((*d).to_owned()),
				|d| {
					tried.push(*d);
					active.set(false);
					Err("Audio output unavailable")
				},
			),
			Err("Audio output cancelled")
		);
		assert_eq!(tried, vec!["first"]);
		// No output devices at all reports No audio output device.
		assert_eq!(
			open_with_fallback::<&str, &str>(
				Some("missing"),
				|| true,
				|_| None,
				|| None,
				Vec::new,
				|d| Some((*d).to_owned()),
				|d| Ok(*d),
			),
			Err("No audio output device")
		);
	}
	#[cfg(target_os = "windows")]
	#[test]
	fn explicit_media_output_lookup_initializes_com_on_worker_thread() {
		discord_voice::audio::ensure_host_com();
		let Ok(list) = std::thread::spawn(discord_voice::audio::devices)
			.join()
			.expect("device scan thread should not panic")
		else {
			return;
		};
		let selected = list.outputs.first().map(|(id, _)| id.clone());
		let lookup = std::thread::spawn(move || {
			let host = cpal::default_host();
			if let Some(id) = selected {
				assert!(
					open_output_device(&host, Some(&id), || true, |_| Ok(())).is_ok(),
					"selected active speaker output should resolve on a fresh playback worker thread"
				);
			} else {
				// Even with zero endpoints on a headless runner, open_output_device() must initialize COM
				// so WASAPI enumeration succeeds instead of failing with CO_E_NOTINITIALIZED.
				let _ = open_output_device(
					&host,
					Some("wasapi:missing-synthetic-endpoint"),
					|| true,
					|_| Ok(()),
				);
				assert!(
					host.devices().is_ok(),
					"open_output_device() should leave COM initialized for WASAPI enumeration on this thread"
				);
			}
		})
		.join();
		assert!(lookup.is_ok(), "media lookup thread panicked: {lookup:?}");
	}
}
