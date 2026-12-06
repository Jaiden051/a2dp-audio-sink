use crate::autostart;
use crate::config::{BackendKind, PreferredCodec};
use crate::events::{
    AppStateHandle, ConnectionStatus, HfpCommand, MediaCommand, NativeCommand, WinUsbCommand,
    WM_APP_SHOW_WINDOW, WM_APP_STATE_UPDATED,
};
use crate::tray::{
    add_tray_icon, remove_tray_icon, show_tray_menu, update_tray_icon, CMD_DEVICE_BASE, CMD_EXIT,
    CMD_MEDIA_NEXT, CMD_MEDIA_PLAY_PAUSE, CMD_MEDIA_PREV, CMD_OPEN_WINDOW, CMD_QUICK_DISCONNECT,
    CMD_RESTART_AUDIO, CMD_TOGGLE_AUTOSTART, WM_TRAY_CALLBACK,
};
use std::cell::RefCell;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::rc::Rc;
use std::sync::mpsc::Sender;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, Ellipse, EndPaint, FillRect,
    InvalidateRect, LineTo, MoveToEx, Rectangle, SelectObject, SetBkColor, SetBkMode, SetTextColor,
    StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBRUSH, HFONT, HPEN,
    PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Controls::{BST_CHECKED, BST_UNCHECKED};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowTextW, LoadCursorW, LoadImageW, PostQuitMessage, RegisterClassW, SendMessageW,
    SetWindowTextW, ShowWindow, TranslateMessage, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX,
    BS_PUSHBUTTON, CBN_SELCHANGE, CBS_DROPDOWNLIST, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, HICON,
    IDC_ARROW, IMAGE_ICON, LBN_SELCHANGE, LBS_NOTIFY, LR_DEFAULTSIZE, LR_SHARED, MSG, SW_HIDE,
    SW_RESTORE, SW_SHOW, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORBTN,
    WM_CTLCOLORDLG, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC, WM_DESTROY,
    WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_PAINT, WM_RBUTTONUP, WM_SETFONT, WNDCLASSW, WS_BORDER,
    WS_CAPTION, WS_CHILD, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    WS_VSCROLL,
};

const ID_DEV_LIST: i32 = 101;
const ID_BTN_CONNECT: i32 = 102;
const ID_BTN_QUICK_DISCONNECT: i32 = 103;
const ID_COMBO_BACKEND: i32 = 104;
const ID_COMBO_CODEC: i32 = 105;
const ID_CHK_INCOMING: i32 = 106;
const ID_CHK_AUTOCONN: i32 = 107;
const ID_CHK_HFP: i32 = 108;
const ID_LBL_DEV_STATUS: i32 = 109;
const ID_LBL_HFP_STATUS: i32 = 110;
const ID_LBL_TRACK: i32 = 111;
const ID_LBL_ARTIST: i32 = 112;
const ID_LBL_MEDIA_SRC: i32 = 113;
const ID_BTN_PREV: i32 = 114;
const ID_BTN_PLAYPAUSE: i32 = 115;
const ID_BTN_NEXT: i32 = 116;
const ID_CHK_AUTOSTART: i32 = 117;
const ID_LBL_DONGLE: i32 = 118;
const ID_LBL_BANNER: i32 = 119;
const ID_BTN_HIDE: i32 = 120;
const ID_BTN_RESTART_AUDIO: i32 = 121;
const ID_CHK_SYNC_VOL: i32 = 122;
const ID_BTN_RESCAN_DONGLE: i32 = 123;
const ID_BTN_WINUSB_LISTEN: i32 = 124;

const CB_ADDSTRING: u32 = 0x0143;
const CB_SETCURSEL: u32 = 0x014E;
const CB_GETCURSEL: u32 = 0x0147;
const CB_GETDROPPEDSTATE: u32 = 0x0157;
const LB_ADDSTRING: u32 = 0x0180;
const LB_RESETCONTENT: u32 = 0x0184;
const LB_GETCURSEL: u32 = 0x0188;
const LB_SETCURSEL: u32 = 0x0186;

const DARK_BG_COLOR: COLORREF = COLORREF(0x00121212);
const DARK_PANEL_COLOR: COLORREF = COLORREF(0x001C1C1C);
const DARK_INPUT_COLOR: COLORREF = COLORREF(0x00181818);
const DARK_TEXT_COLOR: COLORREF = COLORREF(0x00F0F0F0);
const DARK_BORDER_COLOR: COLORREF = COLORREF(0x00333333);
const DARK_ACCENT_COLOR: COLORREF = COLORREF(0x00555555);

struct UiMutState {
    tray_device_ids: Vec<String>,
    list_device_ids: Vec<String>,
    last_list_lines: Vec<String>,
    last_sel_idx: isize,
    last_art_sig: Option<(u32, u32, usize)>,
    selected_device_id: Option<String>,
}

struct UiContext {
    state: AppStateHandle,
    native_tx: Sender<NativeCommand>,
    media_tx: Sender<MediaCommand>,
    hfp_tx: Sender<HfpCommand>,
    winusb_tx: Sender<WinUsbCommand>,
    mut_state: RefCell<UiMutState>,
    bg_brush: HBRUSH,
    panel_brush: HBRUSH,
    input_brush: HBRUSH,
    border_pen: HPEN,
    accent_pen: HPEN,
    font_regular: HFONT,
    font_bold: HFONT,
    ctrl_list: HWND,
    #[allow(dead_code)]
    ctrl_btn_connect: HWND,
    #[allow(dead_code)]
    ctrl_btn_disconnect: HWND,
    ctrl_combo_backend: HWND,
    ctrl_combo_codec: HWND,
    ctrl_chk_incoming: HWND,
    ctrl_chk_autoconn: HWND,
    ctrl_chk_hfp: HWND,
    ctrl_chk_sync_vol: HWND,
    ctrl_lbl_dev_status: HWND,
    ctrl_lbl_hfp_status: HWND,
    ctrl_lbl_track: HWND,
    ctrl_lbl_artist: HWND,
    ctrl_lbl_media_src: HWND,
    ctrl_btn_playpause: HWND,
    ctrl_chk_autostart: HWND,
    ctrl_lbl_dongle: HWND,
    ctrl_lbl_banner: HWND,
}

