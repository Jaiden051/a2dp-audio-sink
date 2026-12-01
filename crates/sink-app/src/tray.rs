use crate::events::AppStateHandle;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadImageW, SetForegroundWindow,
    TrackPopupMenu, HICON, IMAGE_ICON, LR_DEFAULTSIZE, LR_SHARED, MF_CHECKED, MF_GRAYED,
    MF_SEPARATOR, MF_STRING, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_APP,
};

pub const WM_TRAY_CALLBACK: u32 = WM_APP + 10;
pub const TRAY_ICON_ID: u32 = 1;

pub const CMD_QUICK_DISCONNECT: usize = 1001;
pub const CMD_RESTART_AUDIO: usize = 1008;
pub const CMD_MEDIA_PLAY_PAUSE: usize = 1002;
pub const CMD_MEDIA_NEXT: usize = 1003;
pub const CMD_MEDIA_PREV: usize = 1004;
pub const CMD_TOGGLE_AUTOSTART: usize = 1005;
pub const CMD_OPEN_WINDOW: usize = 1006;
pub const CMD_EXIT: usize = 1007;
pub const CMD_DEVICE_BASE: usize = 2000;

fn load_app_icon(res_id: u16) -> HICON {
    unsafe {
        let hmod = GetModuleHandleW(None).unwrap_or_default();
        let h = LoadImageW(
            hmod,
            PCWSTR(res_id as usize as *const u16),
            IMAGE_ICON,
            0,
            0,
            LR_DEFAULTSIZE | LR_SHARED,
        );
        match h {
            Ok(handle) => HICON(handle.0),
            Err(_) => HICON::default(),
        }
    }
}

fn copy_tip(buf: &mut [u16; 128], text: &str) {
    buf.fill(0);
    let wide: Vec<u16> = OsStr::new(text).encode_wide().collect();
    let n = wide.len().min(127);
    buf[..n].copy_from_slice(&wide[..n]);
}

pub fn add_tray_icon(hwnd: HWND, state: &AppStateHandle) {
    let connected = state.lock().unwrap().any_connected();
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY_CALLBACK;
    nid.hIcon = load_app_icon(if connected { 2 } else { 1 });
    copy_tip(&mut nid.szTip, "A2DP Audio Sink");
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

pub fn update_tray_icon(hwnd: HWND, state: &AppStateHandle) {
    let (connected, tip) = {
        let g = state.lock().unwrap();
        let names = g.connected_device_names();
        let conn = !names.is_empty();
        let tip = if conn {
            format!("A2DP Audio Sink - {}", names.join(", "))
        } else {
            String::from("A2DP Audio Sink - Ready")
        };
        (conn, tip)
    };
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    nid.uFlags = NIF_ICON | NIF_TIP;
    nid.hIcon = load_app_icon(if connected { 2 } else { 1 });
    copy_tip(&mut nid.szTip, &tip);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

pub fn remove_tray_icon(hwnd: HWND) {
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn show_tray_menu(hwnd: HWND, state: &AppStateHandle) -> Vec<String> {
    let (devices, any_conn, np_title, np_playing, start_on_boot) = {
        let g = state.lock().unwrap();
        (
            g.ordered_devices(),
            g.any_connected(),
            g.now_playing.title.clone(),
            g.now_playing.is_playing,
            g.config.start_on_boot,
        )
    };

    let mut device_ids = Vec::new();
    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return device_ids;
        };

        let header = if any_conn {
            "A2DP Sink: Connected"
        } else {
            "A2DP Sink: Ready (Waiting)"
        };
        let hw = to_wide_null(header);
        let _ = AppendMenuW(hmenu, MF_STRING | MF_GRAYED, 0, PCWSTR(hw.as_ptr()));

        let qd = to_wide_null("Quick Disconnect");
        let qd_flags = if any_conn {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        };
        let _ = AppendMenuW(hmenu, qd_flags, CMD_QUICK_DISCONNECT, PCWSTR(qd.as_ptr()));
        let ra = to_wide_null("Restart Audio Stream");
        let _ = AppendMenuW(hmenu, qd_flags, CMD_RESTART_AUDIO, PCWSTR(ra.as_ptr()));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());

        if devices.is_empty() {
            let none = to_wide_null("(No paired Bluetooth audio devices)");
            let _ = AppendMenuW(hmenu, MF_STRING | MF_GRAYED, 0, PCWSTR(none.as_ptr()));
        } else {
            for (idx, d) in devices.iter().enumerate().take(12) {
                let connected = d.status == crate::events::ConnectionStatus::Connected;
                let label = if connected {
                    format!("Disconnect {}", d.name)
                } else {
                    format!("Connect {} [{}]", d.name, d.active_codec)
                };
                let lw = to_wide_null(&label);
                let flags = if connected {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                };
                let _ = AppendMenuW(
                    hmenu,
                    flags,
                    CMD_DEVICE_BASE + idx,
                    PCWSTR(lw.as_ptr()),
                );
                device_ids.push(d.id.clone());
            }
        }

        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        if !np_title.is_empty() {
            let track = to_wide_null(&format!("Track: {np_title}"));
            let _ = AppendMenuW(hmenu, MF_STRING | MF_GRAYED, 0, PCWSTR(track.as_ptr()));
        }
        let pp_lbl = to_wide_null(if np_playing { "Pause" } else { "Play / Pause" });
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_MEDIA_PLAY_PAUSE, PCWSTR(pp_lbl.as_ptr()));
        let nx_lbl = to_wide_null("Next Track");
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_MEDIA_NEXT, PCWSTR(nx_lbl.as_ptr()));
        let pv_lbl = to_wide_null("Previous Track");
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_MEDIA_PREV, PCWSTR(pv_lbl.as_ptr()));

        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let boot_lbl = to_wide_null("Start on Windows Boot");
        let boot_flags = if start_on_boot {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        let _ = AppendMenuW(
            hmenu,
            boot_flags,
            CMD_TOGGLE_AUTOSTART,
            PCWSTR(boot_lbl.as_ptr()),
        );

        let open_lbl = to_wide_null("Open Control Window");
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_OPEN_WINDOW, PCWSTR(open_lbl.as_ptr()));
        let exit_lbl = to_wide_null("Exit");
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_EXIT, PCWSTR(exit_lbl.as_ptr()));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = DestroyMenu(hmenu);
    }

    device_ids
}
