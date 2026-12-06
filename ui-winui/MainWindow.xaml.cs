using A2dpAudioSink.UI.Models;
using A2dpAudioSink.UI.Services;
using Microsoft.UI.Composition.SystemBackdrops;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using System;
using System.Collections.ObjectModel;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Runtime.InteropServices.WindowsRuntime;
using Windows.ApplicationModel.DataTransfer;
using Windows.Graphics;

namespace A2dpAudioSink.UI;

public sealed partial class MainWindow : Window
{
    private const uint WmSetIcon = 0x0080;
    private const int IconSmall = 0;
    private const int IconBig = 1;
    private const uint ImageIcon = 1;
    private const uint LrLoadFromFile = 0x0010;

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr LoadImageW(IntPtr hInst, string lpszName, uint uType, int cxDesired, int cyDesired, uint fuLoad);

    [DllImport("user32.dll")]
    private static extern IntPtr SendMessageW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll")]
    private static extern bool DestroyIcon(IntPtr hIcon);

    private readonly CoreBridgeClient _bridge;
    private readonly TrayIconService _tray;
    private readonly ObservableCollection<BridgeDevice> _devices = new();
    private BridgeState? _latestState;
    private string? _selectedDeviceId;
    private string? _lastArtSig;
    private bool _suppressUiEvents;
    private bool _allowExit;
    private IntPtr _hIconBig;
    private IntPtr _hIconSmall;

    public MainWindow(bool startMinimized)
    {
        InitializeComponent();
        DevicesListView.ItemsSource = _devices;

        ExtendsContentIntoTitleBar = true;
        SetTitleBar(AppTitleBar);

        AppWindow.Title = "BT Bridge";
        AppWindow.Resize(new SizeInt32(840, 680));
        string icoPath = Path.Combine(AppContext.BaseDirectory, "assets", "icon.ico");
        if (File.Exists(icoPath))
        {
            AppWindow.SetIcon(icoPath);
            IntPtr hwnd = WinRT.Interop.WindowNative.GetWindowHandle(this);
            _hIconBig = LoadImageW(IntPtr.Zero, icoPath, ImageIcon, 32, 32, LrLoadFromFile);
            _hIconSmall = LoadImageW(IntPtr.Zero, icoPath, ImageIcon, 16, 16, LrLoadFromFile);
            if (_hIconBig != IntPtr.Zero) SendMessageW(hwnd, WmSetIcon, new IntPtr(IconBig), _hIconBig);
            if (_hIconSmall != IntPtr.Zero) SendMessageW(hwnd, WmSetIcon, new IntPtr(IconSmall), _hIconSmall);
        }

        if (startMinimized)
        {
            AppWindow.Hide();
        }

        AppWindow.Closing += (_, args) =>
        {
            if (!_allowExit)
            {
                args.Cancel = true;
                AppWindow.Hide();
            }
        };

        _bridge = new CoreBridgeClient(DispatcherQueue);
        _bridge.StateReceived += OnBridgeStateReceived;

        _tray = new TrayIconService();
        _tray.OpenRequested += () => DispatcherQueue.TryEnqueue(RestoreWindow);
        _tray.CommandRequested += cmd => _bridge.Send(cmd);
        _tray.ExitRequested += () => DispatcherQueue.TryEnqueue(ExitApplication);

        if (!_bridge.Start())
        {
            StatusBannerText.Text = "Status: Failed to launch a2dp-audio-sink-core.exe --bridge";
        }
    }

    private void RestoreWindow()
    {
        AppWindow.Show();
        Activate();
    }

    private void ExitApplication()
    {
        _allowExit = true;
        _tray.Dispose();
        _bridge.Dispose();
        if (_hIconBig != IntPtr.Zero) { DestroyIcon(_hIconBig); _hIconBig = IntPtr.Zero; }
        if (_hIconSmall != IntPtr.Zero) { DestroyIcon(_hIconSmall); _hIconSmall = IntPtr.Zero; }
        Close();
        Application.Current.Exit();
    }

