//! Native global voice bindings, using the desktop portal on Wayland.
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use model::{KeyChord, KeybindAction, Keybinds, keybinds::is_mouse_button};
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, Weak};

const READY: &str = "Global voice keybinds are enabled.";
const DISABLED: &str = "Global keybinds are off. Shortcuts work while NuSerein is focused.";
#[cfg(target_os = "linux")]
const WAYLAND_PENDING: &str = "Approve the global voice keybinds in your desktop's dialog.";
#[cfg(target_os = "linux")]
const WAYLAND_UNAVAILABLE: &str = "Global voice keybinds were denied or the desktop GlobalShortcuts portal is unavailable; they still work while NuSerein is focused.";
const UNAVAILABLE: &str =
	"Global voice keybinds are unavailable on this system; they work while NuSerein is focused.";
const INVALID: &str = "One or more voice bindings cannot be registered globally; they still work while NuSerein is focused.";
const MODIFIER_REQUIRED: &str = "Add Ctrl, Alt, Shift, or Command to use a voice binding globally; it still works while NuSerein is focused.";

const PUSH_TO_TALK: usize = 0;
const TOGGLE_MUTE: usize = 1;
const TOGGLE_DEAFEN: usize = 2;
const PUSH_TO_MUTE: usize = 3;
const PUSH_TO_TALK_PRIORITY: usize = 4;

static NATIVE_INPUTS: Mutex<Vec<Weak<NativeInput>>> = Mutex::new(Vec::new());

#[derive(Default)]
struct NativeState {
	registered: [Option<u32>; 5],
	ptt_down: bool,
	ptt_priority_down: bool,
	ptm_down: bool,
	pending_toggles: u8,
}

struct NativeInput {
	state: Mutex<NativeState>,
	wake: Arc<dyn Fn() + Send + Sync>,
}

impl NativeInput {
	fn handle(&self, event: GlobalHotKeyEvent) {
		let index = self
			.state
			.lock()
			.expect("native hotkey state poisoned")
			.registered
			.iter()
			.position(|id| *id == Some(event.id()));
		if let Some(index) = index {
			self.apply(index, event.state() == HotKeyState::Pressed);
		}
	}

	/// Folds one press or release of the binding in slot `index` and wakes the host.
	fn apply(&self, index: usize, pressed: bool) {
		let mut state = self.state.lock().expect("native hotkey state poisoned");
		let handled = match (index, pressed) {
			(PUSH_TO_TALK, _) => {
				state.ptt_down = pressed;
				true
			}
			(PUSH_TO_TALK_PRIORITY, _) => {
				state.ptt_priority_down = pressed;
				true
			}
			(PUSH_TO_MUTE, _) => {
				state.ptm_down = pressed;
				true
			}
			(TOGGLE_MUTE, true) => {
				state.pending_toggles ^= 1;
				true
			}
			(TOGGLE_DEAFEN, true) => {
				state.pending_toggles ^= 2;
				true
			}
			_ => false,
		};
		drop(state);
		if handled {
			(self.wake)();
		}
	}

	fn clear(&self) {
		*self.state.lock().expect("native hotkey state poisoned") = NativeState::default();
	}

	fn set_registered(&self, index: usize, id: Option<u32>) {
		self.state
			.lock()
			.expect("native hotkey state poisoned")
			.registered[index] = id;
	}

	fn take_toggles(&self) -> u8 {
		std::mem::take(
			&mut self
				.state
				.lock()
				.expect("native hotkey state poisoned")
				.pending_toggles,
		)
	}

	fn ptt_down(&self) -> bool {
		self.state
			.lock()
			.expect("native hotkey state poisoned")
			.ptt_down
	}

	fn ptt_priority_down(&self) -> bool {
		self.state
			.lock()
			.expect("native hotkey state poisoned")
			.ptt_priority_down
	}

	fn ptm_down(&self) -> bool {
		self.state
			.lock()
			.expect("native hotkey state poisoned")
			.ptm_down
	}
}

fn dispatch_native_event(event: GlobalHotKeyEvent) {
	let inputs = NATIVE_INPUTS
		.lock()
		.expect("native hotkey targets poisoned")
		.iter()
		.filter_map(Weak::upgrade)
		.collect::<Vec<_>>();
	for input in inputs {
		input.handle(event);
	}
}

