use super::{Event, MenuState};
use ksni::{
	MenuItem, TrayMethods,
	menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, SubMenu},
};
use std::sync::{
	Arc,
	atomic::{AtomicU8, AtomicU16, Ordering},
};
use std::time::Duration;
use tokio::sync::{oneshot, watch};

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

/// One cancellable registration on the application's runtime, never a UI-thread D-Bus call.
pub struct Tray {
	events: Arc<Events>,
	menu_state: watch::Sender<MenuState>,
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
		let (menu_state, mut menu_state_rx) = watch::channel(MenuState::default());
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
			let item = Item {
				events: worker_events.clone(),
				pixels,
				state: *menu_state_rx.borrow_and_update(),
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
					changed = menu_state_rx.changed() => {
						if changed.is_err() {
							break;
						}
						let next = *menu_state_rx.borrow_and_update();
						let _ = tokio::time::timeout(
							Duration::from_secs(2),
							handle.update(|item| item.state = next),
						)
						.await;
					}
				}
			}
			let _ = tokio::time::timeout(Duration::from_secs(2), handle.shutdown()).await;
		});
		Ok(Self {
			events,
			menu_state,
			_stop: stop,
		})
	}
	pub fn is_available(&self) -> bool {
		self.events.availability.load(Ordering::Acquire) == 1
	}

	pub fn set_voice_state(&self, _state: super::VoiceState) {}

	pub fn set_menu_state(&self, state: MenuState) {
		self.menu_state.send_if_modified(|current| {
			if *current == state {
				false
			} else {
				*current = state;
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
	pixels: Vec<u8>,
	state: MenuState,
}

impl ksni::Tray for Item {
	fn id(&self) -> String {
		"serein".into()
	}
	fn title(&self) -> String {
		"NuSerein".into()
	}
	fn icon_pixmap(&self) -> Vec<ksni::Icon> {
		vec![ksni::Icon {
			width: 32,
			height: 32,
			data: self.pixels.clone(),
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
