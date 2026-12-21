# StereoStage — Sunbird plugin for Discord Phoenix

StereoStage is an experimental Windows x64 Sunbird plugin for Discord Phoenix. It combines a JavaScript settings/status plugin with a Rust native module. Its purpose is to request a two-channel voice-send path and, when the source is effectively mono, create a restrained pseudo-stereo signal before embedded Opus encoding.

StereoStage is **not** a way to recover independent left/right microphone information from a mono microphone. Pseudo-stereo creates controlled left/right differences from a mono source; it is not true stereo capture or spatial microphone recording.

> **Status:** Experimental. The project has been built and tested on a Windows x64 Phoenix installation, including receiver-side recordings that contain measurable left/right separation. Phoenix's internal media hooks are version-sensitive and can stop working after a Phoenix update. Do not treat this as a stable or officially supported Discord feature.

## Current architecture

The current development configuration uses the following path:

1. **Sunbird plugin UI** exposes the StereoStage controls and native status.
2. **Guarded WASAPI format adapter** observes the target microphone capture client. In explicit Force 2-channel mode, it only attempts the mono-to-stereo client-format substitution for the narrowly validated shared-mode, non-RAW, `AUTOCONVERTPCM` case. It asks the same `IAudioClient` whether the exact stereo PCM16 format is supported and changes the `Initialize` format only when that query returns `S_OK`.
3. **WASAPI capture copy path** copies validated PCM16 capture packets into an owned buffer before returning the processed copy to Phoenix. It does not write into the borrowed endpoint buffer. For mono-origin input, the current design does not synthesize a side signal at this stage; genuine stereo input is preserved and can receive the configured gain, balance, width and linked limiting.
4. **Phoenix send-path hooks** request stereo send selection and a two-channel Opus encoder in Force 2-channel mode. The resolver targets the embedded Opus implementation in `discord_media_core.dll`; it does not depend on a separate `opus.dll` export.
5. **Opus-boundary pseudo-stereo fallback** checks the interleaved float PCM immediately before `opus_encode_float`. If the encoder is known to be stereo and the input is effectively dual-mono, it creates a low-level delayed/high-passed side signal in an owned per-thread scratch buffer. If meaningful left/right differences are already present, the input passes through unchanged.

The pseudo-stereo fallback is the only mono-to-stereo generation stage. The WASAPI copy path does not synthesize a side signal for mono-origin input; it preserves genuine stereo side content and applies gain, balance, width and linked limiting where appropriate. Keeping mono side synthesis at one boundary avoids cascading two decorrelators.

## Features

- Sunbird JavaScript plugin and Rust native module.
- Explicit Preserve source channels and Force 2-channel modes.
- Guarded WASAPI format substitution with same-client `IsFormatSupported` validation.
- Copy-backed PCM16 capture processing; the borrowed WASAPI endpoint buffer is not modified.
- Gain, balance, width and linked peak limiting for supported capture processing.
- Phoenix codec-selection and embedded Opus hooks using structural signature validation.
- Encoder telemetry for channel count, returned Opus packets, stereo TOC, left/right PCM difference and pseudo-stereo processing.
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
| Stereo Width | 25% |
| Gain | 0 dB |
| Balance | Center |
| Limiter | On |
| WASAPI mono side synthesis | Off in the current source design |
| Opus-boundary pseudo-stereo | On |

The 25% value is a starting point, not a universally optimal setting. Test with speech and music that resemble your actual use. More width can sound more spacious but may also sound phasey, hollow or artificial. A mono fold-down should remain intelligible.

## Reading native status

### WASAPI fields

- `initializeStereoRewriteAttempts`: number of guarded rewrite attempts.
- `initializeStereoSupportHresult`: `0` means the same live client accepted the exact candidate format with `S_OK`.
- `initializeStereoRewriteApplied`: increments only when the actual `Initialize` call succeeds with the two-channel candidate.
- `initializeOriginalChannels`: original Phoenix request; normally `1` for the mono-origin test setup.
- `initializeSubmittedChannels`: channel count passed to `Initialize`; expected `2` after a successful rewrite.
- `capturePacketChannels`: channel count of the captured client packet; expected `2` after successful setup.
- `capturePackets` / `stereoCapturePackets`: observed capture activity.
- `captureDspActive`, `captureDspPackets`, `captureDspFrames`: indicate that validated capture copies were actually processed.
- `captureDspMonoPackets` and `captureDspStereoPackets`: classify the original source-channel context, not whether the resulting samples are identical.
- `stereoRewriteReason`: explains why the format candidate was or was not used.

