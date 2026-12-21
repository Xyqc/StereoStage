// @description StereoStage experimental WASAPI capture, Phoenix Opus send-path and stereo telemetry adapter for Discord Phoenix through Sunbird.
// @version 0.8.3
// @author Custom project build
// @warning Experimental: opt-in force-stereo mode preserves the original WASAPI microphone capture format in this diagnostic build. Native-code approval is required.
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
    description: "Diagnostic build 0.8.3 deliberately preserves the original WASAPI microphone capture format. Force 2-channel mode requests stereo at Phoenix's higher-level encoder wrapper and leaves the original WASAPI capture format unchanged. The low-level Opus create hook preserves its caller's mono/stereo channel count to avoid mismatching the PCM layout. The native status then reports actual encoder channel arguments, successful Opus packet TOC stereo bits, and whether the encoded PCM has different left/right samples. This is still pseudo-stereo when the microphone endpoint mix is mono. Rejoin voice after switching.",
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
    description: "Applied when a new 48 kHz Phoenix Opus voice encoder is initialized. Reconnect after changing these settings. The root opusCtl status reports SET failures and actual values read back from the last initialized encoder.",
    min: 64,
    max: 512,
    step: 16,
    default: 256,
    onChange: () => requestApply(),
  },
  complexity: {
    type: "number",
    title: "Opus complexity",
    description: "Applied when a new 48 kHz Phoenix Opus voice encoder is initialized. Reconnect after changing these settings. The root opusCtl status reports SET failures and actual values read back from the last initialized encoder.",
    min: 1,
    max: 10,
    step: 1,
    default: 10,
    onChange: () => requestApply(),
  },
  musicSignal: {
    type: "switch",
    title: "Music signal mode",
    description: "Applied when a new 48 kHz Phoenix Opus voice encoder is initialized. Reconnect after changing this setting. The root opusCtl status reports the signal hint read back from the last initialized encoder.",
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
    description: "Controls synthetic side width. If Phoenix's voice-processing stage collapses the mic to dual-mono, StereoStage generates a side signal at the final Opus encoder input using the selected Classic 7 ms delay or experimental Diffuse all-pass algorithm. This is pseudo-stereo, not recovered microphone stereo.",
    min: 0,
    max: 200,
    step: 5,
    default: 100,
    onChange: () => requestApply(),
  },
  stereoAlgorithm: {
    type: "select",
    title: "Mono-to-stereo algorithm",
    description: "Selects how the synthetic side channel is generated when the verified stereo Opus input is mono-like. Classic keeps the existing 7 ms delayed/high-passed side. Diffuse uses the original four-stage all-pass diffuser. Transient-guarded Diffuse uses a shorter all-pass cascade and briefly centers sharp onsets to reduce transient smearing. All modes keep bass centered and reconstruct L/R as mid plus/minus side; the two Diffuse modes are experimental and do not alter genuine stereo input.",
    options: [
      { value: "classic", label: "Classic 7 ms delay (compatible)" },
      { value: "diffuse", label: "Diffuse all-pass (experimental)" },
      { value: "transient-diffuse", label: "Transient-guarded Diffuse (experimental)" },
    ],
    default: "classic",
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
    title: "Status is written to the Sunbird Console. Check phoenix.ready and the Phoenix/WASAPI hooks first. The root opusCtl object reports checked encoder controls: setCalls should rise by 7 per initialized encoder, getCalls by 8, and failure counts should remain zero. lastGetSuccessMask 255 means all eight readbacks succeeded, and lastReadbackMatchMask 127 means all seven requested values match their Opus readbacks; lastSetFailureMask and lastGetFailureMask identify rejected requests by bit position (SET: bitrate, complexity, VBR, DTX, bandwidth, signal, force channels; GET: application, bitrate, complexity, VBR, DTX, bandwidth, signal, force channels). lastReadback contains values returned by Opus for the last initialized encoder: bitrate is in bits/s, application 2048 is VOIP and 2049 is AUDIO, bandwidth 1105 is FULLBAND, signal 3001 is VOICE and 3002 is MUSIC, and forceChannels is 1 for mono or 2 for stereo. WASAPI status also reports silent, discontinuity and timestamp-error packet flags. Use Reset session statistics before reconnecting for a fresh measurement window. opusAveragePayloadBitrateBps is the average local Opus payload rate over encoded frame duration; it excludes returns of 2 bytes or fewer because Opus says those frames need not be transmitted. It is not network/RTP bitrate. opusNoTransmitFrames counts those short returns. opusEncodeErrors counts negative encoder returns. The payload-size fields show the packet byte distribution. Input-level fields divide encoded frames into RMS bands: below -80 dBFS, -80 to -60, -60 to -40, -40 to -20, and at/above -20 dBFS. pseudoStereoAlgorithm 0 is Classic 7 ms delay, 1 is Diffuse all-pass and 2 is transient-guarded Diffuse; Classic remains the default. transientGuardBlocks counts analysed 0.833 ms signal blocks; transientGuardDetections counts sharp energy rises; transientGuardMutedBlocks counts blocks where synthetic side was briefly centered. The guard affects only the generated side channel, not the original mid signal. opusInputFramesMonoLikeQuiet counts stereo-layout frames below the pseudo-stereo signal gate; opusInputFramesAlreadyStereo counts frames that already have meaningful L/R difference; opusInputFramesMonoLikeUnwidened counts mono-like frames above the signal gate that were not modified. opusEncoderNewAlreadyStereoCalls counts constructor calls where Phoenix already supplied stereo mode, so no channel-mode override was needed. Stereo TOC is local encoder evidence, not remote delivery confirmation. The native Opus DSP state cache keeps four encoder histories per encode thread. Check opusDspStateCacheSlots=4; opusDspStateCacheHits should rise during steady encoding; opusDspStateCacheMisses counts first use or reinitialization; opusDspStateCacheEvictions should remain zero. Nonzero evictions mean more than four encoder instances are sharing one encode thread and an older history had to be recycled. opusDspAlgorithmResets counts algorithm switches; opusDspNonfiniteResets counts filter-history resets after non-finite PCM. Cache entries also carry an encoder-generation tag so a recycled Opus pointer does not inherit an old stream's history.",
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
    settings.stereoAlgorithm === "diffuse" ? "1" : settings.stereoAlgorithm === "transient-diffuse" ? "2" : "0",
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
  nativeLibraryId = await phoenix.native.load(STEREOSTAGE_NATIVE_URL, STEREOSTAGE_NATIVE_SHA256);
  logStatus("StereoStage 0.8.3 loaded. The native module scans Phoenix media-core .text for unique, version-checked Opus send-path signatures. Force mode remains opt-in; check phoenix.ready and capture/Opus telemetry before relying on it.");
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
