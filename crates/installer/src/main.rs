#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{COLORREF, ERROR_FILE_NOT_FOUND, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateFontW, CreateSolidBrush, DeleteObject, SetBkColor, SetBkMode, SetTextColor, HBRUSH, HFONT, TRANSPARENT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::UI::Controls::BST_CHECKED;
use windows::Win32::UI::Shell::{
    IShellLinkW, SHChangeNotify, ShellExecuteW, ShellLink, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GetWindowTextW,
    LoadCursorW, LoadImageW, MessageBoxW, PostQuitMessage, RegisterClassW, SendMessageW,
    SetWindowTextW, ShowWindow, TranslateMessage, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX,
    BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, HICON, IDC_ARROW, IMAGE_ICON,
    LR_DEFAULTSIZE, LR_SHARED, MB_ICONINFORMATION, MB_OK, MSG, SW_HIDE, SW_SHOW, WINDOW_EX_STYLE,
    WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORBTN, WM_CTLCOLORDLG, WM_CTLCOLORSTATIC,
    WM_DESTROY, WM_SETFONT, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_MINIMIZEBOX,
    WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

const BUNDLED_APP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/bundled_app.exe"));
const BUNDLED_BUNDLE_ZIP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/bundled_app.zip"));
const BUNDLED_ICO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/bundled_icon.ico"));
const BUNDLED_PNG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/bundled_icon.png"));
const BUNDLED_MANIFEST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/bundled_manifest.xml"));

const UNINSTALL_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\A2DPAudioSink";
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VAL: &str = "A2DPAudioSink";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const ID_EDIT_DIR: i32 = 101;
const ID_CHK_DESKTOP: i32 = 102;
const ID_CHK_BOOT: i32 = 103;
const ID_CHK_SPARSE: i32 = 104;
const ID_CHK_LAUNCH: i32 = 105;
const ID_BTN_INSTALL: i32 = 106;
const ID_BTN_CLOSE: i32 = 107;
const ID_LBL_STATUS: i32 = 108;

struct SetupUi {
    white_brush: HBRUSH,
    font_regular: HFONT,
    font_bold: HFONT,
    edit_dir: HWND,
    chk_desktop: HWND,
    chk_boot: HWND,
    chk_sparse: HWND,
    chk_launch: HWND,
    btn_install: HWND,
    lbl_status: HWND,
}

impl Drop for SetupUi {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.white_brush);
            let _ = DeleteObject(self.font_regular);
            let _ = DeleteObject(self.font_bold);
        }
    }
}

thread_local! {
    static SETUP_UI: RefCell<Option<Rc<SetupUi>>> = const { RefCell::new(None) };
}

fn get_setup_ui() -> Option<Rc<SetupUi>> {
    SETUP_UI.with(|c| c.borrow().clone())
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn default_install_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Programs").join("A2DPAudioSink")
}

fn shortcut_path(in_start_menu: bool, name: &str) -> PathBuf {
    if in_start_menu {
        let appdata = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        appdata
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join(name)
    } else {
        let profile = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        profile.join("Desktop").join(name)
    }
}

fn start_menu_shortcut_path() -> PathBuf {
    shortcut_path(true, "BT Bridge.lnk")
}

fn desktop_shortcut_path() -> PathBuf {
    shortcut_path(false, "BT Bridge.lnk")
}

fn create_shortcut(lnk_path: &Path, target: &Path, args: &str, icon: &Path) -> Result<(), String> {
    if let Some(parent) = lnk_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("CoCreateInstance ShellLink failed: {e}"))?;

        let target_w = wide(&target.to_string_lossy());
        let args_w = wide(args);
        let icon_w = wide(&icon.to_string_lossy());
        let dir_w = wide(
            &target
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default(),
        );

        link.SetPath(PCWSTR(target_w.as_ptr()))
            .map_err(|e| format!("SetPath failed: {e}"))?;
        link.SetArguments(PCWSTR(args_w.as_ptr()))
            .map_err(|e| format!("SetArguments failed: {e}"))?;
        link.SetWorkingDirectory(PCWSTR(dir_w.as_ptr()))
            .map_err(|e| format!("SetWorkingDirectory failed: {e}"))?;
        link.SetIconLocation(PCWSTR(icon_w.as_ptr()), 0)
            .map_err(|e| format!("SetIconLocation failed: {e}"))?;

        let persist: IPersistFile = link
            .cast()
            .map_err(|e| format!("IPersistFile cast failed: {e}"))?;
        let lnk_w = wide(&lnk_path.to_string_lossy());
        persist
            .Save(PCWSTR(lnk_w.as_ptr()), true)
            .map_err(|e| format!("Shortcut Save failed: {e}"))?;
        CoUninitialize();
        Ok(())
    }
}

