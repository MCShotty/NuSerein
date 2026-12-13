use super::{Event, Events, MenuState};
use objc2::{
	AllocAnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, rc::Retained,
	runtime::Sel, sel,
};
use objc2_app_kit::{NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem};
use objc2_foundation::{
	MainThreadMarker, NSData, NSObject, NSObjectProtocol, NSSize, NSString, ns_string,
};
use std::sync::Arc;

/// NuSerein's own mark, rasterized from `assets/brand/serein-mark.svg` as a menu bar template:
/// only its alpha matters, so macOS tints it for light, dark and highlighted menu bars.
const MARK: &[u8] = include_bytes!("../../../../assets/brand/serein-tray.png");
/// Menu bar images are measured in points; the render is larger so Retina scales stay sharp.
const MARK_POINTS: f64 = 15.0;

struct State {
	window: Arc<winit::window::Window>,
	events: Events,
	wake: Box<dyn Fn()>,
}

define_class!(
	// SAFETY: NSObject has no subclassing requirements. All state and callbacks stay on
	// the main thread, and the target lives until every menu item is disconnected.
	#[unsafe(super = NSObject)]
	#[name = "SereinTrayTarget"]
	#[thread_kind = MainThreadOnly]
	#[ivars = State]
	struct Target;

	// SAFETY: NSObjectProtocol has no additional requirements.
	unsafe impl NSObjectProtocol for Target {}

	impl Target {
		#[unsafe(method(showSerein:))]
		fn show(&self, _sender: &NSMenuItem) {
			self.emit(Event::Show);
		}

		#[unsafe(method(toggleMute:))]
		fn toggle_mute(&self, _sender: &NSMenuItem) {
			self.emit(Event::ToggleMute);
		}

		#[unsafe(method(toggleDeafen:))]
		fn toggle_deafen(&self, _sender: &NSMenuItem) {
			self.emit(Event::ToggleDeafen);
		}

		#[unsafe(method(setStatusOnline:))]
		fn status_online(&self, _sender: &NSMenuItem) {
			self.emit(Event::SetStatusOnline);
		}

		#[unsafe(method(setStatusIdle:))]
		fn status_idle(&self, _sender: &NSMenuItem) {
			self.emit(Event::SetStatusIdle);
		}

		#[unsafe(method(setStatusDnd:))]
		fn status_dnd(&self, _sender: &NSMenuItem) {
			self.emit(Event::SetStatusDnd);
		}

		#[unsafe(method(setStatusInvisible:))]
		fn status_invisible(&self, _sender: &NSMenuItem) {
			self.emit(Event::SetStatusInvisible);
		}

		#[unsafe(method(checkUpdates:))]
		fn check_updates(&self, _sender: &NSMenuItem) {
			self.emit(Event::CheckForUpdates);
		}

		#[unsafe(method(quitSerein:))]
		fn quit(&self, _sender: &NSMenuItem) {
			self.emit(Event::Quit);
		}
	}
);

impl Target {
	fn emit(&self, event: Event) {
		let state = self.ivars();
		if event.needs_window() {
			// Restore before Quit/Updates as well, so prompts or settings are visible.
			state.window.set_visible(true);
			state.window.set_minimized(false);
			state.window.focus_window();
		}
		state.events.push(event);
		(state.wake)();
	}
}

/// Main-thread ownership prevents cross-thread callbacks and destruction.
pub struct Tray {
	item: Retained<NSStatusItem>,
	menu: Retained<NSMenu>,
	target: Retained<Target>,
	mute_item: Retained<NSMenuItem>,
	deafen_item: Retained<NSMenuItem>,
	status_parent: Retained<NSMenuItem>,
	status_items: [Retained<NSMenuItem>; 4],
}

fn make_action_item(
	mtm: MainThreadMarker,
	title: &NSString,
	action: Sel,
	target: &Target,
) -> Retained<NSMenuItem> {
	// SAFETY: every selector passed here is implemented on `Target` with the menu action signature,
	// and `Tray` retains `target` until every menu item is disconnected on drop.
	unsafe {
		let item = NSMenuItem::initWithTitle_action_keyEquivalent(
			NSMenuItem::alloc(mtm),
			title,
			Some(action),
			ns_string!(""),
		);
		item.setTarget(Some(target));
		item
	}
}

fn set_item_checked(item: &NSMenuItem, checked: bool) {
	// NSControlStateValueOn = 1, NSControlStateValueOff = 0 (NSInteger).
	let value: isize = if checked { 1 } else { 0 };
	// SAFETY: `NSMenuItem` implements `setState:(NSControlStateValue)` on AppKit main thread.
	unsafe {
		let _: () = msg_send![item, setState: value];
	}
}