pub struct Hotkeys {
	manager: Option<GlobalHotKeyManager>,
	registered: [Option<HotKey>; 5],
	bindings: Option<[KeyChord; 5]>,
	native: Arc<NativeInput>,
	status: &'static str,
	#[cfg(target_os = "windows")]
	mouse: Option<mouse::Poller>,
	#[cfg(target_os = "windows")]
	voice_active: bool,
	#[cfg(target_os = "linux")]
	portal: Option<tokio::task::JoinHandle<()>>,
	#[cfg(target_os = "linux")]
	portal_pending: Arc<AtomicU8>,
	#[cfg(target_os = "linux")]
	portal_registered: Arc<AtomicU8>,
	#[cfg(target_os = "linux")]
	portal_ptt_down: Arc<AtomicBool>,
	#[cfg(target_os = "linux")]
	portal_ptt_priority_down: Arc<AtomicBool>,
	#[cfg(target_os = "linux")]
	portal_ptm_down: Arc<AtomicBool>,
	#[cfg(target_os = "linux")]
	portal_status: Arc<AtomicU8>,
	#[cfg(target_os = "linux")]
	wake: Arc<dyn Fn() + Send + Sync>,
}

impl Hotkeys {
	pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
		let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
		let native = Arc::new(NativeInput {
			state: Mutex::new(NativeState::default()),
			wake: wake.clone(),
		});
		NATIVE_INPUTS
			.lock()
			.expect("native hotkey targets poisoned")
			.push(Arc::downgrade(&native));
		GlobalHotKeyEvent::set_event_handler(Some(dispatch_native_event));
		let manager = if cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some()
		{
			None
		} else {
			GlobalHotKeyManager::new().ok()
		};
		let status = if manager.is_some() {
			READY
		} else {
			UNAVAILABLE
		};
		Self {
			manager,
			registered: [None; 5],
			bindings: None,
			native,
			status,
			#[cfg(target_os = "windows")]
			mouse: None,
			#[cfg(target_os = "windows")]
			voice_active: false,
			#[cfg(target_os = "linux")]
			portal: None,
			#[cfg(target_os = "linux")]
			portal_pending: Arc::new(AtomicU8::new(0)),
			#[cfg(target_os = "linux")]
			portal_registered: Arc::new(AtomicU8::new(0)),
			#[cfg(target_os = "linux")]
			portal_ptt_down: Arc::new(AtomicBool::new(false)),
			#[cfg(target_os = "linux")]
			portal_ptt_priority_down: Arc::new(AtomicBool::new(false)),
			#[cfg(target_os = "linux")]
			portal_ptm_down: Arc::new(AtomicBool::new(false)),
			#[cfg(target_os = "linux")]
			portal_status: Arc::new(AtomicU8::new(0)),
			#[cfg(target_os = "linux")]
			wake,
		}
	}

	pub fn sync(&mut self, keybinds: &Keybinds, _runtime: &tokio::runtime::Runtime) {
		let next = keybinds.global_enabled.then(|| {
			[
				keybinds.chord(KeybindAction::PushToTalk).clone(),
				keybinds.chord(KeybindAction::ToggleMute).clone(),
				keybinds.chord(KeybindAction::ToggleDeafen).clone(),
				keybinds.chord(KeybindAction::PushToMute).clone(),
				keybinds.chord(KeybindAction::PushToTalkPriority).clone(),
			]
		});
		if self.bindings == next {
			return;
		}
		self.bindings = next.clone();
		self.unregister_all();

		#[cfg(target_os = "linux")]
		{
			if let Some(task) = self.portal.take() {
				task.abort();
			}
			// A cancelled portal task must not publish late input into the new configuration.
			self.portal_pending = Arc::new(AtomicU8::new(0));
			self.portal_registered = Arc::new(AtomicU8::new(0));
			self.portal_ptt_down = Arc::new(AtomicBool::new(false));
			self.portal_ptt_priority_down = Arc::new(AtomicBool::new(false));
			self.portal_ptm_down = Arc::new(AtomicBool::new(false));
			self.portal_status = Arc::new(AtomicU8::new(1));
		}
		let Some(next) = next else {
			return;
		};

		#[cfg(target_os = "linux")]
		if std::env::var_os("WAYLAND_DISPLAY").is_some() {
			let pending = self.portal_pending.clone();
			let registered = self.portal_registered.clone();
			let ptt_down = self.portal_ptt_down.clone();
			let ptt_priority_down = self.portal_ptt_priority_down.clone();
			let ptm_down = self.portal_ptm_down.clone();
			let status = self.portal_status.clone();
			let wake = self.wake.clone();
			self.portal = Some(_runtime.spawn(async move {
				let no_shortcuts = matches!(
					portal(
						next,
						pending,
						registered.clone(),
						ptt_down.clone(),
						ptt_priority_down.clone(),
						ptm_down.clone(),
						status.clone(),
						wake.clone(),
					)
					.await,
					Ok(true)
				);
				registered.store(0, Ordering::Relaxed);
				ptt_down.store(false, Ordering::Relaxed);
				ptt_priority_down.store(false, Ordering::Relaxed);
				ptm_down.store(false, Ordering::Relaxed);
				if !no_shortcuts {
					status.store(3, Ordering::Relaxed);
				}
				wake();
			}));
			return;
		}

		let Some(manager) = &self.manager else {
			return;
		};
		let mut failed = false;
		let mut modifier_required = false;
		for (index, chord) in next.iter().enumerate() {
			// An unassigned optional binding is simply absent.
			if chord.key.is_empty() {
				continue;
			}
			if !chord.is_valid() {
				failed = true;
				continue;
			}
			if is_mouse_button(&chord.key) {
				// Windows polls mouse bindings below; elsewhere they stay focused-only.
				failed |= cfg!(not(target_os = "windows"));
				continue;
			}
			if chord.modifiers == 0 && !is_standalone_global_key(&chord.key) {
				modifier_required |=
					!matches!(index, PUSH_TO_TALK | PUSH_TO_TALK_PRIORITY | PUSH_TO_MUTE);
				continue;
			}
			let Some(hotkey) = native_hotkey(chord) else {
				failed = true;
				continue;
			};
			self.native.set_registered(index, Some(hotkey.id()));
			match manager.register(hotkey) {
				Ok(()) => {
					self.registered[index] = Some(hotkey);
				}
				Err(_) => {
					self.native.set_registered(index, None);
					failed = true;
				}
			}
		}
		#[cfg(target_os = "windows")]
		{
			self.mouse = mouse::Poller::start(&next, self.native.clone(), self.voice_active);
		}
		if failed {
			self.status = INVALID;
		} else if modifier_required {
			self.status = MODIFIER_REQUIRED;
		} else {
			self.status = READY;
		}
	}

	/// Lets platform mouse-button polling park or slow down when not in a voice call.
	pub fn set_voice_active(&mut self, active: bool) {
		#[cfg(target_os = "windows")]
		{
			if self.voice_active != active {
				self.voice_active = active;
				if let Some(mouse) = &self.mouse {
					mouse.set_voice_active(active);
				}
			}
		}
		#[cfg(not(target_os = "windows"))]
		let _ = active;
	}

	fn unregister_all(&mut self) {
		// Stop the poller first so it cannot publish a stale press after the clear.
		#[cfg(target_os = "windows")]
		drop(self.mouse.take());
		self.native.clear();
		if let Some(manager) = &self.manager {
			for hotkey in &mut self.registered {
				if let Some(hotkey) = hotkey.take() {
					let _ = manager.unregister(hotkey);
				}
			}
		} else {
			self.registered = [None; 5];
		}
	}

	pub fn take_toggle_pending(&mut self) -> u8 {
		let pending = self.native.take_toggles();
		#[cfg(target_os = "linux")]
		return pending | self.portal_pending.swap(0, Ordering::Relaxed);
		#[cfg(not(target_os = "linux"))]
		pending
	}

	/// Bits for mute/deafen bindings currently owned by the native global registrar.
	pub fn global_toggle_mask(&self) -> u8 {
		#[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
		let mut mask = (self.registered[TOGGLE_MUTE].is_some() as u8)
			| ((self.registered[TOGGLE_DEAFEN].is_some() as u8) << 1);
		#[cfg(target_os = "windows")]
		if let Some(poller) = &self.mouse {
			mask |= poller.toggle_mask();
		}
		#[cfg(target_os = "linux")]
		return mask | ((self.portal_registered.load(Ordering::Relaxed) >> 1) & 3);
		#[cfg(not(target_os = "linux"))]
		mask
	}

	pub fn push_to_talk_down(&self) -> bool {
		let native = self.native.ptt_down();
		#[cfg(target_os = "linux")]
		return native || self.portal_ptt_down.load(Ordering::Relaxed);
		#[cfg(not(target_os = "linux"))]
		native
	}

	pub fn push_to_talk_priority_down(&self) -> bool {
		let native = self.native.ptt_priority_down();
		#[cfg(target_os = "linux")]
		return native || self.portal_ptt_priority_down.load(Ordering::Relaxed);
		#[cfg(not(target_os = "linux"))]
		native
	}

	pub fn push_to_mute_down(&self) -> bool {
		let native = self.native.ptm_down();
		#[cfg(target_os = "linux")]
		return native || self.portal_ptm_down.load(Ordering::Relaxed);
		#[cfg(not(target_os = "linux"))]
		native
	}

	pub fn status(&self) -> &'static str {
		if self.bindings.is_none() {
			return DISABLED;
		}
		#[cfg(target_os = "linux")]
		if std::env::var_os("WAYLAND_DISPLAY").is_some() {
			return match self.portal_status.load(Ordering::Relaxed) {
				1 => WAYLAND_PENDING,
				2 => READY,
				4 => MODIFIER_REQUIRED,
				_ => WAYLAND_UNAVAILABLE,
			};
		}
		self.status
	}
}