fn write_reg_sz(hkey: HKEY, name: &str, value: &str) -> Result<(), String> {
    let nw = wide(name);
    let vw = wide(value);
    unsafe {
        let bytes = std::slice::from_raw_parts(vw.as_ptr() as *const u8, vw.len() * 2);
        RegSetValueExW(hkey, PCWSTR(nw.as_ptr()), 0, REG_SZ, Some(bytes))
            .ok()
            .map_err(|e| format!("RegSetValueExW({name}) failed: {e}"))
    }
}

fn write_reg_dword(hkey: HKEY, name: &str, value: u32) -> Result<(), String> {
    let nw = wide(name);
    unsafe {
        let bytes = &value.to_le_bytes();
        RegSetValueExW(hkey, PCWSTR(nw.as_ptr()), 0, REG_DWORD, Some(bytes))
            .ok()
            .map_err(|e| format!("RegSetValueExW({name}) failed: {e}"))
    }
}

#[derive(Clone, Debug)]
struct InstallOpts {
    install_dir: PathBuf,
    create_desktop_shortcut: bool,
    start_on_boot: bool,
    register_sparse: bool,
    launch_after: bool,
}

fn extract_bundle_zip(zip_bytes: &[u8], dest_dir: &Path) -> Result<bool, String> {
    if zip_bytes == b"PLACEHOLDER_STUB" || zip_bytes.len() < 4 || &zip_bytes[..2] != b"PK" {
        return Ok(false);
    }
    let cursor = std::io::Cursor::new(zip_bytes);
    let mut archive =
        zip::ZipArchive::new(cursor).map_err(|e| format!("Invalid app-bundle.zip: {e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("Zip entry {i} error: {e}"))?;
        let Some(rel_path) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            continue;
        };
        let out_path = dest_dir.join(rel_path);
        if entry.is_dir() {
            fs::create_dir_all(&out_path)
                .map_err(|e| format!("Failed creating dir {}: {e}", out_path.display()))?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed creating parent {}: {e}", parent.display()))?;
            }
            let mut out_file = fs::File::create(&out_path)
                .map_err(|e| format!("Failed creating {}: {e}", out_path.display()))?;
            std::io::copy(&mut entry, &mut out_file)
                .map_err(|e| format!("Failed extracting {}: {e}", out_path.display()))?;
        }
    }
    Ok(true)
}

