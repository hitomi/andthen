//! A hidden top-level receiver survives GPUI window closure and receives
//! Explorer's TaskbarCreated broadcast. Commands run on the workspace queue.
use super::{label, workspace};
use std::{
    cell::Cell,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

const CALLBACK: u32 = WM_APP + 1;
const KEY_SELECT: u32 = NIN_SELECT | 1;
thread_local! {
    static RECEIVER: Cell<HWND> = const { Cell::new(null_mut()) };
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn active() -> bool {
    ACTIVE.get()
}

fn data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    }
}

fn register(hwnd: HWND) -> bool {
    // Small, high-contrast variant of the Frost bars and Amber corner.
    let mut pixels = [0_u32; 32 * 32];
    for y in 0usize..32 {
        for x in 0usize..32 {
            let dx = x.abs_diff(15_usize).saturating_sub(9);
            let dy = y.abs_diff(15_usize).saturating_sub(9);
            pixels[(31 - y) * 32 + x] = match (x, y) {
                (5..=10, 16..=25) | (13..=17, 6..=25) | (20..=25, 6..=14) => 0xfff0f6ff,
                (20..=25, 19..=25) if y >= x => 0xffff730e,
                _ if dx * dx + dy * dy <= 36 => 0xff204878,
                _ => 0,
            };
        }
    }
    // SAFETY: the mask and BGRA buffer hold 32 complete rows. Explorer
    // copies the icon synchronously and the caller retains ownership.
    unsafe {
        let icon = CreateIcon(
            null_mut(),
            32,
            32,
            1,
            32,
            [0u8; 128].as_ptr(),
            pixels.as_ptr().cast(),
        );
        if icon.is_null() {
            return false;
        }
        let mut n = data(hwnd);
        n.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        n.uCallbackMessage = CALLBACK;
        n.hIcon = icon;
        "AndThen"
            .encode_utf16()
            .zip(n.szTip.iter_mut())
            .for_each(|(ch, dest)| *dest = ch);
        let added = Shell_NotifyIconW(NIM_ADD, &n) != 0;
        DestroyIcon(icon);
        if !added {
            return false;
        }
        n.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        if Shell_NotifyIconW(NIM_SETVERSION, &n) == 0 {
            Shell_NotifyIconW(NIM_DELETE, &data(hwnd));
            return false;
        }
        true
    }
}

fn menu(hwnd: HWND, point: WPARAM) {
    let mut items = vec![("library", label("打开资料库", "Open library"))];
    items.extend(crate::shell::windows_tools().map(|(op, name, _)| (op, name)));
    items.extend([
        ("record", label("录屏", "Record screen")),
        ("settings", label("设置", "Settings")),
        ("quit", label("退出 AndThen", "Quit AndThen")),
    ]);
    // SAFETY: this thread owns the popup and receiver. TrackPopupMenu
    // runs a nested loop with no GPUI state borrowed.
    unsafe {
        let popup = CreatePopupMenu();
        if popup.is_null() {
            workspace::tray_command("library");
            return;
        }
        for (i, (op, title)) in items.iter().enumerate() {
            if matches!(*op, "capture" | "settings" | "quit") {
                AppendMenuW(popup, MF_SEPARATOR, 0, null());
            }
            let title: Vec<_> = title.encode_utf16().chain([0]).collect();
            if AppendMenuW(popup, MF_STRING, i + 1, title.as_ptr()) == 0 {
                DestroyMenu(popup);
                workspace::tray_command("library");
                return;
            }
        }
        SetMenuDefaultItem(popup, 1, 0);
        SetForegroundWindow(hwnd);
        let choice = TrackPopupMenu(
            popup,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
            point as i16 as i32,
            (point >> 16) as i16 as i32,
            0,
            hwnd,
            null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(popup);
        if choice > 0
            && let Some((op, _)) = items.get(choice as usize - 1)
        {
            workspace::tray_command(op);
        }
    }
}

unsafe extern "system" fn proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    restart: usize,
) -> LRESULT {
    if msg == CALLBACK {
        match (lp as u32) & 0xffff {
            NIN_SELECT | KEY_SELECT => workspace::tray_command("library"),
            WM_CONTEXTMENU => menu(hwnd, wp),
            _ => {}
        }
        return 0;
    }
    if msg as usize == restart && RECEIVER.get() == hwnd {
        ACTIVE.set(register(hwnd));
        crate::lifecycle::windows::tray_registered(
            active(),
            || workspace::tray_command("library"),
            workspace::feedback,
        );
        return 0;
    }
    // SAFETY: delegate all other messages to the system static window.
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}