impl Drop for Hotkeys {
	fn drop(&mut self) {
		#[cfg(target_os = "linux")]
		if let Some(task) = self.portal.take() {
			task.abort();
		}
		self.unregister_all();
		let native = Arc::downgrade(&self.native);
		NATIVE_INPUTS
			.lock()
			.expect("native hotkey targets poisoned")
			.retain(|current| !current.ptr_eq(&native));
	}
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
async fn portal(
	bindings: [KeyChord; 5],
	pending: Arc<AtomicU8>,
	registered: Arc<AtomicU8>,
	ptt_down: Arc<AtomicBool>,
	ptt_priority_down: Arc<AtomicBool>,
	ptm_down: Arc<AtomicBool>,
	status: Arc<AtomicU8>,
	wake: Arc<dyn Fn() + Send + Sync>,
) -> Result<bool, ashpd::Error> {
	use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
	use futures_util::StreamExt;
	let shortcuts: Vec<_> = [
		("push-to-talk", "NuSerein push to talk"),
		("mute", "Toggle NuSerein microphone mute"),
		("deafen", "Toggle NuSerein deafen"),
		("push-to-mute", "NuSerein push to mute"),
		(
			"push-to-talk-priority",
			"NuSerein push to talk (priority speaker)",
		),
	]
	.into_iter()
	.zip(bindings.iter())
	.filter_map(|((id, description), chord)| {
		portal_trigger(chord)
			.map(|trigger| NewShortcut::new(id, description).preferred_trigger(trigger.as_str()))
	})
	.collect();
	let modifier_required = bindings[TOGGLE_MUTE..=TOGGLE_DEAFEN].iter().any(|chord| {
		chord.is_valid()
			&& chord.modifiers == 0
			&& !is_mouse_button(&chord.key)
			&& !is_standalone_global_key(&chord.key)
	});
	if shortcuts.is_empty() {
		status.store(if modifier_required { 4 } else { 3 }, Ordering::Relaxed);
		wake();
		return Ok(true);
	}
	let connection = ashpd::zbus::connection::Builder::session()?
		.max_queued(16)
		.build()
		.await?;
	let proxy = GlobalShortcuts::with_connection(connection).await?;
	let session = proxy.create_session(Default::default()).await?;
	let mut activated = proxy.receive_activated().await?;
	let mut deactivated = proxy.receive_deactivated().await?;
	let mut closed = session.receive_closed().await?;
	let response = proxy
		.bind_shortcuts(&session, &shortcuts, None, Default::default())
		.await?
		.response()?;
	let mask = response.shortcuts().iter().fold(0, |mask, shortcut| {
		mask | match shortcut.id() {
			"push-to-talk" => 1,
			"mute" => 2,
			"deafen" => 4,
			"push-to-mute" => 8,
			"push-to-talk-priority" => 16,
			_ => 0,
		}
	});
	registered.store(mask, Ordering::Relaxed);
	status.store(
		if modifier_required {
			4
		} else if mask == 0 {
			3
		} else {
			2
		},
		Ordering::Relaxed,
	);
	wake();
	loop {
		tokio::select! {
			_ = closed.next() => return Ok(false),
			event = activated.next() => {
				let Some(event) = event else { return Ok(false); };
				match event.shortcut_id() {
					"push-to-talk" => ptt_down.store(true, Ordering::Relaxed),
					"push-to-talk-priority" => ptt_priority_down.store(true, Ordering::Relaxed),
					"push-to-mute" => ptm_down.store(true, Ordering::Relaxed),
					"mute" => { pending.fetch_xor(1, Ordering::Relaxed); }
					"deafen" => { pending.fetch_xor(2, Ordering::Relaxed); }
					_ => continue,
				}
				wake();
			}
			event = deactivated.next() => {
				let Some(event) = event else { return Ok(false); };
				match event.shortcut_id() {
					"push-to-talk" => ptt_down.store(false, Ordering::Relaxed),
					"push-to-talk-priority" => ptt_priority_down.store(false, Ordering::Relaxed),
					"push-to-mute" => ptm_down.store(false, Ordering::Relaxed),
					_ => continue,
				}
				wake();
			}
		}
	}
}

#[cfg(target_os = "linux")]
fn portal_trigger(chord: &KeyChord) -> Option<String> {
	if !chord.is_valid() || (chord.modifiers == 0 && !is_standalone_global_key(&chord.key)) {
		return None;
	}
	let mut value = String::new();
	if chord.modifiers & (model::keybinds::PRIMARY | model::keybinds::CTRL) != 0 {
		value.push_str("CTRL+");
	}
	if chord.modifiers & model::keybinds::ALT != 0 {
		value.push_str("ALT+");
	}
	if chord.modifiers & model::keybinds::SHIFT != 0 {
		value.push_str("SHIFT+");
	}
	// The portal expects XKB keysyms, not global-hotkey's physical key codes.
	let key = match chord.key.as_str() {
		"ArrowDown" => "Down",
		"ArrowLeft" => "Left",
		"ArrowRight" => "Right",
		"ArrowUp" => "Up",
		"Backspace" => "BackSpace",
		"Enter" => "Return",
		"Space" => "space",
		"PageDown" => "Next",
		"PageUp" => "Prior",
		"Slash" => "slash",
		"Backtick" => "grave",
		"Minus" => "minus",
		"Equals" => "equal",
		"Comma" => "comma",
		"Period" => "period",
		name if name.len() == 1 && name.as_bytes()[0].is_ascii_uppercase() => {
			value.push(name.as_bytes()[0].to_ascii_lowercase() as char);
			return Some(value);
		}
		name if name.starts_with("Num") => name
			.strip_prefix("Num")
			.filter(|digit| digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit())?,
		name => {
			code_name(name)?;
			name
		}
	};
	value.push_str(key);
	Some(value)
}

fn is_standalone_global_key(name: &str) -> bool {
	matches!(
		name,
		"PageDown"
			| "PageUp"
			| "Insert"
			| "F1" | "F2"
			| "F3" | "F4"
			| "F5" | "F6"
			| "F7" | "F8"
			| "F9" | "F10"
			| "F11" | "F12"
			| "F13" | "F14"
			| "F15" | "F16"
			| "F17" | "F18"
			| "F19" | "F20"
			| "F21" | "F22"
			| "F23" | "F24"
	)
}

fn native_hotkey(chord: &KeyChord) -> Option<HotKey> {
	if !chord.is_valid() || (chord.modifiers == 0 && !is_standalone_global_key(&chord.key)) {
		return None;
	}
	let mut value = String::new();
	if chord.modifiers & model::keybinds::PRIMARY != 0 {
		value.push_str(if cfg!(target_os = "macos") {
			"super+"
		} else {
			"control+"
		});
	}
	if chord.modifiers & model::keybinds::CTRL != 0 {
		value.push_str("control+");
	}
	if chord.modifiers & model::keybinds::ALT != 0 {
		value.push_str("alt+");
	}
	if chord.modifiers & model::keybinds::SHIFT != 0 {
		value.push_str("shift+");
	}
	value.push_str(code_name(&chord.key)?);
	value.parse().ok()
}

fn code_name(name: &str) -> Option<&'static str> {
	match name {
		"ArrowDown" => Some("ArrowDown"),
		"ArrowLeft" => Some("ArrowLeft"),
		"ArrowRight" => Some("ArrowRight"),
		"ArrowUp" => Some("ArrowUp"),
		"Escape" => Some("Escape"),
		"Tab" => Some("Tab"),
		"Backspace" => Some("Backspace"),
		"Enter" => Some("Enter"),
		"Space" => Some("Space"),
		"Delete" => Some("Delete"),
		"Home" => Some("Home"),
		"End" => Some("End"),
		"PageDown" => Some("PageDown"),
		"PageUp" => Some("PageUp"),
		"Insert" => Some("Insert"),
		"Slash" => Some("Slash"),
		"Backtick" => Some("Backquote"),
		"Minus" => Some("Minus"),
		"Equals" => Some("Equal"),
		"Comma" => Some("Comma"),
		"Period" => Some("Period"),
		"Num0" => Some("Digit0"),
		"Num1" => Some("Digit1"),
		"Num2" => Some("Digit2"),
		"Num3" => Some("Digit3"),
		"Num4" => Some("Digit4"),
		"Num5" => Some("Digit5"),
		"Num6" => Some("Digit6"),
		"Num7" => Some("Digit7"),
		"Num8" => Some("Digit8"),
		"Num9" => Some("Digit9"),
		"A" => Some("KeyA"),
		"B" => Some("KeyB"),
		"C" => Some("KeyC"),
		"D" => Some("KeyD"),
		"E" => Some("KeyE"),
		"F" => Some("KeyF"),
		"G" => Some("KeyG"),
		"H" => Some("KeyH"),
		"I" => Some("KeyI"),
		"J" => Some("KeyJ"),
		"K" => Some("KeyK"),
		"L" => Some("KeyL"),
		"M" => Some("KeyM"),
		"N" => Some("KeyN"),
		"O" => Some("KeyO"),
		"P" => Some("KeyP"),
		"Q" => Some("KeyQ"),
		"R" => Some("KeyR"),
		"S" => Some("KeyS"),
		"T" => Some("KeyT"),
		"U" => Some("KeyU"),
		"V" => Some("KeyV"),
		"W" => Some("KeyW"),
		"X" => Some("KeyX"),
		"Y" => Some("KeyY"),
		"Z" => Some("KeyZ"),
		"F1" => Some("F1"),
		"F2" => Some("F2"),
		"F3" => Some("F3"),
		"F4" => Some("F4"),
		"F5" => Some("F5"),
		"F6" => Some("F6"),
		"F7" => Some("F7"),
		"F8" => Some("F8"),
		"F9" => Some("F9"),
		"F10" => Some("F10"),
		"F11" => Some("F11"),
		"F12" => Some("F12"),
		"F13" => Some("F13"),
		"F14" => Some("F14"),
		"F15" => Some("F15"),
		"F16" => Some("F16"),
		"F17" => Some("F17"),
		"F18" => Some("F18"),
		"F19" => Some("F19"),
		"F20" => Some("F20"),
		"F21" => Some("F21"),
		"F22" => Some("F22"),
		"F23" => Some("F23"),
		"F24" => Some("F24"),
		_ => None,
	}
}

