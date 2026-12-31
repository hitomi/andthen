use super::*;
use gpui_component::slider::{SliderEvent, SliderState};

pub(super) fn page(width: Pixels, window: &mut Window, cx: &mut App) -> SettingsPage {
    let prefs = cx.global::<Preferences>();
    let (pin, zoom_steps, opacity_steps) = (prefs.pin, prefs.zoom_step, prefs.opacity_step);
    let mut number = |field, value, min, max, unit, set: fn(&mut Preferences, i32)| {
        form::number(
            field,
            value,
            (min, max, 1),
            unit,
            move |n, cx| Preferences::update(cx, |prefs| set(prefs, n)),
            window,
            cx,
        )
    };
    let zoom = number(
        ("pin-zoom", "settings.initial_zoom"),
        pin.zoom,
        10,
        400,
        "%",
        |p, v| p.pin.zoom = v,
    );
    let opacity = number(
        ("pin-opacity-value", "pin.opacity"),
        pin.opacity,
        10,
        100,
        "%",
        |p, v| p.pin.opacity = v,
    );
    let limit = number(
        ("pin-limit", "settings.limit"),
        pin.max_initial_size,
        160,
        4096,
        "pt",
        |p, v| p.pin.max_initial_size = v,
    );
    let folded = number(
        ("pin-folded-size", "settings.folded_size"),
        pin.folded_size,
        32,
        160,
        "pt",
        |p, v| p.pin.folded_size = v,
    );
    let zoom_step = number(
        ("pin-zoom-step", "settings.zoom_step"),
        zoom_steps.normal,
        1,
        100,
        "%",
        |p, v| p.zoom_step.normal = v,
    );
    let zoom_fine = number(
        ("pin-zoom-fine", "settings.zoom_fine"),
        zoom_steps.fine,
        1,
        100,
        "%",
        |p, v| p.zoom_step.fine = v,
    );
    let opacity_step = number(
        ("pin-opacity-step", "settings.opacity_step"),
        opacity_steps.normal,
        1,
        100,
        "%",
        |p, v| p.opacity_step.normal = v,
    );
    let opacity_fine = number(
        ("pin-opacity-fine", "settings.opacity_fine"),
        opacity_steps.fine,
        1,
        100,
        "%",
        |p, v| p.opacity_step.fine = v,
    );
    let slider = window.use_keyed_state(
        "pin-opacity",
        cx,
        |window, cx: &mut Context<SliderState>| {
            cx.subscribe_in(
                &cx.entity(),
                window,
                |_, _, event, window, cx| match event {
                    SliderEvent::Change(value) => {
                        cx.global_mut::<Preferences>().pin.opacity = value.end() as i32;
                        window.refresh();
                    }
                    SliderEvent::Release(value) => {
                        Preferences::update(cx, |p| p.pin.opacity = value.end() as i32)
                    }
                },
            )
            .detach();
            SliderState::new()
                .min(10.)
                .max(100.)
                .step(1.)
                .default_value(pin.opacity as f32)
        },
    );
    if slider.read(cx).value().end() != pin.opacity as f32 {
        slider.update(cx, |s, cx| s.set_value(pin.opacity as f32, window, cx));
    }
    let controls = [
        toggle(
            "pin.rounded",
            None,
            pin.rounded,
            |v, _, cx| Preferences::update(cx, |p| p.pin.rounded = *v),
            cx,
        ),
        toggle(
            "pin.shadow",
            None,
            pin.shadow,
            |v, _, cx| Preferences::update(cx, |p| p.pin.shadow = *v),
            cx,
        ),
        form::slider(t!("pin.opacity").into_owned(), &slider, opacity, cx),
    ];
    let radius = match (pin.rounded, pin.folded) {
        (false, _) => px(0.),
        (true, true) => theme::FOLDED_PIN_RADIUS,
        (true, false) => theme::PIN_RADIUS,
    };
    let picture = if pin.folded {
        div().size(px(pin.folded_size as f32))
    } else {
        sample_frame()
    }
    .rounded(radius)
    .opacity(pin.opacity as f32 / 100.)
    .when(pin.shadow, |d| d.shadow_lg())
    .child(sample().rounded(radius));
    let appearance = preview(
        "pin-defaults",
        t!("settings.new_pin").into_owned(),
        picture,
        controls,
        width,
        cx,
    );
    let sizes = section(
        "pin-size",
        t!("settings.size").into_owned(),
        [
            toggle(
                "settings.folded",
                None,
                pin.folded,
                |v, _, cx| Preferences::update(cx, |p| p.pin.folded = *v),
                cx,
            ),
            toggle(
                "pin.toolbar",
                Some(t!("settings.pin_toolbar_hint").into_owned()),
                pin.toolbar,
                |v, _, cx| Preferences::update(cx, |p| p.pin.toolbar = *v),
                cx,
            ),
            toggle(
                "settings.original_image_size",
                Some(t!("settings.original_image_size_hint").into_owned()),
                pin.original_image_size,
                |v, _, cx| Preferences::update(cx, |p| p.pin.original_image_size = *v),
                cx,
            ),
            setting(t!("settings.initial_zoom").into_owned(), None, zoom, cx),
            setting(t!("settings.limit").into_owned(), None, limit, cx),
            setting(t!("settings.folded_size").into_owned(), None, folded, cx),
        ],
        cx,
    );
    let wheel = wheel_setting(
        "pin.opacity",
        pin.wheel_opacity,
        |p, v| p.pin.wheel_opacity = v,
        cx,
    );
    let steps = |normal, fine| {
        form::number_pair([("settings.normal", normal), ("settings.fine", fine)], cx)
    };
    let fine_key = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Shift"
    };
    SettingsPage::new([
        appearance,
        sizes,
        section(
            "pin-interaction",
            t!("settings.interaction").into_owned(),
            [
                wheel,
                setting(
                    t!("settings.zoom_step").into_owned(),
                    None,
                    steps(zoom_step, zoom_fine),
                    cx,
                ),
                setting(
                    t!("settings.opacity_step").into_owned(),
                    Some(t!("settings.steps_hint", key = fine_key).into_owned()),
                    steps(opacity_step, opacity_fine),
                    cx,
                ),
            ],
            cx,
        ),
    ])
}
