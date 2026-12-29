use crate::platform::floating;
use gpui::{prelude::*, *};
use gpui_component::Root;

#[derive(Default)]
pub(in crate::ui) struct FloatingWindow {
    frame: Option<Bounds<Pixels>>,
    placement: Option<Task<()>>,
}

impl FloatingWindow {
    pub(in crate::ui) async fn open<V: Render + 'static>(
        passive: bool,
        build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<WindowHandle<Root>> {
        let options = WindowOptions {
            show: false,
            focus: false,
            kind: WindowKind::PopUp,
            titlebar: None,
            window_background: WindowBackgroundAppearance::Transparent,
            inactive_frame_interval: None,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            app_owns_titlebar_drag: true,
            ..Default::default()
        };
        cx.open_window(options, move |window, cx| {
            floating::configure(window, passive);
            let view = cx.new(|cx| build(window, cx));
            cx.new(|cx| Root::new(view, window, cx).bg(transparent_black()))
        })
        .await
    }

    pub(in crate::ui) fn frame(&self) -> Option<Bounds<Pixels>> {
        self.frame
    }

    // Use native desktop units, including the target display's scale.
    pub(in crate::ui) fn place(
        &mut self,
        frame: Option<Bounds<Pixels>>,
        window: &Window,
        cx: &App,
    ) -> bool {
        if self.frame == frame {
            return false;
        }
        self.frame = frame;
        self.placement = floating::place(window, frame, cx);
        true
    }
}
