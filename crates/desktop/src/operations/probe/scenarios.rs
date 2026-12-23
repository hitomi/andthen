use super::*;

pub(super) async fn args(cx: &AsyncApp, window: AnyWindowHandle, key: &str, value: &str) {
    click(cx, window, key).await;
    let field = wait(cx, "focused parameter", || {
        cx.update(|cx| {
            if Some(window.window_id()) == shell::library_window() {
                shell::with_library(cx, |lib, w, cx| {
                    lib.operation_panel(cx)?.focused_input(w, cx)
                })
                .flatten()
            } else {
                window
                    .update(cx, |_, w, cx| {
                        inspect(cx, window, |p| p.focused_input(w, cx))
                    })
                    .ok()
                    .flatten()
            }
        })
    })
    .await;
    cx.update(|cx| {
        window
            .update(cx, |_, w, cx| {
                field.update(cx, |input, cx| {
                    input.select_all(w, cx);
                    input.replace_text_in_range(None, value, w, cx);
                    assert_eq!(input.value(), value);
                });
            })
            .unwrap()
    });
    click(cx, window, "submit").await;
}

pub(super) async fn target(cx: &AsyncApp, count: usize) -> AnyWindowHandle {
    wait(cx, "mounted result window", || {
        cx.update(|cx| {
            let (handle, entity) = window::current()?;
            let p = entity.read(cx);
            let Page::Content(Materials {
                selected: Some(input),
                ..
            }) = &p.page
            else {
                return None;
            };
            (!p.busy() && input.items().len() == count).then_some(handle)
        })
    })
    .await
}

pub(super) struct Lineage {
    reversed: Vec<andthen_application::content::ContentRef>,
    merged: andthen_application::content::ContentRef,
    scripted: andthen_application::content::ContentRef,
}
impl Lineage {
    pub(super) fn reopen(self, path: &Path) {
        let library = Library::open(path).unwrap();
        library
            .store()
            .read(|db, _| {
                assert_eq!(db.inputs(self.merged)?, self.reversed);
                assert_eq!(db.inputs(self.scripted)?, [self.merged]);
                Ok(())
            })
            .unwrap();
    }
}
fn references(
    cx: &AsyncApp,
    window: AnyWindowHandle,
) -> Vec<andthen_application::content::ContentRef> {
    panel(cx, window, |p| {
        let Page::Content(m) = &p.page else {
            return None;
        };
        Some(m.view.rows().map(|(_, i)| i.reference()).collect())
    })
    .unwrap()
}

