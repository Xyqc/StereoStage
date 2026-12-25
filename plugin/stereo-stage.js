// @description StereoStage Windows x64 WASAPI capture, Phoenix Opus send-path and pseudo-stereo adapter for Discord Phoenix through Sunbird.
// @version 0.8.4
// @author Custom project build
// @warning Unofficial Phoenix integration with version-sensitive native hooks. Force-stereo remains opt-in and preserves the original WASAPI capture format. Native-code approval is required.
// @platform windows-x86_64
// @permissions native
// @enabled false

/*
 * StereoStage is an original Sunbird plugin. Its native companion is built from
 * this project's native/src/lib.rs and is installed into Sunbird's SHA-256
 * native cache by scripts/Build-StereoStage.ps1.
 *
 * The cache URL must be HTTPS because Sunbird validates URLs even when the
 * matching SHA-256 DLL is already present locally. The .invalid host is
 * deliberately non-routable; the local cache file is installed by the builder.
 */

const STEREOSTAGE_NATIVE_URL = "https://stereostage.invalid/stereo_stage_native.dll";
const STEREOSTAGE_NATIVE_SHA256 = "__NATIVE_SHA256__";

let nativeLibraryId = null;
let lastStatus = "Native module has not been loaded.";
let applyInFlight = false;
let applyAgain = false;