/// Evaluates whether a mouse-button binding matches the currently held modifiers.
/// Unmodified hold-to-talk/mute actions (`PushToTalk`, `PushToTalkPriority`, `PushToMute`)
/// stay active even while extra `Ctrl` is held (e.g. crouching in a game), unless another
/// watched binding on the same mouse button explicitly requires `Ctrl`.
#[cfg(any(target_os = "windows", test))]
fn mouse_modifiers_match(
	action: usize,
	modifiers: u8,
	ctrl_down: bool,
	shift_down: bool,
	alt_down: bool,
	same_button_has_ctrl_binding: bool,
) -> bool {
	use model::keybinds::{ALT, CTRL, PRIMARY, SHIFT};
	let requires_ctrl = modifiers & (PRIMARY | CTRL) != 0;
	let allow_extra_ctrl = modifiers == 0
		&& !same_button_has_ctrl_binding
		&& matches!(action, PUSH_TO_TALK | PUSH_TO_TALK_PRIORITY | PUSH_TO_MUTE);
	let ctrl_ok = if requires_ctrl {
		ctrl_down
	} else {
		allow_extra_ctrl || !ctrl_down
	};
	ctrl_ok && (modifiers & SHIFT == 0 || shift_down) && (modifiers & ALT == 0 || alt_down)
}