pub(super) async fn exercise(
    cx: &AsyncApp,
    root: &Path,
    library: AnyWindowHandle,
    board: &devices::Board,
    unknown: &str,
    script: Uuid,
) -> Lineage {
    let app = DesktopWorkspace::application().unwrap();
    let file = root.join("positions.txt");
    fs::write(&file, "甲一※甲一※乙二").unwrap();
    let position = cx.update(|cx| {
        library
            .update(cx, |_, w, _| {
                point(
                    w.viewport_size().width * 0.71,
                    w.viewport_size().height * 0.32,
                )
            })
            .unwrap()
    });
    let paths = ExternalPaths([file].into_iter().collect());
    for event in [
        FileDropEvent::Entered { position, paths },
        FileDropEvent::Pending { position },
        FileDropEvent::Submit { position },
    ] {
        cx.update(|cx| {
            library
                .update(cx, |_, w, cx| {
                    // File drops hit the most recently painted tree. Rebuild
                    // it after closing the dialog and between drag events.
                    w.refresh();
                    w.draw(cx).clear(cx);
                    w.dispatch_event(PlatformInput::FileDrop(event), cx);
                    w.refresh();
                })
                .unwrap()
        });
    }
    wait(cx, "imported text", || {
        panel(cx, library, |p| {
            assert_eq!(p.issue, None);
            let Page::Content(Materials {
                selected: Some(input),
                ..
            }) = &p.page
            else {
                return None;
            };
            assert_eq!(input.single().unwrap().text(), Some("甲一※甲一※乙二"));
            Some(())
        })
    })
    .await;
    args(cx, library, "native.splitBy", "※").await;
    outputs(cx, library, &["甲一", "甲一", "乙二"]).await;
    let script = andthen_application::operations::OperationId::Script(script).key();
    let mut reversed = references(cx, library);
    assert_ne!(reversed[0], reversed[1]);
    reversed.reverse();
    for index in (0..3).rev() {
        click(cx, library, &format!("share-{index}")).await;
        target(cx, 3 - index).await;
    }
    let ordered = target(cx, 3).await;
    assert_eq!(references(cx, ordered), reversed);
    args(cx, ordered, "native.joinWith", "＋").await;
    outputs(cx, ordered, &["乙二＋甲一＋甲一"]).await;
    let merged = references(cx, ordered)[0];
    click(cx, ordered, "result-0").await;
    args(cx, ordered, &script, "!").await;
    outputs(cx, ordered, &["乙二＋甲一＋甲一!"]).await;
    let lineage = Lineage {
        reversed,
        merged,
        scripted: references(cx, ordered)[0],
    };
    click(cx, ordered, "close").await;
    wait(cx, "closed ordered results", || {
        window::current().is_none().then_some(())
    })
    .await;

    click(cx, library, "share-2").await;
    let result = target(cx, 1).await;
    assert_ne!(result.window_id(), library.window_id());
    click(cx, library, "result-1").await;
    click(cx, library, "native.removeEmptyLines").await;
    outputs(cx, library, &["甲一"]).await;
    click(cx, library, "share-0").await;
    target(cx, 2).await;
    click(cx, result, "Repeat-1").await;
    target(cx, 3).await;
    args(cx, result, "native.joinWith", "＋").await;
    outputs(cx, result, &["乙二＋甲一＋甲一"]).await;
    click(cx, result, "result-0").await;
    args(cx, result, &script, "!").await;
    outputs(cx, result, &["乙二＋甲一＋甲一!"]).await;
    // A mounted parameter editor cannot be taken over. Reject the first
    // request without discarding the editor or closing the source toolbar.
    click(cx, result, "result-0").await;
    click(cx, result, &script).await;
    let before = references(cx, library);
    click(cx, library, "share-0").await;
    wait(cx, "rejected library handoff", || {
        panel(cx, result, |p| {
            (p.issue.as_deref() == Some("Submit or cancel the parameters in Results first.")
                && p.form.is_some())
            .then_some(())
        })
    })
    .await;
    assert_eq!(references(cx, library), before);
    click(cx, result, "back").await;
    click(cx, result, &script).await;
    let quick = board.copy(cx, devices::rich()).await;
    click(cx, quick, "process-quick").await;
    assert_ne!(quick.window_id(), result.window_id());
    let signature = rich_menu(cx, quick).await;
    assert!(panel(cx, quick, |p| Some(p.back.is_empty())).unwrap());
    #[cfg(unix)]
    {
        use std::sync::atomic::Ordering;
        let original = selection(cx, quick).unwrap();
        click(cx, quick, "native.whileSaving").await;
        wait(cx, "worker started in original quick window", || {
            (HELD.load(Ordering::Acquire) == 1).then_some(())
        })
        .await;
        let execution = panel(cx, quick, |p| Some(p.running.as_ref()?.subscription.id())).unwrap();
        let watch = app.tasks.subscribe(execution).unwrap();
        click(cx, quick, "cancel").await;
        HELD.store(2, Ordering::Release);
        wait(cx, "explicit quick cancellation", || {
            panel(cx, quick, |p| {
                (!p.busy() && p.issue.is_some()).then_some(())
            })
        })
        .await;
        let snapshot = watch.snapshot().unwrap();
        assert!(matches!(snapshot.state, State::Cancelled) && snapshot.ready.is_none());
        assert!(selection(cx, quick).unwrap().same_instance(&original));
    }
    click(cx, quick, "share").await;
    wait(cx, "rejected handoff", || {
        panel(cx, result, |p| {
            (p.issue.as_deref() == Some("Submit or cancel the parameters in Results first.")
                && p.form.is_some())
            .then_some(())
        })
    })
    .await;
    click(cx, result, "back").await;
    let original = references(cx, result)[0];
    // Closing the receiver before its first presentation must keep the source.
    click(cx, quick, "share").await;
    assert_eq!(
        panel(cx, result, |p| Some(p.receiving.is_some())),
        Some(true)
    );
    cx.update(|cx| result.update(cx, |_, w, _| w.remove_window()).unwrap());
    wait(cx, "interrupted transfer", || {
        window::current().is_none().then_some(())
    })
    .await;
    assert_eq!(rich_menu(cx, quick).await, signature);
    click(cx, library, "share-0").await;
    let result = target(cx, 1).await;
    let keep = references(cx, result)[0];
    assert_ne!(keep, original);
    args(cx, quick, "native.splitBy", "※").await;
    outputs(cx, quick, &["alpha", "beta"]).await;
    click(cx, quick, "result-1").await;
    click(cx, quick, unknown).await;
    outputs(cx, quick, &["beta!"]).await;
    // This is a real, user-selected operation. Its result has a previous
    // page and must shrink the original toolbar window to the card.
    let _ = button_position(cx, quick, "back").await;
    let size = wait(cx, "compact quick result", || {
        cx.update(|cx| {
            quick
                .update(cx, |_, w, _| {
                    let size = w.viewport_size();
                    (size.width > px(470.)
                        && size.width < px(520.)
                        && size.height > px(120.)
                        && size.height < px(320.))
                    .then_some(size)
                })
                .unwrap()
        })
    })
    .await;
    eprintln!("GPUI compact result {size:?}");
    click(cx, quick, "result-0").await;
    click(cx, quick, "builtin.saveNote").await;
    outputs(cx, quick, &["beta!"]).await;
    click(cx, quick, "result-0").await;
    let note = selection(cx, quick).unwrap();
    let old = note.single().unwrap().reference();
    assert_eq!(old.version(), Some(1));
    click(cx, quick, "native.removeEmptyLines").await;
    outputs(cx, quick, &["beta!"]).await;
    let next = references(cx, quick)[0];
    clicks(cx, quick, "share-0", 2).await;
    assert_eq!(target(cx, 2).await, result);
    assert_eq!(references(cx, result), [keep, next]);
    wait(cx, "closed only after handoff", || {
        cx.update(|cx| quick.update(cx, |_, _, _| ()).is_err().then_some(()))
    })
    .await;
    invalidate_position(cx, library, result).await;
    click(cx, result, "close").await;
    click(cx, library, "close").await;
    compare_history(cx, library, board, &signature, root).await;

    // An internal document excludes the black strip. The same pixels copied
    // through the OS are a new flat image with no link to its editing state.
    let reader = app.tasks.reader().unwrap();
    let (original, copy) = cx
        .background_executor()
        .spawn(async move {
            use andthen_application::{
                content::{Origin, access::Intent},
                input::monitor::NativeSnapshot,
            };
            let (data, masks) = devices::picture();
            let original = reader
                .begin(Origin::Import, Intent::Preview)
                .unwrap()
                .image(data.as_slice().into(), Some(masks))
                .unwrap();
            let copy = NativeSnapshot::image(data.into(), |bytes| {
                Some(("2048 × 1024".into(), bytes.to_vec()))
            });
            (original, copy)
        })
        .await;
    let internal = color::show(cx, original).await;
    click(cx, internal, "builtin.recognizeText").await;
    outputs(cx, internal, &["visible"]).await;
    click(cx, internal, "result-0").await;
    args(cx, internal, &script, "?").await;
    outputs(cx, internal, &["visible?"]).await;
    color::close_result(cx, internal).await;

    // Populate the real gallery before copying the picture so the first
    // visible row can actually scroll out of the window.
    let reader = app.tasks.reader().unwrap();
    cx.background_executor()
        .spawn(async move {
            use andthen_application::content::access::Intent;
            for index in 0..48 {
                reader
                    .import_utf8(Intent::Confirm, || {
                        Ok(format!("gallery {index}").into_bytes())
                    })
                    .unwrap();
            }
        })
        .await;
    let quick = board.copy(cx, copy).await;
    click(cx, quick, "process-quick").await;
    wait(cx, "picture ready in preview", || selection(cx, quick)).await;
    app.library
        .visit(Section::Clipboard, Some(board.picture_id()));
    library::projection::request(Mode::Refresh, false, cx, project);
    wait(cx, "independent clipboard image card", || {
        (!app.library.page_status().0 && app.library.active_card().is_some_and(|card| card.picture))
            .then_some(())
    })
    .await;
    click(cx, library, "process").await;
    for window in [quick, library] {
        click(cx, window, "builtin.recognizeText").await;
        outputs(cx, window, &["black-visible"]).await;
        click(cx, window, "result-0").await;
        args(cx, window, &script, "?").await;
        outputs(cx, window, &["black-visible?"]).await;
        click(cx, window, "close").await;
    }
    assert!(andthen_application::input::bubbles::shortcut(
        "closeInput",
        None
    ));
    // The production lightbox owns only its current decoded image. Neither an
    // offscreen card nor a late decoder may retain or restore the closed frame.
    let picture = board.picture_id();
    app.library.open_preview(picture);
    project(&mut cx.clone(), false);
    let lease = wait(cx, "decoded library image", || {
        cx.update(|cx| shell::with_library(cx, |lib, _, cx| lib.preview_lease(cx)).flatten())
    })
    .await;
    let held = lease.upgrade().unwrap();
    let bytes = held.as_bytes(0).unwrap().len();
    assert!((1024 * 1024..=2048 * 1024 * 4).contains(&bytes));
    let id = app.library.active_card().unwrap().id.clone();
    assert!(
        app.library
            .preview_action("preview.close", &id, "")
            .is_some()
    );
    project(&mut cx.clone(), false);
    wait(cx, "only the outstanding image borrow survives", || {
        (lease.strong_count() == 1
            && cx.update(|cx| {
                shell::with_library(cx, |lib, _, cx| lib.preview_lease(cx))
                    .unwrap()
                    .is_none()
            }))
        .then_some(())
    })
    .await;
    assert_eq!(held.as_bytes(0).unwrap().len(), bytes);
    drop(held);
    wait(cx, "closed preview releases its bitmap", || {
        lease.upgrade().is_none().then_some(())
    })
    .await;
    app.library.open_preview(picture);
    project(&mut cx.clone(), false);
    assert!(
        app.library
            .preview_action("preview.close", &id, "")
            .is_some()
    );
    project(&mut cx.clone(), false);
    app.library.visit(Section::Library, Some(picture));
    library::projection::request(Mode::Refresh, false, cx, project);
    let (scroll, line, thumbnail, bitmap) = wait(cx, "large gallery card visible", || {
        cx.update(|cx| {
            shell::with_library(cx, |lib, w, cx| {
                let (scroll, line, image) = lib.gallery_thumbnail(&id)?;
                if scroll.top_item() > line
                    || scroll.bottom_item() < line
                    || scroll.max_offset().y <= px(0.)
                {
                    return None;
                }
                let frame = image.clone().get_render_image(w, cx)?;
                Some((
                    scroll,
                    line,
                    std::sync::Arc::downgrade(&image),
                    std::sync::Arc::downgrade(&frame),
                ))
            })
            .flatten()
        })
    })
    .await;
    let encoded = thumbnail.upgrade().unwrap().bytes.len();
    let decoded = bitmap.upgrade().unwrap().as_bytes(0).unwrap().len();
    assert!(decoded > 0 && decoded <= 2048 * 1024 * 4);
    cx.update(|cx| {
        library
            .update(cx, |_, w, cx| {
                w.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position: scroll.bounds().center(),
                        delta: ScrollDelta::Pixels(point(px(0.), -scroll.max_offset().y)),
                        ..Default::default()
                    }),
                    cx,
                );
                w.refresh();
            })
            .unwrap()
    });
    wait(cx, "large gallery card scrolled offscreen", || {
        (scroll.top_item() > line).then_some(())
    })
    .await;
    let offscreen = bitmap
        .upgrade()
        .map_or(0, |frame| frame.as_bytes(0).unwrap().len());
    assert!(offscreen <= decoded && lease.strong_count() == 0);
    historical(cx, library, old).await;
    wait(cx, "page change releases gallery asset and bitmap", || {
        (thumbnail.strong_count() == 0 && bitmap.strong_count() == 0).then_some(())
    })
    .await;
    assert!(cx.update(|cx| {
        shell::with_library(cx, |lib, _, cx| lib.preview_lease(cx))
            .unwrap()
            .is_none()
    }));
    println!(
        "H6 GPUI preview {bytes} bytes, last borrow released. Card {encoded} encoded bytes, {decoded} decoded, {offscreen} offscreen, zero card and bitmap handles after page change"
    );
    paste_preview(cx).await;
    lineage
}