fn perform_install(opts: &InstallOpts) -> Result<String, String> {
    // Stop any running instances silently before overwriting
    for proc_name in ["A2dpAudioSink.UI.exe", "a2dp-audio-sink-core.exe", "a2dp-audio-sink.exe"] {
        let _ = Command::new("taskkill")
            .args(["/IM", proc_name, "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }

    fs::create_dir_all(&opts.install_dir)
        .map_err(|e| format!("Failed to create install dir: {e}"))?;
    let assets_dir = opts.install_dir.join("assets");
    fs::create_dir_all(&assets_dir)
        .map_err(|e| format!("Failed to create assets dir: {e}"))?;

    let used_bundle = extract_bundle_zip(BUNDLED_BUNDLE_ZIP, &opts.install_dir)?;
    let ui_exe = opts.install_dir.join("A2dpAudioSink.UI.exe");
    let exe_path = if used_bundle && ui_exe.exists() {
        ui_exe
    } else {
        let legacy = opts.install_dir.join("a2dp-audio-sink.exe");
        fs::write(&legacy, BUNDLED_APP).map_err(|e| format!("Write exe failed: {e}"))?;
        legacy
    };
    let ico_path = opts.install_dir.join("icon.ico");
    let link_ico_path = opts.install_dir.join("bt_bridge_icon.ico");
    let png_path = assets_dir.join("icon.png");
    let manifest_path = opts.install_dir.join("AppxManifest.xml");
    let uninstall_path = opts.install_dir.join("uninstall.exe");

    fs::write(&ico_path, BUNDLED_ICO).map_err(|e| format!("Write icon.ico failed: {e}"))?;
    fs::write(&link_ico_path, BUNDLED_ICO)
        .map_err(|e| format!("Write bt_bridge_icon.ico failed: {e}"))?;
    fs::write(&png_path, BUNDLED_PNG).map_err(|e| format!("Write icon.png failed: {e}"))?;
    fs::write(&manifest_path, BUNDLED_MANIFEST)
        .map_err(|e| format!("Write AppxManifest.xml failed: {e}"))?;

    let self_exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    if self_exe != uninstall_path {
        fs::copy(&self_exe, &uninstall_path)
            .map_err(|e| format!("Copy uninstaller failed: {e}"))?;
    }

    // Remove legacy A2DP Audio Sink shortcuts when upgrading to BT Bridge
    let _ = fs::remove_file(shortcut_path(true, "A2DP Audio Sink.lnk"));
    let _ = fs::remove_file(shortcut_path(false, "A2DP Audio Sink.lnk"));

    create_shortcut(&start_menu_shortcut_path(), &exe_path, "", &link_ico_path)?;
    if opts.create_desktop_shortcut {
        let _ = create_shortcut(&desktop_shortcut_path(), &exe_path, "", &link_ico_path);
    }
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }

    // Write HKCU Uninstall entry
    unsafe {
        let subkey = wide(UNINSTALL_KEY);
        let mut hkey = HKEY::default();
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
        .ok()
        .map_err(|e| format!("RegCreateKeyExW Uninstall failed: {e}"))?;

        let uninstall_cmd = format!("\"{}\" --uninstall", uninstall_path.display());
        let res: Result<(), String> = (|| {
            write_reg_sz(hkey, "DisplayName", "BT Bridge")?;
            write_reg_sz(hkey, "Publisher", "Jaiden051")?;
            write_reg_sz(hkey, "DisplayVersion", env!("CARGO_PKG_VERSION"))?;
            write_reg_sz(hkey, "DisplayIcon", &link_ico_path.to_string_lossy())?;
            write_reg_sz(hkey, "InstallLocation", &opts.install_dir.to_string_lossy())?;
            write_reg_sz(hkey, "UninstallString", &uninstall_cmd)?;
            write_reg_dword(hkey, "NoModify", 1)?;
            write_reg_dword(hkey, "NoRepair", 1)?;
            Ok(())
        })();
        let _ = RegCloseKey(hkey);
        res?;
    }

    // Start on Boot
    unsafe {
        let subkey = wide(RUN_KEY);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_WRITE,
            &mut hkey,
        )
        .is_ok()
        {
            if opts.start_on_boot {
                let cmd = format!("\"{}\" --minimized", exe_path.display());
                let _ = write_reg_sz(hkey, RUN_VAL, &cmd);
            } else {
                let vn = wide(RUN_VAL);
                let _ = RegDeleteValueW(hkey, PCWSTR(vn.as_ptr()));
            }
            let _ = RegCloseKey(hkey);
        }
    }

    let mut note = format!("Installed to {}", opts.install_dir.display());
    if opts.register_sparse {
        let ps = format!(
            "New-Item -Path 'HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\AppModelUnlock' -Force | Out-Null; Set-ItemProperty -Path 'HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\AppModelUnlock' -Name 'AllowDevelopmentWithoutDevLicense' -Value 1 -Type DWord; Add-AppxPackage -Register '{}' -ExternalLocation '{}' -ForceApplicationShutdown",
            manifest_path.display(),
            opts.install_dir.display()
        );
        let verb = wide("runas");
        let file = wide("powershell.exe");
        let params = wide(&format!("-NoProfile -ExecutionPolicy Bypass -Command \"{ps}\""));
        unsafe {
            let h = ShellExecuteW(
                None,
                PCWSTR(verb.as_ptr()),
                PCWSTR(file.as_ptr()),
                PCWSTR(params.as_ptr()),
                PCWSTR::null(),
                SW_HIDE,
            );
            if (h.0 as isize) <= 32 {
                note.push_str(" (Sparse Package UAC cancelled/failed; A2DP works unpackaged)");
            } else {
                note.push_str(" + Sparse Package registration invoked");
            }
        }
    }

    if opts.launch_after {
        let _ = Command::new(&exe_path).spawn();
    }

    Ok(note)
}

fn perform_uninstall(silent: bool, install_dir_override: Option<PathBuf>) -> Result<String, String> {
    for proc_name in ["A2dpAudioSink.UI.exe", "a2dp-audio-sink-core.exe", "a2dp-audio-sink.exe"] {
        let _ = Command::new("taskkill")
            .args(["/IM", proc_name, "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }

    // Remove Start on Boot & Uninstall registry entries
    unsafe {
        let rk = wide(RUN_KEY);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(rk.as_ptr()), 0, KEY_WRITE, &mut hkey).is_ok() {
            let vn = wide(RUN_VAL);
            let err = RegDeleteValueW(hkey, PCWSTR(vn.as_ptr()));
            let _ = (err, ERROR_FILE_NOT_FOUND);
            let _ = RegCloseKey(hkey);
        }
        let uk = wide(UNINSTALL_KEY);
        let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(uk.as_ptr()));
    }

    let _ = fs::remove_file(start_menu_shortcut_path());
    let _ = fs::remove_file(desktop_shortcut_path());
    let _ = fs::remove_file(shortcut_path(true, "A2DP Audio Sink.lnk"));
    let _ = fs::remove_file(shortcut_path(false, "A2DP Audio Sink.lnk"));

    // Best-effort Sparse Package cleanup
    let _ = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-Command",
            "Get-AppxPackage -Name 'Jaiden051.A2DPAudioSink' | Remove-AppxPackage",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    let dir = install_dir_override.unwrap_or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|x| x.to_path_buf()))
            .unwrap_or_else(default_install_dir)
    });

    for rel in [
        "a2dp-audio-sink.exe",
        "icon.ico",
        "bt_bridge_icon.ico",
        "AppxManifest.xml",
        "assets\\icon.png",
    ] {
        let _ = fs::remove_file(dir.join(rel));
    }
    let _ = fs::remove_dir(dir.join("assets"));
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }

    // Move CWD out of install dir so rmdir doesn't hit a working-directory lock, then delete self.
    // Use raw_arg so cmd.exe receives clean quotes without Rust's CRT backslash-escaping.
    let _ = std::env::set_current_dir(std::env::temp_dir());
    let cmd = format!("/C ping 127.0.0.1 -n 3 >NUL & rmdir /S /Q \"{}\"", dir.display());
    let _ = Command::new("cmd.exe")
        .raw_arg(&cmd)
        .current_dir(std::env::temp_dir())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();

    if !silent {
        let msg = wide("BT Bridge has been uninstalled.");
        let ttl = wide("BT Bridge Uninstall");
        unsafe {
            let _ = MessageBoxW(None, PCWSTR(msg.as_ptr()), PCWSTR(ttl.as_ptr()), MB_OK | MB_ICONINFORMATION);
        }
    }

    Ok(format!("Uninstalled from {}", dir.display()))
}