    private void OnBridgeStateReceived(BridgeState state)
    {
        _latestState = state;
        _tray.UpdateState(state);

        _suppressUiEvents = true;
        try
        {
            // Sync Devices list without clearing selection unnecessarily
            SyncDevicesList(state);

            // Sync Selected Device Settings
            var sel = state.Devices.FirstOrDefault(d => d.Id == _selectedDeviceId)
                ?? state.Devices.FirstOrDefault();

            bool hasDevices = sel != null;
            EmptyDevicesText.Visibility = hasDevices ? Visibility.Collapsed : Visibility.Visible;
            DevicesListView.Visibility = hasDevices ? Visibility.Visible : Visibility.Collapsed;
            ConnectBtn.IsEnabled = hasDevices;
            DisconnectBtn.IsEnabled = hasDevices || state.AnyConnected;
            RestartAudioBtn.IsEnabled = hasDevices || state.Dongle.ConnectedMac != null;

            if (sel != null)
            {
                SelectComboByTag(BackendCombo, sel.Backend);
                SelectComboByTag(CodecCombo, sel.PreferredCodec);
                AllowIncomingToggle.IsOn = sel.AllowIncoming;
                AutoConnectToggle.IsOn = sel.AutoConnect;
                SyncVolumeToggle.IsOn = sel.SyncVolume;
                HfpToggle.IsOn = sel.MicPassthroughHfp;
                HfpSubtitleText.Text = $"Status: {sel.HfpStatus} ({state.HfpGlobalStatus})";
            }
            else
            {
                HfpSubtitleText.Text = state.HfpGlobalStatus;
            }

            // Now Playing
            UpdateNowPlaying(state);

            // System & Hardware tab
            DongleInfoBar.Severity = state.Dongle.Detected
                ? InfoBarSeverity.Success
                : InfoBarSeverity.Informational;
            DongleInfoBar.Title = state.Dongle.Detected
                ? "WinUSB 2nd Dongle Ready"
                : "No WinUSB Bluetooth Dongle Detected";
            DongleInfoBar.Message = state.Dongle.Description;
            BootToggle.IsOn = state.StartOnBoot;
            double gainDb = Math.Clamp(Math.Round(state.OutputGainDb), -24.0, 6.0);
            if (Math.Abs(GainSlider.Value - gainDb) > 0.05)
            {
                GainSlider.Value = gainDb;
            }
            GainValueText.Text = FormatGainDb(gainDb);
            StatusBannerText.Text = $"Status: {state.StatusBanner}";
            HfpGlobalText.Text = $"HFP Transport: {state.HfpGlobalStatus}";
            VersionText.Text = $"Version {state.Version}";

            // Debug & Status telemetry page
            UpdateTelemetry(state);
        }
        finally
        {
            _suppressUiEvents = false;
        }
    }

    private void SyncDevicesList(BridgeState state)
    {
        if (string.IsNullOrEmpty(_selectedDeviceId) || !state.Devices.Any(d => d.Id == _selectedDeviceId))
        {
            _selectedDeviceId = state.SelectedDeviceId ?? state.Devices.FirstOrDefault()?.Id;
        }

        bool sameShape = _devices.Count == state.Devices.Count;
        if (sameShape)
        {
            for (int i = 0; i < state.Devices.Count; i++)
            {
                var cur = _devices[i];
                var nxt = state.Devices[i];
                if (cur.Id != nxt.Id
                    || cur.Name != nxt.Name
                    || cur.Status != nxt.Status
                    || cur.ActiveCodec != nxt.ActiveCodec
                    || cur.HfpStatus != nxt.HfpStatus
                    || cur.AudioSignalActive != nxt.AudioSignalActive
                    || cur.Backend != nxt.Backend)
                {
                    sameShape = false;
                    break;
                }
            }
        }

        if (!sameShape)
        {
            _devices.Clear();
            foreach (var d in state.Devices)
            {
                _devices.Add(d);
            }
        }

        int selIdx = -1;
        if (_selectedDeviceId != null)
        {
            for (int i = 0; i < _devices.Count; i++)
            {
                if (_devices[i].Id == _selectedDeviceId)
                {
                    selIdx = i;
                    break;
                }
            }
        }
        if (DevicesListView.SelectedIndex != selIdx)
        {
            DevicesListView.SelectedIndex = selIdx;
        }
    }