### Phoenix / Opus fields

- `opusCreate48kStereo`: successful creation of 48 kHz two-channel Opus encoders observed by the hook.
- `opusPackets`: encode calls that returned a packet.
- `opusStereoTocPackets` / `opusMonoTocPackets`: packet TOC stereo/mono bit counts observed at the hooked encoder boundary.
- `opusDistinctLrPackets`: returned packets whose PCM input had a measurable left/right difference.
- `Reset session statistics`: clears capture/Initialize and Phoenix/Opus activity counters while retaining hook readiness and the last negotiated-format snapshot. Reconnect to voice after resetting when you want a fresh codec-selection and capture-initialization window.
- `opusPseudoStereoPackets` / `opusPseudoStereoFrames`: packets and frames modified by the encoder-boundary fallback.
- `lastInputLrDifferenceRatio`: left/right difference ratio for the most recently observed encode call; it is not a session average and can be zero on a quiet or identical final frame.

Stereo encoder creation and a stereo TOC are local encoder evidence. A receiver-side recording is needed to verify that channel differences survive the voice path and playback. A WAV file being labelled stereo does not, by itself, establish meaningful stereo separation.

## Validation notes

The development tests used a separate receiver-side recording and a local WAV analysis script to measure L/R correlation and side-to-mid RMS. The tests showed:

- With encoder-boundary pseudo-stereo disabled, the receiver recording was effectively dual-mono (L/R correlation approximately `0.9999996`; side-to-mid RMS approximately `-67.5 dB`).
- With encoder-boundary pseudo-stereo enabled, receiver recordings contained measurable left/right separation (one 25% width sample measured correlation approximately `0.9657` and side-to-mid RMS approximately `-17.6 dB`; one 50% width integrated sample measured approximately `0.9451` and `-15.5 dB`).
- These recordings used different captured audio and are not a controlled A/B quality comparison. The numbers demonstrate observed channel separation in those samples, not guaranteed performance or a natural stereo image.

## Important limitations and recovery

- Pseudo-stereo is synthetic. It cannot reconstruct independent left/right microphone signals that the physical source did not capture.
- Phoenix hooks rely on internal implementation details and structural signatures. Phoenix updates can change these internals; a signature match is not a guarantee of ABI compatibility.
- The WASAPI format substitution is deliberately guarded, but it is still an experimental compatibility technique. It should leave the original format untouched when its preconditions are not met or the exact candidate is not accepted.
- Shared-mode `AUTOCONVERTPCM` and system audio processing remain part of the Windows capture path. The format rewrite does not change the endpoint's configured mix format, Windows device settings, drivers or Equalizer APO configuration.
- Stereo TOC and encoder-side telemetry do not prove network delivery or remote playback. Verify with a separate receiving client and an actual recording.
- The project is not affiliated with, endorsed by, or supported by Discord.

If Phoenix crashes, capture stops, the sound becomes distorted, or the format rewrite fails, disable Force 2-channel / select Preserve source channels, disable StereoStage, and reconnect to voice. If necessary, fully exit and restart Phoenix.

## Privacy and diagnostics

Do not publish personal device identifiers, endpoint GUIDs, local usernames, private logs, crash dumps, recordings containing private conversations, or unredacted runtime paths in public issues. Redact these before attaching diagnostics.

## Compatibility and versioning

The source version is `0.7.3`. This maintenance revision removes unused legacy Int16/destroy-hook code, simplifies the WASAPI owned-copy processor, adds explicit session-counter reset, and sets 25% as the conservative default width. Build the native module on Windows x64 before installing; the generated plugin bundle contains the SHA-256 of that exact local DLL. Do not reuse a previously generated `dist/stereo-stage.js` after changing native source.

## License

No license has been added yet. Unless a license file is added, the source remains under the copyright holder's default rights; do not assume permission to redistribute or reuse it.