// The most recent two clipboard entries are the protected picture and rich
// text. Exercise the same keyboard route as the platform's palette listener.
async fn paste_preview(cx: &AsyncApp) {
    use crate::quick::{active, palette};
    use andthen_application::input::{ClipboardFrame, bubbles, history::browser};
    use andthen_core::input::{DOWN, ESCAPE, Event, UP};

    assert!(bubbles::shortcut("paste", None));
    let (token, menu) = wait(cx, "quick paste menu", || active::probe_copy_window(true)).await;
    let selected = || ClipboardFrame::get(browser::current()?.active?.frame?);
    let press = |key| {
        assert!(palette::key(
            token,
            Event {
                mode: 1,
                key,
                ..Default::default()
            },
            Default::default()
        ));
    };
    let preview = || {
        cx.update(|cx| {
            let (window, image) = active::probe_preview(cx)?;
            let bounds = menu
                .update(cx, |_, w, _| {
                    (w.is_visible() && w.is_window_active()).then(|| w.bounds())
                })
                .ok()??;
            window
                .update(cx, |_, w, cx| {
                    if !w.is_visible() || w.is_window_active() || w.bounds().intersects(&bounds) {
                        return None;
                    }
                    assert!(w.viewport_size().width > px(100.));
                    assert!(selected()?.thumbnail.as_ref() == Some(&image.bytes));
                    image.get_render_image(w, cx)?;
                    Some(window)
                })
                .ok()?
        })
    };
    let closed = |window: AnyWindowHandle| cx.update(|cx| window.update(cx, |_, _, _| ()).is_err());
    let hover = |position| {
        cx.update(|cx| {
            menu.update(cx, |_, w, cx| {
                w.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        ..Default::default()
                    }),
                    cx,
                );
            })
            .unwrap()
        });
    };
    let first = wait(cx, "passive quick paste preview", preview).await;
    press(DOWN);
    assert_eq!(selected().unwrap().text, "alpha※beta");
    wait(cx, "hide preview for text", || closed(first).then_some(())).await;
    hover(button_position(cx, menu, "paste-row-0").await);
    let hovered = wait(cx, "hover image to preview", preview).await;
    hover(button_position(cx, menu, "paste-row-1").await);
    wait(cx, "hover text to dismiss preview", || {
        closed(hovered).then_some(())
    })
    .await;
    assert_eq!(selected().unwrap().text, "alpha※beta");
    press(UP);
    let second = wait(cx, "restored quick paste preview", preview).await;
    press(ESCAPE);
    wait(cx, "close quick paste and its preview", || {
        (closed(menu) && closed(second)).then_some(())
    })
    .await;
    eprintln!("GPUI quick paste image preview passed");
}

