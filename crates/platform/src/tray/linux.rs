use super::{Event, MenuState, VoiceState};
use ksni::{
	MenuItem, ToolTip, TrayMethods,
	menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, SubMenu},
};
use std::sync::{
	Arc,
	atomic::{AtomicU8, AtomicU16, Ordering},
};
use std::time::Duration;
use tokio::sync::{oneshot, watch};

const ATLAS: &[u8] = include_bytes!("../../../../assets/icons/atlas.png");
const ICON_SIZE: usize = 32;

fn voice_icon_index(state: VoiceState) -> usize {
	if state == VoiceState::TemporarilyMuted {
		VoiceState::Muted as usize
	} else {
		state as usize
	}
}

fn voice_state_tip(state: VoiceState) -> &'static str {
	match state {
		VoiceState::Unmuted => "NuSerein",
		VoiceState::Speaking => "NuSerein (Speaking)",
		VoiceState::Muted => "NuSerein (Muted)",
		VoiceState::TemporarilyMuted => "NuSerein (Push to Mute held)",
		VoiceState::Deafened => "NuSerein (Deafened)",
	}
}

fn load_voice_icons() -> [Option<Vec<u8>>; 4] {
	let Ok(atlas_image) = image::load_from_memory_with_format(ATLAS, image::ImageFormat::Png)
	else {
		return [None, None, None, None];
	};
	let atlas = atlas_image.into_rgba8();

	let extract = |cell: usize, rgb: [u8; 3]| -> Option<Vec<u8>> {
		let col = cell % 8;
		let row = cell / 8;
		let base_x = (col * 64) as u32;
		let base_y = (row * 64) as u32;
		if base_x + 64 > atlas.width() || base_y + 64 > atlas.height() {
			return None;
		}
		// StatusNotifier pixmaps use ARGB32 network byte order.
		let mut argb = vec![0u8; ICON_SIZE * ICON_SIZE * 4];
		let [cr, cg, cb] = rgb;
		for dy in 0..ICON_SIZE {
			for dx in 0..ICON_SIZE {
				let sx = base_x + (dx as u32) * 2;
				let sy = base_y + (dy as u32) * 2;
				let a00 = atlas.get_pixel(sx, sy)[3] as u32;
				let a01 = atlas.get_pixel(sx + 1, sy)[3] as u32;
				let a10 = atlas.get_pixel(sx, sy + 1)[3] as u32;
				let a11 = atlas.get_pixel(sx + 1, sy + 1)[3] as u32;
				let alpha = ((a00 + a01 + a10 + a11 + 2) / 4) as u8;
				let idx = (dy * ICON_SIZE + dx) * 4;
				argb[idx] = alpha;
				argb[idx + 1] = cr;
				argb[idx + 2] = cg;
				argb[idx + 3] = cb;
			}
		}
		Some(argb)
	};

	let extract_gradient = |cell: usize,
	                        top_left: [u8; 3],
	                        bottom_right: [u8; 3]|
	 -> Option<Vec<u8>> {
		let col = cell % 8;
		let row = cell / 8;
		let base_x = (col * 64) as u32;
		let base_y = (row * 64) as u32;
		if base_x + 64 > atlas.width() || base_y + 64 > atlas.height() {
			return None;
		}
		let mut argb = vec![0u8; ICON_SIZE * ICON_SIZE * 4];
		for dy in 0..ICON_SIZE {
			for dx in 0..ICON_SIZE {
				let sx = base_x + (dx as u32) * 2;
				let sy = base_y + (dy as u32) * 2;
				let a00 = atlas.get_pixel(sx, sy)[3] as u32;
				let a01 = atlas.get_pixel(sx + 1, sy)[3] as u32;
				let a10 = atlas.get_pixel(sx, sy + 1)[3] as u32;
				let a11 = atlas.get_pixel(sx + 1, sy + 1)[3] as u32;
				let alpha = ((a00 + a01 + a10 + a11 + 2) / 4) as u8;
				let t = (dx + dy) as u32;
				let cr = ((top_left[0] as u32 * (62 - t) + bottom_right[0] as u32 * t) / 62) as u8;
				let cg = ((top_left[1] as u32 * (62 - t) + bottom_right[1] as u32 * t) / 62) as u8;
				let cb = ((top_left[2] as u32 * (62 - t) + bottom_right[2] as u32 * t) / 62) as u8;
				let idx = (dy * ICON_SIZE + dx) * 4;
				argb[idx] = alpha;
				argb[idx + 1] = cr;
				argb[idx + 2] = cg;
				argb[idx + 3] = cb;
			}
		}
		Some(argb)
	};

	[
		extract(58, [215, 218, 224]),
		extract_gradient(58, [100, 165, 255], [120, 50, 230]),
		extract(4, [242, 63, 67]),
		extract(6, [242, 63, 67]),
	]
}

