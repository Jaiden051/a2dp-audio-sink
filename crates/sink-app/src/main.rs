#![cfg_attr(not(test), windows_subsystem = "windows")]

mod a2dp_audio_diag;
mod autostart;
mod bridge;
mod config;
mod events;
mod hfp;
mod media_smtc;
mod native_a2dp;
mod tray;
mod ui;
mod volume_sync;
mod winusb_bt;

use config::AppConfig;
use events::{SharedState, WM_APP_SHOW_WINDOW};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::{Arc, Mutex};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, LPARAM, WPARAM};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn run_self_test() -> i32 {
    println!("A2DP Audio Sink --self-test");
    match native_a2dp::probe_device_selector() {
        Ok(sel) => println!("OK: AudioPlaybackConnection selector: {sel}"),
        Err(e) => {
            eprintln!("FAIL: AudioPlaybackConnection selector: {e}");
            return 1;
        }
    }
    match media_smtc::probe_smtc_manager() {
        Ok(n) => println!("OK: SMTC SessionManager active sessions: {n}"),
        Err(e) => {
            eprintln!("FAIL: SMTC SessionManager: {e}");
            return 2;
        }
    }
    println!("OK: HFP status: {}", hfp::probe_hfp_status());
    let dongle = winusb_bt::dongle::scan_winusb_dongle();
    println!("OK: WinUSB scan: {} (detected={})", dongle.description, dongle.detected);
    println!(
        "OK: System volume (AVRCP): {:?}",
        volume_sync::get_system_volume_avrcp()
    );
    println!("OK: Start-on-boot enabled: {}", autostart::is_start_on_boot_enabled());
    for line in native_a2dp::probe_paired_a2dp_devices() {
        println!("OK: Paired A2DP: {line}");
    }
    for line in a2dp_audio_diag::probe_capture_endpoints_summary() {
        println!("OK: Capture endpoint: {line}");
    }
    0
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--probe-winusb") {
        match winusb_bt::probe_winusb_controller() {
            Ok(msg) => {
                println!("OK: WinUSB probe: {msg}");
                std::process::exit(0);
            }
            Err(err) => {
                eprintln!("FAIL: WinUSB probe: {err}");
                std::process::exit(1);
            }
        }
    }
    if args.iter().any(|a| a == "--self-test") {
        std::process::exit(run_self_test());
    }

    let bridge_mode = args.iter().any(|a| a == "--bridge");
    let start_minimized = args.iter().any(|a| a == "--minimized");

    if bridge_mode {
        let mut cfg = AppConfig::load();
        cfg.start_on_boot = autostart::is_start_on_boot_enabled();
        winusb_bt::audio_out::set_output_gain_db(cfg.output_gain_db);
        let state = Arc::new(Mutex::new(SharedState::new(cfg)));
        let hfp_tx = hfp::spawn_hfp_worker(state.clone());
        let native_tx = native_a2dp::spawn_native_a2dp_worker(state.clone(), hfp_tx.clone());

        let (winusb_fwd_tx, winusb_fwd_rx) = std::sync::mpsc::channel();
        let media_tx = media_smtc::spawn_media_worker(state.clone(), winusb_fwd_tx);
        let winusb_tx = winusb_bt::spawn_winusb_worker(state.clone(), media_tx.clone());
        let winusb_tx_clone = winusb_tx.clone();
        std::thread::Builder::new()
            .name("winusb-cmd-fwd".into())
            .spawn(move || {
                while let Ok(cmd) = winusb_fwd_rx.recv() {
                    if winusb_tx_clone.send(cmd).is_err() {
                        break;
                    }
                }
            })
            .ok();

        bridge::run_bridge_loop(state, native_tx, media_tx, hfp_tx, winusb_tx);
        return;
    }

    // Enforce single instance; if already running, bring existing window to front.
    unsafe {
        let mutex_name = wide("Local\\A2DPAudioSink_SingleInstance");
        let _mutex = CreateMutexW(None, true, PCWSTR(mutex_name.as_ptr()));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let cls = wide("A2DPAudioSinkWindow");
            if let Ok(existing) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) {
                if !existing.0.is_null() {
                    let _ = PostMessageW(existing, WM_APP_SHOW_WINDOW, WPARAM(0), LPARAM(0));
                }
            }
            return;
        }
    }

    let mut cfg = AppConfig::load();
    cfg.start_on_boot = autostart::is_start_on_boot_enabled();
    winusb_bt::audio_out::set_output_gain_db(cfg.output_gain_db);

    let state = Arc::new(Mutex::new(SharedState::new(cfg)));

    let hfp_tx = hfp::spawn_hfp_worker(state.clone());
    let native_tx = native_a2dp::spawn_native_a2dp_worker(state.clone(), hfp_tx.clone());

    // Break circular channel between media_smtc and winusb_bt with an intermediate forwarder
    let (winusb_fwd_tx, winusb_fwd_rx) = std::sync::mpsc::channel();
    let media_tx = media_smtc::spawn_media_worker(state.clone(), winusb_fwd_tx);
    let winusb_tx = winusb_bt::spawn_winusb_worker(state.clone(), media_tx.clone());
    let winusb_tx_clone = winusb_tx.clone();
    std::thread::Builder::new()
        .name("winusb-cmd-fwd".into())
        .spawn(move || {
            while let Ok(cmd) = winusb_fwd_rx.recv() {
                if winusb_tx_clone.send(cmd).is_err() {
                    break;
                }
            }
        })
        .ok();

    ui::run_ui_loop(
        state,
        native_tx,
        media_tx,
        hfp_tx,
        winusb_tx,
        start_minimized,
    );
}