// Compare the actual projected commands, forms, reasons and bindings. A
// clipboard format belongs to a specific event, even after deduplication.
type Menu = (
    Vec<(
        andthen_application::operations::Offer,
        Vec<andthen_core::ActionParameter>,
    )>,
    Vec<u8>,
);
async fn rich_menu(cx: &AsyncApp, window: AnyWindowHandle) -> Menu {
    wait(cx, "rich text projection", || {
        panel(cx, window, |panel| {
            let Page::Content(Materials {
                selected: Some(selected),
                view,
                ..
            }) = &panel.page
            else {
                return None;
            };
            let item = selected.single()?;
            if panel.busy() || item.text() != Some("alpha※beta") {
                return None;
            }
            assert!(item.supports(andthen_application::content::Representation::RichText));
            let mut choices = panel.choices();
            choices.sort_by_key(|c| c.offer.id.key());
            let mut position = view.row(view.rows().next()?.0);
            position.representation = Some(andthen_application::content::Representation::RichText);
            let rich = panel.tasks.pick(&[position]).unwrap();
            Some((
                choices
                    .iter()
                    .map(|choice| (choice.offer.clone(), choice.parameters().to_vec()))
                    .collect(),
                rich.single()?.rich()?.to_vec(),
            ))
        })
    })
    .await
}