impl Drop for UiContext {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.bg_brush);
            let _ = DeleteObject(self.panel_brush);
            let _ = DeleteObject(self.input_brush);
            let _ = DeleteObject(self.border_pen);
            let _ = DeleteObject(self.accent_pen);
            let _ = DeleteObject(self.font_regular);
            let _ = DeleteObject(self.font_bold);
        }
    }
}

thread_local! {
    static UI_CTX: RefCell<Option<Rc<UiContext>>> = const { RefCell::new(None) };
}

fn get_ui_ctx() -> Option<Rc<UiContext>> {
    UI_CTX.with(|c| c.borrow().clone())
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn set_ctrl_text(hwnd: HWND, text: &str) {
    let mut cur = [0u16; 512];
    unsafe {
        let len = GetWindowTextW(hwnd, &mut cur) as usize;
        let existing = String::from_utf16_lossy(&cur[..len]);
        if existing == text {
            return;
        }
        let w = wide(text);
        let _ = SetWindowTextW(hwnd, PCWSTR(w.as_ptr()));
    }
}

fn apply_control_theme(hwnd: HWND, sub_app: &str, sub_id: Option<&str>) {
    type SetWindowThemeFn = unsafe extern "system" fn(HWND, PCWSTR, PCWSTR) -> i32;
    unsafe {
        let dll = wide("uxtheme.dll");
        if let Ok(hmod) = LoadLibraryW(PCWSTR(dll.as_ptr())) {
            if let Some(proc_addr) = GetProcAddress(hmod, windows::core::s!("SetWindowTheme")) {
                let func: SetWindowThemeFn = std::mem::transmute(proc_addr);
                let app_w = wide(sub_app);
                let id_w = sub_id.map(wide);
                let id_ptr = id_w.as_ref().map(|v| PCWSTR(v.as_ptr())).unwrap_or(PCWSTR::null());
                let _ = func(hwnd, PCWSTR(app_w.as_ptr()), id_ptr);
            }
        }
    }
}

fn make_child(
    parent: HWND,
    class: &str,
    text: &str,
    style: u32,
    ex_style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
    font: HFONT,
) -> HWND {
    unsafe {
        let cw = wide(class);
        let tw = wide(text);
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(ex_style),
            PCWSTR(cw.as_ptr()),
            PCWSTR(tw.as_ptr()),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | style),
            x,
            y,
            w,
            h,
            parent,
            windows::Win32::UI::WindowsAndMessaging::HMENU(id as isize as *mut _),
            HINSTANCE(hinst.0),
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
        hwnd
    }
}

