using A2dpAudioSink.UI.Models;
using Microsoft.UI.Dispatching;
using System;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;

namespace A2dpAudioSink.UI.Services;

public sealed class CoreBridgeClient : IDisposable
{
    private readonly DispatcherQueue _dispatcher;
    private readonly SemaphoreSlim _writeLock = new(1, 1);
    private readonly CancellationTokenSource _cts = new();
    private Process? _proc;
    private StreamWriter? _stdin;

    public event Action<BridgeState>? StateReceived;
    public BridgeState? LatestState { get; private set; }

    public CoreBridgeClient(DispatcherQueue dispatcher)
    {
        _dispatcher = dispatcher;
    }

    public bool Start()
    {
        var baseDir = AppContext.BaseDirectory;
        var corePath = Path.Combine(baseDir, "a2dp-audio-sink-core.exe");
        if (!File.Exists(corePath))
        {
            corePath = Path.Combine(baseDir, "a2dp-audio-sink.exe");
        }
        if (!File.Exists(corePath))
        {
            return false;
        }

        var psi = new ProcessStartInfo
        {
            FileName = corePath,
            Arguments = "--bridge",
            WorkingDirectory = baseDir,
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            StandardOutputEncoding = Encoding.UTF8,
            StandardErrorEncoding = Encoding.UTF8,
        };

        _proc = Process.Start(psi);
        if (_proc == null)
        {
            return false;
        }
        _stdin = new StreamWriter(_proc.StandardInput.BaseStream, new UTF8Encoding(false))
        {
            AutoFlush = true
        };

        _ = Task.Run(() => ReadLoopAsync(_proc.StandardOutput, _cts.Token));
        return true;
    }

    private async Task ReadLoopAsync(StreamReader reader, CancellationToken ct)
    {
        try
        {
            while (!ct.IsCancellationRequested)
            {
                var line = await reader.ReadLineAsync(ct).ConfigureAwait(false);
                if (line == null)
                {
                    break;
                }
                if (string.IsNullOrWhiteSpace(line))
                {
                    continue;
                }
                try
                {
                    var state = JsonSerializer.Deserialize<BridgeState>(line);
                    if (state != null)
                    {
                        LatestState = state;
                        _dispatcher.TryEnqueue(() => StateReceived?.Invoke(state));
                    }
                }
                catch
                {
                    // Ignore malformed line
                }
            }
        }
        catch (OperationCanceledException)
        {
        }
        catch
        {
        }
    }

    public void Send(object command)
    {
        _ = SendAsync(command);
    }

    public async Task SendAsync(object command)
    {
        if (_stdin == null)
        {
            return;
        }
        string json = JsonSerializer.Serialize(command);
        await _writeLock.WaitAsync().ConfigureAwait(false);
        try
        {
            if (_stdin != null)
            {
                await _stdin.WriteLineAsync(json).ConfigureAwait(false);
                await _stdin.FlushAsync().ConfigureAwait(false);
            }
        }
        catch
        {
        }
        finally
        {
            _writeLock.Release();
        }
    }

    public void ShutdownAndDispose()
    {
        try
        {
            if (_stdin != null)
            {
                _stdin.WriteLine("{\"type\":\"Shutdown\"}");
                _stdin.Flush();
                _stdin.Dispose();
                _stdin = null;
            }
        }
        catch
        {
        }

        _cts.Cancel();

        try
        {
            if (_proc != null && !_proc.HasExited)
            {
                if (!_proc.WaitForExit(1200))
                {
                    _proc.Kill(entireProcessTree: true);
                }
            }
        }
        catch
        {
        }
    }

    public void Dispose()
    {
        ShutdownAndDispose();
        _proc?.Dispose();
        _cts.Dispose();
        _writeLock.Dispose();
    }
}