impl Tray {
	pub fn new(
		window: Arc<winit::window::Window>,
		wake: impl Fn() + 'static,
	) -> Result<Self, &'static str> {
		let mtm = MainThreadMarker::new().ok_or("The menu bar icon requires the main thread.")?;
		let target = Target::alloc(mtm).set_ivars(State {
			window,
			events: Events::default(),
			wake: Box::new(wake),
		});
		// SAFETY: NSObject init initializes this allocated NSObject subclass.
		let target: Retained<Target> = unsafe { msg_send![super(target), init] };
		let menu = NSMenu::new(mtm);
		menu.setAutoenablesItems(false);
		let status_menu = NSMenu::new(mtm);
		status_menu.setAutoenablesItems(false);

		let show_item =
			make_action_item(mtm, ns_string!("Show NuSerein"), sel!(showSerein:), &target);
		let mute_item = make_action_item(mtm, ns_string!("Mute"), sel!(toggleMute:), &target);
		let deafen_item = make_action_item(mtm, ns_string!("Deafen"), sel!(toggleDeafen:), &target);

		let status_online =
			make_action_item(mtm, ns_string!("Online"), sel!(setStatusOnline:), &target);
		let status_idle = make_action_item(mtm, ns_string!("Idle"), sel!(setStatusIdle:), &target);
		let status_dnd = make_action_item(
			mtm,
			ns_string!("Do Not Disturb"),
			sel!(setStatusDnd:),
			&target,
		);
		let status_invisible = make_action_item(
			mtm,
			ns_string!("Invisible"),
			sel!(setStatusInvisible:),
			&target,
		);
		for item in [&status_online, &status_idle, &status_dnd, &status_invisible] {
			status_menu.addItem(item);
		}
		// SAFETY: action is None; no selector is dispatched by the submenu parent item.
		let status_parent = unsafe {
			NSMenuItem::initWithTitle_action_keyEquivalent(
				NSMenuItem::alloc(mtm),
				ns_string!("Status"),
				None,
				ns_string!(""),
			)
		};
		status_parent.setSubmenu(Some(&status_menu));

		let updates_item = make_action_item(
			mtm,
			ns_string!("Check for Updates"),
			sel!(checkUpdates:),
			&target,
		);
		let quit_item =
			make_action_item(mtm, ns_string!("Quit NuSerein"), sel!(quitSerein:), &target);

		menu.addItem(&show_item);
		menu.addItem(&NSMenuItem::separatorItem(mtm));
		menu.addItem(&mute_item);
		menu.addItem(&deafen_item);
		menu.addItem(&status_parent);
		menu.addItem(&NSMenuItem::separatorItem(mtm));
		menu.addItem(&updates_item);
		menu.addItem(&NSMenuItem::separatorItem(mtm));
		menu.addItem(&quit_item);

		let tray = Self {
			// NSVariableStatusItemLength: fit the symbol or fallback title.
			item: NSStatusBar::systemStatusBar().statusItemWithLength(-1.0),
			menu,
			target,
			mute_item,
			deafen_item,
			status_parent,
			status_items: [status_online, status_idle, status_dnd, status_invisible],
		};
		let button = tray
			.item
			.button(mtm)
			.ok_or("The macOS menu bar is unavailable.")?;
		let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(MARK));
		if let Some(image) = image {
			image.setTemplate(true);
			image.setSize(NSSize::new(MARK_POINTS, MARK_POINTS));
			button.setImage(Some(&image));
		} else {
			button.setTitle(ns_string!("NuSerein"));
		}
		button.setToolTip(Some(ns_string!("NuSerein")));
		tray.set_menu_state(MenuState::default());
		tray.item.setMenu(Some(&tray.menu));
		Ok(tray)
	}

	pub fn take_event(&self) -> Option<Event> {
		self.target.ivars().events.take()
	}

	pub fn set_voice_state(&self, _state: super::VoiceState) {}

	pub fn set_menu_state(&self, state: MenuState) {
		set_item_checked(&self.mute_item, state.muted);
		set_item_checked(&self.deafen_item, state.deafened);
		self.status_parent.setEnabled(state.authenticated);
		let active = match state.status {
			super::Presence::Online => 0,
			super::Presence::Idle => 1,
			super::Presence::DoNotDisturb => 2,
			super::Presence::Invisible => 3,
		};
		for (index, item) in self.status_items.iter().enumerate() {
			item.setEnabled(state.authenticated);
			set_item_checked(item, state.authenticated && index == active);
		}
	}
}

impl Drop for Tray {
	fn drop(&mut self) {
		self.item.setMenu(None);
		for item in self.menu.itemArray() {
			if let Some(submenu) = item.submenu() {
				for child in submenu.itemArray() {
					// SAFETY: disconnect submenu items retained by AppKit's active menu tracking.
					unsafe { child.setTarget(None) };
				}
				submenu.removeAllItems();
			}
			// SAFETY: disconnect even a menu item retained by AppKit's active menu tracking.
			unsafe { item.setTarget(None) };
		}
		self.menu.removeAllItems();
		NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
	}
}