pub(super) fn install() {
    if !RECEIVER.get().is_null() {
        return;
    }
    // SAFETY: private, invisible Win32 message receiver on the GPUI thread.
    // No GPUI-managed HWND is subclassed.
    unsafe {
        let restart = RegisterWindowMessageW(w!("TaskbarCreated"));
        if restart == 0 {
            return;
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("AndThen Tray"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        if hwnd.is_null() {
            return;
        }
        if SetWindowSubclass(hwnd, Some(proc), 1, restart as usize) == 0 {
            DestroyWindow(hwnd);
            return;
        }
        RECEIVER.set(hwnd);
        ACTIVE.set(register(hwnd));
    }
}

pub(super) fn remove() {
    let hwnd = RECEIVER.take();
    if !hwnd.is_null() {
        // SAFETY: release only our receiver and its own tray registration.
        unsafe {
            if ACTIVE.take() {
                Shell_NotifyIconW(NIM_DELETE, &data(hwnd));
            }
            RemoveWindowSubclass(hwnd, Some(proc), 1);
            DestroyWindow(hwnd);
        }
    }
}

// Run separately. The child owns its GPUI event loop, settings, library and icon.
#[test]
#[ignore = "requires an interactive Windows desktop with Explorer"]
fn tray_lifecycle() {
    use crate::{overlay, shell};
    use std::{
        fs,
        process::Command,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::Foundation::RECT;
    const CHILD: &str = "ANDTHEN_TRAY_TEST_ROOT";
    if std::env::var_os(CHILD).is_none() {
        let root = std::env::temp_dir().join(format!("AndThen-tray-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "platform::windows::tray::tray_lifecycle",
                "--nocapture",
            ])
            .env("LOCALAPPDATA", &root)
            .env(CHILD, &root)
            .spawn()
            .unwrap();
        let start = Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                assert!(root.join("reopened").is_file());
                fs::remove_dir_all(root).unwrap();
                return;
            }
            if start.elapsed() > Duration::from_secs(30) {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("tray lifecycle stalled");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let root = std::path::PathBuf::from(std::env::var_os(CHILD).unwrap());
    assert_eq!(
        Some(root.as_os_str()),
        std::env::var_os("LOCALAPPDATA").as_deref()
    );
    assert!(root.read_dir().unwrap().next().is_none());
    async fn wait(cx: &gpui::AsyncApp, condition: impl Fn() -> bool) {
        while !condition() {
            cx.background_executor()
                .timer(Duration::from_millis(25))
                .await;
        }
    }
    crate::run(true, move |cx| {
        super::start(cx);
        shell::install(cx);
        overlay::install(cx);
        cx.spawn(async move |cx| {
            // Dismiss first-run onboarding with the default history-off path.
            wait(cx, || cx.update(|cx| !cx.windows().is_empty())).await;
            let prompt = cx.update(|cx| cx.windows()[0]);
            prompt.update(cx, |_, w, _| w.remove_window()).unwrap();
            wait(cx, || active() && shell::library_window().is_some()).await;
            let first = shell::library_window().unwrap();
            let owner = cx.update(|cx| {
                cx.windows()
                    .into_iter()
                    .find(|w| w.window_id() == first)
                    .unwrap()
            });
            assert!(workspace::request_library_close(owner));
            wait(cx, || shell::library_window().is_none()).await;
            let hwnd = RECEIVER.get();
            let id = NOTIFYICONIDENTIFIER {
                cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
                hWnd: hwnd,
                uID: 1,
                ..Default::default()
            };
            let mut rect = RECT::default();
            // SAFETY: exercise our own icon and message receiver only.
            unsafe {
                assert!(Shell_NotifyIconGetRect(&id, &mut rect) >= 0);
                assert_ne!(PostMessageW(hwnd, CALLBACK, 0, NIN_SELECT as isize), 0);
            }
            wait(cx, || shell::library_window().is_some()).await;
            assert_ne!(shell::library_window(), Some(first));
            fs::write(root.join("reopened"), b"ok").unwrap();
            workspace::tray_command("quit");
        })
        .detach();
    });
    assert!(!active());
}