async fn compare_history(
    cx: &AsyncApp,
    window: AnyWindowHandle,
    board: &devices::Board,
    expected: &Menu,
    _root: &Path,
) {
    use crate::{assistant::Assistant, overlay};
    use andthen_application::{content::Retention, editor::pad};
    let second = board.copy(cx, devices::rich()).await;
    clicks(cx, second, "quick-strip-0", 2).await;
    let (owner, tip, document, revision) = wait(cx, "quick script result", || {
        let (owner, tip) = overlay::probe_script(false)?;
        cx.update(|cx| {
            let view = overlay::probe_view::<Assistant>(owner, cx)?;
            let (document, revision, text) = view.read(cx).probe_script();
            (text == "[alpha※beta]").then(|| (owner, tip, document.to_owned(), revision.to_owned()))
        })
    })
    .await;
    assert_ne!(tip, second);
    assert!(overlay::probe_script(true).is_none() && window::current().is_none());
    wait(cx, "quick toolbar retired after script mount", || {
        cx.update(|cx| second.update(cx, |_, _, _| ()).is_err().then_some(()))
    })
    .await;
    // Inspect the exact materials that the copy and pin buttons would submit,
    // without touching the desktop clipboard or creating a persistent pin.
    let output = pad::output_selection(owner, &document, &revision, None)
        .expect("missing quick script output");
    assert_eq!(output.single().unwrap().text(), Some("[alpha※beta]"));
    assert_eq!(output.retention(), Retention::Session);
    assert!(DesktopWorkspace::application().unwrap().tasks.owns(&output));
    assert!(
        matches!(pad::dispatch(owner, &document, pad::Command::Pin(revision.clone()), None),
        Some((_, pad::Effect::Pin(pin))) if pin.same_instance(&output))
    );
    #[cfg(unix)]
    {
        let tasks = DesktopWorkspace::application().unwrap().tasks.clone();
        assert!(tasks.pending().is_empty());
        fs::rename(_root.join("library"), _root.join("script-offline")).unwrap();
        click(cx, tip, "note-script").await;
        wait(cx, "pending save in the original tip", || {
            (tasks.pending().len() == 1).then_some(())
        })
        .await;
        assert!(
            pad::output_selection(owner, &document, &revision, None)
                .is_some_and(|copy| copy.same_instance(&output))
        );
        expect_copy(cx, tip, "[alpha※beta]").await;
        click(cx, tip, "process-script").await;
        let active = target(cx, 1).await;
        assert!(selection(cx, active).unwrap().same_inputs(&output));
        fragment(cx, active, 1..6).await;
        click(cx, active, "native.removeEmptyLines").await;
        outputs(cx, active, &["alpha"]).await;
        color::close_result(cx, active).await;
        assert_eq!(tasks.pending().len(), 1);
        fs::rename(_root.join("script-offline"), _root.join("library")).unwrap();
        click(cx, tip, "retry-saving").await;
        wait(cx, "note saved from the original tip", || {
            cx.update(|cx| {
                let view = overlay::probe_view::<Assistant>(owner, cx)?;
                let tip = view.read(cx);
                let (_, current, answer) = tip.probe_script();
                (tasks.pending().is_empty()
                    && tip.probe_note_saved()
                    && current == revision
                    && answer == "[alpha※beta]")
                    .then_some(())
            })
        })
        .await;
    }
    click(cx, tip, "process-script").await;
    let result = target(cx, 1).await;
    let selected = selection(cx, result).unwrap();
    assert!(selected.same_inputs(&output));
    click(cx, tip, "close-script").await;
    wait(cx, "quick script released", || {
        (!pad::has_windows()).then_some(())
    })
    .await;
    assert!(pad::output_selection(owner, &document, &revision, None).is_none());
    click(cx, result, "native.removeEmptyLines").await;
    outputs(cx, result, &["[alpha※beta]"]).await;
    click(cx, result, "close").await;
    wait(cx, "quick script follow-up closed", || {
        window::current().is_none().then_some(())
    })
    .await;
    let library = DesktopWorkspace::library().unwrap();
    library.visit(Section::Clipboard, None);
    library::projection::request(Mode::Refresh, false, cx, project);
    let card = wait(cx, "rich history row", || {
        if library.page_status().0 {
            return None;
        }
        library.frame()?.cards.first().cloned()
    })
    .await;
    let id = Uuid::from_bytes(card.key);
    library.set_selection(Rows::single(Some(id)));
    project(&mut cx.clone(), false);
    click(cx, window, "process").await;
    assert_eq!(&rich_menu(cx, window).await, expected);
    click(cx, window, "close").await;
    library.reveal_inspector(id);
    assert!(library.inspector_view(true).unwrap().controls.requested);
    let (tx, rx) = async_channel::bounded(1);
    library.read_inspector(
        &card.id,
        |v| v.to_string(),
        move || tx.try_send(()).unwrap(),
    );
    wait(cx, "timeline read", || rx.try_recv().ok()).await;
    let timeline = library.inspector_view(true).unwrap().controls.events;
    assert_eq!(timeline.len(), 2);
    let first = timeline[1].id();
    assert!(
        library
            .command_inspector("inspector.select", &card.id, first)
            .is_some()
    );
    assert!(
        library
            .command_inspector("inspector.close", &card.id, "")
            .is_some()
    );
    project(&mut cx.clone(), false);
    click(cx, window, "process").await;
    assert_eq!(&rich_menu(cx, window).await, expected);
    let event = panel(cx, window, |panel| {
        let Page::Content(content) = &panel.page else {
            return None;
        };
        Some(content.selected.as_ref()?.single()?.occurrence()?.id)
    });
    assert_eq!(event, Some(Uuid::parse_str(first).unwrap()));
    click(cx, window, "close").await;
}

