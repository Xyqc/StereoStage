# StereoStage — Sunbird plugin for Discord Phoenix

StereoStage is an experimental Windows x64 Sunbird plugin for Discord Phoenix. It combines a JavaScript settings/status plugin with a Rust native module. Its purpose is to request a two-channel voice-send path and, when the source is effectively mono, create a restrained pseudo-stereo signal before embedded Opus encoding.

StereoStage is **not** a way to recover independent left/right microphone information from a mono microphone. Pseudo-stereo creates controlled left/right differences from a mono source; it is not true stereo capture or spatial microphone recording.

> **Status:** Version 0.8.4 is the current main-branch release. It adds automatic maximum-bandwidth selection, optional in-band FEC and expected packet-loss tuning, plus per-encoder live Opus control updates before the next encoded frame. The maintainer has reported a successful Windows x64 build, passing Cargo tests, successful Phoenix runtime hooks and Opus SET/GET readbacks, and a live bitrate change from 512,000 to 256,000 bit/s on the active encoder. Runtime checks confirmed zero Opus control failures, all observed packets carrying stereo TOC bits, and the original mono 48 kHz WASAPI capture format with mono packet passthrough unchanged. No RAW/system-processing bypass or IAudioClient2 property modification is included. FEC is optional and remains off by default; its benefit depends on the active Opus coding layer and receiver decoder. Phoenix's internal media hooks are version-sensitive and can stop working after a Phoenix update; this is an unofficial integration, not a supported Discord feature.

## Current architecture

The current development configuration uses the following path:

1. **Sunbird plugin UI** exposes the StereoStage controls and native status.
2. **WASAPI format observer** observes the target microphone capture client but preserves Phoenix's original mono format. The current source preserves Phoenix's original WASAPI capture format. The earlier mono-to-stereo `Initialize` substitution remains disabled because it caused microphone pitch and distortion problems.
3. **WASAPI capture copy path** leaves mono-origin capture packets untouched. For genuine stereo-origin PCM16 capture, it can copy packets into an owned buffer for optional gain, balance, width and linked limiting. It does not write into the borrowed endpoint buffer.
4. **Phoenix send-path hooks** request stereo send selection and a two-channel Opus encoder in Force 2-channel mode. The resolver targets the embedded Opus implementation in `discord_media_core.dll`; it does not depend on a separate `opus.dll` export.
5. **Opus-boundary pseudo-stereo fallback** checks the interleaved float PCM immediately before `opus_encode_float`. It only processes encoders whose original `opus_encoder_create` request and actual encoder both specify two channels. If that verified stereo input is effectively dual-mono, it creates a side signal using the selected Diffuse all-pass mode (default) or Classic 7 ms delayed/high-passed fallback in an owned per-thread scratch buffer. A four-slot per-thread DSP cache retains separate histories for interleaved Opus encoder instances. Cache keys combine the encoder address with a generation assigned at encoder registration, so a recycled pointer does not inherit an old stream's filter history. Cache hits, misses, LRU evictions, algorithm switches and non-finite-input resets are exposed in native status. State is local to the encode thread; a thread migration can start a fresh history on the new thread. If meaningful left/right differences are already present, the input passes through unchanged.

The pseudo-stereo fallback is the only mono-to-stereo generation stage. The WASAPI capture path does not modify mono-origin input at all. Force 2-channel requests stereo at Phoenix's higher-level encoder wrapper; the low-level Opus create hook preserves the channel count passed by that wrapper. A known native stereo PCM layout is required before the side DSP can read interleaved L/R samples. Diffuse mode is the default. It applies a 300 Hz one-pole high-pass followed by four serial all-pass sections (149, 211, 263 and 293 samples); a 10 ms fade is applied when this mode starts or is selected. Classic 7 ms delay remains available as a fallback. Both modes construct L/R as mid plus/minus side, so their pre-limiter mono average reconstructs the original mid signal. Keeping mono side synthesis at one boundary avoids cascading two decorrelators.

## Features