struct Events {
	bits: AtomicU16,
	// Pending -> ready, or permanently unavailable until this registration is replaced.
	availability: AtomicU8,
	wake: Box<dyn Fn() + Send + Sync>,
	restore: Box<dyn Fn() + Send + Sync>,
}

impl Events {
	fn push(&self, event: Event) {
		if event == Event::Unavailable {
			self.availability.store(2, Ordering::Release);
		}
		// A hidden window may receive no frames, so events that must show the window restore first.
		if event.needs_window() {
			(self.restore)();
		}
		if self.bits.fetch_or(event as u16, Ordering::Relaxed) & event as u16 == 0 {
			(self.wake)();
		}
	}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TrayState {
	menu: MenuState,
	voice: VoiceState,
}

/// One cancellable registration on the application's runtime, never a UI-thread D-Bus call.
pub struct Tray {
	events: Arc<Events>,
	tray_state: watch::Sender<TrayState>,
	_stop: oneshot::Sender<()>,
}

impl Tray {
	/// `restore` runs on the tray worker for events that need a visible window, before `wake`.
	pub fn new(
		wake: impl Fn() + Send + Sync + 'static,
		restore: impl Fn() + Send + Sync + 'static,
	) -> Result<Self, &'static str> {
		let runtime = tokio::runtime::Handle::try_current()
			.map_err(|_| "The tray requires the application runtime.")?;
		let events = Arc::new(Events {
			bits: AtomicU16::new(0),
			availability: AtomicU8::new(0),
			wake: Box::new(wake),
			restore: Box::new(restore),
		});
		let (tray_state, mut tray_state_rx) = watch::channel(TrayState::default());
		let (stop, mut stopped) = oneshot::channel();
		let worker_events = events.clone();
		runtime.spawn(async move {
			let Ok(icon) = image::load_from_memory_with_format(
				include_bytes!("../../../../packaging/linux/hicolor/32x32/apps/serein.png"),
				image::ImageFormat::Png,
			) else {
				worker_events.push(Event::Unavailable);
				return;
			};
			let mut pixels = icon.into_rgba8().into_raw();
			for pixel in pixels.as_chunks_mut::<4>().0 {
				pixel.rotate_right(1); // StatusNotifier pixmaps use ARGB, not RGBA.
			}
			let voice_icons = load_voice_icons();
			let initial = *tray_state_rx.borrow_and_update();
			let item = Item {
				events: worker_events.clone(),
				fallback_pixels: pixels,
				voice_icons,
				state: initial.menu,
				voice_state: initial.voice,
			};
			let registration = item.disable_dbus_name(true).spawn();
			let result = tokio::select! {
				_ = &mut stopped => return,
				result = tokio::time::timeout(Duration::from_secs(3), registration) => result,
			};
			let Ok(Ok(handle)) = result else {
				worker_events.push(Event::Unavailable);
				return;
			};
			// ksni subscribes to watcher changes after registration. Recheck after
			// subscribing so a host lost during registration cannot leave a phantom tray.
			let host_present = tokio::select! {
				_ = &mut stopped => false,
				result = tokio::time::timeout(Duration::from_secs(3), async {
					let bus = zbus::Connection::session().await?;
					let dbus = zbus::fdo::DBusProxy::new(&bus).await?;
					dbus.name_has_owner("org.kde.StatusNotifierWatcher".try_into().unwrap()).await
				}) => matches!(result, Ok(Ok(true))),
			};
			if !host_present || handle.is_closed() {
				worker_events.push(Event::Unavailable);
				let _ = tokio::time::timeout(Duration::from_secs(2), handle.shutdown()).await;
				return;
			}
			if worker_events
				.availability
				.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
				.is_ok()
			{
				(worker_events.wake)();
			}
			loop {
				tokio::select! {
					_ = &mut stopped => break,
					changed = tray_state_rx.changed() => {
						if changed.is_err() {
							break;
						}
						let next = *tray_state_rx.borrow_and_update();
						let _ = tokio::time::timeout(
							Duration::from_secs(2),
							handle.update(|item| {
								item.state = next.menu;
								item.voice_state = next.voice;
							}),
						)
						.await;
					}
				}
			}
			let _ = tokio::time::timeout(Duration::from_secs(2), handle.shutdown()).await;
		});
		Ok(Self {
			events,
			tray_state,
			_stop: stop,
		})
	}
	pub fn is_available(&self) -> bool {
		self.events.availability.load(Ordering::Acquire) == 1
	}

