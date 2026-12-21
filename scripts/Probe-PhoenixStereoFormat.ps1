[CmdletBinding()]
param(
    [string]$EndpointId = '{0.0.1.00000000}.{91c8cf5c-0c32-4bed-9ffc-10c595e09d01}'
)

$ErrorActionPreference = 'Stop'

Write-Host 'StereoStage - read-only WASAPI stereo format support probe' -ForegroundColor Cyan
Write-Host "Endpoint: $EndpointId"
Write-Host 'This script only calls GetMixFormat and IsFormatSupported. It does not initialize or modify an audio stream.'
Write-Host ''

$source = @'
using System;
using System.Runtime.InteropServices;

[ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E"), ClassInterface(ClassInterfaceType.None)]
public class MMDeviceEnumeratorComObject { }

[ComImport, Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IMMDeviceEnumeratorProbe
{
    [PreserveSig] int EnumAudioEndpoints(int dataFlow, uint stateMask, out IntPtr devices);
    [PreserveSig] int GetDefaultAudioEndpoint(int dataFlow, int role, out IntPtr device);
    [PreserveSig] int GetDevice([MarshalAs(UnmanagedType.LPWStr)] string id, out IntPtr device);
    [PreserveSig] int RegisterEndpointNotificationCallback(IntPtr client);
    [PreserveSig] int UnregisterEndpointNotificationCallback(IntPtr client);
}

[ComImport, Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IMMDeviceProbe
{
    [PreserveSig] int Activate(ref Guid iid, int clsCtx, IntPtr activationParams, out IntPtr interfacePointer);
    [PreserveSig] int OpenPropertyStore(int access, out IntPtr properties);
    [PreserveSig] int GetId(out IntPtr id);
    [PreserveSig] int GetState(out int state);
}

[ComImport, Guid("1CB9AD4C-DBFA-4c32-B178-C2F568A703B2"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IAudioClientProbe
{
    [PreserveSig] int Initialize(int shareMode, uint streamFlags, long bufferDuration, long periodicity, IntPtr format, IntPtr sessionGuid);
    [PreserveSig] int GetBufferSize(out uint bufferSize);
    [PreserveSig] int GetStreamLatency(out long latency);
    [PreserveSig] int GetCurrentPadding(out uint padding);
    [PreserveSig] int IsFormatSupported(int shareMode, IntPtr format, out IntPtr closestMatch);
    [PreserveSig] int GetMixFormat(out IntPtr format);
    [PreserveSig] int GetDevicePeriod(out long defaultPeriod, out long minimumPeriod);
    [PreserveSig] int Start();
    [PreserveSig] int Stop();
    [PreserveSig] int Reset();
    [PreserveSig] int SetEventHandle(IntPtr eventHandle);
    [PreserveSig] int GetService(ref Guid iid, out IntPtr service);
}

[StructLayout(LayoutKind.Sequential, Pack=2)]
public struct WaveFormatExProbe
{
    public ushort wFormatTag;
    public ushort nChannels;
    public uint nSamplesPerSec;
    public uint nAvgBytesPerSec;
    public ushort nBlockAlign;
    public ushort wBitsPerSample;
    public ushort cbSize;
}

[StructLayout(LayoutKind.Sequential, Pack=2)]
public struct WaveFormatExtensibleProbe
{
    public WaveFormatExProbe Format;
    public ushort wValidBitsPerSample;
    public uint dwChannelMask;
    public Guid SubFormat;
}

public static class StereoFormatProbe
{
    const int CLSCTX_ALL = 23;
    const int AUDCLNT_SHAREMODE_SHARED = 0;
    static readonly Guid IID_IAudioClient = new Guid("1CB9AD4C-DBFA-4c32-B178-C2F568A703B2");
    static readonly Guid KSDATAFORMAT_SUBTYPE_PCM = new Guid("00000001-0000-0010-8000-00AA00389B71");
    static readonly Guid KSDATAFORMAT_SUBTYPE_IEEE_FLOAT = new Guid("00000003-0000-0010-8000-00AA00389B71");

    static string Hr(int hr) { return "0x" + unchecked((uint)hr).ToString("X8"); }

    static IntPtr MakeExtensible(ushort channels, uint rate, ushort bits, uint mask, Guid subtype)
    {
        var w = new WaveFormatExtensibleProbe();
        w.Format.wFormatTag = 0xFFFE;
        w.Format.nChannels = channels;
        w.Format.nSamplesPerSec = rate;
        w.Format.wBitsPerSample = bits;
        w.Format.nBlockAlign = (ushort)(channels * (bits / 8));
        w.Format.nAvgBytesPerSec = rate * w.Format.nBlockAlign;
        w.Format.cbSize = 22;
        w.wValidBitsPerSample = bits;
        w.dwChannelMask = mask;
        w.SubFormat = subtype;
        IntPtr p = Marshal.AllocCoTaskMem(Marshal.SizeOf(typeof(WaveFormatExtensibleProbe)));
        Marshal.StructureToPtr(w, p, false);
        return p;
    }

    static IntPtr MakePcmWaveFormatEx(ushort channels, uint rate, ushort bits)
    {
        var w = new WaveFormatExProbe();
        w.wFormatTag = 1;
        w.nChannels = channels;
        w.nSamplesPerSec = rate;
        w.wBitsPerSample = bits;
        w.nBlockAlign = (ushort)(channels * (bits / 8));
        w.nAvgBytesPerSec = rate * w.nBlockAlign;
        w.cbSize = 0;
        IntPtr p = Marshal.AllocCoTaskMem(Marshal.SizeOf(typeof(WaveFormatExProbe)));
        Marshal.StructureToPtr(w, p, false);
        return p;
    }

    static string Describe(IntPtr p)
    {
        if (p == IntPtr.Zero) return "<null>";
        var w = (WaveFormatExProbe)Marshal.PtrToStructure(p, typeof(WaveFormatExProbe));
        string ext = "";
        if (w.wFormatTag == 0xFFFE && w.cbSize >= 22)
        {
            var e = (WaveFormatExtensibleProbe)Marshal.PtrToStructure(p, typeof(WaveFormatExtensibleProbe));
            ext = ", validBits=" + e.wValidBitsPerSample + ", channelMask=0x" + e.dwChannelMask.ToString("X8") + ", subFormat=" + e.SubFormat;
        }
        return "tag=0x" + w.wFormatTag.ToString("X4") + ", channels=" + w.nChannels + ", rate=" + w.nSamplesPerSec + ", bits=" + w.wBitsPerSample + ", blockAlign=" + w.nBlockAlign + ", avgBytes=" + w.nAvgBytesPerSec + ", cbSize=" + w.cbSize + ext;
    }

    static void Probe(IAudioClientProbe client, string name, IntPtr fmt)
    {
        IntPtr closest = IntPtr.Zero;
        int hr = client.IsFormatSupported(AUDCLNT_SHAREMODE_SHARED, fmt, out closest);
        string result;
        if (hr == 0) result = "SUPPORTED (S_OK)";
        else if (hr == 1) result = "CLOSEST MATCH (S_FALSE): " + Describe(closest);
        else result = "NOT SUPPORTED / ERROR (" + Hr(hr) + ")";
        Console.WriteLine(name + ": " + result);
        if (closest != IntPtr.Zero) Marshal.FreeCoTaskMem(closest);
    }

    public static void Run(string endpointId)
    {
        object enumeratorObject = null;
        IntPtr devicePtr = IntPtr.Zero;
        IntPtr clientPtr = IntPtr.Zero;
        IntPtr mix = IntPtr.Zero;
        IntPtr pcmStereo = IntPtr.Zero;
        IntPtr extStereoPcm = IntPtr.Zero;
        IntPtr extStereoFloat = IntPtr.Zero;
        try
        {
            enumeratorObject = new MMDeviceEnumeratorComObject();
            var enumerator = (IMMDeviceEnumeratorProbe)enumeratorObject;
            int hr = enumerator.GetDevice(endpointId, out devicePtr);
            if (hr != 0) throw new COMException("IMMDeviceEnumerator.GetDevice failed: " + Hr(hr), hr);
            var device = (IMMDeviceProbe)Marshal.GetObjectForIUnknown(devicePtr);
            Guid audioClientIid = IID_IAudioClient;
            hr = device.Activate(ref audioClientIid, CLSCTX_ALL, IntPtr.Zero, out clientPtr);
            if (hr != 0) throw new COMException("IMMDevice.Activate(IAudioClient) failed: " + Hr(hr), hr);
            var client = (IAudioClientProbe)Marshal.GetObjectForIUnknown(clientPtr);
            hr = client.GetMixFormat(out mix);
            if (hr != 0) throw new COMException("IAudioClient.GetMixFormat failed: " + Hr(hr), hr);
            Console.WriteLine("Endpoint mix format: " + Describe(mix));
            Console.WriteLine("Shared-mode support probes (read-only):");
            pcmStereo = MakePcmWaveFormatEx(2, 48000, 16);
            extStereoPcm = MakeExtensible(2, 48000, 16, 0x3, KSDATAFORMAT_SUBTYPE_PCM);
            extStereoFloat = MakeExtensible(2, 48000, 32, 0x3, KSDATAFORMAT_SUBTYPE_IEEE_FLOAT);
            Probe(client, "Stereo PCM 16-bit 48 kHz WAVEFORMATEX", pcmStereo);
            Probe(client, "Stereo PCM 16-bit 48 kHz WAVEFORMATEXTENSIBLE", extStereoPcm);
            Probe(client, "Stereo float 32-bit 48 kHz WAVEFORMATEXTENSIBLE", extStereoFloat);
            Console.WriteLine("No audio stream was initialized, started, or modified.");
        }
        finally
        {
            if (mix != IntPtr.Zero) Marshal.FreeCoTaskMem(mix);
            if (pcmStereo != IntPtr.Zero) Marshal.FreeCoTaskMem(pcmStereo);
            if (extStereoPcm != IntPtr.Zero) Marshal.FreeCoTaskMem(extStereoPcm);
            if (extStereoFloat != IntPtr.Zero) Marshal.FreeCoTaskMem(extStereoFloat);
            if (clientPtr != IntPtr.Zero) Marshal.Release(clientPtr);
            if (devicePtr != IntPtr.Zero) Marshal.Release(devicePtr);
            if (enumeratorObject != null && Marshal.IsComObject(enumeratorObject)) Marshal.ReleaseComObject(enumeratorObject);
        }
    }
}
'@

try {
    Add-Type -TypeDefinition $source -Language CSharp
    [StereoFormatProbe]::Run($EndpointId)
}
catch {
    Write-Error $_
    exit 1
}