- Sunbird JavaScript plugin and Rust native module.
- Explicit Preserve source channels and Force 2-channel modes.
- WASAPI capture-format observation with source-format preservation; the earlier mono-to-stereo format substitution remains disabled.
- Copy-backed PCM16 capture processing; the borrowed WASAPI endpoint buffer is not modified.
- Gain, balance, width and linked peak limiting for supported capture processing.
- Phoenix codec-selection and embedded Opus hooks using structural signature validation.
- Selectable Diffuse all-pass mono-to-stereo synthesis (default) and Classic 7 ms delayed-side fallback.
- Encoder telemetry for requested/created channel layouts, returned Opus packets, stereo TOC, left/right PCM difference, pseudo-stereo processing and layout-safety bypasses.
- Checked Opus encoder SET controls with return-code failure masks and readback telemetry for application, bitrate, complexity, VBR, DTX, adaptive/fixed bandwidth, signal hint, forced channel mode, FEC and expected packet-loss percentage.
- Automatic bandwidth policy lets Opus narrow the bandpass when bitrate is constrained; fixed fullband remains available as a compatibility option.
- Optional in-band FEC (off by default) and expected packet-loss tuning. These settings do not guarantee FEC for every coding mode or recovery at the receiver.
- Bitrate, complexity, bandwidth, FEC and packet-loss changes are applied to existing encoders on their next encode call without a voice reconnect.
- WASAPI telemetry for initialization format, channel count, capture packets and copy-processing activity.

## Requirements

- Windows x64.
- Discord Phoenix with Sunbird plugin support.
- Rust toolchain targeting `x86_64-pc-windows-msvc`.
- Microsoft C++ Build Tools and a Windows SDK compatible with the Rust MSVC target.
- PowerShell.

The live integration work so far was performed against Phoenix **2.0.101989**. That is a tested reference point, not a promise that other Phoenix builds are compatible.

## Build

1. Fully exit Discord Phoenix, including its tray process.
2. Open PowerShell in the repository directory.
3. Run:

   ```powershell
   Set-ExecutionPolicy -Scope Process Bypass
   .\scripts\Build-StereoStage.ps1
   ```

4. If automatic Sunbird runtime discovery does not find the correct location, pass it explicitly:

   ```powershell
   .\scripts\Build-StereoStage.ps1 -SunbirdHome "$env:LOCALAPPDATA\Discord\phoenix\sunbird"
   ```

5. The build produces the plugin bundle at `dist\stereo-stage.js` and caches the native DLL in the detected Sunbird native directory.

A successful Rust build is not by itself proof that Phoenix loaded the new native module. Confirm the build output, install the generated plugin bundle, restart Phoenix, and inspect native status.

## Install or update

1. Fully close Phoenix.
2. Build the project using the steps above.
3. In Phoenix, open **User Settings → Sunbird → Plugins → Install from file**.
4. Select `dist\stereo-stage.js` and approve native-code permission only after reviewing the source.
5. Enable StereoStage.
6. Fully restart Phoenix after installing or updating the native module.
7. Rejoin the voice channel after changing channel mode so Phoenix creates a fresh capture client.
8. Open the Sunbird console and refresh native status.

## Suggested starting configuration

For a mono microphone, a conservative voice starting point from the current receiver-side tests is:

| Setting | Starting value |
|---|---:|
| StereoStage | On |
| Output channel mode | Force 2-channel |
| Stereo Width | 100% |
| Mono-to-stereo algorithm | Diffuse all-pass |
| Gain | 0 dB |
| Balance | Center |
| Limiter | On |
| WASAPI mono side synthesis | Off in the current source design |
| Opus-boundary pseudo-stereo | On |

100% is the default because the receiver-side test series showed useful side-channel recovery at 100% and 200%, while the 25% recording was effectively dual-mono. This is a signal-path starting point, not a subjective quality guarantee. More width can sound phasey, hollow or artificial; check speech intelligibility and mono fold-down. Diffuse is the selected default because its four-stage all-pass side path avoids relying on one discrete delay; this is an engineering choice, not proof that it sounds better for every voice or receiver setup. Use Classic as the simpler fallback if Diffuse sounds smeared or unnatural.

