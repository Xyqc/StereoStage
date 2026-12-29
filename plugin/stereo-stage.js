// @description Discord Phoenix stereo voice-send and pseudo-stereo enhancement through Sunbird.
// @version 0.8.5
// @author Xyqc
// @warning Unofficial Phoenix integration with version-sensitive native hooks. Use a Discord build marked supported by your Sunbird release. Force-stereo remains opt-in and preserves the original WASAPI capture format. Native-code approval is required.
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
    description: "Enables Phoenix/WASAPI capture and Opus encoding. Mono audio stays unchanged. Stereo audio can use gain, balance, limiting, and subtle pseudo-stereo processing. Does not change Windows audio or Equalizer APO settings.",
    default: false,
    onChange: () => requestApply(),
  },
  outputMode: {
    type: "select",
    title: "Output channel mode",
    description: "StereoStage keeps the microphone’s original WASAPI format. Force 2-channel mode requests stereo from Phoenix without changing the capture format. The Opus encoder keeps the channel count matched to the audio input. Status shows the encoder’s channel count, whether packets are marked stereo, and whether left and right audio differ. Mono microphone input still results in pseudo-stereo. Rejoin voice after changing this setting.",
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
    description: "Enter 64–512 kbit/s (16 kbit/s steps). The value is clamped and snapped to this range, then applied before the next encoded frame. No reconnect is needed.",
    default: 256,
    onChange: () => requestApply(),
  },
  complexity: {
    type: "number",
    title: "Opus complexity",
    description: "Enter a whole number from 1 to 10. The value is clamped to that range and applied before the next encoded frame.",
    default: 10,
    onChange: () => requestApply(),
  },
  bandwidthPolicy: {
    type: "select",
    title: "Opus bandwidth policy",
    description: "Automatic is recommended. It allows fullband audio while letting Opus narrow the band when bitrate is limited. Fixed fullband keeps the old behavior and may reduce quality at lower bitrates.",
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
    description: "Optional recovery for lost packets. Opus FEC works only with its SILK layer. In Music mode, StereoStage avoids forcing a switch to SILK; in Voice mode, it may switch to SILK when packet loss is expected to be high. The receiver must request FEC to use the recovery data. Off by default.",
    default: false,
    onChange: () => requestApply(),
  },
  packetLossPercent: {
    type: "number",
    title: "Expected packet loss (%)",
    description: "Enter 0–100%. This is a codec hint, not a measurement of current packet loss. The value is clamped to the range and applied live.",
    default: 0,
    onChange: () => requestApply(),
  },
  musicSignal: {
    type: "switch",
    title: "Music signal mode",
    description: "Applies before the next encoded frame and favors music-style coding. With FEC enabled, it uses a cautious mode that doesn’t force a switch to SILK. FEC effectiveness still depends on the codec layer and receiving decoder.",
    default: true,
    onChange: () => requestApply(),
  },
  gainDb: {
    type: "number",
    title: "Microphone gain (dB)",
    description: "Enter -12 to +18 dB in 0.5 dB steps. Applies only to supported stereo-origin capture; mono-origin capture stays untouched.",
    default: 0,
    onChange: () => requestApply(),
  },
  stereoWidth: {
    type: "number",
    title: "Stereo width (%)",
    description: "Enter 0–200% in 5% steps. If Phoenix delivers dual-mono PCM to a stereo encoder, StereoStage can synthesize a restrained side signal. This is pseudo-stereo, not recovered microphone stereo.",
    default: 100,
    onChange: () => requestApply(),
  },
  stereoAlgorithm: {
    type: "select",
    title: "Mono-to-stereo algorithm",
    description: "Chooses how to create a side channel when stereo input is mono-like. Diffuse (recommended) uses a four-stage all-pass filter; Classic is a simpler 7 ms delay. Both keep bass centered. Genuine stereo passes through unchanged.",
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
    description: "Enter -100 (full left) to +100 (full right); 0 is centered. Applies only to supported stereo-origin capture.",
    default: 0,
    onChange: () => requestApply(),
  },
  limiter: {
    type: "switch",
    title: "Soft peak limiter",
    description: "Applies a soft-saturation limiter to stereo audio only. Mono audio is unchanged.",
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
    description: "Resets capture and Opus activity counters without changing audio settings or hooks. Use before reconnecting to start fresh measurements.",
    onPress: () => resetSessionStats(),
  },
  showStatus: {
    type: "notice",
    title: "The plugin shows audio capture status, Opus settings, encoding stats, pseudo-stereo activity, and DSP cache health in the Sunbird Console.",
  },
});

// Deliberately keep range controls as plain number fields, not Sunbird sliders.
// Some unsupported Phoenix builds crash while rendering plugin pages with several
// sliders. Enforce the original UI limits and increments before sending native config.
function boundedNumber(value, fallback, min, max, step) {
  const parsed = Number(value);
  const finite = Number.isFinite(parsed) ? parsed : fallback;
  const clamped = Math.max(min, Math.min(max, finite));
  const snapped = min + Math.round((clamped - min) / step) * step;
  return Math.round(Math.max(min, Math.min(max, snapped)) * 1000000) / 1000000;
}

function configPayload() {
  const fields = [
    settings.enabled ? "1" : "0",
    settings.outputMode === "force-stereo" ? "1" : "0",
    String(boundedNumber(settings.gainDb, 0, -12, 18, 0.5)),
    String(boundedNumber(settings.stereoWidth, 100, 0, 200, 5)),
    String(boundedNumber(settings.balance, 0, -100, 100, 1)),
    settings.limiter ? "1" : "0",
    String(Math.round(boundedNumber(settings.bitrate, 256, 64, 512, 16) * 1000)),
    String(Math.round(boundedNumber(settings.complexity, 10, 1, 10, 1))),
    settings.musicSignal ? "1" : "0",
    settings.stereoAlgorithm === "classic" ? "0" : "1",
    settings.bandwidthPolicy === "fixed-fullband" ? "1" : "0",
    settings.inbandFec ? "1" : "0",
    String(Math.round(boundedNumber(settings.packetLossPercent, 0, 0, 100, 1))),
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
  logStatus("StereoStage plugin 0.8.5 loaded with native core 0.8.4. Numeric settings use bounded number fields instead of range sliders for settings-page compatibility. The native module scans Phoenix media-core .text for unique, version-checked Opus send-path signatures.");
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