    private void UpdateNowPlaying(BridgeState state)
    {
        var np = state.NowPlaying;
        if (np.HasSession)
        {
            TrackTitleText.Text = string.IsNullOrWhiteSpace(np.Title) ? "Unknown Track" : np.Title;
            string artistLine = np.Artist ?? "";
            if (!string.IsNullOrWhiteSpace(np.Album))
            {
                artistLine = string.IsNullOrWhiteSpace(artistLine)
                    ? np.Album
                    : $"{artistLine} — {np.Album}";
            }
            ArtistAlbumText.Text = string.IsNullOrWhiteSpace(artistLine) ? "Unknown Artist" : artistLine;
            MediaSourceText.Text = state.Dongle.SyncedVolumePct is byte pct
                ? $"{np.SourceLabel} · Volume {pct}%"
                : np.SourceLabel;
            PlayPauseIcon.Glyph = np.IsPlaying ? "\uE769" : "\uE768";
            PlayPauseLabel.Text = np.IsPlaying ? "Pause" : "Play";
        }
        else
        {
            TrackTitleText.Text = "No active media";
            ArtistAlbumText.Text = "Play music on your connected phone";
            MediaSourceText.Text = state.Dongle.SyncedVolumePct is byte pct
                ? $"WinUSB AVRCP Offline Relay · Volume {pct}%"
                : "SMTC / AVRCP Offline Relay";
            PlayPauseIcon.Glyph = "\uE768";
            PlayPauseLabel.Text = "Play / Pause";
        }

        string artSig = np.ArtBgraBase64 != null
            ? $"{np.ArtWidth}x{np.ArtHeight}:{np.ArtBgraBase64.Length}"
            : "none";
        if (artSig != _lastArtSig)
        {
            _lastArtSig = artSig;
            if (!string.IsNullOrEmpty(np.ArtBgraBase64) && np.ArtWidth > 0 && np.ArtHeight > 0)
            {
                try
                {
                    byte[] raw = Convert.FromBase64String(np.ArtBgraBase64);
                    var wb = new WriteableBitmap((int)np.ArtWidth, (int)np.ArtHeight);
                    using (var s = wb.PixelBuffer.AsStream())
                    {
                        s.Write(raw, 0, Math.Min(raw.Length, (int)(np.ArtWidth * np.ArtHeight * 4)));
                    }
                    ArtImage.Source = wb;
                    ArtImage.Visibility = Visibility.Visible;
                    ArtPlaceholderIcon.Visibility = Visibility.Collapsed;
                }
                catch
                {
                    ArtImage.Visibility = Visibility.Collapsed;
                    ArtPlaceholderIcon.Visibility = Visibility.Visible;
                }
            }
            else
            {
                ArtImage.Source = null;
                ArtImage.Visibility = Visibility.Collapsed;
                ArtPlaceholderIcon.Visibility = Visibility.Visible;
            }
        }
    }

    private static void SelectComboByTag(ComboBox combo, string tag)
    {
        if (combo.IsDropDownOpen) return;
        for (int i = 0; i < combo.Items.Count; i++)
        {
            if (combo.Items[i] is ComboBoxItem item && Equals(item.Tag, tag))
            {
                if (combo.SelectedIndex != i)
                {
                    combo.SelectedIndex = i;
                }
                return;
            }
        }
    }

    private string? CurrentDeviceId() =>
        _selectedDeviceId ?? _latestState?.Devices.FirstOrDefault()?.Id;

