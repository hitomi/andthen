use super::*;

pub(super) const SHORTCUT: &str = "cycle-paste";

pub(super) struct Cycle {
    shortcut: Keystroke,
    // The foreground query and first results can outlive several key presses.
    pub(super) steps: usize,
}

pub(super) fn press(cx: &mut App) {
    if let Some(shortcut) = Hotkeys::active(SHORTCUT, cx).cloned() {
        open(Some(Cycle { shortcut, steps: 0 }), cx);
    }
}

impl Picker {
    pub(super) fn step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cycle) = &mut self.cycle {
            cycle.steps += 1;
            self.update_cycle(window.modifiers(), window, cx);
        }
    }

    pub(super) fn update_cycle(
        &mut self,
        held: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cycle) = &mut self.cycle else { return };
        if Hotkeys::active(SHORTCUT, cx) != Some(&cycle.shortcut) {
            window.remove_window();
            return;
        }

        let state = self.list.read(cx);
        let count = state.delegate().items.len();
        let released = !(cycle.shortcut.modifiers & held).modified();
        if count == 0 {
            if released && !matches!(state.delegate().page, Page::Loading) {
                window.remove_window();
            }
            return;
        }

        if cycle.steps != 0 {
            let row = state.selected_index().unwrap_or_default().row;
            let next = IndexPath::new((row + std::mem::take(&mut cycle.steps)) % count);
            self.list.update(cx, |state, cx| {
                state.set_selected_index(Some(next), window, cx);
                state.scroll_to_item(next, ScrollStrategy::Nearest, window, cx);
            });
        }
        // The hotkey's letter can be released between steps. Only releasing
        // the last required modifier commits, even if that happened on open.
        if released && window.is_window_active() && platform::clipboard::is_key(window) {
            self.cycle = None;
            self.confirm(CopyMode::Original, self.paste_on_release(), window, cx);
        }
    }
}