/// Windows has no global mouse-button hotkeys, so the physical button state is polled instead.
#[cfg(target_os = "windows")]
mod mouse {
	use super::{KeyChord, NativeInput, TOGGLE_DEAFEN, TOGGLE_MUTE, mouse_modifiers_match};
	use model::keybinds::{CTRL, PRIMARY};
	use std::sync::{
		Arc, Condvar, Mutex,
		atomic::{AtomicBool, Ordering},
	};
	use std::time::Duration;
	use windows::Win32::UI::Input::KeyboardAndMouse::{
		GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_MBUTTON, VK_MENU, VK_SHIFT, VK_XBUTTON1,
		VK_XBUTTON2,
	};

	/// Active-call poll period: well under an ordinary click.
	const ACTIVE_PERIOD: Duration = Duration::from_millis(10);
	/// Idle-call poll period when toggle mute/deafen uses a mouse button; cuts wakeups 5x.
	const IDLE_TOGGLE_PERIOD: Duration = Duration::from_millis(50);

	/// Runs only while a global voice action is bound to a mouse button.
	pub(super) struct Poller {
		stop: Arc<AtomicBool>,
		voice_active: Arc<(Mutex<bool>, Condvar)>,
		thread: Option<std::thread::JoinHandle<()>>,
		toggles: u8,
	}