const settings = phoenix.settings.define({
  enabled: {
    type: "switch",
    title: "Enable StereoStage",
    description: "Enables the native Phoenix/WASAPI and Opus encoder adapter. Mono-origin WASAPI capture packets pass through untouched. Only genuine stereo capture can receive optional gain, balance and linked limiting on an owned copy; if Phoenix later presents dual-mono PCM to a stereo Opus encoder, a restrained final-stage pseudo-stereo side signal is added there. No endpoint or Equalizer APO settings are changed.",
    default: false,
    onChange: () => requestApply(),
  },
  outputMode: {
    type: "select",
    title: "Output channel mode",
    description: "Build 0.8.4 preserves the original WASAPI microphone capture format. Force 2-channel mode requests stereo at Phoenix's higher-level encoder wrapper and leaves the original WASAPI capture format unchanged. The low-level Opus create hook preserves its caller's mono/stereo channel count to avoid mismatching the PCM layout. The native status then reports actual encoder channel arguments, successful Opus packet TOC stereo bits, and whether the encoded PCM has different left/right samples. This is still pseudo-stereo when the microphone endpoint mix is mono. Rejoin voice after switching.",
    options: [
      { value: "preserve", label: "Preserve source channels" },
      { value: "force-stereo", label: "Force 2-channel Opus + encoder-boundary pseudo-stereo" },
    ],
    default: "preserve",
    onChange: () => requestApply(),
  },
  bitrate: {
    type: "number",
    title: "Opus bitrate (kbit/s)",
    description: "Applied live to each existing voice encoder immediately before its next encoded frame. No voice-channel reconnect is needed. The Opus readbacks show what each setting was last applied as.",
    min: 64,
    max: 512,
    step: 16,
    default: 256,
    onChange: () => requestApply(),
  },
  complexity: {
    type: "number",
    title: "Opus complexity",
    description: "Applied live to each existing voice encoder immediately before its next encoded frame. No voice-channel reconnect is needed. The Opus readbacks show what each setting was last applied as.",
    min: 1,
    max: 10,
    step: 1,
    default: 10,
    onChange: () => requestApply(),
  },
  bandwidthPolicy: {
    type: "select",
    title: "Opus bandwidth policy",
    description: "Automatic selection is recommended: it sets the maximum allowed bandpass to fullband while leaving the actual bandpass decision to Opus, which can narrow it when bitrate is constrained. Fixed fullband preserves the previous behavior and can reduce quality at lower bitrates.",
    options: [
      { value: "auto", label: "Automatic (up to fullband)" },
      { value: "fixed-fullband", label: "Fixed fullband (legacy)" },
    ],
    default: "auto",
    onChange: () => requestApply(),
  },
  inbandFec: {
    type: "switch",
    title: "Enable in-band FEC",
    description: "Optional recovery data for packet loss. Opus FEC is only applicable to its LPC/SILK layer; with Music signal mode enabled StereoStage uses FEC mode 2 so it does not force a switch to SILK. With Voice signal mode it uses mode 1, which may switch to SILK when loss is expected to be high. The receiving decoder must request FEC to use the redundancy. Off by default.",
    default: false,
    onChange: () => requestApply(),
  },
  packetLossPercent: {
    type: "number",
    title: "Expected packet loss (%)",
    description: "Tells Opus what packet-loss rate to optimize against (0–100%). Higher values trade some quality on clean connections for greater resilience under loss. This does not measure actual loss; use your call/network statistics to choose a realistic value.",
    min: 0,
    max: 100,
    step: 1,
    default: 0,
    onChange: () => requestApply(),
  },
  musicSignal: {
    type: "switch",
    title: "Music signal mode",
    description: "Applied live before the next encoded frame. Biases Opus toward MDCT/music coding. With FEC enabled, this selects the conservative FEC mode that does not necessarily force a switch to SILK. The actual FEC benefit still depends on the selected codec layer and receiving decoder.",
    default: true,
    onChange: () => requestApply(),
  },
  gainDb: {
    type: "number",
    title: "Microphone gain (dB)",
    description: "Live PCM16 capture gain in dB. Applies only to genuine stereo-origin capture; mono-origin capture is left untouched.",
    min: -12,
    max: 18,
    step: 0.5,
    default: 0,
    onChange: () => requestApply(),
  },
  stereoWidth: {
    type: "number",
    title: "Stereo width (%)",
    description: "Controls synthetic side width. If Phoenix's voice-processing stage collapses the mic to dual-mono, StereoStage generates a side signal at the final Opus encoder input using the selected Diffuse all-pass algorithm (default) or Classic 7 ms delay (fallback). This is pseudo-stereo, not recovered microphone stereo.",
    min: 0,
    max: 200,
    step: 5,
    default: 100,
    onChange: () => requestApply(),
  },
  stereoAlgorithm: {
    type: "select",
    title: "Mono-to-stereo algorithm",
    description: "Selects how the synthetic side channel is generated when the verified stereo Opus input is mono-like. Diffuse is the recommended default: its four-stage all-pass side path avoids relying on one discrete 7 ms delay. Classic remains available as a simpler compatibility fallback. Both keep bass centered and reconstruct L/R as mid plus/minus side; genuine stereo input passes through unchanged.",
    options: [
      { value: "classic", label: "Classic 7 ms delay (fallback)" },
      { value: "diffuse", label: "Diffuse all-pass (recommended)" },
    ],
    default: "diffuse",
    onChange: () => requestApply(),
  },
  balance: {
    type: "number",
    title: "Left / right balance",
    description: "Live left/right level balance applied only to genuine stereo-origin capture buffers. Mono-origin capture is left untouched.",
    min: -100,
    max: 100,
    step: 1,
    default: 0,
    onChange: () => requestApply(),
  },
  limiter: {
    type: "switch",
    title: "Soft peak limiter",
    description: "Applies a soft saturation limiter only to genuine stereo-origin capture samples. Mono-origin capture is left untouched.",
    default: true,
    onChange: () => requestApply(),
  },
  refreshStatus: {
    type: "button",
    title: "Refresh native status",
    onPress: () => refreshStatus(),
  },
  resetSessionStats: {
    type: "button",
    title: "Reset session statistics",
    description: "Reset capture and Opus activity counters without changing audio settings or detaching hooks. Use before reconnecting to voice for a fresh measurement window.",
    onPress: () => resetSessionStats(),
  },
  showStatus: {
    type: "notice",
    title: "Status is written to the Sunbird Console. Check phoenix.ready and the Phoenix/WASAPI hooks first. The root opusCtl object reports checked Opus settings. Auto bandwidth mode performs ten SET calls per application (including clearing any previous fixed-bandwidth override); fixed-fullband mode performs nine. Each application performs eleven GET readbacks. A zero SET/GET failure count is expected. lastGetSuccessMask 2047 means all eleven readbacks succeeded; lastReadbackMatchMask 511 means all nine requested controls matched their policy-specific readbacks. SET failure bits 0–8 identify bitrate, complexity, VBR, DTX, bandwidth policy, signal, force channels, FEC and expected packet loss; GET failure bits 0–10 identify application, bitrate, complexity, VBR, DTX, current bandwidth, signal, force channels, maximum bandwidth, FEC and expected packet loss. lastReadback.bandwidth is the configured bandpass selector (OPUS_AUTO in automatic mode or an explicit bandpass in fixed mode); maxBandwidth is the configured maximum cap. lastRequested.bandwidthPolicy is 0=automatic and 1=fixed fullband. inbandFec readback is 0=off, 1=FEC with possible SILK switching, and 2=FEC without necessarily switching to SILK for music. liveApplyCalls counts updates applied to existing encoders immediately before their next frame. Application 2048 is VOIP and 2049 is AUDIO; bandwidth 1105 is FULLBAND; signal 3001 is VOICE and 3002 is MUSIC; forceChannels is 1 for mono or 2 for stereo. These settings do not reconnect or reinitialize voice encoders. WASAPI status also reports silent, discontinuity and timestamp-error packet flags. Use Reset session statistics before reconnecting for a fresh measurement window. opusAveragePayloadBitrateBps is the average local Opus payload rate over encoded frame duration; it excludes returns of 2 bytes or fewer because Opus says those frames need not be transmitted. It is not network/RTP bitrate. opusNoTransmitFrames counts those short returns. opusEncodeErrors counts negative encoder returns. The payload-size fields show the packet byte distribution. Input-level fields divide encoded frames into RMS bands: below -80 dBFS, -80 to -60, -60 to -40, -40 to -20, and at/above -20 dBFS. FEC mode is 0=off, 1=enabled with voice-oriented SILK fallback allowed, and 2=enabled without necessarily switching to SILK for music. opusCtl.lastGetSuccessMask 2047 means all eleven GET readbacks succeeded; lastReadbackMatchMask 511 means all nine requested controls match their readbacks. SET failure mask bits 0–8 identify bitrate, complexity, VBR, DTX, bandwidth policy, signal, force channels, FEC and expected packet loss; GET failure mask bits 0–10 identify application, bitrate, complexity, VBR, DTX, current bandwidth, signal, force channels, maximum bandwidth, FEC and expected packet loss. Automatic bandwidth uses OPUS_SET_BANDWIDTH(OPUS_AUTO) plus OPUS_SET_MAX_BANDWIDTH(fullband); fixed mode uses OPUS_SET_BANDWIDTH(fullband). The lastRequested.bandwidthPolicy field is 0=automatic and 1=fixed fullband. opusCtl.liveApplyCalls counts settings updates applied to existing encoders before their next frame. pseudoStereoAlgorithm 0 is Classic 7 ms delay (fallback) and 1 is Diffuse all-pass (default). opusInputFramesMonoLikeQuiet counts stereo-layout frames below the pseudo-stereo signal gate; opusInputFramesAlreadyStereo counts frames that already have meaningful L/R difference; opusInputFramesMonoLikeUnwidened counts mono-like frames above the signal gate that were not modified. opusEncoderNewAlreadyStereoCalls counts constructor calls where Phoenix already supplied stereo mode, so no channel-mode override was needed. Stereo TOC is local encoder evidence, not remote delivery confirmation. The native Opus DSP state cache keeps four encoder histories per encode thread. Check opusDspStateCacheSlots=4; opusDspStateCacheHits should rise during steady encoding; opusDspStateCacheMisses counts first use or reinitialization; opusDspStateCacheEvictions should remain zero. Nonzero evictions mean more than four encoder instances are sharing one encode thread and an older history had to be recycled. opusDspAlgorithmResets counts algorithm switches; opusDspNonfiniteResets counts filter-history resets after non-finite PCM. Cache entries also carry an encoder-generation tag so a recycled Opus pointer does not inherit an old stream's history.",
  },
});

