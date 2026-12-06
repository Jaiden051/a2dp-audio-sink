using A2dpAudioSink.UI.Models;
using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;

namespace A2dpAudioSink.UI.Services;

public sealed class TrayIconService : IDisposable
{
    private const int WmUser = 0x0400;
    private const int WmTrayCallback = WmUser + 20;
    private const int WmLButtonUp = 0x0202;
    private const int WmLButtonDblClk = 0x0203;
    private const int WmRButtonUp = 0x0205;
    private const uint NimAdd = 0x00000000;
    private const uint NimModify = 0x00000001;
    private const uint NimDelete = 0x00000002;
    private const uint NifMessage = 0x00000001;
    private const uint NifIcon = 0x00000002;
    private const uint NifTip = 0x00000004;
    private const uint ImageIcon = 1;
    private const uint LrLoadFromFile = 0x0010;
    private const uint TpmReturnCmd = 0x0100;
    private const uint TpmRightButton = 0x0002;
    private const uint MfString = 0x00000000;
    private const uint MfSeparator = 0x00000800;
    private const uint MfChecked = 0x00000008;

    private const uint CmdQuickDisconnect = 3001;
    private const uint CmdRestartAudio = 3002;
    private const uint CmdPlayPause = 3003;
    private const uint CmdNext = 3004;
    private const uint CmdPrev = 3005;
    private const uint CmdOpenWindow = 3006;
    private const uint CmdExit = 3007;
    private const uint CmdDeviceBase = 4000;

