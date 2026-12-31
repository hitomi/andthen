use crate::keymap::Keymap;
use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{HotKey, Modifiers},
};
use gpui::{App, AsKeystroke, BorrowAppContext, Global, KeyBinding, Keystroke};
use std::rc::Rc;

gpui::actions!(andthen, [Quit]);

struct Binding {
    id: &'static str,
    callback: Rc<dyn Fn(&mut App)>,
    active: Option<HotKey>,
}

pub struct Hotkeys {
    manager: Option<GlobalHotKeyManager>,
    reserved: [HotKey; 2],
    bindings: Vec<Binding>,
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
        let binding = KeyBinding::load(Keymap::quit(), Box::new(Quit), None, false, None, cx)
            .expect("Invalid quit shortcut");
        let quit =
            native_key(binding.keystrokes()[0].as_keystroke()).expect("Invalid quit shortcut");
        let close = Keystroke::parse_with_os(Keymap::close(), cx.platform_info().os)
            .ok()
            .and_then(|stroke| native_key(&stroke))
            .expect("Invalid close shortcut");
        cx.bind_keys([binding]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.set_global(Self {
            manager: None,
            reserved: [quit, close],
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

    pub fn register(cx: &mut App, name: &'static str, callback: impl Fn(&mut App) + 'static) {
        #[cfg(feature = "hot-reload")]
        let callback = crate::hot_reload::callback(callback);
        cx.global_mut::<Self>().bindings.push(Binding {
            id: name,
            callback: Rc::new(callback),
            active: None,
        });
        Self::sync(cx);
    }

    pub fn allowed(stroke: &Keystroke, global: bool, cx: &App) -> bool {
        match native_key(stroke) {
            Some(key) => !cx.global::<Self>().reserved.contains(&key),
            None => !global,
        }
    }

    pub fn failed(&self, id: &str) -> bool {
        self.bindings
            .iter()
            .any(|b| b.id == id && b.active.is_none())
    }

    /// A hold gesture must end on the same shortcut that started it.
    pub fn active<'a>(id: &str, cx: &'a App) -> Option<&'a Keystroke> {
        let key = Keymap::keys("global", id, cx).first()?.inner();
        let registered = cx
            .global::<Self>()
            .bindings
            .iter()
            .find(|b| b.id == id)?
            .active?;
        (native_key(key)? == registered).then_some(key)
    }

    #[cfg(windows)]
    pub fn intercepts_paste(&self) -> bool {
        self.intercepts_control(global_hotkey::hotkey::Code::KeyV)
    }

    #[cfg(windows)]
    pub fn intercepts_copy(&self) -> bool {
        self.intercepts_control(global_hotkey::hotkey::Code::KeyC)
    }

    #[cfg(windows)]
    fn intercepts_control(&self, code: global_hotkey::hotkey::Code) -> bool {
        let key = HotKey::new(Some(Modifiers::CONTROL), code);
        self.bindings.iter().any(|b| b.active == Some(key))
    }

    // Let the recorder receive even a combination the OS would normally intercept.
    pub fn pause(&mut self) {
        let Some(manager) = &self.manager else { return };
        for binding in &mut self.bindings {
            if let Some(key) = binding.active
                && manager.unregister(key).is_ok()
            {
                binding.active = None;
            }
        }
    }

    pub fn sync(cx: &mut App) {
        cx.update_global::<Self, _>(|hotkeys, cx| {
            let wanted = |b: &Binding| {
                Keymap::keys("global", b.id, cx)
                    .first()
                    .and_then(|k| native_key(k.inner()))
            };
            if hotkeys.manager.is_none() {
                hotkeys.manager = GlobalHotKeyManager::new().ok();
            }
            let Some(manager) = &hotkeys.manager else {
                return;
            };
            // Release all displaced registrations before reassigning a key.
            for binding in &mut hotkeys.bindings {
                if let Some(old) = binding.active
                    && wanted(binding) != Some(old)
                {
                    let _ = manager.unregister(old);
                    binding.active = None;
                }
            }
            for binding in &mut hotkeys.bindings {
                if binding.active.is_none()
                    && let Some(key) = wanted(binding)
                    && manager.register(key).is_ok()
                {
                    binding.active = Some(key);
                }
            }
        });
    }
}