function configPayload() {
  const fields = [
    settings.enabled ? "1" : "0",
    settings.outputMode === "force-stereo" ? "1" : "0",
    String(Number(settings.gainDb) || 0),
    String(Number.isFinite(Number(settings.stereoWidth)) ? Number(settings.stereoWidth) : 100),
    String(Number(settings.balance) || 0),
    settings.limiter ? "1" : "0",
    String(Math.round((Number(settings.bitrate) || 256) * 1000)),
    String(Math.round(Number(settings.complexity) || 10)),
    settings.musicSignal ? "1" : "0",
    settings.stereoAlgorithm === "classic" ? "0" : "1",
    settings.bandwidthPolicy === "fixed-fullband" ? "1" : "0",
    settings.inbandFec ? "1" : "0",
    String(Math.max(0, Math.min(100, Math.round(Number(settings.packetLossPercent) || 0)))),
  ];
  return fields.join("|");
}

function logStatus(message) {
  lastStatus = String(message);
  phoenix.log.info("[StereoStage] " + lastStatus);
}

function callNative(name, argument) {
  if (nativeLibraryId === null || !phoenix.native) return undefined;
  try {
    return phoenix.native.call(nativeLibraryId, name, argument || "");
  } catch (error) {
    logStatus("Native call " + name + " failed: " + String(error));
    return undefined;
  }
}