	impl Poller {
		pub(super) fn start(
			bindings: &[KeyChord; 5],
			native: Arc<NativeInput>,
			active: bool,
		) -> Option<Self> {
			let raw: Vec<_> = bindings
				.iter()
				.enumerate()
				.filter_map(|(index, chord)| Some((index, button(&chord.key)?, chord.modifiers)))
				.collect();
			if raw.is_empty() {
				return None;
			}
			let watched: Vec<_> = raw
				.iter()
				.map(|&(index, btn, modifiers)| {
					let same_button_has_ctrl =
						raw.iter().any(|&(other_idx, other_btn, other_mods)| {
							other_idx != index
								&& other_btn == btn && other_mods & (PRIMARY | CTRL) != 0
						});
					(index, btn, modifiers, same_button_has_ctrl)
				})
				.collect();
			let toggles = watched.iter().fold(0, |mask, (index, ..)| {
				mask | match *index {
					TOGGLE_MUTE => 1,
					TOGGLE_DEAFEN => 2,
					_ => 0,
				}
			});
			let stop = Arc::new(AtomicBool::new(false));
			let stopped = stop.clone();
			let voice_active = Arc::new((Mutex::new(active), Condvar::new()));
			let gate = voice_active.clone();
			let thread = std::thread::Builder::new()
				.name("serein-mouse-keybinds".into())
				.spawn(move || {
					let mut held = vec![false; watched.len()];
					while !stopped.load(Ordering::Relaxed) {
						let in_call = {
							let mut guard = gate.0.lock().unwrap_or_else(|e| e.into_inner());
							if toggles == 0 {
								while !*guard && !stopped.load(Ordering::Relaxed) {
									guard = gate.1.wait(guard).unwrap_or_else(|e| e.into_inner());
								}
							}
							*guard
						};
						if stopped.load(Ordering::Relaxed) {
							break;
						}
						for ((index, button, modifiers, same_button_has_ctrl), held) in
							watched.iter().zip(&mut held)
						{
							let down = key_down(*button)
								&& mouse_modifiers_match(
									*index,
									*modifiers,
									key_down(VK_CONTROL),
									key_down(VK_SHIFT),
									key_down(VK_MENU),
									*same_button_has_ctrl,
								);
							if down != *held {
								*held = down;
								native.apply(*index, down);
							}
						}
						let period = if in_call {
							ACTIVE_PERIOD
						} else {
							IDLE_TOGGLE_PERIOD
						};
						let guard = gate.0.lock().unwrap_or_else(|e| e.into_inner());
						let _ = gate.1.wait_timeout(guard, period);
					}
				})
				.ok()?;
			Some(Self {
				stop,
				voice_active,
				thread: Some(thread),
				toggles,
			})
		}