## Opus encoder controls (0.8.4)

These controls are included in the 0.8.4 release.

- **Automatic bandwidth (default):** sets the maximum permitted bandpass to fullband while leaving the actual encoder bandwidth on automatic. Opus can select a narrower band when the requested bitrate cannot sustain fullband. Fixed fullband remains available as a compatibility option.
- **In-band FEC (off by default):** adds redundancy when the active Opus layer supports it. FEC is an LPC/SILK feature, not a guarantee for CELT-coded stereo/music. With Music signal mode enabled the implementation requests FEC mode 2, which does not necessarily force a switch to SILK; with Voice signal mode it requests mode 1, which may permit SILK switching. The receiver must also request FEC decoding.
- **Expected packet loss (0–100%):** a codec tuning hint, not a live packet-loss measurement. Use a realistic value based on actual call statistics; raising it trades some clean-channel quality for resilience under loss.
- **Live codec controls:** bitrate, complexity, bandwidth policy, FEC and packet-loss settings are applied to each existing encoder on its owning encode thread immediately before its next frame. This avoids concurrent control/encode calls and does not require rejoining voice. `opusCtl.liveApplyCalls` counts these updates.
- **No RAW/system-processing bypass:** the plugin continues to observe IAudioClient2 properties without modifying them. It does not set `AUDCLNT_STREAMOPTIONS_RAW`, disable Windows system processing, or bypass Equalizer APO/RNNoise. The WASAPI Initialize format rewrite remains compile-time disabled.

The maintainer's 0.8.4 runtime report recorded `opusCtl.liveApplyCalls=9`, `lastReadback.bitrate=256000`, zero Opus SET/GET failures, `lastGetSuccessMask=2047` and `lastReadbackMatchMask=511`. During the reported session, all 6,291 returned packets had stereo TOC bits, 2,145 packets contained distinct L/R input, and there were no Opus encode errors. WASAPI remained mono PCM16 at 48 kHz; all 15,613 observed capture packets passed through mono passthrough with stereo format rewriting disabled. These are local capture/encoder observations, not proof of remote receiver delivery.

## Reading native status

### WASAPI fields

- `initializeStereoRewriteAttempts`: number of guarded rewrite attempts.
- `initializeStereoSupportHresult`: historical diagnostic field; no format-support rewrite query is made in the current 0.8.4 release.
- `initializeStereoRewriteApplied`: expected to remain `0` in 0.8.4 because WASAPI format substitution is disabled.
- `initializeOriginalChannels`: original Phoenix request; normally `1` for the mono-origin test setup.
- `initializeSubmittedChannels`: remains the original Phoenix-requested channel count in 0.8.4.
- `capturePacketChannels`: reports the actual capture packet channel count; mono-origin capture remains mono in 0.8.4.
- `capturePackets` / `stereoCapturePackets`: observed capture activity.
- `captureSilentPackets`: target capture packets marked silent by WASAPI.
- `captureDiscontinuityPackets`: target capture packets flagged as discontinuous (Windows reports a packet not correlated with the previous device position).
- `captureTimestampErrorPackets`: target capture packets with uncertain device-position timestamps.
- `captureDspActive`, `captureDspPackets`, `captureDspFrames`: indicate that validated capture copies were actually processed.
- `captureDspMonoPackets` and `captureDspStereoPackets`: classify the original source-channel context, not whether the resulting samples are identical.
- `stereoRewriteReason`: explains why the format candidate was or was not used.

### Opus control readback

The top-level `opusCtl` object reports the most recently initialized or live-updated 48 kHz voice encoder:

- `setCalls` / `setFailures`: automatic bandwidth mode issues ten SET calls per apply (including clearing an old fixed-bandwidth override); fixed-fullband mode issues nine. The nine requested control groups are bitrate, complexity, VBR, DTX, bandwidth policy, signal, force channels, FEC and expected packet loss. Failed requests are counted and later requests still run.
- `getCalls` / `getFailures`: eleven GET requests read application, bitrate, complexity, VBR, DTX, current bandwidth, signal, forced channels, maximum bandwidth, FEC and expected packet loss.
- `lastSetFailureMask`: bits 0–8 identify bitrate, complexity, VBR, DTX, bandwidth policy, signal, force-channel, FEC and packet-loss SET failures.
- `lastGetFailureMask` / `lastGetSuccessMask`: bits 0–10 identify the eleven GET requests listed above. A success mask of `2047` means all eleven succeeded.
- `lastReadbackMatchMask`: bits 0–8 indicate requested values that match successful, policy-specific GET readbacks; `511` means all nine requested control groups match.
- `lastRequested` and `lastReadback`: requested values and Opus-returned values. `lastRequested.bandwidthPolicy` is `0` for automatic and `1` for fixed fullband. In automatic mode the requested maximum bandwidth is compared with `lastReadback.maxBandwidth`; `lastReadback.bandwidth` is the bandpass value reported by Opus at readback time and may show FULLBAND (`1105`) while the policy remains automatic. Use `lastRequested.bandwidthPolicy` (`0` automatic, `1` fixed fullband) to identify the selected policy; do not infer policy from the current-bandwidth readback alone. `lastReadback.inbandFec` is `0` (off), `1` (may switch to SILK) or `2` (does not necessarily force a switch to SILK for music). Bitrate is in bits/s; application `2048` is VOIP and `2049` is AUDIO; bandwidth `1105` is FULLBAND; signal `3001` is VOICE and `3002` is MUSIC; force channels `1` and `2` mean mono and stereo.
- `liveApplyCalls`: settings updates applied to existing encoders immediately before their next encoded frame. The update is performed on the encoder's thread; no voice reconnect is needed for bitrate, complexity, bandwidth, FEC or expected packet-loss changes.
- `lastFailureCode` / `lastFailureRequest`: most recent nonzero CTL return and request ID. Failure masks retain all failed control positions for the most recently applied encoder.

These are encoder configuration readbacks, not a measure of the bitrate that every network packet actually uses. Reset session statistics clears the counters and last-encoder diagnostic snapshot.

### Opus input and packet profile

The Opus status fields introduced in 0.8.0 include:

- `opusPayloadPackets`, average/minimum/maximum packet bytes, and five packet-size bands: 3–31, 32–63, 64–127, 128–255, and 256+ bytes. No-transmit returns (two bytes or fewer) are counted separately and excluded from these bands.
- Five per-frame input RMS bands: below -80 dBFS, -80 to -60 dBFS, -60 to -40 dBFS, -40 to -20 dBFS, and at/above -20 dBFS. These are measured from the float samples presented at the encode boundary.
- `opusInputFramesAlreadyStereo`: non-pseudo frames whose L/R difference ratio is at least 0.002.
- `opusInputFramesMonoLikeQuiet`: non-pseudo stereo-layout frames with a mono-like L/R ratio and RMS at/below 1e-4 (the pseudo-stereo signal gate).
- `opusInputFramesMonoLikeUnwidened`: non-pseudo mono-like frames above the signal gate. This can help identify an inactive or bypassed DSP path.
- `opusInputFramesNonfinite`: frames for which the input scan encountered non-finite samples.
- `opusEncoderNewAlreadyStereoCalls`: Phoenix constructor calls where the input mode was already stereo and the plugin therefore did not need to override it.

RMS bands and packet-size bands are session counters, not per-channel audio quality scores. The already-stereo/mono-like classifications use the existing 0.002 L/R-difference threshold and 1e-4 RMS gate.

### Local Opus payload rate

- `opusEncodedPayloadBytes`: sum of returned payload byte lengths greater than two bytes; Opus identifies returns of two bytes or fewer as frames that do not need transmission.
- `opusInputSamplesPerChannel`: samples per channel represented by successful encode calls in the measurement window.
- `opusAveragePayloadBitrateBps`: returned payload bytes × 8 divided by the corresponding 48 kHz encoded duration.
- `opusNoTransmitFrames`: successful encode calls returning two bytes or fewer. The Opus API documents these as frames that do not need to be transmitted.
- `opusEncodeErrors`: negative return values observed from the hooked encoder.