async function ensureNative() {
  if (nativeLibraryId !== null) return nativeLibraryId;
  if (!phoenix.native || typeof phoenix.native.load !== "function") {
    throw new Error("This Sunbird build does not expose phoenix.native. Update Sunbird before using StereoStage.");
  }
  if (!/^[0-9a-f]{64}$/i.test(STEREOSTAGE_NATIVE_SHA256) || STEREOSTAGE_NATIVE_SHA256.includes("__")) {
    throw new Error("The native DLL hash has not been generated. Run scripts/Build-StereoStage.ps1 first, then install the generated dist/stereo-stage.js file.");
  }
  try {
    nativeLibraryId = await phoenix.native.load(STEREOSTAGE_NATIVE_URL, STEREOSTAGE_NATIVE_SHA256);
  } catch (error) {
    const detail = String(error);
    throw new Error(
      "Sunbird could not find a matching StereoStage DLL in its native cache. " +
      "It expects <Sunbird home>\\native\\" + STEREOSTAGE_NATIVE_SHA256 + ".dll. " +
      "Re-run scripts/Build-StereoStage.ps1 so it copies the DLL into the active runtime home; " +
      "for a custom home, pass -SunbirdHome with the folder containing plugins and native. " +
      "The .invalid URL is only a cache-miss fallback. Loader error: " + detail
    );
  }
  logStatus("StereoStage 0.8.4 loaded. The native module scans Phoenix media-core .text for unique, version-checked Opus send-path signatures. Force mode remains opt-in; check phoenix.ready and capture/Opus telemetry before relying on it.");
  return nativeLibraryId;
}

async function applyNow() {
  if (!settings.enabled) {
    if (nativeLibraryId !== null) {
      callNative("stereostage_configure", configPayload());
      logStatus("StereoStage is disabled. PCM capture processing and force-stereo substitution are disabled for newly initialized clients; reconnect the voice channel to recreate capture.");
    }
    return;
  }
  await ensureNative();
  const result = callNative("stereostage_configure", configPayload());
  if (result) logStatus(result);
  await refreshStatus();
}

async function requestApply() {
  if (applyInFlight) {
    applyAgain = true;
    return;
  }
  applyInFlight = true;
  try {
    do {
      applyAgain = false;
      await applyNow();
    } while (applyAgain);
  } catch (error) {
    logStatus(String(error));
  } finally {
    applyInFlight = false;
  }
}

function resetSessionStats() {
  if (nativeLibraryId === null) {
    logStatus("Enable StereoStage before resetting session statistics.");
    return;
  }
  const result = callNative("stereostage_reset_session_stats", "");
  if (result) logStatus(result);
  refreshStatus();
}

async function refreshStatus() {
  if (nativeLibraryId === null) {
    logStatus(lastStatus);
    return;
  }
  const result = callNative("stereostage_get_status", "");
  if (result) logStatus(result);
}

if (settings.enabled) requestApply();
phoenix.onUnload(() => {
  // Sunbird removes this plugin's native hooks when the native library unloads.
  nativeLibraryId = null;
});
