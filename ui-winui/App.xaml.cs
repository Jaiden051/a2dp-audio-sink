using Microsoft.UI.Xaml;
using System;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;

namespace A2dpAudioSink.UI;

public partial class App : Application
{
    private const int SwRestore = 9;
    private static Mutex? _singleInstanceMutex;
    private MainWindow? _window;

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr FindWindowW(string? lpClassName, string lpWindowName);

    [DllImport("user32.dll")]
    private static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);

    [DllImport("user32.dll")]
    private static extern bool SetForegroundWindow(IntPtr hWnd);

    public static void LogCrash(string tag, object? ex)
    {
        try
        {
            string dir = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData),
                "A2DPAudioSink"
            );
            Directory.CreateDirectory(dir);
            File.AppendAllText(
                Path.Combine(dir, "winui.log"),
                $"[{DateTime.Now:O}] [{tag}] {ex}{Environment.NewLine}"
            );
        }
        catch
        {
        }
    }

    public App()
    {
        AppDomain.CurrentDomain.UnhandledException += (_, e) =>
            LogCrash("AppDomain", e.ExceptionObject);
        TaskScheduler.UnobservedTaskException += (_, e) =>
            LogCrash("Task", e.Exception);
        this.UnhandledException += (_, e) =>
        {
            LogCrash("Xaml", $"{e.Message}\n{e.Exception}");
        };
        InitializeComponent();
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        try
        {
            _singleInstanceMutex = new Mutex(true, "Local\\A2DPAudioSink_WinUI_SingleInstance", out bool createdNew);
            if (!createdNew)
            {
                var existing = FindWindowW(null, "A2DP Audio Sink");
                if (existing != IntPtr.Zero)
                {
                    ShowWindow(existing, SwRestore);
                    SetForegroundWindow(existing);
                }
                Environment.Exit(0);
                return;
            }

            bool startMinimized = Environment.GetCommandLineArgs()
                .Any(a => string.Equals(a, "--minimized", StringComparison.OrdinalIgnoreCase));

            _window = new MainWindow(startMinimized);
            if (!startMinimized)
            {
                _window.Activate();
            }
        }
        catch (Exception ex)
        {
            LogCrash("OnLaunched", ex);
            throw;
        }
    }
}
