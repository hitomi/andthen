pub mod capture;
pub mod floating;
pub mod pin;
pub mod video;
use async_channel::Sender;
use gpui::{DisplayId, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use rust_i18n::t;
use std::{
    io,
    ptr::{null, null_mut, without_provenance},
    rc::Rc,
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

const CALLBACK: u32 = WM_APP + 1;
const KEY_SELECT: u32 = NIN_SELECT | 1;

pub fn copy_file(path: &std::path::Path) -> anyhow::Result<()> {
    use windows::{
        Win32::{
            System::{
                Com::IDataObject,
                Ole::{OleFlushClipboard, OleSetClipboard},
            },
            UI::Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName},
        },
        core::HSTRING,
    };

    // GPUI initializes OLE on the UI thread. Flush so the file survives app exit.
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None)?;
        let data: IDataObject = item.BindToHandler(None, &BHID_DataObject)?;
        OleSetClipboard(&data)?;
        OleFlushClipboard()?;
    }
    Ok(())
}

pub fn show_warning(message: &str) {
    let text: Vec<_> = message.encode_utf16().chain([0]).collect();
    // Keep the tray responsive while the ownerless message box is open.
    std::thread::spawn(move || unsafe {
        MessageBoxW(
            null_mut(),
            text.as_ptr(),
            w!("AndThen Next"),
            MB_ICONWARNING | MB_SETFOREGROUND,
        );
    });
}

fn monitor(id: DisplayId) -> Option<RECT> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let ok = unsafe { GetMonitorInfoW(u64::from(id) as HMONITOR, &mut info) };
    (ok != 0).then_some(info.rcMonitor)
}

pub fn native_window(window: &Window) -> Option<HWND> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return None;
    };
    Some(handle.hwnd.get() as HWND)
}

struct Menu {
    sender: Sender<usize>,
    labels: Vec<&'static str>,
}

pub struct Tray {
    hwnd: HWND,
    restart: usize,
    menu: Rc<Menu>,
}

pub fn install(sender: Sender<usize>, labels: Vec<&'static str>) -> io::Result<Tray> {
    // A hidden top-level window survives the main window and receives Explorer restarts.
    unsafe {
        let restart = RegisterWindowMessageW(w!("TaskbarCreated")) as usize;
        if restart == 0 {
            return Err(io::Error::last_os_error());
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
            return Err(io::Error::last_os_error());
        }
        let tray = Tray {
            hwnd,
            restart,
            menu: Rc::new(Menu { sender, labels }),
        };
        let data = Rc::as_ptr(&tray.menu) as usize;
        if SetWindowSubclass(hwnd, Some(dispatch), restart, data) == 0 || !register(hwnd) {
            return Err(io::Error::other("Could not install the AndThen tray icon"));
        }
        Ok(tray)
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // Remove the callback before releasing its sender.
        unsafe {
            RemoveWindowSubclass(self.hwnd, Some(dispatch), self.restart);
            Shell_NotifyIconW(NIM_DELETE, &icon_data(self.hwnd));
            DestroyWindow(self.hwnd);
        }
    }
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    }
}

fn register(hwnd: HWND) -> bool {
    let mut icon = icon_data(hwnd);
    icon.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
    icon.uCallbackMessage = CALLBACK;
    for (dest, ch) in icon.szTip.iter_mut().zip("AndThen Next".encode_utf16()) {
        *dest = ch;
    }
    // LoadIconW shares resource #1 with the GPUI window.
    unsafe {
        icon.hIcon = LoadIconW(GetModuleHandleW(null()), without_provenance(1));
        if icon.hIcon.is_null() || Shell_NotifyIconW(NIM_ADD, &icon) == 0 {
            return false;
        }
        icon.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        Shell_NotifyIconW(NIM_SETVERSION, &icon) != 0
    }
}

unsafe extern "system" fn dispatch(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    restart: usize,
    data: usize,
) -> LRESULT {
    if msg != CALLBACK && msg as usize != restart {
        return unsafe { DefSubclassProc(hwnd, msg, wp, lp) };
    }
    // Tray owns the sender. Clone it before the popup enters its nested message loop.
    let state = unsafe { &*(data as *const Menu) };
    let sender = state.sender.clone();
    let index = if msg as usize == restart {
        (!register(hwnd)).then_some(0)
    } else {
        match lp as u32 & 0xffff {
            NIN_SELECT | KEY_SELECT => Some(0),
            WM_CONTEXTMENU => menu(hwnd, wp, &state.labels),
            _ => None,
        }
    };
    if let Some(index) = index {
        let _ = sender.try_send(index);
    }
    0
}

fn menu(hwnd: HWND, point: WPARAM, labels: &[&str]) -> Option<usize> {
    unsafe {
        let popup = CreatePopupMenu();
        if popup.is_null() {
            return None;
        }
        for (index, &label) in labels.iter().enumerate() {
            let title: Vec<_> = t!(label).encode_utf16().chain([0]).collect();
            AppendMenuW(popup, MF_STRING, index + 1, title.as_ptr());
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
        (choice as usize).checked_sub(1)
    }
}
