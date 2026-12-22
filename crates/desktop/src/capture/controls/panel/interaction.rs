//! Native GPUI loop with the production overlay queue, windows and renderer.
//! Only synthetic PNGs and a fresh private workspace are used. No hotkeys,
//! clipboard monitoring, screen capture or native media services are started.
use super::*;
use andthen_application::{
    local::{Library, Session},
    preferences::Profile,
    startup::Catalog,
};
use std::{
    fs,
    io::Cursor,
    time::{Duration, Instant},
};

pub fn exercise_editors() {
    let root = std::env::temp_dir().join(format!("AndThen-editor-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let settings = root.join("settings");
    fs::create_dir(&settings).unwrap();
    let profile = Profile::open(&settings);
    let catalog = Catalog {
        library: Library::open(&root.join("library")).unwrap(),
        settings,
        trial: true,
    };
    let mut session = Session::attach(catalog, profile).unwrap();
    assert!(session.bind_desktop(true, |_, _| true, |_| true));
    crate::run(true, move |cx| {
        overlay::install(cx);
        cx.spawn(async move |cx| {
            exercise(cx).await;
            drop(session);
            // The library worker closes its connection after receiving EOF.
            let deadline = Instant::now() + Duration::from_secs(5);
            while let Err(error) = fs::remove_dir_all(&root) {
                assert!(
                    Instant::now() < deadline,
                    "temporary workspace cleanup: {error}"
                );
                cx.background_executor()
                    .timer(Duration::from_millis(15))
                    .await;
            }
            println!("GPUI editor interaction passed");
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}

pub(crate) async fn until(cx: &gpui::AsyncApp, stage: &str, ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {stage}");
        cx.background_executor()
            .timer(Duration::from_millis(16))
            .await;
    }
}

// Route synthetic events through the rendered button, including an exit
// with no intervening move. Neither the actual pointer nor clipboard moves.
async fn exercise_tooltip(cx: &gpui::AsyncApp) {
    use gpui::{MouseExitEvent, MouseMoveEvent, PlatformInput, point, px};
    let scene = Lease::default();
    let id = strip(&scene);
    let area = crate::platform::pin_panel::screens()[0].area();
    assert!(refresh(id, &scene, None, area));
    let window = |token| {
        cx.update(|cx| {
            overlay::probe_window(token)?
                .update(cx, |_, w, _| {
                    (w.bounds(), w.viewport_size(), w.is_window_active())
                })
                .ok()
        })
    };
    until(cx, "floating toolbar", || {
        window(id).is_some_and(|(_, v, _)| v.height == px(44.))
    })
    .await;
    #[cfg(windows)]
    crate::capture::stage::exercise_strip_order(cx, &strip_window(id).unwrap(), area).await;
    let dispatch = |input| {
        cx.update(|cx| {
            overlay::probe_window(id)
                .unwrap()
                .update(cx, |_, w, cx| w.dispatch_event(input, cx))
                .unwrap()
        });
    };
    let tip = || SURFACES.with_borrow(|m| m[&id].tooltip.as_ref().map(|t| t.token));
    let enter = || {
        dispatch(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(22.), px(22.)),
            ..Default::default()
        }))
    };
    let exit = || {
        dispatch(PlatformInput::MouseExited(MouseExitEvent {
            position: point(px(22.), px(-1.)),
            ..Default::default()
        }))
    };
    until(cx, "toolbar button hover", || {
        enter();
        tip().is_some()
    })
    .await;
    exit();
    assert!(tip().is_none());
    enter();
    until(cx, "external tooltip", || {
        tip()
            .and_then(window)
            .is_some_and(|(_, v, _)| v.height == px(28.))
    })
    .await;
    let token = tip().unwrap();
    let (bubble, size, active) = window(token).unwrap();
    let (bar, _, _) = window(id).unwrap();
    assert!(!active && size.width > px(20.));
    assert!(bubble.top() >= bar.bottom() || bubble.bottom() <= bar.top());
    exit();
    until(cx, "tooltip dismissal", || {
        tip().is_none() && window(token).is_none()
    })
    .await;
    end(id);
}

async fn exercise(cx: &gpui::AsyncApp) {
    use gpui::{
        MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point, px,
    };

    #[cfg(target_os = "macos")]
    {
        crate::capture::stage::exercise_display_bounds(cx).await;
        crate::capture::stage::exercise_retake(cx).await;
        crate::pin::managed::probe::exercise(cx).await;
    }
    exercise_tooltip(cx).await;
    #[cfg(windows)]
    crate::platform::recording::exercise_outline(cx).await;
    crate::quick::active::exercise_tooltip(cx).await;
    let generation = DesktopWorkspace::generation().unwrap();
    let mut png = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(256, 128, image::Rgba([41, 127, 196, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let image: Arc<[u8]> = png.into_inner().into();
    crate::recognition::exercise_readout(cx, image.clone()).await;
    for owner in [generation.wrapping_add(1), generation, generation] {
        overlay::defer_markup(Action::Load(owner, Edit::default(), image.clone()));
    }
    // Read the mounted GPUI entities, not just the controller or pending
    // viewport. A window with no actual image or toolbar must fail this test.
    let frame = |id| {
        cx.update(|cx| {
            let entity = overlay::probe_view::<crate::capture::Capture>(id, cx)?;
            let view = entity.read(cx);
            view.name.as_ref()?;
            let size = view.base.as_ref()?.size(0);
            let editor = view.state.editor.as_ref()?;
            Some((
                editor.scale,
                editor.crop.is_some(),
                (size.width.0, size.height.0),
            ))
        })
    };
    until(cx, "two editor frames", || {
        let ids = SURFACES.with_borrow(|m| m.keys().copied().collect::<Vec<_>>());
        ids.len() == 2 && ids.iter().all(|&id| frame(id).is_some())
    })
    .await;
    let [left, right]: [u64; 2] =
        SURFACES.with_borrow(|m| m.keys().copied().collect::<Vec<_>>().try_into().unwrap());
    assert!(has_editors());
    let first = mounted(left, false).unwrap().scene.downgrade();
    let second = mounted(right, false).unwrap().scene.downgrade();
    let scale = |id| frame(id).unwrap().0;
    let original = scale(right);
    overlay::send(left, "zoom", "2", "");
    until(cx, "one window zoomed", || scale(left) == 2.).await;
    assert_eq!(scale(right), original);
    // Hash-map order need not match native window order. Bring the
    // receiving editor forward before sending pointer gestures.
    let editor = overlay::probe_window(right).unwrap();
    cx.update(|cx| editor.update(cx, |_, w, _| w.activate_window()).unwrap());
    until(cx, "foreground crop editor", || {
        cx.update(|cx| editor.update(cx, |_, w, _| w.is_window_active()).unwrap())
    })
    .await;
    overlay::send(right, "crop", "", "");
    let cropping = || frame(right).is_some_and(|(_, crop, _)| crop);
    until(cx, "crop handles", cropping).await;
    cx.update(|cx| {
        editor
            .update(cx, |_, w, cx| {
                w.refresh();
                w.draw(cx).clear(cx);
            })
            .unwrap()
    });
    let [x, y, width, height] = viewport::snapshot(right).unwrap().output;
    let at = |f: f32| point(px(x + width * f), px(y + height * f));
    // Drag out the center half of the image through the editor's GPUI canvas.
    cx.update(|cx| {
        overlay::probe_window(right)
            .unwrap()
            .update(cx, |_, w, cx| {
                for event in [
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position: at(0.25),
                        modifiers: Default::default(),
                        click_count: 1,
                        first_mouse: false,
                    }),
                    PlatformInput::MouseMove(MouseMoveEvent {
                        pressed_button: Some(MouseButton::Left),
                        position: at(0.5),
                        ..Default::default()
                    }),
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position: at(0.75),
                        modifiers: Default::default(),
                        click_count: 1,
                    }),
                ] {
                    w.dispatch_event(event, cx);
                }
            })
            .unwrap();
    });
    until(cx, "crop preview", || {
        viewport::snapshot(right).is_some_and(|s| s.size == "128 × 64")
    })
    .await;
    for (op, expected) in [
        ("applyCrop", (128, 64)),
        ("undo", (256, 128)),
        ("redo", (128, 64)),
    ] {
        overlay::send(right, op, "", "");
        until(cx, op, || {
            frame(right).is_some_and(|(_, crop, size)| !crop && size == expected)
        })
        .await;
    }
    assert_eq!(frame(left), Some((2., false, (256, 128))));
    overlay::send(right, "crop", "", "");
    until(cx, "recrop handles", cropping).await;
    overlay::send(right, "resetCrop", "", "");
    until(cx, "reset to full image", || {
        viewport::snapshot(right).is_some_and(|s| s.crop == Some(s.output))
    })
    .await;
    overlay::send(right, "cancelCrop", "", "");
    overlay::send(left, "close", "", "");
    overlay::send(left, "crop", "", "");
    until(cx, "retired editor and cancelled crop", || {
        first.upgrade().is_none()
            && viewport::snapshot(left).is_none()
            && frame(right).is_some_and(|(_, crop, size)| !crop && size == (128, 64))
            && frame(left).is_none()
    })
    .await;
    assert!(has_editors() && second.upgrade().is_some());
    let sources = cx.update(|cx| cx.windows());
    overlay::send(right, "process", "", "");
    assert!(second.upgrade().is_some() && frame(right).is_some());
    until(cx, "result first frame and editor release", || {
        if let Some(scene) = second.upgrade()
            && let Some(msg) = scene
                .read()
                .edit()
                .and_then(|edit| edit.delivery_message(true))
        {
            panic!("Transfer failed {msg}");
        }
        second.upgrade().is_none()
            && !has_editors()
            && SURFACES.with_borrow(HashMap::is_empty)
            && frame(right).is_none()
    })
    .await;
    // The source and its native panels retire asynchronously. The focus
    // event can follow the last source window by a display tick.
    let target = crate::operations::result_window().unwrap();
    assert!(!sources.contains(&target));
    until(cx, "active GPUI result window", || {
        cx.update(|cx| {
            target
                .update(cx, |_, window, _| {
                    window.is_visible() && window.is_window_active()
                })
                .unwrap()
        })
    })
    .await;
    cx.update(|cx| {
        target
            .update(cx, |_, window, cx| {
                assert!(window.is_visible() && window.is_window_active());
                window.dispatch_event(
                    PlatformInput::KeyDown(gpui::KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("escape").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    }),
                    cx,
                )
            })
            .unwrap();
    });
    until(cx, "interactive result closed by Escape", || {
        cx.update(|cx| !cx.windows().contains(&target))
    })
    .await;
    println!("Cropped editor transferred to an interactive result and closed on Escape");
}

