use crate::events::{notify_ui, AppStateHandle, MediaCommand, NowPlayingInfo, WinUsbCommand};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;
use windows::core::{factory, HSTRING};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat, BitmapTransform};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
    SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
};
use windows::Storage::Streams::{
    DataWriter, IRandomAccessStreamReference, InMemoryRandomAccessStream,
    RandomAccessStreamReference,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

pub fn spawn_media_worker(
    state: AppStateHandle,
    winusb_tx: Sender<WinUsbCommand>,
) -> Sender<MediaCommand> {
    let (tx, rx) = mpsc::channel::<MediaCommand>();

    std::thread::Builder::new()
        .name("media-smtc-worker".into())
        .spawn(move || {
            unsafe {
                let _ = RoInitialize(RO_INIT_MULTITHREADED);
            }
            media_loop(state, rx, winusb_tx);
        })
        .expect("spawn media-smtc-worker");

    tx
}

enum InternalMediaEvent {
    Cmd(MediaCommand),
    RefreshSessions,
}

fn get_app_smtc_for_hwnd(hwnd: HWND) -> Option<SystemMediaTransportControls> {
    if hwnd.0.is_null() {
        return None;
    }
    let interop = factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>().ok()?;
    unsafe { interop.GetForWindow(hwnd).ok() }
}

fn is_bluetooth_or_remote_session(app_id: &str) -> bool {
    let lower = app_id.to_lowercase();
    lower.contains("bluetooth")
        || lower.contains("bthavrcp")
        || lower.contains("a2dp")
        || lower.contains("windows sound")
}

fn find_target_session(
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
) -> Option<GlobalSystemMediaTransportControlsSession> {
    let sessions = mgr.GetSessions().ok()?;
    let count = sessions.Size().unwrap_or(0);
    let mut fallback_other: Option<GlobalSystemMediaTransportControlsSession> = None;

    for i in 0..count {
        if let Ok(s) = sessions.GetAt(i) {
            let app_id = s
                .SourceAppUserModelId()
                .map(|x| x.to_string())
                .unwrap_or_default();
            let app_lower = app_id.to_lowercase();
            if app_lower.contains("a2dpaudiosink") || app_lower.contains("a2dp-audio-sink") {
                continue;
            }
            if is_bluetooth_or_remote_session(&app_id) {
                return Some(s);
            }
            if fallback_other.is_none() {
                fallback_other = Some(s);
            }
        }
    }

    if let Ok(cur) = mgr.GetCurrentSession() {
        let app_id = cur
            .SourceAppUserModelId()
            .map(|x| x.to_string())
            .unwrap_or_default();
        let app_lower = app_id.to_lowercase();
        if !app_lower.contains("a2dpaudiosink")
            && !app_lower.contains("a2dp-audio-sink")
            && is_bluetooth_or_remote_session(&app_id)
        {
            return Some(cur);
        }
    }

    fallback_other
}

fn decode_thumbnail_offline(thumb_ref: &IRandomAccessStreamReference) -> Option<(u32, u32, Vec<u8>)> {
    let stream = thumb_ref.OpenReadAsync().ok()?.get().ok()?;
    let decoder = BitmapDecoder::CreateAsync(&stream).ok()?.get().ok()?;
    let w = decoder.PixelWidth().ok()?;
    let h = decoder.PixelHeight().ok()?;
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return None;
    }
    let provider = decoder
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &windows::Graphics::Imaging::BitmapTransform::new().ok()?,
            windows::Graphics::Imaging::ExifOrientationMode::RespectExifOrientation,
            windows::Graphics::Imaging::ColorManagementMode::ColorManageToSRgb,
        )
        .ok()?
        .get()
        .ok()?;
    let bytes = provider.DetachPixelData().ok()?;
    let px_vec = bytes.to_vec();
    if px_vec.len() == (w as usize) * (h as usize) * 4 {
        Some((w, h, px_vec))
    } else {
        None
    }
}