pub(super) async fn fragment(
    cx: &AsyncApp,
    window: AnyWindowHandle,
    range: std::ops::Range<usize>,
) {
    click(cx, window, "fragment-field").await;
    let editor = panel(cx, window, |p| p.reading.clone()).unwrap();
    cx.update(|cx| {
        editor.update(cx, |state, cx| {
            state.set_selections(vec![(range.clone(), false)], cx)
        })
    });
    click(cx, window, "fragment").await;
    assert_eq!(
        selection(cx, window).unwrap().single().unwrap().range(),
        Some(range)
    );
}

async fn historical(
    cx: &AsyncApp,
    window: AnyWindowHandle,
    old: andthen_application::content::ContentRef,
) {
    use andthen_application::{BrowserCommand, BrowserEffect, Command, filters};
    let app = DesktopWorkspace::application().unwrap();
    let library = &app.library;
    let id = old.id();
    let key = id.to_string().to_ascii_uppercase();
    library.visit(Section::Notes, Some(id));
    library::projection::request(Mode::Refresh, false, cx, project);
    wait(cx, "note v1", || {
        let card = library.active_card()?;
        (!library.page_status().0 && card.id == key && card.version == 1).then_some(())
    })
    .await;
    let edit = |text: &'static str| library.edit_note(&key, 1, "beta!".into(), text.into());
    edit("示例 current");
    assert!(library.drafts().note(id).is_some());
    assert!(library.flush_notes());
    let mut filter = filters::Session::default();
    filter.sync("notes", library.filter_seed());
    assert!(filter.open());
    let update = filter
        .edit(filter.ticket(), "filters.retained", "1")
        .unwrap();
    assert!(library.commit_filter(
        "notes",
        update.scope,
        update.revision,
        update.values.clone()
    ));
    let search = BrowserCommand::parse(Command {
        op: "search",
        id: "notes",
        value: "bet",
    })
    .unwrap();
    assert!(matches!(
        search.resolve_library(library),
        Some(BrowserEffect::ReloadFilter)
    ));
    library::projection::request(Mode::Refresh, false, cx, project);
    wait(cx, "retained note search", || {
        if library.page_status().0 {
            return None;
        }
        let frame = library.frame()?;
        frame
            .cards
            .iter()
            .any(|c| c.id == key && c.version > 1)
            .then_some(())
    })
    .await;
    library.set_selection(Rows::single(Some(id)));
    project(&mut cx.clone(), false);
    click(cx, window, "hit-1").await;
    let historical = wait(cx, "retained version", || selection(cx, window)).await;
    let item = historical.single().unwrap();
    assert_eq!(item.reference(), old);
    assert_eq!(item.text(), Some("beta!"));
    assert_eq!(item.range(), None);
    assert!(!item.writable_note());
    fragment(cx, window, 1..4).await;
    click(cx, window, "native.removeEmptyLines").await;
    outputs(cx, window, &["eta"]).await;
    click(cx, window, "close").await;
    click(cx, window, "process").await;
    let current = wait(cx, "current version", || selection(cx, window)).await;
    assert_eq!(current.single().unwrap().text(), Some("示例 current"));
    let current = current.single().unwrap().reference();
    assert_eq!(current.id(), id);
    assert!(current.version() > old.version());
    click(cx, window, "close").await;
    let editor = cx.update(|cx| shell::with_library(cx, |lib, _, _| lib.note_editor()).unwrap());
    cx.update(|cx| {
        editor.update(cx, |note, cx| {
            assert_eq!(note.value(), "示例 current");
            note.set_selections(vec![(0..6, false)], cx);
        })
    });
    click(cx, window, "strip-0").await;
    outputs(cx, window, &["[示例]"]).await;
    edit("stale edit");
    assert!(!library.flush_notes());
    let draft = library.drafts().note(id).unwrap();
    assert_eq!(draft.text.as_ref(), "stale edit");
    assert!(draft.failure.is_some());
    let reader = app.tasks.reader().unwrap();
    let check = cx
        .background_executor()
        .spawn(async move { reader.select(current, None, None) })
        .await
        .unwrap();
    assert_eq!(check.single().unwrap().text(), Some("示例 current"));
    click(cx, window, "close").await;
}