	pub fn set_voice_state(&self, state: VoiceState) {
		self.tray_state.send_if_modified(|current| {
			if current.voice == state {
				false
			} else {
				current.voice = state;
				true
			}
		});
	}

	pub fn set_menu_state(&self, state: MenuState) {
		self.tray_state.send_if_modified(|current| {
			if current.menu == state {
				false
			} else {
				current.menu = state;
				true
			}
		});
	}

	pub fn take_event(&self) -> Option<Event> {
		[
			Event::Quit,
			Event::Minimize,
			Event::Unavailable,
			Event::Show,
			Event::CheckForUpdates,
			Event::ToggleMute,
			Event::ToggleDeafen,
			Event::SetStatusOnline,
			Event::SetStatusIdle,
			Event::SetStatusDnd,
			Event::SetStatusInvisible,
		]
		.into_iter()
		.find(|event| {
			self.events
				.bits
				.fetch_and(!(*event as u16), Ordering::Relaxed)
				& *event as u16
				!= 0
		})
	}
}

fn status_index(status: super::Presence) -> usize {
	match status {
		super::Presence::Online => 0,
		super::Presence::Idle => 1,
		super::Presence::DoNotDisturb => 2,
		super::Presence::Invisible => 3,
	}
}

struct Item {
	events: Arc<Events>,
	fallback_pixels: Vec<u8>,
	voice_icons: [Option<Vec<u8>>; 4],
	state: MenuState,
	voice_state: VoiceState,
}