fn decode_encoded_art(bytes: &[u8]) -> Option<(RandomAccessStreamReference, (u32, u32, Vec<u8>))> {
    if bytes.is_empty() {
        return None;
    }
    let mem_stream = InMemoryRandomAccessStream::new().ok()?;
    let writer = DataWriter::CreateDataWriter(&mem_stream.GetOutputStreamAt(0).ok()?).ok()?;
    writer.WriteBytes(bytes).ok()?;
    writer.StoreAsync().ok()?.get().ok()?;
    writer.FlushAsync().ok()?.get().ok()?;
    let _ = writer.DetachStream();
    let _ = mem_stream.Seek(0);

    let thumb_ref = RandomAccessStreamReference::CreateFromStream(&mem_stream).ok()?;
    let decoder = BitmapDecoder::CreateAsync(&mem_stream).ok()?.get().ok()?;
    let orig_w = decoder.PixelWidth().ok()?;
    let orig_h = decoder.PixelHeight().ok()?;
    if orig_w == 0 || orig_h == 0 || orig_w > 4096 || orig_h > 4096 {
        return None;
    }

    let (target_w, target_h) = if orig_w > 256 || orig_h > 256 {
        let scale = 256.0f64 / (orig_w.max(orig_h) as f64);
        (
            ((orig_w as f64 * scale).round() as u32).max(1),
            ((orig_h as f64 * scale).round() as u32).max(1),
        )
    } else {
        (orig_w, orig_h)
    };

    let transform = BitmapTransform::new().ok()?;
    if target_w != orig_w || target_h != orig_h {
        let _ = transform.SetScaledWidth(target_w);
        let _ = transform.SetScaledHeight(target_h);
    }

    let provider = decoder
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &transform,
            windows::Graphics::Imaging::ExifOrientationMode::RespectExifOrientation,
            windows::Graphics::Imaging::ColorManagementMode::ColorManageToSRgb,
        )
        .ok()?
        .get()
        .ok()?;
    let px_vec = provider.DetachPixelData().ok()?.to_vec();
    if px_vec.len() == (target_w as usize) * (target_h as usize) * 4 {
        Some((thumb_ref, (target_w, target_h, px_vec)))
    } else {
        None
    }
}

fn art_fingerprint(bytes: &[u8]) -> (usize, [u8; 16], [u8; 16]) {
    let mut head = [0u8; 16];
    let mut tail = [0u8; 16];
    let hlen = bytes.len().min(16);
    head[..hlen].copy_from_slice(&bytes[..hlen]);
    if !bytes.is_empty() {
        let start = bytes.len().saturating_sub(16);
        let tlen = bytes.len() - start;
        tail[..tlen].copy_from_slice(&bytes[start..]);
    }
    (bytes.len(), head, tail)
}

