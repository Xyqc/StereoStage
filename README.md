# StereoStage — Original Sunbird plugin for Discord Phoenix

**StereoStage is an original project.** Its Sunbird JavaScript plugin, Rust native module, PowerShell tooling, and WASAPI adapter are authored in this project. It does not clone or build another stereo-plugin repository.

## Current version: 0.7.2 — encoder-boundary pseudo-stereo fallback plus Phoenix Opus send-path hooks

Version 0.7.2 adds a final-stage pseudo-stereo fallback at the validated embedded `opus_encode_float` boundary, based on the user's successful 0.7.1 build and live telemetry. Version 0.7.1 fixed the initial compile errors by declaring reusable per-thread Opus int16 conversion buffers and correcting the WASAPI delay-line borrow. Version 0.7.0 introduced the version-checked Phoenix send-path scanner. The 0.7.2 native changes are a source candidate and have not yet been compiled or runtime-tested in this authoring environment because no Rust toolchain is available here.

This revision adds an opt-in format substitution at Phoenix's actual `IAudioClient::Initialize` call. It is based on the user's Phoenix 2.0.101989 diagnostics and a successful standalone format test on the same microphone endpoint. It is not yet a fully verified end-to-end stereo voice solution.

## Evidence from the user's machine

Phoenix's real microphone capture and prior format-adapter runs were recorded in the earlier diagnostic builds (0.4/0.5):

- Endpoint: `{0.0.1.00000000}.{91c8cf5c-0c32-4bed-9ffc-10c595e09d01}`.
- This is the same endpoint GUID where the user's capture endpoint inventory found `EqualizerAPO.dll` registered.
- WASAPI shared mode; `IAudioClient2::SetClientProperties` category `Other`, options `0` (non-RAW).
- Phoenix's original `IAudioClient::Initialize` request: `WAVEFORMATEXTENSIBLE`, 48 kHz, 16-bit, mono, channel mask `0x4`.
- Stream flags `0x88040000`: event callback, `AUTOCONVERTPCM`, and default-quality sample-rate conversion.
- Phoenix capture used 480-frame packets and the observer saw 891 `IAudioCaptureClient::GetBuffer` calls.

The user's separate one-shot format test against that exact endpoint found:

- Endpoint mix format: 48 kHz, mono, 32-bit float, channel mask `0x4`.
- `IAudioClient::IsFormatSupported` for a 48 kHz, 16-bit, stereo `WAVEFORMATEXTENSIBLE` PCM format returned `S_OK`.
- Setting `IAudioClient2` properties to category `Other`, options `0` returned `S_OK`.
- Initializing a temporary shared-mode client with Phoenix's `0x88040000` flags and the 2-channel PCM16 format returned `S_OK`.
- The probe never called `Start`; it did not capture microphone packets or change endpoint settings.

Microsoft documents that `AUTOCONVERTPCM` inserts a channel matrixer and sample-rate converter as necessary between the client format passed to `Initialize` and the audio-engine mix format. `IsFormatSupported` returns `S_OK` when the exact requested shared-mode format is supported. See the official Microsoft documentation:

- [WASAPI stream flags](https://learn.microsoft.com/en-us/windows/win32/coreaudio/audclnt-streamflags-xxx-constants)
- [IAudioClient::IsFormatSupported](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient-isformatsupported)
- [IAudioClient::Initialize](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient-initialize)
- [IAudioClient::GetMixFormat](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient-getmixformat)

## What 0.6.0 does (retained in 0.7.x)

- Keeps the existing DME and WASAPI observers and the guarded 2-channel Initialize substitution.
- Adds copy-backed processing in the target `IAudioCaptureClient::GetBuffer` detour, after Windows has delivered the two-channel PCM16 packet but before Phoenix reads it. StereoStage copies the packet to a preallocated thread-local buffer, processes the copy, and returns that owned pointer to Phoenix; it does not write to the borrowed WASAPI endpoint buffer. Phoenix still releases the original endpoint packet through its normal `ReleaseBuffer` call.
- Tracks the original requested channel count separately from the submitted client channel count. The pseudo-stereo decorrelator is only enabled when the source was mono and the submitted stream is the expected 48 kHz, 16-bit, 2-channel PCM format.
- Applies gain, balance and linked peak limiting to validated capture PCM copies. For a mono-origin stream, it creates a low-level side component from a 7 ms delayed, 300 Hz high-passed copy of the mono mid signal. Left is `M + S`; right is `M - S`. With balance centred, the side cancels on mono fold-down; panning intentionally changes the centre balance.
- Reports `captureDspActive`, `captureDspUsesCopy`, `captureDspPackets`, `captureDspFrames`, `captureDspMonoPackets`, and `captureDspStereoPackets` so format negotiation is not confused with actual sample processing.
- Leaves **Preserve source channels** as the default.
- In **Force 2-channel output** mode, targets only the configured microphone endpoint GUID above.
- Only considers a rewrite when Phoenix calls `IAudioClient::Initialize` for that endpoint in shared mode, with `AUTOCONVERTPCM`, after `SetClientProperties` has been observed as non-RAW.
- Only considers the exact original input layout observed on the user's machine: mono, 48 kHz, 16-bit, `WAVEFORMATEXTENSIBLE`, front-center mask `0x4`, PCM subformat.
- Builds a 2-channel, 48 kHz, 16-bit `WAVEFORMATEXTENSIBLE` candidate with front-left/front-right mask `0x3`.
- Calls the original `IAudioClient::IsFormatSupported` on the same client. It substitutes the candidate only when the return is exactly `S_OK`; `S_FALSE`, errors, unknown formats, unknown RAW state, exclusive mode, missing flags, or a different endpoint all leave Phoenix's original format untouched.
- Calls the original `IAudioClient::Initialize` with that candidate and only records it as applied if Initialize succeeds.
- Leaves `IAudioClient::GetMixFormat` unchanged. The actual endpoint mix format, stream flags, share mode, RAW options, endpoint registry, device selection, drivers, and Equalizer APO configuration are not modified.

If the endpoint engine remains mono, Windows' shared-mode `AUTOCONVERTPCM` channel matrixer first maps the mono engine stream to the two-channel client format. In **Force 2-channel + pseudo-stereo** mode only, StereoStage copies each validated PCM16 packet into a preallocated thread-local buffer, applies processing to the copy, and returns that pointer to Phoenix. The borrowed WASAPI endpoint buffer is never written to. When the original Phoenix format was mono, it generates a subtle pseudo-stereo side signal using a short decorrelated high-passed delay. This is **not true microphone stereo**: it cannot recover independent left/right source information that was never captured. With centred balance, the side component is designed to cancel on mono fold-down, including during linked peak limiting. Disable the feature if it sounds phasey or unnatural.

## Important limitations and safety

This is an **experimental WASAPI Initialize-format adapter and capture-buffer detour**, not proof that the Discord voice stream is stereo. It changes the format pointer passed to Phoenix's `Initialize` call after Windows confirms support and, only in the explicit Force mode, substitutes a pointer to a processed owned packet copy returned from `GetBuffer`. Phoenix may also retain channel-count assumptions elsewhere in its internal code. The next test must establish that Initialize succeeds, capture packets are actually two-channel, the pointer substitution remains valid through Phoenix's `ReleaseBuffer` flow, Phoenix remains stable, and transmitted Opus is configured for two channels.

### Opus hooks: 0.7.0 structural send-path attachment

The 0.7.2 native module retains the 0.7.0 send-path resolver, which resolves and hooks the Phoenix send path from the loaded `discord_media_core.dll` `.text` section. It requires unique matches for:

- `Conn::set_codecs` — the codec-selection structure's stereo-send byte at `selection + 0x58` is changed to `1` only when StereoStage is enabled and Force 2-channel mode is explicitly selected.
- `OpusEncoder::new` — the constructor's `channel_mode` argument is changed to `1` only under the same explicit Force setting. In the matched Phoenix wrapper, this selects two Opus channels.
- Embedded `opus_encoder_create` — the detour observes successful 48 kHz encoder creation and records the channel argument; existing Opus control settings are applied through the internally resolved `opus_encoder_ctl` address.
- Embedded `opus_encode_float` — the detour is a pass-through observer. It records the returned packet's TOC byte and PCM L/R difference before returning to Phoenix; the capture layer remains the only PCM DSP stage.

The resolver validates AMD64 PE32+ headers, locates an executable loaded `.text` section within `SizeOfImage`, requires exactly one match for each signature, and validates the call relationships and nearby function prologues before installing any of the four hooks. If a signature is absent or ambiguous, or if any hook operation fails, installation fails closed and partial hooks are detached. The exact active media DLL (SHA-256 `5669DDAD2E87F04F74E26F737AF5564F87681046E0F5C1386509C43DD98E4DA0`) and supplied backup DLL (`C824286D137B1337EF6012F5834D6629CEB762D4E3F1FFE3FDC4BDC910D559EF`) both produced one match for every target in the separate offline resolver check. See `diagnostics/Phoenix-2.0.101989-Opus-Resolution.txt`.

The old `GetProcAddress("opus_*")` path cannot attach because neither media DLL exports those names; Opus 1.6.1 is instead embedded in the media core. The new internal hook ABI and constructor/codec offsets are based on the PhoenixStereo reference implementation and the current DLL's actual disassembly. They are not guaranteed stable across Phoenix updates. The resolver is **not** a cryptographic hash allowlist: it validates the loaded PE structure, unique patterns and call relationships. The two hashes above are the only images independently checked in this work. Do not reuse these signatures or addresses with another media DLL; every new build must be re-scanned and revalidated.

**How to read the telemetry:** `phoenix.opusCreate48kStereo > 0` proves that the hooked Opus constructor successfully created a 48 kHz, two-channel encoder. `phoenix.opusPackets > 0` proves encode calls returned a packet. `phoenix.opusStereoTocPackets > 0` proves that the returned Opus packet TOC had its stereo bit set. `phoenix.opusDistinctLrPackets > 0` and a positive `lastInputLrDifferenceRatio` show that the PCM passed to the stereo encoder had different left/right content. These establish local outgoing Opus encoder output, not delivery across Discord's network or playback at the remote listener. The RFC 6716 TOC stereo flag is the `s` bit (bit 2); Opus can still choose mono or stereo according to the input, so encoder channel arguments alone are not the final packet proof.

The Rust native module has **not been compiled or runtime-tested in this authoring environment** because no Rust toolchain is installed here. The signature resolver has been independently reproduced in Python against both supplied PE images, and the JavaScript plugin passes `node --check`; neither is a substitute for a Windows x64 build and live runtime test. The capture-buffer pointer substitution from 0.6.0 is still experimental. Preserve source channels is the default; do not enable Force mode until the new native DLL is built and its hook status is clean.

Keep **Preserve source channels** selected if audio becomes distorted, Phoenix crashes, Initialize fails, or capture packets stop. Switch back to Preserve, disable StereoStage, and reconnect the voice channel. The plugin does not install a Windows APO and does not modify Equalizer APO's configuration. The target endpoint is the same GUID where the user's endpoint inventory found Equalizer APO registered; Phoenix's observed stream was shared-mode and non-RAW, so Windows system-effects processing remains eligible. This does not independently prove that Equalizer APO processed every packet.


## Separate Phoenix DME research — voice fidelity capability

The active Phoenix 2.0.101989 media DLL embeds a Rust request variant named `SetVoiceFidelityCaps` and a `VoiceFidelityCaps` structure with `max_sample_rate_hz` and `max_channel_count` fields. Discord's legacy MediaEngineStore type definitions separately document `setVoiceChannelCountCap(count)` (where 0 means no cap). These findings suggest that outgoing channel capability is configured through the media engine's fidelity-cap control, separately from the WASAPI capture format. They do **not** reveal the ABI of Phoenix's DME interface or prove that the legacy JavaScript store is exposed in Sunbird.

The DLL's CodeView record identifies `discord_media_core.pdb`, GUID `{BBA2C0BC-D5D1-DF76-4C4C-44205044422E}`, age 1. The exact matching PDB lookup has already been attempted against Discord's public symbol server and returned HTTP 404; no PDB was retrieved. Do not repeat SymChk or rerun the same symbol fetch. The 0.7.0 Opus send-path resolver now targets `Conn::set_codecs`, `OpusEncoder::new`, and embedded Opus C functions through validated structural signatures. `SetVoiceFidelityCaps` remains a separate, unresolved DME capability path and is not needed for this first encoder-level check.

No unknown DME vtable method is called. The 0.7.0 send-path hooks do not use `SetVoiceFidelityCaps`; they use the resolved codec-selection and Opus constructor path. The capture-format adapter and PCM processing remain separate from that capability control.

## 0.7.2 final-stage pseudo-stereo fallback

The user's successful v0.7.1 live run proved that Phoenix created 48 kHz two-channel Opus encoders and returned stereo-TOC packets, but the float PCM observed at `opus_encode_float` had `lastInputLrDifferenceRatio=0.000000` and `opusDistinctLrPackets=0`. Therefore the Opus stream was stereo-formatted but dual-mono at the encoder input.

Version 0.7.2 adds a final-stage fallback at the already-validated `opus_encode_float` boundary. When Force 2-channel mode is enabled, the encoder is known to be stereo, and the actual interleaved float input is effectively dual-mono, StereoStage creates a restrained side signal from a 7 ms delayed, 300 Hz high-passed copy of the mid signal. It passes an owned thread-local scratch buffer to the original Opus encoder for that call. If the PCM already has meaningful left/right differences, it is passed through unchanged. This creates **pseudo-stereo**, not independent microphone stereo.

New status fields: `opusPseudoStereoPackets` and `opusPseudoStereoFrames`. After speaking, these should rise together with `opusDistinctLrPackets` and `opusStereoTocPackets`. That proves distinct PCM reached local stereo Opus encoding. It does not prove encrypted network delivery or remote playback; test with a separate listener/recording.

## Install / update on Windows

Requirements: Windows x64, Discord Phoenix with Sunbird, Rust for the same Windows x64 MSVC target, and Microsoft C++ Build Tools / Windows SDK.

1. Extract this project to `C:\Users\Admin\Desktop\StereoStage-Sunbird-Custom`, replacing the previous source files.
2. Fully close Discord Phoenix.
3. Open PowerShell in the project folder and run:

   ```powershell
   Set-ExecutionPolicy -Scope Process Bypass
   .\scripts\Build-StereoStage.ps1
   ```

   If runtime discovery fails, specify the active Sunbird folder:

   ```powershell
   .\scripts\Build-StereoStage.ps1 -SunbirdHome "$env:LOCALAPPDATA\Discord\phoenix\sunbird"
   ```

4. Install `dist\stereo-stage.js` through **User Settings → Sunbird → Plugins → Install from file**. Approve native permission only after reviewing the source.
5. Enable StereoStage and select **Output channel mode → Force 2-channel + pseudo-stereo**. Start with stereo width at 50–75% if the effect is too pronounced.
6. Fully restart Phoenix after installing the updated native DLL, then rejoin the voice channel after switching channel mode so Phoenix creates a new capture client.
7. Open the Sunbird Console and click **Refresh native status**.

## What to verify

Inside the `wasapi` status object, check:

- `forceStereoModeEnabled`: `true`.
- `initializeStereoRewriteAttempts`: increments for the target microphone.
- `initializeStereoSupportHresult`: `0` means the same live client returned `S_OK` for the stereo PCM16 candidate.
- `initializeStereoRewriteApplied`: increments only when Phoenix's actual `Initialize` call succeeds with the substituted 2-channel format.
- `initializeOriginalChannels`: expected `1`.
- `initializeSubmittedChannels`: expected `2` after substitution.
- `channels`: expected `2` after successful initialization.
- `initializeHresult`: `0` means `S_OK`.
- `capturePacketChannels`: expected `2` after the capture service has been obtained.
- `stereoCapturePackets`: should increase during active capture.
- `captureDspActive`: should become `true` only after a validated PCM16 packet copy has actually been processed. It stays false in Preserve mode.
- `captureDspPackets` and `captureDspFrames`: should increase while the microphone is active and unmuted.
- `captureDspMonoPackets`: should increase for the validated mono-origin stream that has been rewritten to two channels.
- `autoConvertPcm`: should remain `true`.
- `rawProcessing`: should remain `not raw`.
- `stereoRewriteReason`: explains why the candidate was or was not used.

A successful Initialize plus two-channel capture packets is evidence that Phoenix is receiving a two-channel capture client stream. Increasing `captureDspPackets` confirms that StereoStage processed owned PCM16 copies, but it still does not independently verify outgoing Opus/network stereo; that requires a further encoder/remote loopback test.

## 0.7.2 outgoing Opus and pseudo-stereo verification

After the Windows x64 build succeeds, install the generated plugin, restart Phoenix and join a voice channel. Enable StereoStage, choose **Force 2-channel Opus + pseudo-stereo**, then speak into the microphone for several seconds. Refresh the native status. The `phoenix` object should show `ready: true`, `connSetCodecsHook: true`, and `opusEncoderNewHook: true`. Check these counters:

- `opusEncoderNewCalls` and `opusEncoderNewStereoRequests` — Phoenix codec construction is being seen, and the latter increments when StereoStage changes a mono request to stereo. `connSetCodecsCalls` and `connStereoSendWrites` report the upstream codec-selection change.
- `opusCreate48kStereo` — successful 48 kHz two-channel encoder creations. It must be greater than zero for stereo Opus to be active.
- `opusPackets` — successful Opus encode outputs. It should increase while speaking.
- `opusStereoTocPackets` — successful packets whose Opus TOC stereo bit is set. This must increase; it is the decisive local packet-level stereo indicator.
- `opusDistinctLrPackets` and `lastInputLrDifferenceRatio` — evidence that the PCM handed to the encoder contained distinct L/R samples, not only dual-mono.
- `opusPseudoStereoPackets` and `opusPseudoStereoFrames` — successful packets/frames for which the final-stage pseudo-stereo fallback generated a delayed side signal because Phoenix's input was effectively dual-mono.

`opusPackets > 0` together with `opusStereoTocPackets > 0` verifies stereo-coded Opus packets leaving Phoenix's local encoder path. It does not prove that Discord encrypted/transmitted them or that a remote client played them. A second listener or capture at the receiving end is required for that final network/remote confirmation.

If `ready` is false, any hook flag is false, or `lastError` reports signature ambiguity, signature mismatch or hook rejection, stop and send the complete `phoenix` status object and `lastError`; do not try fixed offsets manually. If hooks are ready but `opusCreate48kStereo` remains zero after rejoining voice, send the counters and the latest console lines. If stereo TOC packets do not rise, switch back to **Preserve source channels** and disable StereoStage.

## Rollback

If Phoenix audio stops working, becomes distorted, or Initialize fails, switch **Output channel mode** back to **Preserve source channels**, disable StereoStage, and reconnect to voice. If necessary, reinstall the previous 0.4 diagnostic JS/native build. Do not uninstall or reconfigure Equalizer APO as part of rollback.
