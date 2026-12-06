using System.Collections.Generic;
using System.Text.Json.Serialization;

namespace A2dpAudioSink.UI.Models;

public sealed class BridgeState
{
    [JsonPropertyName("version")]
    public string Version { get; set; } = "0.3.0";

    [JsonPropertyName("selectedDeviceId")]
    public string? SelectedDeviceId { get; set; }

    [JsonPropertyName("devices")]
    public List<BridgeDevice> Devices { get; set; } = new();

    [JsonPropertyName("nowPlaying")]
    public BridgeNowPlaying NowPlaying { get; set; } = new();

    [JsonPropertyName("dongle")]
    public BridgeDongle Dongle { get; set; } = new();

    [JsonPropertyName("statusBanner")]
    public string StatusBanner { get; set; } = "Ready";

    [JsonPropertyName("hfpGlobalStatus")]
    public string HfpGlobalStatus { get; set; } = "";

    [JsonPropertyName("startOnBoot")]
    public bool StartOnBoot { get; set; }

    [JsonPropertyName("outputGainDb")]
    public double OutputGainDb { get; set; } = -9.0;

    [JsonPropertyName("anyConnected")]
    public bool AnyConnected { get; set; }

    [JsonPropertyName("telemetry")]
    public BridgeTelemetry Telemetry { get; set; } = new();
}

public sealed class BridgeTelemetry
{
    [JsonPropertyName("backend")]
    public string Backend { get; set; } = "Idle";

    [JsonPropertyName("codec")]
    public string Codec { get; set; } = "None";

    [JsonPropertyName("sampleRateHz")]
    public uint SampleRateHz { get; set; }

    [JsonPropertyName("bitrateKbps")]
    public uint BitrateKbps { get; set; }

    [JsonPropertyName("packetsPerSec")]
    public uint PacketsPerSec { get; set; }

    [JsonPropertyName("totalPackets")]
    public ulong TotalPackets { get; set; }

    [JsonPropertyName("droppedFrames")]
    public ulong DroppedFrames { get; set; }

    [JsonPropertyName("decoderSynced")]
    public bool DecoderSynced { get; set; }

    [JsonPropertyName("peakLevel")]
    public float PeakLevel { get; set; }

    [JsonPropertyName("wasapiFormat")]
    public string WasapiFormat { get; set; } = "";

    [JsonPropertyName("dongleVidPid")]
    public string DongleVidPid { get; set; } = "None";

    [JsonPropertyName("dongleBdAddr")]
    public string DongleBdAddr { get; set; } = "None";

    [JsonPropertyName("avrcpReady")]
    public bool AvrcpReady { get; set; }

    [JsonPropertyName("connectedDevice")]
    public string ConnectedDevice { get; set; } = "None";

    [JsonPropertyName("connectedMac")]
    public string ConnectedMac { get; set; } = "None";

    [JsonPropertyName("recentLogs")]
    public List<string> RecentLogs { get; set; } = new();
}

public sealed class BridgeDevice
{
    [JsonPropertyName("id")]
    public string Id { get; set; } = "";

    [JsonPropertyName("name")]
    public string Name { get; set; } = "";

    [JsonPropertyName("macAddress")]
    public string MacAddress { get; set; } = "";

    [JsonPropertyName("isPresent")]
    public bool IsPresent { get; set; }

    [JsonPropertyName("status")]
    public string Status { get; set; } = "Disconnected";

    [JsonPropertyName("statusLabel")]
    public string StatusLabel { get; set; } = "Disconnected";

    [JsonPropertyName("connectedViaWinusb")]
    public bool ConnectedViaWinusb { get; set; }

    [JsonPropertyName("activeCodec")]
    public string ActiveCodec { get; set; } = "SBC (Native)";

    [JsonPropertyName("hfpStatus")]
    public string HfpStatus { get; set; } = "Off";

    [JsonPropertyName("audioSignalActive")]
    public bool AudioSignalActive { get; set; }

    [JsonPropertyName("backend")]
    public string Backend { get; set; } = "WindowsNative";

    [JsonPropertyName("preferredCodec")]
    public string PreferredCodec { get; set; } = "AutoBest";

    [JsonPropertyName("allowIncoming")]
    public bool AllowIncoming { get; set; } = true;

    [JsonPropertyName("autoConnect")]
    public bool AutoConnect { get; set; }

    [JsonPropertyName("micPassthroughHfp")]
    public bool MicPassthroughHfp { get; set; }

    [JsonPropertyName("syncVolume")]
    public bool SyncVolume { get; set; } = true;

    [JsonIgnore]
    public string BadgeText => Status switch
    {
        "Connected" => AudioSignalActive ? "Connected · Streaming" : "Connected",
        "Connecting" => "Connecting…",
        "Listening" => "Ready",
        "Cooldown" => "Cooldown",
        _ => "Offline",
    };

    [JsonIgnore]
    public string SubtitleText => ConnectedViaWinusb || Backend == "WinUsbDongle"
        ? $"{ActiveCodec} · HFP: {HfpStatus}"
        : $"SBC (Native Stack) · HFP: {HfpStatus}";
}

public sealed class BridgeNowPlaying
{
    [JsonPropertyName("hasSession")]
    public bool HasSession { get; set; }

    [JsonPropertyName("title")]
    public string Title { get; set; } = "";

    [JsonPropertyName("artist")]
    public string Artist { get; set; } = "";

    [JsonPropertyName("album")]
    public string Album { get; set; } = "";

    [JsonPropertyName("isPlaying")]
    public bool IsPlaying { get; set; }

    [JsonPropertyName("sourceLabel")]
    public string SourceLabel { get; set; } = "";

    [JsonPropertyName("artWidth")]
    public uint ArtWidth { get; set; }

    [JsonPropertyName("artHeight")]
    public uint ArtHeight { get; set; }

    [JsonPropertyName("artBgraBase64")]
    public string? ArtBgraBase64 { get; set; }
}

public sealed class BridgeDongle
{
    [JsonPropertyName("detected")]
    public bool Detected { get; set; }

    [JsonPropertyName("description")]
    public string Description { get; set; } = "";

    [JsonPropertyName("activeCodec")]
    public string ActiveCodec { get; set; } = "None";

    [JsonPropertyName("syncedVolumePct")]
    public byte? SyncedVolumePct { get; set; }

    [JsonPropertyName("connectedMac")]
    public string? ConnectedMac { get; set; }
}