async fn invalidate_position(cx: &AsyncApp, library: AnyWindowHandle, result: AnyWindowHandle) {
    use andthen_application::removal::{Receipt, Reply, Scope};
    let before = references(cx, result);
    click(cx, library, "result-0").await;
    click(cx, library, "native.removeEmptyLines").await;
    outputs(cx, library, &["甲一"]).await;
    let extra = references(cx, library)[0];
    click(cx, library, "share-0").await;
    target(cx, 3).await;
    click(cx, result, "Move up-2").await;
    target(cx, 3).await;
    assert_eq!(references(cx, result), [before[0], extra, before[1]]);
    let app = DesktopWorkspace::application().unwrap();
    let token = Uuid::new_v4();
    let removed = [extra.id().into_bytes()];
    let mut port = |_, _| Reply {
        token: token.into_bytes(),
        ..Default::default()
    };
    assert_eq!(
        app.removals.prepare(Scope::Selection, &removed, &mut port),
        Receipt::Prepared
    );
    let review = app
        .removals
        .review(&token.to_string(), app.store().unwrap())
        .unwrap();
    assert_eq!(
        review.labels(0, 1, true).unwrap()[0].0,
        extra.id().to_string().to_uppercase()
    );
    assert!(review.impact(true).is_ok());
    let sheet = Some(token.into_bytes());
    assert_eq!(
        app.removals
            .confirm(app.library.drafts(), &removed, sheet, sheet, &mut port),
        Receipt::Committed
    );
    assert!(!selection(cx, result).unwrap().valid());
    click(cx, result, "remove-unavailable").await;
    target(cx, 2).await;
    assert_eq!(references(cx, result), before);
}