// The synthetic desktop has an actual crop, the default toolbar and a
// temporary catalog. Exercise the chooser without submitting any content.
#[cfg(target_os = "macos")]
pub(in crate::capture) async fn exercise_templates(id: u64, cx: &gpui::AsyncApp) {
    use gpui::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, point, px};
    // Window size and the projected state can update before the old
    // frame's hitboxes have been replaced.
    async fn painted(cx: &gpui::AsyncApp, token: u64) {
        let seen = Rc::new(std::cell::Cell::new(false));
        let done = seen.clone();
        cx.update(|cx| {
            overlay::probe_window(token)
                .unwrap()
                .update(cx, |_, w, _| {
                    w.on_next_frame(move |w, _| {
                        w.on_next_frame(move |_, _| done.set(true));
                        w.refresh();
                    });
                    w.refresh();
                })
                .unwrap()
        });
        until(cx, "painted toolbar", || seen.get()).await;
    }
    let ready = |token| {
        cx.update(|cx| {
            let view = overlay::probe_view::<crate::capture::Capture>(token, cx)?;
            let size = overlay::probe_window(token)?
                .update(cx, |_, w, _| w.viewport_size())
                .ok()?;
            let state = &view.read(cx).state;
            (size.width == px(state.bar.extent("bar") as f32) && state.bar.selected
                || state.mode == "templates" && size.height > px(54.))
            .then_some((state.bar.clone(), state.template_options))
        })
    };
    let popup = |options| {
        let token = SURFACES.with_borrow(|m| m[&id].popup.as_ref().map(|p| p.id))?;
        let (_, current) = ready(token)?;
        (current == options).then_some(token)
    };
    let click = |token, x, y| {
        cx.update(|cx| {
            overlay::probe_window(token)
                .unwrap()
                .update(cx, |_, w, cx| {
                    let position = point(px(x), px(y));
                    w.dispatch_event(
                        PlatformInput::MouseDown(MouseDownEvent {
                            button: MouseButton::Left,
                            position,
                            modifiers: Default::default(),
                            click_count: 1,
                            first_mouse: false,
                        }),
                        cx,
                    );
                    w.dispatch_event(
                        PlatformInput::MouseUp(MouseUpEvent {
                            button: MouseButton::Left,
                            position,
                            modifiers: Default::default(),
                            click_count: 1,
                        }),
                        cx,
                    );
                })
                .unwrap();
        });
    };
    until(cx, "screenshot AI toolbar", || ready(id).is_some()).await;
    painted(cx, id).await;
    let (bar, _) = ready(id).unwrap();
    let width = bar.extent("bar") as f32;
    assert!(bar.templates.available());
    if !bar.compact && bar.templates.width() > 0 {
        // Translate precedes AI, More, Record, Editor, Pin, Export and Confirm.
        click(
            id,
            width - (8. + 7. * 32. + 2. * 6.) - bar.templates.width() as f32 / 2.,
            22.,
        );
    } else {
        overlay::send(id, "expand", "templates", "");
        until(cx, "templates on narrow display", || popup(None).is_some()).await;
        painted(cx, popup(None).unwrap()).await;
        click(popup(None).unwrap(), 82., 59.);
    }
    until(cx, "screenshot target languages", || {
        popup(Some(0)).is_some()
    })
    .await;
    let choices = popup(Some(0)).unwrap();
    painted(cx, choices).await;
    click(choices, 46., 27.);
    until(cx, "screenshot templates", || popup(None).is_some()).await;
    painted(cx, popup(None).unwrap()).await;
    assert!(root(choices).is_none());
    escape(id, false);
    until(cx, "dismissed templates", || popup(None).is_none()).await;
    assert!(mounted(id, false).is_some());
}