    private void UpdateTelemetry(BridgeState state)
    {
        var t = state.Telemetry;
        DbgBitrateText.Text = t.BitrateKbps > 0 ? $"{t.BitrateKbps} kbps" : "— kbps";
        DbgCodecText.Text = string.IsNullOrWhiteSpace(t.Codec) ? "None" : t.Codec;
        DbgRateText.Text = t.SampleRateHz > 0 ? $"{t.SampleRateHz / 1000.0:0.##} kHz" : "— Hz";

        double pct = Math.Clamp(t.PeakLevel * 100.0, 0.0, 100.0);
        DbgPeakBar.Value = pct;
        DbgPeakText.Text = t.PeakLevel > 0.0001f
            ? $"{20.0 * Math.Log10(t.PeakLevel):0.0} dBFS"
            : "-∞ dBFS";

        DbgPktsText.Text = $"{t.PacketsPerSec} pkts/s · {t.TotalPackets} total";
        DbgSyncText.Text = t.TotalPackets == 0
            ? "Idle"
            : $"{(t.DecoderSynced ? "Locked" : "Searching")} · {t.DroppedFrames} drops";

        DbgDeviceText.Text = $"Device: {t.ConnectedDevice} ({t.ConnectedMac})";
        DbgBackendText.Text = $"Backend: {t.Backend}";
        DbgWasapiText.Text = $"WASAPI Output: {t.WasapiFormat}";
        DbgDongleText.Text = $"WinUSB Dongle: {t.DongleVidPid} · BD_ADDR {t.DongleBdAddr}";
        string volTxt = state.Dongle.SyncedVolumePct is byte v ? $" · Vol {v}%" : "";
        DbgAvrcpText.Text = $"AVRCP Control: {(t.AvrcpReady ? "Ready" : "Inactive")}{volTxt}";

        string joinedLogs = string.Join(Environment.NewLine, t.RecentLogs);
        if (DbgLogBox.Text != joinedLogs)
        {
            DbgLogBox.Text = joinedLogs;
        }
    }

    private void RootNav_SelectionChanged(NavigationView sender, NavigationViewSelectionChangedEventArgs args)
    {
        if (args.SelectedItem is NavigationViewItem item && item.Tag is string tag)
        {
            DevicesPanel.Visibility = tag == "devices" ? Visibility.Visible : Visibility.Collapsed;
            SystemPanel.Visibility = tag == "system" ? Visibility.Visible : Visibility.Collapsed;
            DebugPanel.Visibility = tag == "debug" ? Visibility.Visible : Visibility.Collapsed;
        }
    }