fn media_loop(
    state: AppStateHandle,
    ext_rx: Receiver<MediaCommand>,
    winusb_tx: Sender<WinUsbCommand>,
) {
    let (int_tx, int_rx) = mpsc::channel::<InternalMediaEvent>();

    let tx_fwd = int_tx.clone();
    std::thread::Builder::new()
        .name("media-cmd-fwd".into())
        .spawn(move || {
            while let Ok(c) = ext_rx.recv() {
                if tx_fwd.send(InternalMediaEvent::Cmd(c)).is_err() {
                    break;
                }
            }
        })
        .ok();

    let tx_poll = int_tx.clone();
    std::thread::Builder::new()
        .name("media-poll".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_millis(1200));
            if tx_poll.send(InternalMediaEvent::RefreshSessions).is_err() {
                break;
            }
        })
        .ok();

    let session_mgr = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .ok()
        .and_then(|op| op.get().ok());

    if let Some(ref mgr) = session_mgr {
        let tx_s = int_tx.clone();
        let _ = mgr.SessionsChanged(&TypedEventHandler::new(move |_, _| {
            let _ = tx_s.send(InternalMediaEvent::RefreshSessions);
            Ok(())
        }));
        let tx_c = int_tx.clone();
        let _ = mgr.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
            let _ = tx_c.send(InternalMediaEvent::RefreshSessions);
            Ok(())
        }));
    }

    let mut app_smtc: Option<SystemMediaTransportControls> = None;
    let mut dongle_active = false;
    let mut last_track_sig = String::new();
    let mut cached_art: Option<(u32, u32, Vec<u8>)> = None;
    let mut last_dongle_art_fp: Option<(usize, [u8; 16], [u8; 16])> = None;
    let mut cached_dongle_art: Option<(RandomAccessStreamReference, (u32, u32, Vec<u8>))> = None;

    while let Ok(ev) = int_rx.recv() {
        // Lazily attach app-owned SMTC once UI HWND exists (used strictly for WinUSB dongle mode)
        if app_smtc.is_none() {
            let hwnd_raw = crate::events::get_ui_hwnd();
            if hwnd_raw != 0 {
                if let Some(smtc) = get_app_smtc_for_hwnd(HWND(hwnd_raw as *mut core::ffi::c_void))
                {
                    let _ = smtc.SetIsEnabled(false);
                    let _ = smtc.SetIsPlayEnabled(true);
                    let _ = smtc.SetIsPauseEnabled(true);
                    let _ = smtc.SetIsNextEnabled(true);
                    let _ = smtc.SetIsPreviousEnabled(true);
                    let wtx = winusb_tx.clone();
                    let _ = smtc.ButtonPressed(&TypedEventHandler::new(
                        move |_s: &Option<SystemMediaTransportControls>,
                              args: &Option<SystemMediaTransportControlsButtonPressedEventArgs>| {
                            if let Some(a) = args {
                                if let Ok(btn) = a.Button() {
                                    // AVRCP PASS THROUGH opcodes: Play=0x44, Pause=0x46, Forward=0x4B, Backward=0x4C
                                    let op = match btn {
                                        SystemMediaTransportControlsButton::Play => Some(0x44),
                                        SystemMediaTransportControlsButton::Pause => Some(0x46),
                                        SystemMediaTransportControlsButton::Next => Some(0x4B),
                                        SystemMediaTransportControlsButton::Previous => Some(0x4C),
                                        _ => None,
                                    };
                                    if let Some(code) = op {
                                        let _ = wtx.send(WinUsbCommand::SendAvrcpPassThrough(code));
                                    }
                                }
                            }
                            Ok(())
                        },
                    ));
                    app_smtc = Some(smtc);
                }
            }
        }

        match ev {
            InternalMediaEvent::Cmd(MediaCommand::UpdateDongleMetadata {
                active,
                title,
                artist,
                album,
                playing,
                art_encoded,
            }) => {
                dongle_active = active;
                if active {
                    if let Some(ref raw_art) = art_encoded {
                        let fp = art_fingerprint(raw_art);
                        if last_dongle_art_fp != Some(fp) {
                            last_dongle_art_fp = Some(fp);
                            cached_dongle_art = decode_encoded_art(raw_art);
                        }
                    } else {
                        last_dongle_art_fp = None;
                        cached_dongle_art = None;
                    }
                } else {
                    last_dongle_art_fp = None;
                    cached_dongle_art = None;
                }

                if let Some(ref smtc) = app_smtc {
                    let _ = smtc.SetIsEnabled(active);
                    if active {
                        let _ = smtc.SetPlaybackStatus(if playing {
                            MediaPlaybackStatus::Playing
                        } else {
                            MediaPlaybackStatus::Paused
                        });
                        if let Ok(upd) = smtc.DisplayUpdater() {
                            let _ = upd.SetType(MediaPlaybackType::Music);
                            let display_title = if title.is_empty() {
                                "Bluetooth Phone (WinUSB)"
                            } else {
                                title.as_str()
                            };
                            if let Ok(mp) = upd.MusicProperties() {
                                let _ = mp.SetTitle(&HSTRING::from(display_title));
                                let _ = mp.SetArtist(&HSTRING::from(artist.as_str()));
                                let _ = mp.SetAlbumTitle(&HSTRING::from(album.as_str()));
                            }
                            if let Some((ref thumb_ref, _)) = cached_dongle_art {
                                let _ = upd.SetThumbnail(thumb_ref);
                            }
                            let _ = upd.Update();
                        }
                    }
                }
                if active {
                    let art_bgra = cached_dongle_art.as_ref().map(|(_, px)| px.clone());
                    let mut g = state.lock().unwrap();
                    g.now_playing = NowPlayingInfo {
                        title,
                        artist,
                        album,
                        is_playing: playing,
                        source_label: String::from("WinUSB AVRCP"),
                        art_bgra,
                        has_session: true,
                    };
                    drop(g);
                    notify_ui(&state);
                }
            }
            InternalMediaEvent::Cmd(cmd) => {
                if dongle_active {
                    let opcode = match cmd {
                        MediaCommand::PlayPause => {
                            let playing = state.lock().unwrap().now_playing.is_playing;
                            if playing { 0x46 } else { 0x44 }
                        }
                        MediaCommand::Play => 0x44,
                        MediaCommand::Pause => 0x46,
                        MediaCommand::Next => 0x4B,
                        MediaCommand::Previous => 0x4C,
                        MediaCommand::UpdateDongleMetadata { .. } => continue,
                    };
                    let _ = winusb_tx.send(WinUsbCommand::SendAvrcpPassThrough(opcode));
                } else if let Some(ref mgr) = session_mgr {
                    if let Some(session) = find_target_session(mgr) {
                        let _ = match cmd {
                            MediaCommand::PlayPause => session.TryTogglePlayPauseAsync(),
                            MediaCommand::Play => session.TryPlayAsync(),
                            MediaCommand::Pause => session.TryPauseAsync(),
                            MediaCommand::Next => session.TrySkipNextAsync(),
                            MediaCommand::Previous => session.TrySkipPreviousAsync(),
                            MediaCommand::UpdateDongleMetadata { .. } => continue,
                        }
                        .and_then(|op| op.get());
                        let _ = int_tx.send(InternalMediaEvent::RefreshSessions);
                    }
                }
            }
            InternalMediaEvent::RefreshSessions => {
                if dongle_active {
                    continue;
                }
                let Some(ref mgr) = session_mgr else {
                    continue;
                };
                if let Some(session) = find_target_session(mgr) {
                    let app_id = session
                        .SourceAppUserModelId()
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    let is_bt = is_bluetooth_or_remote_session(&app_id);
                    let any_native_conn = state.lock().unwrap().any_connected();

                    // Prefer Bluetooth session, or show active session if phone audio is connected
                    if !is_bt && !any_native_conn {
                        let mut g = state.lock().unwrap();
                        if g.now_playing.has_session {
                            g.now_playing = NowPlayingInfo::default();
                            drop(g);
                            notify_ui(&state);
                        }
                        continue;
                    }

                    let is_playing = session
                        .GetPlaybackInfo()
                        .and_then(|p| p.PlaybackStatus())
                        .map(|st| st == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
                        .unwrap_or(false);

                    let mut title = String::new();
                    let mut artist = String::new();
                    let mut album = String::new();
                    let mut art_bgra = None;

                    if let Ok(op) = session.TryGetMediaPropertiesAsync() {
                        if let Ok(props) = op.get() {
                            title = props.Title().map(|s| s.to_string()).unwrap_or_default();
                            artist = props.Artist().map(|s| s.to_string()).unwrap_or_default();
                            album = props.AlbumTitle().map(|s| s.to_string()).unwrap_or_default();
                            let sig = format!("{title}|{artist}|{album}");
                            if sig != last_track_sig {
                                last_track_sig = sig;
                                cached_art = props
                                    .Thumbnail()
                                    .ok()
                                    .and_then(|t| decode_thumbnail_offline(&t));
                            } else if cached_art.is_none() {
                                cached_art = props
                                    .Thumbnail()
                                    .ok()
                                    .and_then(|t| decode_thumbnail_offline(&t));
                            }
                            art_bgra = cached_art.clone();
                        }
                    }

                    let source_label = if is_bt {
                        String::from("Bluetooth AVRCP / SMTC")
                    } else {
                        format!("Windows Media ({app_id})")
                    };

                    let mut g = state.lock().unwrap();
                    let changed = g.now_playing.title != title
                        || g.now_playing.artist != artist
                        || g.now_playing.album != album
                        || g.now_playing.is_playing != is_playing
                        || !g.now_playing.has_session
                        || g.now_playing.art_bgra.is_some() != art_bgra.is_some();

                    if changed {
                        g.now_playing = NowPlayingInfo {
                            title,
                            artist,
                            album,
                            is_playing,
                            source_label,
                            art_bgra,
                            has_session: true,
                        };
                        drop(g);
                        notify_ui(&state);
                    }
                } else {
                    let mut g = state.lock().unwrap();
                    if g.now_playing.has_session {
                        g.now_playing = NowPlayingInfo::default();
                        last_track_sig.clear();
                        cached_art = None;
                        drop(g);
                        notify_ui(&state);
                    }
                }
            }
        }
    }
}

pub fn probe_smtc_manager() -> Result<usize, String> {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    let mgr = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .map_err(|e| format!("{e}"))?
        .get()
        .map_err(|e| format!("{e}"))?;
    let count = mgr.GetSessions().map(|s| s.Size().unwrap_or(0)).unwrap_or(0);
    Ok(count as usize)
}