This is a local encoder-output estimate, not the bitrate seen by a remote receiver. It does not include RTP/UDP/IP overhead, any transport repacketization, or proof that Phoenix sent each returned payload.

### Phoenix / Opus fields

- `opusCreate48kStereo`: successful creation of 48 kHz two-channel Opus encoders observed by the hook.
- `opusPackets`: encode calls that returned a packet.
- `opusStereoTocPackets` / `opusMonoTocPackets`: packet TOC stereo/mono bit counts observed at the hooked encoder boundary.
- `opusDistinctLrPackets`: returned packets whose PCM input had a measurable left/right difference.
- `Reset session statistics`: clears capture/Initialize and Phoenix/Opus activity counters while retaining hook readiness and the last negotiated-format snapshot. Reconnect to voice after resetting when you want a fresh codec-selection and capture-initialization window.
- `opusPseudoStereoPackets` / `opusPseudoStereoFrames`: packets and frames modified by the encoder-boundary fallback.
- `pseudoStereoLayoutBypassCalls`: calls bypassed because the known encoder was created with a mono PCM layout while Force 2-channel was active.
- `forcedMonoToStereo`: retained as a legacy status field and is always `0` in the 0.8.4 release; the low-level Opus constructor no longer changes its caller's channel count.
- `pseudoStereoAlgorithm`: `0` is Classic 7 ms delay (fallback); `1` is Diffuse all-pass (default).
- `lastInputLrDifferenceRatio`: left/right difference ratio for the most recently observed encode call; it is not a session average and can be zero on a quiet or identical final frame.

Stereo encoder creation and a stereo TOC are local encoder evidence. A receiver-side recording is needed to verify that channel differences survive the voice path and playback. A WAV file being labelled stereo does not, by itself, establish meaningful stereo separation.

### 0.7.9 host runtime check

A maintainer-provided 0.7.9 native status log confirms the new binary loaded and the
following runtime path was active:

- Native version 0.7.9; Phoenix readiness and the WASAPI, encoder-create and
  float-encode hooks all reported ready.
- WASAPI remained mono PCM16 at 48 kHz. All 2,697 capture packets passed through
  the original mono path; format rewrite remained disabled. One capture packet
  carried the discontinuity flag; none were silent or timestamp-error flagged.
- Two 48 kHz stereo Opus encoders were observed. Phoenix already passed stereo
  channel mode to the high-level constructor (`opusEncoderNewStereoRequests: 0`),
  while the codec-selection hook made two stereo-send writes.
- All 1,348 returned Opus packets had a stereo TOC. The pseudo-stereo stage
  processed 264 packets (about 19.6%); no negative encode returns were observed.
- Opus configuration diagnostics recorded 14 successful SET calls and 16
  successful GET calls, with zero failures. All eight GETs succeeded
  (`lastGetSuccessMask: 255`) and all seven requested settings matched
  (`lastReadbackMatchMask: 127`).
- The local encoder returned 92,817 payload bytes over 1,294,080 samples per
  channel, corresponding to about 26.96 seconds at 48 kHz and an average local
  payload rate of 27,542 bit/s. The last reported packet was 156 bytes. This is
  Opus output before transport overhead, not Discord network bitrate.

The log demonstrates successful compile/load and runtime smoke validation for
0.7.9. It does not include the Rust unit-test output or a new receiver-side WAV.
Keep the DSP unchanged until a receiver recording is compared with the 0.7.6
baseline under a controlled test.

## Validation notes

The 0.7.5 width sweep and the first 0.7.6 receiver recording used a separate client and local WAV analysis to measure L/R correlation, side-to-mid RMS, and correlation with the expected 7 ms delayed/300 Hz high-pass side signal:

- 25%: L/R correlation `0.9999964`; side-to-mid `-57.42 dB`; expected-side correlation `0.01119` (effectively dual-mono in this recording).
- 100%: L/R correlation `0.9860328`; side-to-mid `-20.47 dB`; expected-side correlation `0.96182`; fitted DSP gain `0.14739` (expected `0.16`).
- 200%: L/R correlation `0.9403785`; side-to-mid `-14.39 dB`; expected-side correlation `0.97606`; fitted DSP gain `0.30399` (expected `0.32`).
- First 0.7.6 receiver capture at 100%: L/R correlation `0.9657328`; side-to-mid `-17.23 dB`; exact 336-sample reference correlation `0.57631`; best fit in the 300–372 sample search at 332 samples (`6.92 ms`, correlation `0.59229`); fitted gain `0.13907` (expected `0.16`). Peak was `-4.12 dBFS`; no clipped or non-finite samples were found.
- Second 0.7.6 receiver capture at 100%: L/R correlation `0.9595865`; side-to-mid `-16.65 dB`; exact 336-sample reference correlation `0.39153`; best fit at 326 samples (`6.79 ms`, correlation `0.44309`); fitted gain `0.10191`. Peak was `-3.05 dBFS`; no clipped or non-finite samples were found.
- Both 0.7.6 recordings show consistent audible-path channel separation and safe sample peaks. Their side signals are less closely correlated with the ideal reference than the 0.7.5 100%/200% captures. The cause is not established. Keep the DSP unchanged rather than tuning it against dissimilar short recordings.

## Important limitations and recovery

- Pseudo-stereo is synthetic. It cannot reconstruct independent left/right microphone signals that the physical source did not capture.
- Phoenix hooks rely on internal implementation details and structural signatures. Phoenix updates can change these internals; a signature match is not a guarantee of ABI compatibility.
- The earlier WASAPI format substitution was experimental. Diagnostic build 0.7.8 disables it and retains the original microphone capture format because Force 2-channel mode caused pitch and distortion problems in testing.
- Shared-mode `AUTOCONVERTPCM` and system audio processing remain part of the Windows capture path. The format rewrite does not change the endpoint's configured mix format, Windows device settings, drivers or Equalizer APO configuration.
- Stereo TOC and encoder-side telemetry do not prove network delivery or remote playback. Verify with a separate receiving client and an actual recording.
- No RAW/system-processing bypass is implemented. `IAudioClient2::SetClientProperties` is observed but never modified, preserving the current Windows processing and Equalizer APO/RNNoise chain.
- The project is not affiliated with, endorsed by, or supported by Discord.

If Phoenix crashes, capture stops, the sound becomes distorted, or the format rewrite fails, disable Force 2-channel / select Preserve source channels, disable StereoStage, and reconnect to voice. If necessary, fully exit and restart Phoenix.

## Privacy and diagnostics

Do not publish personal device identifiers, endpoint GUIDs, local usernames, private logs, crash dumps, recordings containing private conversations, or unredacted runtime paths in public issues. Redact these before attaching diagnostics.

## Compatibility and versioning

Version `0.8.4` carries forward the 0.8.3 features and adds adaptive bandwidth selection, optional FEC and packet-loss hints, and live Opus control changes on the next encoder frame. It expands Opus SET/GET masks to cover the new controls. The four-slot per-encoder DSP cache, Diffuse default, 100% width, 300 Hz side high-pass and 16% base side coefficient are unchanged. No WASAPI file or capture-format behavior is modified; IAudioClient2 properties are observed-only and the RAW/system-processing bypass remains unimplemented. The maintainer's validation report confirms that the Windows x64 build completed, Cargo tests passed, Phoenix hooks loaded, Opus SET/GET readbacks succeeded, and an active encoder accepted a 512,000-to-256,000 bit/s live bitrate change without a voice reconnect. The build script runs the Rust test suite before the release build. Build the native module on Windows x64 before installing; the generated plugin bundle contains the SHA-256 of that exact local DLL. Do not reuse a previously generated `dist/stereo-stage.js` after changing native source.

## License

No license has been added yet. Unless a license file is added, the source remains under the copyright holder's default rights; do not assume permission to redistribute or reuse it.