    private void BackdropCombo_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (BackdropCombo.SelectedItem is ComboBoxItem item && item.Tag is string tag)
        {
            SystemBackdrop = tag switch
            {
                "MicaAlt" => new MicaBackdrop { Kind = MicaKind.BaseAlt },
                "Acrylic" => new DesktopAcrylicBackdrop(),
                _ => new MicaBackdrop { Kind = MicaKind.Base },
            };
        }
    }

    private void CopyDiagnostics_Click(object sender, RoutedEventArgs e)
    {
        if (_latestState is not BridgeState s) return;
        var t = s.Telemetry;
        string report =
            $"BT Bridge v{s.Version}\n" +
            $"Device: {t.ConnectedDevice} ({t.ConnectedMac})\n" +
            $"Backend: {t.Backend} | Codec: {t.Codec} @ {t.SampleRateHz} Hz | {t.BitrateKbps} kbps\n" +
            $"Packets: {t.PacketsPerSec}/s ({t.TotalPackets} total) | Sync: {t.DecoderSynced} | Drops: {t.DroppedFrames}\n" +
            $"WASAPI: {t.WasapiFormat}\n" +
            $"Dongle: {t.DongleVidPid} ({t.DongleBdAddr}) | AVRCP Ready: {t.AvrcpReady}\n\n" +
            $"--- Recent Log ---\n{DbgLogBox.Text}";
        var dp = new DataPackage();
        dp.SetText(report);
        Clipboard.SetContent(dp);
    }

    private void OpenLogFolder_Click(object sender, RoutedEventArgs e)
    {
        string dir = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData),
            "A2DPAudioSink"
        );
        Directory.CreateDirectory(dir);
        Process.Start(new ProcessStartInfo("explorer.exe", dir) { UseShellExecute = true });
    }

    private void DevicesListView_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_suppressUiEvents) return;
        if (DevicesListView.SelectedItem is BridgeDevice dev)
        {
            _selectedDeviceId = dev.Id;
            _bridge.Send(new { type = "SelectDevice", deviceId = dev.Id });
        }
    }

    private void Connect_Click(object sender, RoutedEventArgs e)
    {
        if (CurrentDeviceId() is string id)
        {
            _bridge.Send(new { type = "Connect", deviceId = id });
        }
    }

    private void Disconnect_Click(object sender, RoutedEventArgs e)
    {
        _bridge.Send(new { type = "QuickDisconnectAll" });
    }

    private void RestartAudio_Click(object sender, RoutedEventArgs e)
    {
        _bridge.Send(new { type = "RestartAudio", deviceId = CurrentDeviceId() });
    }

    private void BackendCombo_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_suppressUiEvents) return;
        if (CurrentDeviceId() is string id
            && BackendCombo.SelectedItem is ComboBoxItem item
            && item.Tag is string backend)
        {
            _bridge.Send(new { type = "SetBackend", deviceId = id, backend });
        }
    }

    private void CodecCombo_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_suppressUiEvents) return;
        if (CurrentDeviceId() is string id
            && CodecCombo.SelectedItem is ComboBoxItem item
            && item.Tag is string codec)
        {
            _bridge.Send(new { type = "SetCodec", deviceId = id, codec });
        }
    }

    private void AllowIncomingToggle_Toggled(object sender, RoutedEventArgs e)
    {
        if (_suppressUiEvents) return;
        if (CurrentDeviceId() is string id)
        {
            _bridge.Send(new { type = "SetAllowIncoming", deviceId = id, value = AllowIncomingToggle.IsOn });
        }
    }

    private void AutoConnectToggle_Toggled(object sender, RoutedEventArgs e)
    {
        if (_suppressUiEvents) return;
        if (CurrentDeviceId() is string id)
        {
            _bridge.Send(new { type = "SetAutoConnect", deviceId = id, value = AutoConnectToggle.IsOn });
        }
    }

    private void SyncVolumeToggle_Toggled(object sender, RoutedEventArgs e)
    {
        if (_suppressUiEvents) return;
        if (CurrentDeviceId() is string id)
        {
            _bridge.Send(new { type = "SetSyncVolume", deviceId = id, value = SyncVolumeToggle.IsOn });
        }
    }

    private void HfpToggle_Toggled(object sender, RoutedEventArgs e)
    {
        if (_suppressUiEvents) return;
        if (CurrentDeviceId() is string id)
        {
            _bridge.Send(new { type = "SetHfp", deviceId = id, value = HfpToggle.IsOn });
        }
    }

    private void RescanDongle_Click(object sender, RoutedEventArgs e)
    {
        _bridge.Send(new { type = "RescanDongle" });
    }

    private void PairListen_Click(object sender, RoutedEventArgs e)
    {
        _bridge.Send(new { type = "WinUsbListen" });
    }

    private void BootToggle_Toggled(object sender, RoutedEventArgs e)
    {
        if (_suppressUiEvents) return;
        _bridge.Send(new { type = "SetStartOnBoot", value = BootToggle.IsOn });
    }

    private static string FormatGainDb(double db) =>
        db > 0 ? $"+{db:0} dB" : $"{db:0} dB";

    private void GainSlider_ValueChanged(object sender, Microsoft.UI.Xaml.Controls.Primitives.RangeBaseValueChangedEventArgs e)
    {
        double db = Math.Clamp(Math.Round(e.NewValue), -24.0, 6.0);
        if (GainValueText != null)
        {
            GainValueText.Text = FormatGainDb(db);
        }
        if (_suppressUiEvents || _bridge == null) return;
        _bridge.Send(new { type = "SetOutputGainDb", gainDb = db });
    }

    private void ResetGain_Click(object sender, RoutedEventArgs e)
    {
        GainSlider.Value = -9.0;
    }

    private void PlayPauseMedia_Click(object sender, RoutedEventArgs e)
    {
        _bridge.Send(new { type = "MediaPlayPause" });
    }

    private void NextMedia_Click(object sender, RoutedEventArgs e)
    {
        _bridge.Send(new { type = "MediaNext" });
    }

    private void PrevMedia_Click(object sender, RoutedEventArgs e)
    {
        _bridge.Send(new { type = "MediaPrev" });
    }
}
