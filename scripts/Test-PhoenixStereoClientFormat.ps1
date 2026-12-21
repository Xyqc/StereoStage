[CmdletBinding()]
param(
    [string]$EndpointId = '{0.0.1.00000000}.{91c8cf5c-0c32-4bed-9ffc-10c595e09d01}'
)

$ErrorActionPreference = 'Stop'

Write-Host 'StereoStage - Phoenix stereo client-format test' -ForegroundColor Cyan
Write-Host "Endpoint: $EndpointId"
Write-Host 'Tests the same shared/non-RAW/autoconvert flags observed in Phoenix.'
Write-Host 'The test initializes a temporary shared-mode client but NEVER starts capture.'
Write-Host 'No endpoint format, registry setting, driver, or Equalizer APO configuration is changed.'
Write-Host ''

$source = @'
using System;
using System.Runtime.InteropServices;

[ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")]
public class StereoProbeMMDeviceEnumerator { }

[ComImport, Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface StereoProbeIMMDeviceEnumerator
{
    [PreserveSig] int EnumAudioEndpoints(int dataFlow, uint stateMask, out IntPtr devices);
    [PreserveSig] int GetDefaultAudioEndpoint(int dataFlow, int role, out IntPtr device);
    [PreserveSig] int GetDevice([MarshalAs(UnmanagedType.LPWStr)] string id, out IntPtr device);
    [PreserveSig] int RegisterEndpointNotificationCallback(IntPtr client);
    [PreserveSig] int UnregisterEndpointNotificationCallback(IntPtr client);
}

[ComImport, Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface StereoProbeIMMDevice
{
    [PreserveSig] int Activate(ref Guid iid, int clsCtx, IntPtr activationParams, out IntPtr interfacePointer);
    [PreserveSig] int OpenPropertyStore(int access, out IntPtr properties);
    [PreserveSig] int GetId(out IntPtr id);
    [PreserveSig] int GetState(out int state);
}

[StructLayout(LayoutKind.Sequential, Pack=2)]
public struct StereoProbeWaveFormatEx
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
public struct StereoProbeWaveFormatExtensible
{
    public StereoProbeWaveFormatEx Format;
    public ushort wValidBitsPerSample;
    public uint dwChannelMask;
    public Guid SubFormat;
}

[StructLayout(LayoutKind.Sequential, Pack=4)]
public struct StereoProbeAudioClientProperties
{
    public uint cbSize;
    public int bIsOffload;
    public int eCategory;
    public int Options;
}

[ComImport, Guid("1CB9AD4C-DBFA-4c32-B178-C2F568A703B2"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface StereoProbeIAudioClient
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

[ComImport, Guid("726778CD-F60A-4eda-82DE-E47610CD78AA"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface StereoProbeIAudioClient2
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
    [PreserveSig] int IsOffloadCapable(int category, [MarshalAs(UnmanagedType.Bool)] out bool capable);
    [PreserveSig] int SetClientProperties(ref StereoProbeAudioClientProperties properties);
    [PreserveSig] int GetBufferSizeLimits(IntPtr format, [MarshalAs(UnmanagedType.Bool)] bool eventDriven, out long minDuration, out long maxDuration);
}

public static class StereoProbeRunner
{
    const int CLSCTX_ALL = 23;
    const int AUDCLNT_SHAREMODE_SHARED = 0;
    const uint PHOENIX_FLAGS = 0x88040000; // EVENTCALLBACK | AUTOCONVERTPCM | SRC_DEFAULT_QUALITY
    static readonly Guid IID_IAudioClient = new Guid("1CB9AD4C-DBFA-4c32-B178-C2F568A703B2");
    static readonly Guid PCM_SUBTYPE = new Guid("00000001-0000-0010-8000-00AA00389B71");

    static string Hr(int hr) { return "0x" + unchecked((uint)hr).ToString("X8"); }

    static IntPtr MakeStereoPcm48k16()
    {
        var f = new StereoProbeWaveFormatExtensible();
        f.Format.wFormatTag = 0xFFFE;
        f.Format.nChannels = 2;
        f.Format.nSamplesPerSec = 48000;
        f.Format.wBitsPerSample = 16;
        f.Format.nBlockAlign = 4;
        f.Format.nAvgBytesPerSec = 192000;
        f.Format.cbSize = 22;
        f.wValidBitsPerSample = 16;
        f.dwChannelMask = 0x3; // FRONT_LEFT | FRONT_RIGHT
        f.SubFormat = PCM_SUBTYPE;
        IntPtr p = Marshal.AllocCoTaskMem(Marshal.SizeOf(typeof(StereoProbeWaveFormatExtensible)));
        Marshal.StructureToPtr(f, p, false);
        return p;
    }

    static string Describe(IntPtr p)
    {
        if (p == IntPtr.Zero) return "<null>";
        var w = (StereoProbeWaveFormatEx)Marshal.PtrToStructure(p, typeof(StereoProbeWaveFormatEx));
        string suffix = "";
        if (w.wFormatTag == 0xFFFE && w.cbSize >= 22)
        {
            var e = (StereoProbeWaveFormatExtensible)Marshal.PtrToStructure(p, typeof(StereoProbeWaveFormatExtensible));
            suffix = ", validBits=" + e.wValidBitsPerSample + ", channelMask=0x" + e.dwChannelMask.ToString("X8") + ", subFormat=" + e.SubFormat;
        }
        return "tag=0x" + w.wFormatTag.ToString("X4") + ", channels=" + w.nChannels + ", rate=" + w.nSamplesPerSec + ", bits=" + w.wBitsPerSample + ", blockAlign=" + w.nBlockAlign + ", avgBytes=" + w.nAvgBytesPerSec + suffix;
    }

    public static void Run(string endpointId)
    {
        object enumObject = null, deviceObject = null, clientObject = null;
        IntPtr devicePtr = IntPtr.Zero, clientPtr = IntPtr.Zero, mix = IntPtr.Zero, stereoFormat = IntPtr.Zero, closest = IntPtr.Zero;
        try
        {
            enumObject = new StereoProbeMMDeviceEnumerator();
            var enumerator = (StereoProbeIMMDeviceEnumerator)enumObject;
            int hr = enumerator.GetDevice(endpointId, out devicePtr);
            if (hr != 0) throw new COMException("GetDevice failed: " + Hr(hr), hr);
            deviceObject = Marshal.GetObjectForIUnknown(devicePtr);
            var device = (StereoProbeIMMDevice)deviceObject;
            Guid iid = IID_IAudioClient;
            hr = device.Activate(ref iid, CLSCTX_ALL, IntPtr.Zero, out clientPtr);
            if (hr != 0) throw new COMException("Activate(IAudioClient) failed: " + Hr(hr), hr);
            clientObject = Marshal.GetObjectForIUnknown(clientPtr);
            var client = (StereoProbeIAudioClient)clientObject;
            var client2 = (StereoProbeIAudioClient2)clientObject;

            hr = client.GetMixFormat(out mix);
            if (hr != 0) throw new COMException("GetMixFormat failed: " + Hr(hr), hr);
            Console.WriteLine("Actual endpoint mix format: " + Describe(mix));

            stereoFormat = MakeStereoPcm48k16();
            hr = client.IsFormatSupported(AUDCLNT_SHAREMODE_SHARED, stereoFormat, out closest);
            if (hr == 0) Console.WriteLine("IsFormatSupported(stereo): S_OK - exact stereo format accepted.");
            else if (hr == 1) Console.WriteLine("IsFormatSupported(stereo): S_FALSE - closest match: " + Describe(closest));
            else Console.WriteLine("IsFormatSupported(stereo): " + Hr(hr) + " (the format query did not accept stereo).");
            if (closest != IntPtr.Zero) { Marshal.FreeCoTaskMem(closest); closest = IntPtr.Zero; }

            var props = new StereoProbeAudioClientProperties();
            props.cbSize = (uint)Marshal.SizeOf(typeof(StereoProbeAudioClientProperties));
            props.bIsOffload = 0;
            props.eCategory = 0; // match Phoenix trace: category Other
            props.Options = 0;   // non-RAW; leave Windows system effects eligible
            int propHr = client2.SetClientProperties(ref props);
            Console.WriteLine("SetClientProperties(category=Other, options=0): " + Hr(propHr));

            hr = client2.Initialize(AUDCLNT_SHAREMODE_SHARED, PHOENIX_FLAGS, 0, 0, stereoFormat, IntPtr.Zero);
            if (hr == 0)
            {
                Console.WriteLine("STEREO INITIALIZE: SUCCESS (S_OK).");
                Console.WriteLine("Windows accepted a 2-channel 48 kHz 16-bit client stream with Phoenix's shared-mode AutoConvertPCM flags.");
                Console.WriteLine("The test did not call Start; no microphone packets were captured by this probe.");
            }
            else
            {
                Console.WriteLine("STEREO INITIALIZE: FAILED (" + Hr(hr) + ").");
                Console.WriteLine("The endpoint did not accept this stereo client format with the tested Phoenix flags.");
            }
        }
        finally
        {
            if (closest != IntPtr.Zero) Marshal.FreeCoTaskMem(closest);
            if (mix != IntPtr.Zero) Marshal.FreeCoTaskMem(mix);
            if (stereoFormat != IntPtr.Zero) Marshal.FreeCoTaskMem(stereoFormat);
            if (clientObject != null && Marshal.IsComObject(clientObject)) Marshal.ReleaseComObject(clientObject);
            if (deviceObject != null && Marshal.IsComObject(deviceObject)) Marshal.ReleaseComObject(deviceObject);
            if (enumObject != null && Marshal.IsComObject(enumObject)) Marshal.ReleaseComObject(enumObject);
            if (clientPtr != IntPtr.Zero) Marshal.Release(clientPtr);
            if (devicePtr != IntPtr.Zero) Marshal.Release(devicePtr);
        }
    }
}
'@

try {
    Add-Type -TypeDefinition $source -Language CSharp
    [StereoProbeRunner]::Run($EndpointId)
}
catch {
    Write-Error $_
    exit 1
}