    private delegate IntPtr WndProcDelegate(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct WndClassEx
    {
        public uint cbSize;
        public uint style;
        public IntPtr lpfnWndProc;
        public int cbClsExtra;
        public int cbWndExtra;
        public IntPtr hInstance;
        public IntPtr hIcon;
        public IntPtr hCursor;
        public IntPtr hbrBackground;
        public string? lpszMenuName;
        public string lpszClassName;
        public IntPtr hIconSm;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct NotifyIconData
    {
        public uint cbSize;
        public IntPtr hWnd;
        public uint uID;
        public uint uFlags;
        public uint uCallbackMessage;
        public IntPtr hIcon;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)]
        public string szTip;
        public uint dwState;
        public uint dwStateMask;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)]
        public string szInfo;
        public uint uVersion;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 64)]
        public string szInfoTitle;
        public uint dwInfoFlags;
        public Guid guidItem;
        public IntPtr hBalloonIcon;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct PointStruct
    {
        public int X;
        public int Y;
    }

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern ushort RegisterClassExW(ref WndClassEx lpwcx);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateWindowExW(
        uint dwExStyle, string lpClassName, string lpWindowName, uint dwStyle,
        int x, int y, int nWidth, int nHeight, IntPtr hWndParent, IntPtr hMenu,
        IntPtr hInstance, IntPtr lpParam);

    [DllImport("user32.dll")]
    private static extern IntPtr DefWindowProcW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll")]
    private static extern bool DestroyWindow(IntPtr hWnd);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr LoadImageW(IntPtr hInst, string lpszName, uint uType, int cxDesired, int cyDesired, uint fuLoad);

    [DllImport("user32.dll")]
    private static extern bool DestroyIcon(IntPtr hIcon);

    [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
    private static extern bool Shell_NotifyIconW(uint dwMessage, ref NotifyIconData lpData);

    [DllImport("user32.dll")]
    private static extern IntPtr CreatePopupMenu();

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern bool AppendMenuW(IntPtr hMenu, uint uFlags, UIntPtr uIDNewItem, string? lpNewItem);

    [DllImport("user32.dll")]
    private static extern bool DestroyMenu(IntPtr hMenu);

    [DllImport("user32.dll")]
    private static extern bool GetCursorPos(out PointStruct lpPoint);

    [DllImport("user32.dll")]
    private static extern bool SetForegroundWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    private static extern uint TrackPopupMenu(IntPtr hMenu, uint uFlags, int x, int y, int nReserved, IntPtr hWnd, IntPtr prcRect);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr GetModuleHandleW(string? lpModuleName);

    private readonly WndProcDelegate _wndProcDelegate;
    private readonly IntPtr _hwnd;
    private readonly IntPtr _hIconIdle;
    private readonly IntPtr _hIconConnected;
    private BridgeState? _state;

    public event Action? OpenRequested;
    public event Action? ExitRequested;
    public event Action<object>? CommandRequested;

    public TrayIconService()
    {
        _wndProcDelegate = WndProc;
        var hInst = GetModuleHandleW(null);
        string className = $"A2DPAudioSinkTray_{Guid.NewGuid():N}";
        var wc = new WndClassEx
        {
            cbSize = (uint)Marshal.SizeOf<WndClassEx>(),
            lpfnWndProc = Marshal.GetFunctionPointerForDelegate(_wndProcDelegate),
            hInstance = hInst,
            lpszClassName = className,
        };
        RegisterClassExW(ref wc);

        // HWND_MESSAGE (-3) for hidden tray callback window
        _hwnd = CreateWindowExW(0, className, "BT Bridge Tray", 0, 0, 0, 0, 0, new IntPtr(-3), IntPtr.Zero, hInst, IntPtr.Zero);

        var icoPath = Path.Combine(AppContext.BaseDirectory, "assets", "icon.ico");
        _hIconIdle = File.Exists(icoPath)
            ? LoadImageW(IntPtr.Zero, icoPath, ImageIcon, 16, 16, LrLoadFromFile)
            : IntPtr.Zero;
        var icoConnPath = Path.Combine(AppContext.BaseDirectory, "assets", "icon_connected.ico");
        _hIconConnected = File.Exists(icoConnPath)
            ? LoadImageW(IntPtr.Zero, icoConnPath, ImageIcon, 16, 16, LrLoadFromFile)
            : IntPtr.Zero;

        var nid = CreateNotifyData("BT Bridge — Ready", _hIconIdle);
        Shell_NotifyIconW(NimAdd, ref nid);
    }

    public void UpdateState(BridgeState state)
    {
        _state = state;
        string tip = state.AnyConnected
            ? "BT Bridge — Connected"
            : "BT Bridge — Ready";
        if (tip.Length > 120) tip = tip[..120];
        IntPtr icon = state.AnyConnected && _hIconConnected != IntPtr.Zero ? _hIconConnected : _hIconIdle;
        var nid = CreateNotifyData(tip, icon);
        Shell_NotifyIconW(NimModify, ref nid);
    }

    private NotifyIconData CreateNotifyData(string tip, IntPtr icon)
    {
        return new NotifyIconData
        {
            cbSize = (uint)Marshal.SizeOf<NotifyIconData>(),
            hWnd = _hwnd,
            uID = 1,
            uFlags = NifMessage | NifIcon | NifTip,
            uCallbackMessage = WmTrayCallback,
            hIcon = icon,
            szTip = tip,
            szInfo = "",
            szInfoTitle = "",
        };
    }

    private IntPtr WndProc(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam)
    {
        if (msg == WmTrayCallback)
        {
            int ev = (int)(lParam.ToInt64() & 0xFFFF);
            if (ev == WmLButtonUp || ev == WmLButtonDblClk)
            {
                OpenRequested?.Invoke();
            }
            else if (ev == WmRButtonUp)
            {
                ShowContextMenu();
            }
            return IntPtr.Zero;
        }
        return DefWindowProcW(hWnd, msg, wParam, lParam);
    }

    private void ShowContextMenu()
    {
        IntPtr menu = CreatePopupMenu();
        if (menu == IntPtr.Zero) return;

        try
        {
            var devices = _state?.Devices ?? new List<BridgeDevice>();
            AppendMenuW(menu, MfString, new UIntPtr(CmdQuickDisconnect), "Quick Disconnect");
            AppendMenuW(menu, MfSeparator, UIntPtr.Zero, null);

            for (int i = 0; i < devices.Count; i++)
            {
                var d = devices[i];
                uint flags = MfString | (d.Status == "Connected" ? MfChecked : 0);
                string label = d.Status == "Connected"
                    ? $"{d.Name} ({d.ActiveCodec})"
                    : d.Name;
                AppendMenuW(menu, flags, new UIntPtr((uint)(CmdDeviceBase + i)), label);
            }

            if (devices.Count > 0)
            {
                AppendMenuW(menu, MfSeparator, UIntPtr.Zero, null);
            }

            AppendMenuW(menu, MfString, new UIntPtr(CmdRestartAudio), "Restart Audio Stream");
            AppendMenuW(menu, MfSeparator, UIntPtr.Zero, null);
            AppendMenuW(menu, MfString, new UIntPtr(CmdPlayPause), "Media: Play / Pause");
            AppendMenuW(menu, MfString, new UIntPtr(CmdNext), "Media: Next");
            AppendMenuW(menu, MfString, new UIntPtr(CmdPrev), "Media: Previous");
            AppendMenuW(menu, MfSeparator, UIntPtr.Zero, null);
            AppendMenuW(menu, MfString, new UIntPtr(CmdOpenWindow), "Open BT Bridge");
            AppendMenuW(menu, MfString, new UIntPtr(CmdExit), "Exit");

            GetCursorPos(out var pt);
            SetForegroundWindow(_hwnd);
            uint cmd = TrackPopupMenu(menu, TpmReturnCmd | TpmRightButton, pt.X, pt.Y, 0, _hwnd, IntPtr.Zero);

            if (cmd == CmdQuickDisconnect)
            {
                CommandRequested?.Invoke(new { type = "QuickDisconnectAll" });
            }
            else if (cmd == CmdRestartAudio)
            {
                CommandRequested?.Invoke(new { type = "RestartAudio", deviceId = _state?.SelectedDeviceId });
            }
            else if (cmd == CmdPlayPause)
            {
                CommandRequested?.Invoke(new { type = "MediaPlayPause" });
            }
            else if (cmd == CmdNext)
            {
                CommandRequested?.Invoke(new { type = "MediaNext" });
            }
            else if (cmd == CmdPrev)
            {
                CommandRequested?.Invoke(new { type = "MediaPrev" });
            }
            else if (cmd == CmdOpenWindow)
            {
                OpenRequested?.Invoke();
            }
            else if (cmd == CmdExit)
            {
                ExitRequested?.Invoke();
            }
            else if (cmd >= CmdDeviceBase && cmd < CmdDeviceBase + devices.Count)
            {
                var dev = devices[(int)(cmd - CmdDeviceBase)];
                if (dev.Status == "Connected")
                {
                    CommandRequested?.Invoke(new { type = "DisconnectDevice", deviceId = dev.Id });
                }
                else
                {
                    CommandRequested?.Invoke(new { type = "Connect", deviceId = dev.Id });
                }
            }
        }
        finally
        {
            DestroyMenu(menu);
        }
    }

    public void Dispose()
    {
        var nid = CreateNotifyData("", IntPtr.Zero);
        Shell_NotifyIconW(NimDelete, ref nid);
        if (_hwnd != IntPtr.Zero) DestroyWindow(_hwnd);
        if (_hIconIdle != IntPtr.Zero) DestroyIcon(_hIconIdle);
        if (_hIconConnected != IntPtr.Zero) DestroyIcon(_hIconConnected);
    }
}