impl ksni::Tray for Item {
	fn id(&self) -> String {
		"serein".into()
	}
	fn title(&self) -> String {
		voice_state_tip(self.voice_state).into()
	}
	fn tool_tip(&self) -> ToolTip {
		ToolTip {
			title: voice_state_tip(self.voice_state).into(),
			..Default::default()
		}
	}
	fn icon_pixmap(&self) -> Vec<ksni::Icon> {
		let data = self.voice_icons[voice_icon_index(self.voice_state)]
			.as_ref()
			.unwrap_or(&self.fallback_pixels)
			.clone();
		vec![ksni::Icon {
			width: ICON_SIZE as i32,
			height: ICON_SIZE as i32,
			data,
		}]
	}
	fn activate(&mut self, _x: i32, _y: i32) {
		self.events.push(Event::Show);
	}
	fn menu(&self) -> Vec<MenuItem<Self>> {
		let authenticated = self.state.authenticated;
		vec![
			StandardItem {
				label: "Show NuSerein".into(),
				activate: Box::new(|item: &mut Self| item.events.push(Event::Show)),
				..Default::default()
			}
			.into(),
			StandardItem {
				label: "Minimize NuSerein".into(),
				activate: Box::new(|item: &mut Self| item.events.push(Event::Minimize)),
				..Default::default()
			}
			.into(),
			MenuItem::Separator,
			CheckmarkItem {
				label: "Mute".into(),
				checked: self.state.muted,
				activate: Box::new(|item: &mut Self| item.events.push(Event::ToggleMute)),
				..Default::default()
			}
			.into(),
			CheckmarkItem {
				label: "Deafen".into(),
				checked: self.state.deafened,
				activate: Box::new(|item: &mut Self| item.events.push(Event::ToggleDeafen)),
				..Default::default()
			}
			.into(),
			SubMenu {
				label: "Status".into(),
				enabled: authenticated,
				submenu: vec![
					RadioGroup {
						selected: status_index(self.state.status),
						select: Box::new(|item: &mut Self, index: usize| {
							let event = match index {
								0 => Event::SetStatusOnline,
								1 => Event::SetStatusIdle,
								2 => Event::SetStatusDnd,
								3 => Event::SetStatusInvisible,
								_ => return,
							};
							item.events.push(event);
						}),
						options: vec![
							RadioItem {
								label: "Online".into(),
								enabled: authenticated,
								..Default::default()
							},
							RadioItem {
								label: "Idle".into(),
								enabled: authenticated,
								..Default::default()
							},
							RadioItem {
								label: "Do Not Disturb".into(),
								enabled: authenticated,
								..Default::default()
							},
							RadioItem {
								label: "Invisible".into(),
								enabled: authenticated,
								..Default::default()
							},
						],
					}
					.into(),
				],
				..Default::default()
			}
			.into(),
			MenuItem::Separator,
			StandardItem {
				label: "Check for Updates".into(),
				activate: Box::new(|item: &mut Self| item.events.push(Event::CheckForUpdates)),
				..Default::default()
			}
			.into(),
			MenuItem::Separator,
			StandardItem {
				label: "Quit".into(),
				activate: Box::new(|item: &mut Self| item.events.push(Event::Quit)),
				..Default::default()
			}
			.into(),
		]
	}
	fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
		self.events.push(Event::Unavailable);
		false
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use ksni::Tray as _;

	#[test]
	fn linux_tray_voice_icons_and_tooltips_cover_all_voice_states() {
		let icons = load_voice_icons();
		assert!(icons.iter().all(Option::is_some));
		for icon in icons.iter().flatten() {
			assert_eq!(icon.len(), ICON_SIZE * ICON_SIZE * 4);
			// Atlas glyphs contain both transparent and opaque alpha bytes (ARGB byte 0).
			assert!(icon.as_chunks::<4>().0.iter().any(|px| px[0] == 0));
			assert!(icon.as_chunks::<4>().0.iter().any(|px| px[0] > 0));
		}

		let events = Arc::new(Events {
			bits: AtomicU16::new(0),
			availability: AtomicU8::new(1),
			wake: Box::new(|| {}),
			restore: Box::new(|| {}),
		});
		let mut item = Item {
			events,
			fallback_pixels: vec![0; ICON_SIZE * ICON_SIZE * 4],
			voice_icons: icons,
			state: MenuState::default(),
			voice_state: VoiceState::Unmuted,
		};
		for (state, expected_tip) in [
			(VoiceState::Unmuted, "NuSerein"),
			(VoiceState::Speaking, "NuSerein (Speaking)"),
			(VoiceState::Muted, "NuSerein (Muted)"),
			(VoiceState::TemporarilyMuted, "NuSerein (Push to Mute held)"),
			(VoiceState::Deafened, "NuSerein (Deafened)"),
		] {
			item.voice_state = state;
			assert_eq!(item.title(), expected_tip);
			assert_eq!(item.tool_tip().title, expected_tip);
			let pixmap = item.icon_pixmap();
			assert_eq!(pixmap.len(), 1);
			assert_eq!((pixmap[0].width, pixmap[0].height), (32, 32));
			assert_eq!(pixmap[0].data.len(), ICON_SIZE * ICON_SIZE * 4);
		}
		assert_eq!(
			voice_icon_index(VoiceState::TemporarilyMuted),
			voice_icon_index(VoiceState::Muted)
		);
	}
}
