use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{HotKey, Modifiers},
};
use gpui::{App, AsKeystroke, Global, KeyBinding, Keystroke, OperatingSystem};
use std::{fs, rc::Rc};

gpui::actions!(andthen, [Quit]);

pub struct Binding {
    pub label: &'static str,
    callback: Rc<dyn Fn(&mut App)>,
    pub stroke: Option<Keystroke>,
    path: std::path::PathBuf,
    active: Option<HotKey>,
}

impl Binding {
    pub fn failed(&self) -> bool {
        self.stroke.is_some() && self.active.is_none()
    }
}

pub struct Hotkeys {
    manager: Option<GlobalHotKeyManager>,
    quit: HotKey,
    pub bindings: Vec<Binding>,
}

impl Global for Hotkeys {}

fn native_key(stroke: &Keystroke) -> Option<HotKey> {
    let m = stroke.modifiers;
    if m.function || !(m.control || m.platform || m.alt) {
        return None;
    }
    let mut mods = Modifiers::empty();
    mods.set(Modifiers::CONTROL, m.control);
    mods.set(Modifiers::ALT, m.alt);
    mods.set(Modifiers::SHIFT, m.shift);
    mods.set(Modifiers::META, m.platform);
    let key = stroke.key.parse::<HotKey>().ok()?.key;
    Some(HotKey::new(Some(mods), key))
}

impl Hotkeys {
    pub fn install(cx: &mut App) {
        // Quit belongs to the app, even when a capture or text input has focus.
        let binding = KeyBinding::load(
            &crate::keymap::KEYMAP.app["quit"],
            Box::new(Quit),
            None,
            false,
            None,
            cx,
        )
        .expect("Invalid quit shortcut");
        let quit =
            native_key(binding.keystrokes()[0].as_keystroke()).expect("Invalid quit shortcut");
        cx.bind_keys([binding]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.set_global(Self {
            manager: None,
            quit,
            bindings: Vec::new(),
        });

        // Native callbacks must not borrow GPUI while it dispatches system events.
        let (sender, events) = async_channel::unbounded();
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state == HotKeyState::Pressed {
                let _ = sender.try_send(event.id);
            }
        }));
        cx.spawn(async move |cx| {
            while let Ok(id) = events.recv().await {
                cx.update(|cx| {
                    let callback = cx
                        .global::<Self>()
                        .bindings
                        .iter()
                        .find(|b| b.active.is_some_and(|key| key.id() == id))
                        .map(|binding| binding.callback.clone());
                    if let Some(run) = callback {
                        run(cx);
                    }
                });
            }
        })
        .detach();
    }

    pub fn register(
        cx: &mut App,
        name: &'static str,
        label: &'static str,
        callback: impl Fn(&mut App) + 'static,
    ) {
        #[cfg(feature = "hot-reload")]
        let callback = crate::hot_reload::callback(callback);
        let os = cx.platform_info().os;
        let path = dirs::config_dir()
            .expect("No config directory")
            .join("AndThen Next")
            .join(name);
        // A missing file uses the default. An empty file explicitly disables it.
        let saved = fs::read_to_string(&path).ok();
        let keys = cx.global_mut::<Self>();
        let stroke = saved
            .as_deref()
            .or_else(|| crate::keymap::KEYMAP.global.get(name).map(String::as_str))
            .and_then(|s| Keystroke::parse_with_os(s, os).ok())
            .filter(|stroke| native_key(stroke).is_some_and(|key| key != keys.quit));
        keys.bindings.push(Binding {
            label,
            callback: Rc::new(callback),
            stroke,
            path,
            active: None,
        });
        keys.retry();
    }

    pub fn retry(&mut self) {
        if !self.bindings.iter().any(Binding::failed) {
            return;
        }
        if self.manager.is_none() {
            self.manager = GlobalHotKeyManager::new().ok();
        }
        let Some(manager) = &self.manager else { return };
        for binding in self.bindings.iter_mut().filter(|b| b.failed()) {
            if let Some(key) = binding.stroke.as_ref().and_then(native_key)
                && manager.register(key).is_ok()
            {
                binding.active = Some(key);
            }
        }
    }

    pub fn change(&mut self, index: usize, stroke: Option<Keystroke>, os: OperatingSystem) -> bool {
        if let Some(stroke) = &stroke {
            let Some(key) = native_key(stroke) else {
                return false;
            };
            if key == self.quit
                || self
                    .bindings
                    .iter()
                    .enumerate()
                    .any(|(i, b)| i != index && b.stroke.as_ref().and_then(native_key) == Some(key))
            {
                return false;
            }
        }
        let binding = &mut self.bindings[index];
        if let (Some(manager), Some(old)) = (&self.manager, binding.active) {
            if manager.unregister(old).is_err() {
                return false;
            }
            binding.active = None;
        }
        let saved = stroke.as_ref().map(|s| s.unparse(os)).unwrap_or_default();
        if let Err(error) = fs::create_dir_all(binding.path.parent().unwrap())
            .and_then(|_| fs::write(&binding.path, saved))
        {
            eprintln!("Could not save shortcut: {error}");
            self.retry();
            return false;
        }
        binding.stroke = stroke;
        if binding.stroke.is_some() {
            self.retry();
        }
        true
    }
}