fn make_child(
    parent: HWND,
    class: &str,
    text: &str,
    style: u32,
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
            WINDOW_EX_STYLE(0),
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

fn run_setup_gui(initial_dir: PathBuf) {
    unsafe {
        let hmod = GetModuleHandleW(None).unwrap_or_default();
        let cls = wide("A2DPAudioSinkSetupWnd");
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

        let white_brush = CreateSolidBrush(COLORREF(0x00FFFFFF));
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(setup_wnd_proc),
            hInstance: HINSTANCE(hmod.0),
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: white_brush,
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let face = wide("Segoe UI");
        let font_regular = CreateFontW(15, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, PCWSTR(face.as_ptr()));
        let font_bold = CreateFontW(17, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, PCWSTR(face.as_ptr()));

        let title = wide("BT Bridge Setup");
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            470,
            340,
            None,
            None,
            HINSTANCE(hmod.0),
            None,
        )
        .expect("CreateWindowExW setup");

        let _ = make_child(hwnd, "STATIC", concat!("Install BT Bridge (v", env!("CARGO_PKG_VERSION"), ")"), 0, 20, 16, 420, 24, 0, font_bold);
        let _ = make_child(hwnd, "STATIC", "Destination Folder:", 0, 20, 48, 200, 20, 0, font_regular);
        let edit_dir = make_child(
            hwnd,
            "EDIT",
            &initial_dir.to_string_lossy(),
            WS_BORDER.0 | WS_TABSTOP.0,
            20,
            70,
            415,
            24,
            ID_EDIT_DIR,
            font_regular,
        );
        let chk_desktop = make_child(
            hwnd,
            "BUTTON",
            "Create Desktop Shortcut",
            BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0,
            20,
            106,
            300,
            22,
            ID_CHK_DESKTOP,
            font_regular,
        );
        let chk_boot = make_child(
            hwnd,
            "BUTTON",
            "Start BT Bridge on Windows Boot",
            BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0,
            20,
            132,
            320,
            22,
            ID_CHK_BOOT,
            font_regular,
        );
        let chk_sparse = make_child(
            hwnd,
            "BUTTON",
            "Register Sparse Package for Call Mic Passthrough (Admin + Dev Mode)",
            BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0,
            20,
            158,
            420,
            22,
            ID_CHK_SPARSE,
            font_regular,
        );
        let chk_launch = make_child(
            hwnd,
            "BUTTON",
            "Launch BT Bridge after install",
            BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0,
            20,
            184,
            300,
            22,
            ID_CHK_LAUNCH,
            font_regular,
        );

        let _ = SendMessageW(chk_desktop, BM_SETCHECK, WPARAM(BST_CHECKED.0 as usize), LPARAM(0));
        let _ = SendMessageW(chk_launch, BM_SETCHECK, WPARAM(BST_CHECKED.0 as usize), LPARAM(0));

        let lbl_status = make_child(
            hwnd,
            "STATIC",
            "Ready to install. No helper app needed on your phone.",
            0,
            20,
            218,
            415,
            34,
            ID_LBL_STATUS,
            font_regular,
        );
        let btn_install = make_child(
            hwnd,
            "BUTTON",
            "Install",
            BS_PUSHBUTTON as u32 | WS_TABSTOP.0,
            225,
            260,
            100,
            28,
            ID_BTN_INSTALL,
            font_bold,
        );
        let _ = make_child(
            hwnd,
            "BUTTON",
            "Close",
            BS_PUSHBUTTON as u32 | WS_TABSTOP.0,
            335,
            260,
            100,
            28,
            ID_BTN_CLOSE,
            font_regular,
        );

        SETUP_UI.with(|c| {
            *c.borrow_mut() = Some(Rc::new(SetupUi {
                white_brush,
                font_regular,
                font_bold,
                edit_dir,
                chk_desktop,
                chk_boot,
                chk_sparse,
                chk_launch,
                btn_install,
                lbl_status,
            }));
        });

        let _ = ShowWindow(hwnd, SW_SHOW);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn setup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => LRESULT(0),
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLORDLG => {
            let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
            SetTextColor(hdc, COLORREF(0x00000000));
            SetBkColor(hdc, COLORREF(0x00FFFFFF));
            SetBkMode(hdc, TRANSPARENT);
            let br = get_setup_ui().map(|x| x.white_brush).unwrap_or_default();
            LRESULT(br.0 as isize)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as i32;
            if id == ID_BTN_CLOSE {
                let _ = DestroyWindow(hwnd);
            } else if id == ID_BTN_INSTALL {
                if let Some(ui) = get_setup_ui() {
                    let mut buf = [0u16; 512];
                    let len = GetWindowTextW(ui.edit_dir, &mut buf) as usize;
                    let dir_str = String::from_utf16_lossy(&buf[..len]);
                    let opts = InstallOpts {
                        install_dir: PathBuf::from(dir_str),
                        create_desktop_shortcut: SendMessageW(ui.chk_desktop, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == BST_CHECKED.0 as isize,
                        start_on_boot: SendMessageW(ui.chk_boot, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == BST_CHECKED.0 as isize,
                        register_sparse: SendMessageW(ui.chk_sparse, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == BST_CHECKED.0 as isize,
                        launch_after: SendMessageW(ui.chk_launch, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == BST_CHECKED.0 as isize,
                    };
                    let msg_txt = match perform_install(&opts) {
                        Ok(ok) => {
                            let done_w = wide("Installed");
                            let _ = SetWindowTextW(ui.btn_install, PCWSTR(done_w.as_ptr()));
                            ok
                        }
                        Err(e) => format!("Install error: {e}"),
                    };
                    let w = wide(&msg_txt);
                    let _ = SetWindowTextW(ui.lbl_status, PCWSTR(w.as_ptr()));
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            SETUP_UI.with(|c| {
                c.borrow_mut().take();
            });
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let silent = args.iter().any(|a| a == "--silent");
    let exe_name = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|s| s.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    let is_uninstall = args.iter().any(|a| a == "--uninstall") || exe_name == "uninstall.exe";
    let register_sparse = args.iter().any(|a| a == "--register-sparse");

    let mut install_dir = None;
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--install-dir" && i + 1 < args.len() {
            install_dir = Some(PathBuf::from(&args[i + 1]));
            i += 2;
        } else {
            i += 1;
        }
    }

    if is_uninstall {
        if let Err(e) = perform_uninstall(silent, install_dir) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }

    let dir = install_dir.unwrap_or_else(default_install_dir);
    if silent {
        let opts = InstallOpts {
            install_dir: dir,
            create_desktop_shortcut: desktop_shortcut_path().exists()
                || shortcut_path(false, "A2DP Audio Sink.lnk").exists(),
            start_on_boot: false,
            register_sparse,
            launch_after: false,
        };
        if let Err(e) = perform_install(&opts) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }

    run_setup_gui(dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_dir_ends_with_app_name() {
        let d = default_install_dir();
        assert_eq!(
            d.file_name().and_then(|s| s.to_str()),
            Some("A2DPAudioSink")
        );
    }
}