		pub(super) fn set_voice_active(&self, active: bool) {
			let mut guard = self
				.voice_active
				.0
				.lock()
				.unwrap_or_else(|e| e.into_inner());
			if *guard != active {
				*guard = active;
				self.voice_active.1.notify_all();
			}
		}

		/// Mute/deafen bits this poller owns, so focused input does not toggle them twice.
		pub(super) fn toggle_mask(&self) -> u8 {
			self.toggles
		}
	}

	impl Drop for Poller {
		fn drop(&mut self) {
			self.stop.store(true, Ordering::Relaxed);
			{
				let _guard = self
					.voice_active
					.0
					.lock()
					.unwrap_or_else(|e| e.into_inner());
				self.voice_active.1.notify_all();
			}
			if let Some(thread) = self.thread.take() {
				let _ = thread.join();
			}
		}
	}

	fn button(name: &str) -> Option<VIRTUAL_KEY> {
		match name {
			"MouseMiddle" => Some(VK_MBUTTON),
			"MouseExtra1" => Some(VK_XBUTTON1),
			"MouseExtra2" => Some(VK_XBUTTON2),
			_ => None,
		}
	}

	#[allow(unsafe_code)]
	fn key_down(key: VIRTUAL_KEY) -> bool {
		// SAFETY: GetAsyncKeyState only reads global input state for a virtual-key code.
		unsafe { GetAsyncKeyState(i32::from(key.0)) < 0 }
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::sync::atomic::{AtomicBool, Ordering};

	#[cfg(target_os = "linux")]
	#[test]
	fn portal_triggers_use_xkb_keysyms() {
		use model::keybinds::{ALT, CTRL, PRIMARY, SHIFT};
		for (key, keysym) in [
			("M", "m"),
			("D", "d"),
			("Num1", "1"),
			("ArrowDown", "Down"),
			("Backspace", "BackSpace"),
			("Enter", "Return"),
			("Space", "space"),
			("PageDown", "Next"),
			("PageUp", "Prior"),
			("Slash", "slash"),
			("Backtick", "grave"),
			("Minus", "minus"),
			("Equals", "equal"),
			("Comma", "comma"),
			("Period", "period"),
			("F12", "F12"),
			("Tab", "Tab"),
		] {
			assert_eq!(
				portal_trigger(&KeyChord::new(key, PRIMARY | SHIFT)),
				Some(format!("CTRL+SHIFT+{keysym}"))
			);
		}
		assert_eq!(
			portal_trigger(&KeyChord::new("D", CTRL | ALT)),
			Some("CTRL+ALT+d".into())
		);
		assert_eq!(
			portal_trigger(&KeyChord::new("PageDown", 0)),
			Some("Next".into())
		);
		for chord in [
			KeyChord::default(),
			KeyChord::new("MouseExtra1", ALT),
			KeyChord::new("Num10", ALT),
			KeyChord::new("unknown", ALT),
		] {
			assert_eq!(portal_trigger(&chord), None);
		}
	}

	#[test]
	fn modifier_bindings_have_native_codes_and_plain_keys_stay_focused() {
		assert!(
			native_hotkey(&KeyChord::new(
				"M",
				model::keybinds::PRIMARY | model::keybinds::SHIFT
			))
			.is_some()
		);
		assert!(native_hotkey(&KeyChord::default()).is_none());
		assert!(native_hotkey(&KeyChord::new("unknown", model::keybinds::PRIMARY)).is_none());
		// Plain letter key stays focused-only so typing is not swallowed
		assert!(native_hotkey(&KeyChord::new("M", 0)).is_none());
		// Standalone navigation and function keys can be registered globally
		assert!(native_hotkey(&KeyChord::new("PageDown", 0)).is_some());
		assert!(native_hotkey(&KeyChord::new("PageUp", 0)).is_some());
		assert!(native_hotkey(&KeyChord::new("Insert", 0)).is_some());
		assert!(native_hotkey(&KeyChord::new("F12", 0)).is_some());
		assert!(native_hotkey(&KeyChord::new("F13", 0)).is_some());
		assert!(native_hotkey(&KeyChord::new("F24", 0)).is_some());
		// Mouse buttons have no native hotkey code.
		assert!(native_hotkey(&KeyChord::new("MouseExtra1", 0)).is_none());
	}

	#[test]
	fn push_to_mute_follows_press_and_release() {
		let input = NativeInput {
			state: Mutex::new(NativeState::default()),
			wake: Arc::new(|| {}),
		};
		input.set_registered(PUSH_TO_MUTE, Some(7));
		input.handle(GlobalHotKeyEvent {
			id: 7,
			state: HotKeyState::Pressed,
		});
		assert!(input.ptm_down());
		assert!(!input.ptt_down());
		input.handle(GlobalHotKeyEvent {
			id: 7,
			state: HotKeyState::Released,
		});
		assert!(!input.ptm_down());
		assert_eq!(input.take_toggles(), 0);
	}

	#[test]
	fn native_events_wake_and_fold_without_a_queue() {
		let woke = Arc::new(AtomicBool::new(false));
		let wake_flag = woke.clone();
		let input = NativeInput {
			state: Mutex::new(NativeState::default()),
			wake: Arc::new(move || {
				wake_flag.store(true, Ordering::Relaxed);
			}),
		};
		input.set_registered(TOGGLE_MUTE, Some(42));
		input.handle(GlobalHotKeyEvent {
			id: 42,
			state: HotKeyState::Pressed,
		});
		assert_eq!(input.take_toggles(), 1);
		assert!(woke.load(Ordering::Relaxed));
	}

	#[test]
	fn native_events_reach_each_live_matching_input() {
		let first = Arc::new(NativeInput {
			state: Mutex::new(NativeState::default()),
			wake: Arc::new(|| {}),
		});
		let second = Arc::new(NativeInput {
			state: Mutex::new(NativeState::default()),
			wake: Arc::new(|| {}),
		});
		first.set_registered(TOGGLE_MUTE, Some(42));
		second.set_registered(TOGGLE_DEAFEN, Some(84));
		{
			let mut inputs = NATIVE_INPUTS
				.lock()
				.expect("native hotkey targets poisoned");
			inputs.clear();
			inputs.extend([Arc::downgrade(&first), Arc::downgrade(&second)]);
		}

		dispatch_native_event(GlobalHotKeyEvent {
			id: 42,
			state: HotKeyState::Pressed,
		});
		dispatch_native_event(GlobalHotKeyEvent {
			id: 84,
			state: HotKeyState::Pressed,
		});

		assert_eq!(first.take_toggles(), 1);
		assert_eq!(second.take_toggles(), 2);
		NATIVE_INPUTS
			.lock()
			.expect("native hotkey targets poisoned")
			.clear();
	}

	#[test]
	fn mouse_ptt_and_ptm_allow_extra_ctrl_without_breaking_modified_bindings() {
		use model::keybinds::{ALT, CTRL, SHIFT};
		// Unmodified PTT / Priority PTT / PTM still fire when extra Ctrl is held (e.g. crouch in games).
		for action in [PUSH_TO_TALK, PUSH_TO_TALK_PRIORITY, PUSH_TO_MUTE] {
			assert!(mouse_modifiers_match(action, 0, false, false, false, false));
			assert!(mouse_modifiers_match(action, 0, true, false, false, false));
			assert!(mouse_modifiers_match(action, 0, true, true, true, false));
			// If another binding on the same mouse button explicitly requires Ctrl, stay distinct.
			assert!(!mouse_modifiers_match(action, 0, true, false, false, true));
			assert!(mouse_modifiers_match(action, 0, false, false, false, true));
		}
		// Toggle bindings keep strict Ctrl matching so Ctrl+button stays distinct.
		assert!(mouse_modifiers_match(
			TOGGLE_MUTE,
			0,
			false,
			false,
			false,
			false
		));
		assert!(!mouse_modifiers_match(
			TOGGLE_MUTE,
			0,
			true,
			false,
			false,
			false
		));
		// Modified mouse bindings still require their exact modifiers.
		assert!(mouse_modifiers_match(
			PUSH_TO_TALK,
			CTRL,
			true,
			false,
			false,
			false
		));
		assert!(!mouse_modifiers_match(
			PUSH_TO_TALK,
			CTRL,
			false,
			false,
			false,
			false
		));
		assert!(mouse_modifiers_match(
			PUSH_TO_TALK,
			SHIFT | ALT,
			false,
			true,
			true,
			false
		));
		assert!(!mouse_modifiers_match(
			PUSH_TO_TALK,
			SHIFT | ALT,
			true,
			true,
			true,
			false
		));
	}
}