pub fn run_ui_loop(
    state: AppStateHandle,
    native_tx: Sender<NativeCommand>,
    media_tx: Sender<MediaCommand>,
    hfp_tx: Sender<HfpCommand>,
    winusb_tx: Sender<WinUsbCommand>,
    start_minimized: bool,
) {
    unsafe {
        let hmod = GetModuleHandleW(None).unwrap_or_default();
        let class_name = wide("A2DPAudioSinkWindow");
        let icon = LoadImageW(
            hmod,
            PCWSTR(1usize as *const u16),
            IMAGE_ICON,
            0,
            0,
            LR_DEFAULTSIZE | LR_SHARED,
        )
        .map(|h| HICON(h.0))
        .unwrap_or_default();

        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: HINSTANCE(hmod.0),
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: CreateSolidBrush(DARK_BG_COLOR),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let bg_brush = CreateSolidBrush(DARK_BG_COLOR);
        let panel_brush = CreateSolidBrush(DARK_PANEL_COLOR);
        let input_brush = CreateSolidBrush(DARK_INPUT_COLOR);
        let border_pen = CreatePen(PS_SOLID, 1, DARK_BORDER_COLOR);
        let accent_pen = CreatePen(PS_SOLID, 1, DARK_ACCENT_COLOR);

        let face = wide("Segoe UI");
        let font_regular = CreateFontW(15, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, PCWSTR(face.as_ptr()));
        let font_bold = CreateFontW(15, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, PCWSTR(face.as_ptr()));

        let title = wide("A2DP Audio Sink");
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            560,
            600,
            None,
            None,
            HINSTANCE(hmod.0),
            None,
        )
        .expect("CreateWindowExW failed");

        let dark_mode: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_mode as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );

        crate::events::set_ui_hwnd(hwnd.0 as isize);
        {
            let mut g = state.lock().unwrap();
            g.ui_hwnd = hwnd.0 as isize;
        }

        // Build clean flat monochrome controls
        let _ = make_child(hwnd, "STATIC", "Paired Bluetooth Devices", 0, 0, 16, 12, 260, 20, 0, font_bold);
        let ctrl_list = make_child(
            hwnd,
            "LISTBOX",
            "",
            (LBS_NOTIFY as u32) | WS_BORDER.0 | WS_VSCROLL.0 | WS_TABSTOP.0,
            0,
            16,
            34,
            235,
            155,
            ID_DEV_LIST,
            font_regular,
        );
        let ctrl_btn_connect = make_child(
            hwnd,
            "BUTTON",
            "Connect",
            BS_PUSHBUTTON as u32 | WS_TABSTOP.0,
            0,
            16,
            196,
            72,
            28,
            ID_BTN_CONNECT,
            font_bold,
        );
        let ctrl_btn_disconnect = make_child(
            hwnd,
            "BUTTON",
            "Disconnect",
            BS_PUSHBUTTON as u32 | WS_TABSTOP.0,
            0,
            92,
            196,
            78,
            28,
            ID_BTN_QUICK_DISCONNECT,
            font_regular,
        );
        let _ = make_child(
            hwnd,
            "BUTTON",
            "Restart",
            BS_PUSHBUTTON as u32 | WS_TABSTOP.0,
            0,
            174,
            196,
            77,
            28,
            ID_BTN_RESTART_AUDIO,
            font_regular,
        );
        apply_control_theme(ctrl_list, "DarkMode_Explorer", None);
        apply_control_theme(ctrl_btn_connect, "DarkMode_Explorer", None);
        apply_control_theme(ctrl_btn_disconnect, "DarkMode_Explorer", None);
        if let Ok(btn_restart) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(hwnd, ID_BTN_RESTART_AUDIO) {
            apply_control_theme(btn_restart, "DarkMode_Explorer", None);
        }

        // Right column: Device configuration
        let _ = make_child(hwnd, "STATIC", "Selected Device Settings", 0, 0, 268, 12, 260, 20, 0, font_bold);
        let ctrl_lbl_dev_status = make_child(hwnd, "STATIC", "Select a paired device", 0, 0, 268, 34, 264, 18, ID_LBL_DEV_STATUS, font_regular);

        let _ = make_child(hwnd, "STATIC", "Backend:", 0, 0, 268, 58, 65, 20, 0, font_regular);
        let ctrl_combo_backend = make_child(
            hwnd,
            "COMBOBOX",
            "",
            CBS_DROPDOWNLIST as u32 | WS_TABSTOP.0,
            0,
            335,
            55,
            197,
            120,
            ID_COMBO_BACKEND,
            font_regular,
        );
        for b in [BackendKind::WindowsNative, BackendKind::WinUsbDongle] {
            let bw = wide(b.label());
            let _ = SendMessageW(ctrl_combo_backend, CB_ADDSTRING, WPARAM(0), LPARAM(bw.as_ptr() as isize));
        }
        apply_control_theme(ctrl_combo_backend, "DarkMode_CFD", None);

        let _ = make_child(hwnd, "STATIC", "Codec:", 0, 0, 268, 88, 65, 20, 0, font_regular);
        let ctrl_combo_codec = make_child(
            hwnd,
            "COMBOBOX",
            "",
            CBS_DROPDOWNLIST as u32 | WS_TABSTOP.0,
            0,
            335,
            85,
            197,
            160,
            ID_COMBO_CODEC,
            font_regular,
        );
        for c in PreferredCodec::ALL {
            let cw = wide(c.label());
            let _ = SendMessageW(ctrl_combo_codec, CB_ADDSTRING, WPARAM(0), LPARAM(cw.as_ptr() as isize));
        }
        apply_control_theme(ctrl_combo_codec, "DarkMode_CFD", None);

        let ctrl_chk_incoming = make_child(
            hwnd,
            "BUTTON",
            "Allow Phone -> PC Connect (while running)",
            BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0,
            0,
            268,
            118,
            264,
            22,
            ID_CHK_INCOMING,
            font_regular,
        );
        let ctrl_chk_autoconn = make_child(
            hwnd,
            "BUTTON",
            "Auto-Connect on Startup",
            BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0,
            0,
            268,
            142,
            264,
            22,
            ID_CHK_AUTOCONN,
            font_regular,
        );
        let ctrl_chk_hfp = make_child(
            hwnd,
            "BUTTON",
            "Mic Passthrough for Calls (HFP)",
            BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0,
            0,
            268,
            166,
            264,
            22,
            ID_CHK_HFP,
            font_regular,
        );
        let ctrl_chk_sync_vol = make_child(
            hwnd,
            "BUTTON",
            "Sync PC && Phone Volume (AVRCP)",
            BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0,
            0,
            268,
            190,
            264,
            22,
            ID_CHK_SYNC_VOL,
            font_regular,
        );
        apply_control_theme(ctrl_chk_incoming, "", Some(""));
        apply_control_theme(ctrl_chk_autoconn, "", Some(""));
        apply_control_theme(ctrl_chk_hfp, "", Some(""));
        apply_control_theme(ctrl_chk_sync_vol, "", Some(""));
        let ctrl_lbl_hfp_status = make_child(hwnd, "STATIC", "HFP: Off", 0, 0, 268, 216, 264, 30, ID_LBL_HFP_STATUS, font_regular);

        // Now Playing section (x=16..532, y=256..398)
        let _ = make_child(hwnd, "STATIC", "Now Playing (Windows SMTC / AVRCP)", 0, 0, 16, 256, 320, 20, 0, font_bold);
        // Album art box painted manually at (26, 290, 76x76)
        let ctrl_lbl_track = make_child(hwnd, "STATIC", "No active media", 0, 0, 122, 286, 400, 20, ID_LBL_TRACK, font_bold);
        let ctrl_lbl_artist = make_child(hwnd, "STATIC", "Connect your phone to relay track info", 0, 0, 122, 308, 400, 18, ID_LBL_ARTIST, font_regular);
        let ctrl_lbl_media_src = make_child(hwnd, "STATIC", "Offline Metadata", 0, 0, 122, 328, 400, 18, ID_LBL_MEDIA_SRC, font_regular);

        let ctrl_btn_prev = make_child(hwnd, "BUTTON", "|< Prev", BS_PUSHBUTTON as u32 | WS_TABSTOP.0, 0, 122, 354, 85, 26, ID_BTN_PREV, font_regular);
        let ctrl_btn_playpause = make_child(hwnd, "BUTTON", "Play / Pause", BS_PUSHBUTTON as u32 | WS_TABSTOP.0, 0, 213, 354, 105, 26, ID_BTN_PLAYPAUSE, font_bold);
        let ctrl_btn_next = make_child(hwnd, "BUTTON", "Next >|", BS_PUSHBUTTON as u32 | WS_TABSTOP.0, 0, 324, 354, 85, 26, ID_BTN_NEXT, font_regular);
        apply_control_theme(ctrl_btn_prev, "DarkMode_Explorer", None);
        apply_control_theme(ctrl_btn_playpause, "DarkMode_Explorer", None);
        apply_control_theme(ctrl_btn_next, "DarkMode_Explorer", None);

        // System / Bottom bar
        let _ = make_child(hwnd, "STATIC", "System && Codec Hardware", 0, 0, 16, 414, 250, 20, 0, font_bold);
        let ctrl_chk_autostart = make_child(
            hwnd,
            "BUTTON",
            "Start on Windows Boot",
            BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0,
            0,
            16,
            438,
            195,
            22,
            ID_CHK_AUTOSTART,
            font_regular,
        );
        let ctrl_btn_rescan = make_child(
            hwnd,
            "BUTTON",
            "Rescan",
            BS_PUSHBUTTON as u32 | WS_TABSTOP.0,
            0,
            224,
            436,
            85,
            26,
            ID_BTN_RESCAN_DONGLE,
            font_regular,
        );
        let ctrl_btn_listen = make_child(
            hwnd,
            "BUTTON",
            "Pair / Listen",
            BS_PUSHBUTTON as u32 | WS_TABSTOP.0,
            0,
            315,
            436,
            115,
            26,
            ID_BTN_WINUSB_LISTEN,
            font_regular,
        );
        let ctrl_lbl_dongle = make_child(hwnd, "STATIC", "Dongle: scanning...", 0, 0, 16, 468, 516, 20, ID_LBL_DONGLE, font_regular);
        let ctrl_lbl_banner = make_child(hwnd, "STATIC", "Status: Ready", 0, 0, 16, 492, 395, 42, ID_LBL_BANNER, font_regular);
        let ctrl_btn_hide = make_child(hwnd, "BUTTON", "Hide to Tray", BS_PUSHBUTTON as u32 | WS_TABSTOP.0, 0, 422, 498, 110, 28, ID_BTN_HIDE, font_regular);
        apply_control_theme(ctrl_chk_autostart, "", Some(""));
        apply_control_theme(ctrl_btn_rescan, "DarkMode_Explorer", None);
        apply_control_theme(ctrl_btn_listen, "DarkMode_Explorer", None);
        apply_control_theme(ctrl_btn_hide, "DarkMode_Explorer", None);

        let selected_device_id = state.lock().unwrap().config.last_selected_device_id.clone();
        UI_CTX.with(|c| {
            *c.borrow_mut() = Some(Rc::new(UiContext {
                state: state.clone(),
                native_tx,
                media_tx,
                hfp_tx,
                winusb_tx,
                mut_state: RefCell::new(UiMutState {
                    tray_device_ids: Vec::new(),
                    list_device_ids: Vec::new(),
                    last_list_lines: Vec::new(),
                    last_sel_idx: -2,
                    last_art_sig: None,
                    selected_device_id,
                }),
                bg_brush,
                panel_brush,
                input_brush,
                border_pen,
                accent_pen,
                font_regular,
                font_bold,
                ctrl_list,
                ctrl_btn_connect,
                ctrl_btn_disconnect,
                ctrl_combo_backend,
                ctrl_combo_codec,
                ctrl_chk_incoming,
                ctrl_chk_autoconn,
                ctrl_chk_hfp,
                ctrl_chk_sync_vol,
                ctrl_lbl_dev_status,
                ctrl_lbl_hfp_status,
                ctrl_lbl_track,
                ctrl_lbl_artist,
                ctrl_lbl_media_src,
                ctrl_btn_playpause,
                ctrl_chk_autostart,
                ctrl_lbl_dongle,
                ctrl_lbl_banner,
            }));
        });

        add_tray_icon(hwnd, &state);
        refresh_ui(hwnd);

        if !start_minimized {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn refresh_ui(hwnd: HWND) {
    let Some(ctx) = get_ui_ctx() else {
        return;
    };

    update_tray_icon(hwnd, &ctx.state);

    let (devices, now_playing, dongle, banner, hfp_global, boot_enabled, cfg_devices) = {
        let g = ctx.state.lock().unwrap();
        (
            g.ordered_devices(),
            g.now_playing.clone(),
            g.dongle.clone(),
            g.status_banner.clone(),
            g.hfp_global_status.clone(),
            g.config.start_on_boot,
            g.config.devices.clone(),
        )
    };

    let art_sig = now_playing
        .art_bgra
        .as_ref()
        .map(|(w, h, px)| (*w, *h, px.len()));

    let (selected_id, list_lines, sel_idx, list_changed, art_changed) = {
        let mut ms = ctx.mut_state.borrow_mut();
        ms.list_device_ids.clear();
        if ms.selected_device_id.is_none() && !devices.is_empty() {
            ms.selected_device_id = Some(devices[0].id.clone());
        } else if let Some(ref cur) = ms.selected_device_id {
            if !devices.is_empty() && !devices.iter().any(|d| &d.id == cur) {
                ms.selected_device_id = Some(devices[0].id.clone());
            }
        }

        let mut lines = Vec::with_capacity(devices.len());
        let mut sel: isize = -1;
        for (i, d) in devices.iter().enumerate() {
            let tag = match d.status {
                ConnectionStatus::Connected => "[Connected]",
                ConnectionStatus::Connecting => "[Connecting]",
                ConnectionStatus::Listening => "[Ready]",
                ConnectionStatus::Cooldown => "[Cooldown]",
                ConnectionStatus::Disconnected => "[Offline]",
            };
            lines.push(format!("{tag} {}", d.name));
            ms.list_device_ids.push(d.id.clone());
            if ms.selected_device_id.as_deref() == Some(d.id.as_str()) {
                sel = i as isize;
            }
        }
        let lc = lines != ms.last_list_lines || sel != ms.last_sel_idx;
        if lc {
            ms.last_list_lines = lines.clone();
            ms.last_sel_idx = sel;
        }
        let ac = art_sig != ms.last_art_sig;
        if ac {
            ms.last_art_sig = art_sig;
        }
        (ms.selected_device_id.clone(), lines, sel, lc, ac)
    };

    unsafe {
        if list_changed {
            let _ = SendMessageW(ctx.ctrl_list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
            for line in &list_lines {
                let lw = wide(line);
                let _ = SendMessageW(ctx.ctrl_list, LB_ADDSTRING, WPARAM(0), LPARAM(lw.as_ptr() as isize));
            }
            if sel_idx >= 0 {
                let _ = SendMessageW(ctx.ctrl_list, LB_SETCURSEL, WPARAM(sel_idx as usize), LPARAM(0));
            }
        }

        let set_combo_if_changed = |combo: HWND, target_idx: usize| {
            let dropped = SendMessageW(combo, CB_GETDROPPEDSTATE, WPARAM(0), LPARAM(0)).0 != 0;
            if !dropped {
                let cur = SendMessageW(combo, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                if cur != target_idx as isize {
                    let _ = SendMessageW(combo, CB_SETCURSEL, WPARAM(target_idx), LPARAM(0));
                }
            }
        };

        let set_check_if_changed = |chk: HWND, checked: bool| {
            let want = if checked { BST_CHECKED.0 } else { BST_UNCHECKED.0 } as isize;
            let cur = SendMessageW(chk, BM_GETCHECK, WPARAM(0), LPARAM(0)).0;
            if cur != want {
                let _ = SendMessageW(chk, BM_SETCHECK, WPARAM(want as usize), LPARAM(0));
            }
        };

        // Selected device panel
        if let Some(sel_id) = selected_id.as_ref() {
            let dev = devices.iter().find(|d| &d.id == sel_id);
            let cfg = cfg_devices.get(sel_id).cloned().unwrap_or_default();
            let backend_idx = match cfg.backend {
                BackendKind::WindowsNative => 0usize,
                BackendKind::WinUsbDongle => 1usize,
            };
            set_combo_if_changed(ctx.ctrl_combo_backend, backend_idx);

            let codec_idx = PreferredCodec::ALL
                .iter()
                .position(|c| *c == cfg.preferred_codec)
                .unwrap_or(0);
            set_combo_if_changed(ctx.ctrl_combo_codec, codec_idx);

            set_check_if_changed(ctx.ctrl_chk_incoming, cfg.allow_incoming);
            set_check_if_changed(ctx.ctrl_chk_autoconn, cfg.auto_connect);
            set_check_if_changed(ctx.ctrl_chk_hfp, cfg.mic_passthrough_hfp);
            set_check_if_changed(ctx.ctrl_chk_sync_vol, cfg.sync_volume);

            if let Some(d) = dev {
                let codec_note = if cfg.backend == BackendKind::WindowsNative && !d.connected_via_winusb {
                    "SBC (Native Stack)"
                } else {
                    d.active_codec.as_str()
                };
                let sig_note = if d.status == ConnectionStatus::Connected {
                    if d.audio_signal_active {
                        " [Audio Active]"
                    } else {
                        " [Idle/Silent]"
                    }
                } else {
                    ""
                };
                set_ctrl_text(
                    ctx.ctrl_lbl_dev_status,
                    &format!("{} - {}{sig_note}", d.status.label(), codec_note),
                );
                set_ctrl_text(ctx.ctrl_lbl_hfp_status, &format!("HFP: {}", d.hfp_status));
            }
        } else {
            set_ctrl_text(ctx.ctrl_lbl_dev_status, "Pair your phone in Windows Bluetooth settings");
            set_ctrl_text(ctx.ctrl_lbl_hfp_status, &format!("HFP: {hfp_global}"));
        }

        let selected_backend = selected_id
            .as_ref()
            .and_then(|id| cfg_devices.get(id))
            .map(|c| c.backend)
            .unwrap_or(BackendKind::WindowsNative);

        // Now Playing
        if now_playing.has_session {
            let t = if now_playing.title.is_empty() {
                "Unknown Track"
            } else {
                now_playing.title.as_str()
            };
            let mut artist_line = now_playing.artist.clone();
            if !now_playing.album.is_empty() {
                if !artist_line.is_empty() {
                    artist_line.push_str(" - ");
                }
                artist_line.push_str(&now_playing.album);
            }
            if artist_line.is_empty() {
                artist_line = String::from("Unknown Artist");
            }
            let src_line = if let Some(pct) = dongle.synced_volume_pct {
                format!("{} | Vol: {pct}%", now_playing.source_label)
            } else {
                now_playing.source_label.clone()
            };
            set_ctrl_text(ctx.ctrl_lbl_track, t);
            set_ctrl_text(ctx.ctrl_lbl_artist, &artist_line);
            set_ctrl_text(ctx.ctrl_lbl_media_src, &src_line);
            set_ctrl_text(
                ctx.ctrl_btn_playpause,
                if now_playing.is_playing { "Pause" } else { "Play" },
            );
        } else {
            if selected_backend == BackendKind::WindowsNative {
                set_ctrl_text(ctx.ctrl_lbl_track, "No active Windows media session");
                set_ctrl_text(
                    ctx.ctrl_lbl_artist,
                    "Windows Native BT is audio-only (no AVRCP controls)",
                );
                set_ctrl_text(
                    ctx.ctrl_lbl_media_src,
                    "Switch Backend to WinUSB dongle for AVRCP & volume sync",
                );
            } else {
                let src_line = if let Some(pct) = dongle.synced_volume_pct {
                    format!("WinUSB AVRCP Offline Relay | Vol: {pct}%")
                } else {
                    String::from("WinUSB AVRCP Offline Relay")
                };
                set_ctrl_text(ctx.ctrl_lbl_track, "No active media");
                set_ctrl_text(ctx.ctrl_lbl_artist, "Waiting for phone media (WinUSB AVRCP)");
                set_ctrl_text(ctx.ctrl_lbl_media_src, &src_line);
            }
            set_ctrl_text(ctx.ctrl_btn_playpause, "Play / Pause");
        }

        set_check_if_changed(ctx.ctrl_chk_autostart, boot_enabled);
        set_ctrl_text(ctx.ctrl_lbl_dongle, &dongle.description);
        set_ctrl_text(ctx.ctrl_lbl_banner, &format!("Status: {banner}"));

        if art_changed {
            let art_rc = RECT {
                left: 26,
                top: 290,
                right: 102,
                bottom: 366,
            };
            let _ = InvalidateRect(hwnd, Some(&art_rc), true);
        }
    }
}

fn save_selected_device_change<F: FnOnce(&mut crate::config::DeviceConfig)>(
    ctx: &UiContext,
    f: F,
) -> Option<(String, BackendKind, crate::config::DeviceConfig)> {
    let sel_id = ctx.mut_state.borrow().selected_device_id.clone()?;
    let mut g = ctx.state.lock().unwrap();
    let dev_cfg = g.config.devices.entry(sel_id.clone()).or_default();
    f(dev_cfg);
    let updated = dev_cfg.clone();
    g.config.last_selected_device_id = Some(sel_id.clone());
    let _ = g.config.save();
    Some((sel_id, updated.backend, updated))
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => LRESULT(0),
        WM_APP_STATE_UPDATED => {
            refresh_ui(hwnd);
            LRESULT(0)
        }
        WM_APP_SHOW_WINDOW => {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd);
            LRESULT(0)
        }
        WM_TRAY_CALLBACK => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd);
            } else if ev == WM_RBUTTONUP {
                if let Some(ctx) = get_ui_ctx() {
                    let ids = show_tray_menu(hwnd, &ctx.state);
                    ctx.mut_state.borrow_mut().tray_device_ids = ids;
                }
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLORDLG => {
            let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
            let child = HWND(lparam.0 as *mut _);
            let (bk_col, brush) = if let Some(ctx) = get_ui_ctx() {
                if child == ctx.ctrl_lbl_track
                    || child == ctx.ctrl_lbl_artist
                    || child == ctx.ctrl_lbl_media_src
                {
                    (DARK_PANEL_COLOR, ctx.panel_brush)
                } else {
                    (DARK_BG_COLOR, ctx.bg_brush)
                }
            } else {
                (DARK_BG_COLOR, HBRUSH::default())
            };
            SetTextColor(hdc, DARK_TEXT_COLOR);
            SetBkColor(hdc, bk_col);
            SetBkMode(hdc, TRANSPARENT);
            LRESULT(brush.0 as isize)
        }
        WM_CTLCOLORLISTBOX | WM_CTLCOLOREDIT => {
            let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
            SetTextColor(hdc, DARK_TEXT_COLOR);
            SetBkColor(hdc, DARK_INPUT_COLOR);
            SetBkMode(hdc, TRANSPARENT);
            let brush = get_ui_ctx().map(|x| x.input_brush).unwrap_or_default();
            LRESULT(brush.0 as isize)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);

            if let Some(ctx) = get_ui_ctx() {
                let _ = FillRect(hdc, &rc, ctx.bg_brush);

                // Clean 1px monochrome dark dividers (no gradients)
                let old_pen = SelectObject(hdc, ctx.border_pen);
                let old_brush = SelectObject(hdc, ctx.panel_brush);

                // Now Playing flat container
                let _ = Rectangle(hdc, 16, 278, 532, 398);
                // Album art frame (76x76 at x=26, y=290)
                let _ = SelectObject(hdc, ctx.accent_pen);
                let _ = SelectObject(hdc, ctx.bg_brush);
                let _ = Rectangle(hdc, 26, 290, 102, 366);

                let art = ctx.state.lock().unwrap().now_playing.art_bgra.clone();
                if let Some((w, h, pixels)) = art {
                    let bmi = BITMAPINFO {
                        bmiHeader: BITMAPINFOHEADER {
                            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: w as i32,
                            biHeight: -(h as i32), // top-down DIB
                            biPlanes: 1,
                            biBitCount: 32,
                            biCompression: BI_RGB.0,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    let _ = StretchDIBits(
                        hdc,
                        27,
                        291,
                        74,
                        74,
                        0,
                        0,
                        w as i32,
                        h as i32,
                        Some(pixels.as_ptr() as *const _),
                        &bmi,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );
                } else {
                    // Draw crisp monochrome music note placeholder inside the album box
                    let note_brush = CreateSolidBrush(DARK_TEXT_COLOR);
                    let note_pen = CreatePen(PS_SOLID, 3, DARK_TEXT_COLOR);
                    let _ = SelectObject(hdc, note_pen);
                    let _ = SelectObject(hdc, note_brush);
                    let _ = MoveToEx(hdc, 54, 342, None);
                    let _ = LineTo(hdc, 54, 310);
                    let _ = LineTo(hdc, 78, 305);
                    let _ = LineTo(hdc, 78, 337);
                    let _ = Ellipse(hdc, 42, 336, 57, 348);
                    let _ = Ellipse(hdc, 66, 331, 81, 343);
                    let _ = DeleteObject(note_brush);
                    let _ = DeleteObject(note_pen);
                }

                // Bottom separator line
                let _ = SelectObject(hdc, ctx.border_pen);
                let _ = MoveToEx(hdc, 16, 406, None);
                let _ = LineTo(hdc, 532, 406);
                let _ = SelectObject(hdc, old_pen);
                let _ = SelectObject(hdc, old_brush);
            }

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as usize;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            let mut should_refresh = false;

            if let Some(ctx) = get_ui_ctx() {
                let tray_device_ids = ctx.mut_state.borrow().tray_device_ids.clone();
                match id {
                    x if x == ID_DEV_LIST as usize && code == LBN_SELCHANGE => {
                        should_refresh = true;
                        let sel = SendMessageW(ctx.ctrl_list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0 as isize;
                        let picked = {
                            let ms = ctx.mut_state.borrow();
                            if sel >= 0 && (sel as usize) < ms.list_device_ids.len() {
                                Some(ms.list_device_ids[sel as usize].clone())
                            } else {
                                None
                            }
                        };
                        if let Some(did) = picked {
                            ctx.mut_state.borrow_mut().selected_device_id = Some(did.clone());
                            let mut g = ctx.state.lock().unwrap();
                            g.config.last_selected_device_id = Some(did);
                            let _ = g.config.save();
                        }
                    }
                    x if x == ID_BTN_CONNECT as usize => {
                        should_refresh = true;
                        let selected = ctx.mut_state.borrow().selected_device_id.clone();
                        if let Some(sel_id) = selected {
                            let (mut cfg, auto_switch_winusb) = {
                                let g = ctx.state.lock().unwrap();
                                let cfg = g.config.devices.get(&sel_id).cloned().unwrap_or_default();
                                let is_present =
                                    g.devices.get(&sel_id).map(|d| d.is_present).unwrap_or(false);
                                let should_auto = cfg.backend == BackendKind::WindowsNative
                                    && g.dongle.detected
                                    && !is_present;
                                (cfg, should_auto)
                            };
                            if auto_switch_winusb {
                                cfg.backend = BackendKind::WinUsbDongle;
                                let mut g = ctx.state.lock().unwrap();
                                let entry = g.config.devices.entry(sel_id.clone()).or_default();
                                entry.backend = BackendKind::WinUsbDongle;
                                let _ = g.config.save();
                            }
                            match cfg.backend {
                                BackendKind::WindowsNative => {
                                    let _ = ctx.native_tx.send(NativeCommand::Connect(sel_id));
                                }
                                BackendKind::WinUsbDongle => {
                                    let _ = ctx.winusb_tx.send(WinUsbCommand::Connect {
                                        device_id: sel_id,
                                        mac_address: cfg.mac_address,
                                        preferred_codec: cfg.preferred_codec,
                                        sync_volume: cfg.sync_volume,
                                    });
                                }
                            }
                        }
                    }
                    x if x == ID_BTN_QUICK_DISCONNECT as usize || x == CMD_QUICK_DISCONNECT => {
                        should_refresh = true;
                        let _ = ctx.native_tx.send(NativeCommand::QuickDisconnectAll);
                        let _ = ctx.winusb_tx.send(WinUsbCommand::DisconnectAll);
                        let _ = ctx.hfp_tx.send(HfpCommand::DisconnectAll);
                    }
                    x if x == ID_BTN_RESTART_AUDIO as usize || x == CMD_RESTART_AUDIO => {
                        should_refresh = true;
                        let selected = ctx.mut_state.borrow().selected_device_id.clone();
                        let (use_winusb, target_id) = {
                            let g = ctx.state.lock().unwrap();
                            let tid = selected.or_else(|| {
                                g.devices
                                    .values()
                                    .find(|d| d.status == ConnectionStatus::Connected)
                                    .map(|d| d.id.clone())
                            });
                            let via_winusb = g.dongle.connected_mac.is_some()
                                || tid.as_ref().is_some_and(|id| {
                                    g.devices.get(id).is_some_and(|d| d.connected_via_winusb)
                                        || g.config
                                            .devices
                                            .get(id)
                                            .is_some_and(|c| c.backend == BackendKind::WinUsbDongle)
                                });
                            (via_winusb, tid)
                        };
                        if use_winusb {
                            let _ = ctx.winusb_tx.send(WinUsbCommand::RestartAudio);
                        } else if let Some(sel_id) = target_id {
                            let _ = ctx.native_tx.send(NativeCommand::RestartAudio(sel_id));
                        }
                    }
                    x if x == ID_COMBO_BACKEND as usize && code == CBN_SELCHANGE => {
                        should_refresh = true;
                        let idx = SendMessageW(ctx.ctrl_combo_backend, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                        let backend = if idx == 1 {
                            BackendKind::WinUsbDongle
                        } else {
                            BackendKind::WindowsNative
                        };
                        let _ = save_selected_device_change(&ctx, |d| d.backend = backend);
                        let _ = ctx.native_tx.send(NativeCommand::RefreshPolicies);
                    }
                    x if x == ID_COMBO_CODEC as usize && code == CBN_SELCHANGE => {
                        should_refresh = true;
                        let idx = SendMessageW(ctx.ctrl_combo_codec, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 as usize;
                        if let Some(&codec) = PreferredCodec::ALL.get(idx) {
                            let _ = save_selected_device_change(&ctx, |d| d.preferred_codec = codec);
                            let _ = ctx.winusb_tx.send(WinUsbCommand::SetPreferredCodec(codec));
                        }
                    }
                    x if x == ID_CHK_INCOMING as usize => {
                        should_refresh = true;
                        let checked = SendMessageW(ctx.ctrl_chk_incoming, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == BST_CHECKED.0 as isize;
                        let _ = save_selected_device_change(&ctx, |d| d.allow_incoming = checked);
                        let _ = ctx.native_tx.send(NativeCommand::RefreshPolicies);
                    }
                    x if x == ID_CHK_AUTOCONN as usize => {
                        should_refresh = true;
                        let checked = SendMessageW(ctx.ctrl_chk_autoconn, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == BST_CHECKED.0 as isize;
                        let _ = save_selected_device_change(&ctx, |d| d.auto_connect = checked);
                        let _ = ctx.native_tx.send(NativeCommand::RefreshPolicies);
                    }
                    x if x == ID_CHK_HFP as usize => {
                        should_refresh = true;
                        let checked = SendMessageW(ctx.ctrl_chk_hfp, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == BST_CHECKED.0 as isize;
                        if let Some((did, _, _)) = save_selected_device_change(&ctx, |d| d.mic_passthrough_hfp = checked) {
                            let (cid, is_conn) = {
                                let g = ctx.state.lock().unwrap();
                                g.devices
                                    .get(&did)
                                    .map(|d| (d.container_id.clone(), d.status == ConnectionStatus::Connected))
                                    .unwrap_or_default()
                            };
                            let _ = ctx.hfp_tx.send(HfpCommand::SyncDevice {
                                device_id: did,
                                container_id: cid,
                                enable: checked && is_conn,
                            });
                        }
                    }
                    x if x == ID_CHK_SYNC_VOL as usize => {
                        should_refresh = true;
                        let checked = SendMessageW(ctx.ctrl_chk_sync_vol, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == BST_CHECKED.0 as isize;
                        let _ = save_selected_device_change(&ctx, |d| d.sync_volume = checked);
                        let _ = ctx.winusb_tx.send(WinUsbCommand::SetVolumeSync(checked));
                    }
                    x if x == ID_BTN_RESCAN_DONGLE as usize => {
                        should_refresh = true;
                        let _ = ctx.winusb_tx.send(WinUsbCommand::RescanDongle);
                    }
                    x if x == ID_BTN_WINUSB_LISTEN as usize => {
                        should_refresh = true;
                        let selected = ctx.mut_state.borrow().selected_device_id.clone();
                        let cfg = selected
                            .and_then(|id| ctx.state.lock().unwrap().config.devices.get(&id).cloned())
                            .unwrap_or_default();
                        let _ = ctx.winusb_tx.send(WinUsbCommand::Listen {
                            preferred_codec: cfg.preferred_codec,
                            sync_volume: cfg.sync_volume,
                        });
                    }
                    x if x == ID_BTN_PLAYPAUSE as usize || x == CMD_MEDIA_PLAY_PAUSE => {
                        should_refresh = true;
                        let _ = ctx.media_tx.send(MediaCommand::PlayPause);
                    }
                    x if x == ID_BTN_NEXT as usize || x == CMD_MEDIA_NEXT => {
                        should_refresh = true;
                        let _ = ctx.media_tx.send(MediaCommand::Next);
                    }
                    x if x == ID_BTN_PREV as usize || x == CMD_MEDIA_PREV => {
                        should_refresh = true;
                        let _ = ctx.media_tx.send(MediaCommand::Previous);
                    }
                    x if x == ID_CHK_AUTOSTART as usize || x == CMD_TOGGLE_AUTOSTART => {
                        should_refresh = true;
                        let new_val = if id == ID_CHK_AUTOSTART as usize {
                            SendMessageW(ctx.ctrl_chk_autostart, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == BST_CHECKED.0 as isize
                        } else {
                            !ctx.state.lock().unwrap().config.start_on_boot
                        };
                        if autostart::set_start_on_boot(new_val).is_ok() {
                            let mut g = ctx.state.lock().unwrap();
                            g.config.start_on_boot = new_val;
                            let _ = g.config.save();
                        }
                    }
                    x if x == ID_BTN_HIDE as usize => {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                    CMD_OPEN_WINDOW => {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                        let _ = ShowWindow(hwnd, SW_SHOW);
                        let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd);
                    }
                    CMD_EXIT => {
                        let _ = ctx.native_tx.send(NativeCommand::QuickDisconnectAll);
                        let _ = ctx.winusb_tx.send(WinUsbCommand::DisconnectAll);
                        let _ = ctx.hfp_tx.send(HfpCommand::DisconnectAll);
                        remove_tray_icon(hwnd);
                        let _ = DestroyWindow(hwnd);
                    }
                    x if x >= CMD_DEVICE_BASE && x < CMD_DEVICE_BASE + tray_device_ids.len() => {
                        should_refresh = true;
                        let did = tray_device_ids[x - CMD_DEVICE_BASE].clone();
                        let (is_conn, mut cfg, auto_switch_winusb) = {
                            let g = ctx.state.lock().unwrap();
                            let c = g
                                .devices
                                .get(&did)
                                .map(|d| d.status == ConnectionStatus::Connected)
                                .unwrap_or(false);
                            let is_present =
                                g.devices.get(&did).map(|d| d.is_present).unwrap_or(false);
                            let cfg = g.config.devices.get(&did).cloned().unwrap_or_default();
                            let should_auto = cfg.backend == BackendKind::WindowsNative
                                && g.dongle.detected
                                && !is_present;
                            (c, cfg, should_auto)
                        };
                        if is_conn {
                            let _ = ctx.native_tx.send(NativeCommand::DisconnectDevice(did));
                            let _ = ctx.winusb_tx.send(WinUsbCommand::DisconnectAll);
                        } else {
                            if auto_switch_winusb {
                                cfg.backend = BackendKind::WinUsbDongle;
                                let mut g = ctx.state.lock().unwrap();
                                let entry = g.config.devices.entry(did.clone()).or_default();
                                entry.backend = BackendKind::WinUsbDongle;
                                let _ = g.config.save();
                            }
                            if cfg.backend == BackendKind::WinUsbDongle {
                                let _ = ctx.winusb_tx.send(WinUsbCommand::Connect {
                                    device_id: did,
                                    mac_address: cfg.mac_address,
                                    preferred_codec: cfg.preferred_codec,
                                    sync_volume: cfg.sync_volume,
                                });
                            } else {
                                let _ = ctx.native_tx.send(NativeCommand::Connect(did));
                            }
                        }
                    }
                    _ => {}
                }
            }

            if should_refresh {
                refresh_ui(hwnd);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_DESTROY => {
            crate::events::set_ui_hwnd(0);
            remove_tray_icon(hwnd);
            UI_CTX.with(|c| {
                c.borrow_mut().take();
            });
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
