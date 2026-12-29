# StereoStage

### Stereo voice enhancement for Discord Phoenix

StereoStage is an unofficial Windows x64 plugin that gives Discord Phoenix a dedicated two-channel voice-send path and adds controlled stereo width to mono-like microphone audio.

Built for Sunbird, it combines a simple settings panel with a native Rust audio module. Choose how Phoenix sends voice, select a stereo-widening style, and tune Opus without repeatedly leaving and rejoining your call.

- **Widen mono-like voice:** create a restrained left/right difference with the Diffuse all-pass algorithm or the Classic delay fallback.
- **Use a stereo Opus path:** request two-channel voice encoding through Phoenix's higher-level send pipeline.
- **Keep real stereo intact:** meaningful left/right input is passed through instead of being widened again.
- **Tune the codec live:** change bitrate, complexity, bandwidth, FEC and packet-loss settings while connected.
- **Keep your audio chain:** preserve the original WASAPI capture format and Windows audio processing. StereoStage does not switch the microphone to RAW mode or bypass Equalizer APO/RNNoise.

> **Plugin version 0.8.7** is the current release (native Rust core remains 0.8.4). The six original audio controls retain their exact descriptions, slider ranges and increments, but are now drawn in a dedicated audio-controls panel using Sunbird's custom track-slider API. Existing saved slider values are migrated automatically. This avoids the Discord-hosted GPUI Slider path implicated in settings-page crashes while keeping the controls as real sliders; no WASAPI, Opus hook or DSP implementation was changed.

---

## What StereoStage does

A mono microphone only supplies one audio channel. StereoStage does not invent a second microphone or recover spatial information that was never captured. Instead, when Phoenix gives the encoder a verified two-channel PCM layout containing effectively dual-mono audio, StereoStage can generate a controlled side signal at the final Opus encoding boundary.

The result is **pseudo-stereo**: the voice remains centered while a subtle, decorrelated side signal creates left/right differences. The Diffuse algorithm is the default; Classic 7 ms delay is available as a simpler fallback.

If the input already contains meaningful stereo differences, StereoStage leaves it alone. Mono-origin WASAPI capture packets are also passed through untouched.

## Features

| Feature | What it does |
|---|---|
| Two-channel voice send | Requests stereo send selection and a two-channel Opus encoder in Force 2-channel mode. |
| Diffuse widening | Four-stage all-pass side processing with a 300 Hz high-pass and a short fade-in. |
| Classic widening | Optional 7 ms delayed/high-passed side signal. |
| Stereo-safe processing | Only processes verified two-channel encoder PCM; genuine stereo input passes through. |
| Live Opus controls | Applies supported codec changes before the active encoder's next frame, without a voice reconnect. |
| Adaptive bandwidth | Lets Opus select the bandpass up to a fullband maximum. Fixed fullband remains available. |
| Optional FEC | Exposes Opus in-band FEC and expected packet-loss tuning. FEC is off by default. |
| Diagnostics | Reports hook readiness, encoder channel layout, stereo TOC, L/R input differences, Opus control readbacks and WASAPI capture behavior. |
| Capture preservation | Keeps Phoenix's original WASAPI capture format and mono packet passthrough. |

## Getting started

StereoStage is distributed as source. Build it on Windows, install the generated Sunbird plugin bundle, then enable it in Phoenix.

### Requirements

- Windows x64.
- Discord Phoenix with a compatible Sunbird runtime and plugin support.
- Rust toolchain targeting `x86_64-pc-windows-msvc`.
- Microsoft C++ Build Tools and a Windows SDK compatible with the Rust MSVC target.
- PowerShell.

The live integration was previously tested against Phoenix **2.0.101989**. This is a tested reference point, not a guarantee of compatibility with every Phoenix/Sunbird release. Phoenix's internal media hooks are version-sensitive; use a Sunbird-supported Phoenix build and revalidate after updates.

### 1. Clone and build

Open PowerShell:

```powershell
git clone https://github.com/Xyqc/StereoStage.git
Set-Location .\StereoStage

Set-ExecutionPolicy -Scope Process Bypass -Force
.\scripts\Build-StereoStage.ps1
```

If the build script does not discover the active Sunbird runtime home, provide the folder containing the `plugins` and `native` directories:

```powershell
.\scripts\Build-StereoStage.ps1 -SunbirdHome "$env:LOCALAPPDATA\Discord\phoenix\sunbird"
```

The build runs the Rust tests before producing the release native module. It generates:

- `dist\stereo-stage.js` — installable Sunbird plugin bundle.
- A hash-named native DLL in the active Sunbird `native` cache.

Always install the newly generated `dist\stereo-stage.js` after rebuilding. It contains the SHA-256 for the matching native DLL.

### 2. Install in Phoenix

1. Fully exit Phoenix, including its tray process.
2. Open **User Settings → Sunbird → Plugins → Install from file**.
3. Select `dist\stereo-stage.js`.
4. Review the source and approve the native-code permission prompt.
5. Enable StereoStage.
6. Fully restart Phoenix after installing or updating the native module.
7. Join a voice channel and open the Sunbird console to inspect native status.

Rejoin the voice channel after changing **Output channel mode** so Phoenix can recreate the encoder with the selected channel layout. Opus codec controls such as bitrate and complexity apply live and do not require a reconnect.

## Audio controls panel

The plugin's Settings page has an **Open audio controls** button. It opens a separate panel containing the six familiar sliders: bitrate, complexity, expected packet loss, microphone gain, stereo width and left/right balance. Their original titles, descriptions, minimums, maximums, increments and defaults are retained. Existing values from the previous Settings-page sliders are migrated to plugin storage on first load.

These controls use Sunbird's custom track-slider API rather than Discord's hosted GPUI Slider component used by the native plugin-settings renderer. This is a renderer-path change only; it does not change the native audio algorithms or capture path. Slider changes are saved and applied to the active Opus encoder after a short pause in dragging.

## Recommended voice settings

A balanced starting point for a mono microphone:

| Setting | Recommended start |
|---|---:|
| StereoStage | On |
| Output channel mode | Force 2-channel |
| Stereo width | 100% |
| Mono-to-stereo algorithm | Diffuse |
| Gain | 0 dB |
| Balance | Center |
| Limiter | On |
| Opus bandwidth policy | Automatic |
| In-band FEC | Off |
| Expected packet loss | 0% |

Start at 100% width. More width can sound hollow, phasey or artificial, so increase it only after checking speech clarity and mono fold-down. Choose Classic if Diffuse sounds too smeared for your voice or setup.

For the cleanest comparison, record a short sample on a separate receiving client and compare it with StereoStage disabled. A stereo-labelled WAV alone is not proof of useful stereo separation.

## Opus controls

All of these settings are exposed in the plugin UI:

- **Bitrate and complexity:** updates are applied to existing encoders before their next frame. The bitrate setting is a target/configuration value; actual VBR payload rate depends on the audio content and is not the same as network bitrate.
- **Bandwidth policy:** Automatic is the recommended default. It sets the maximum bandwidth to fullband while allowing Opus to narrow the current bandpass when bitrate is constrained. Fixed fullband is available for compatibility.
- **In-band FEC:** optional recovery data. FEC only applies to Opus's LPC/SILK layer; it is not guaranteed for CELT-coded stereo/music. Music mode requests FEC mode 2, which does not necessarily force a switch to SILK. Voice mode requests mode 1, which may allow SILK switching. The receiving decoder must request FEC to use redundancy.
- **Expected packet loss:** a 0–100% codec hint, not a measurement of actual network loss. Use call statistics to choose a realistic value; do not raise it without a reason.

Codec settings are applied on the owning encoder thread immediately before the next frame. This avoids concurrent CTL/encode calls and removes the need to reconnect just to apply bitrate, complexity, bandwidth, FEC or packet-loss changes.

## How it works

1. **Sunbird UI** exposes StereoStage settings and native status.
2. **WASAPI observer** inspects the microphone capture path but retains Phoenix's original format. Mono-origin capture packets pass through untouched.
3. **Phoenix hooks** request stereo send selection and, in Force 2-channel mode, request a two-channel Opus encoder at Phoenix's higher-level wrapper.
4. **Opus boundary** checks the actual registered encoder layout and incoming interleaved float PCM. Only verified two-channel, mono-like input is eligible for pseudo-stereo synthesis.
5. **Codec controls** apply to the existing encoder on its own encode thread before the next frame.

The native resolver targets the embedded Opus implementation in `discord_media_core.dll` using structural signature validation; it does not depend on a separate `opus.dll` export.

### Stereo algorithms

**Diffuse (default)** uses a 300 Hz one-pole high-pass followed by four serial all-pass sections with lengths of 149, 211, 263 and 293 samples. A 10 ms fade is applied when the algorithm starts or is selected. The all-pass cascade creates a diffuse side signal rather than relying on one discrete echo.

**Classic (fallback)** uses a 7 ms delayed, high-passed side signal.

Both algorithms form left and right as mid plus/minus side. Before limiting, the mono average reconstructs the original mid signal. The DSP runs only at the encoder boundary and uses an owned per-thread scratch buffer. A four-slot per-thread cache retains independent histories for encoder instances; cache entries are protected against recycled encoder pointers with a generation tag.

## Validation

The following Windows runtime results were reported for the unchanged 0.8.4 native core:

- Windows x64 release build completed and all Cargo tests passed.
- Phoenix codec-selection, Opus create and Opus float-encode hooks loaded.
- Initial Opus control application: 10 SET calls, 11 GET readbacks, zero failures, GET success mask `2047` and match mask `511`.
- Live bitrate update: 512,000 → 256,000 bit/s on the active encoder; `liveApplyCalls=9`, final bitrate readback `256000`, zero SET/GET failures.
- Reported runtime session: 6,291 returned packets, all with stereo TOC bits; 2,145 packets had distinct L/R encoder input; zero Opus encode errors.
- Four-slot DSP cache: zero evictions and resets in the reported session.
- WASAPI: original mono PCM16 at 48 kHz preserved; all 15,613 observed capture packets followed mono passthrough, with capture DSP and format rewriting disabled.

These are local capture and encoder-boundary observations. Stereo TOC confirms the local Opus packet's channel flag; it does not prove that the complete Discord voice path delivers distinct channels to a remote listener. Receiver-side recording remains the end-to-end check.

No GitHub Actions workflows or test recordings are included.

## Compatibility, safety and limitations

- StereoStage is an unofficial integration. It is not affiliated with, endorsed by or supported by Discord.
- Phoenix hooks depend on internal implementation details and structural signatures. A Phoenix update can change those internals; successful signature matching alone does not guarantee ABI compatibility.
- Sunbird issue [#1101](https://github.com/sunbird-tools/sunbird/issues/1101) documented a similar multi-slider crash on Phoenix `2.0.102170`; it does not establish that `2.0.101989` is unsupported. Sunbird's Windows x64 manifest pins `2.0.101989`. Plugin 0.8.7 keeps the six original sliders but moves their rendering to Sunbird's custom track-control path, avoiding the Discord-hosted GPUI Slider component used by the Settings-page control renderer. See [Sunbird's Windows install guidance](https://sunbird.tools/).
- Pseudo-stereo is synthetic. It cannot recover independent left/right microphone signals that were not captured.
- The earlier WASAPI mono-to-stereo `Initialize` format substitution caused pitch/distortion problems and remains disabled. The original microphone capture format is preserved.
- No RAW WASAPI mode is implemented. StereoStage does not modify `IAudioClient2::SetClientProperties`, disable Windows system processing, or bypass Equalizer APO/RNNoise.
- Stereo TOC, encoder readbacks and local payload statistics do not prove remote delivery or playback.
- Native code permission grants the plugin access to native functionality. Review the source before approving it.

If audio becomes distorted, capture stops or Phoenix becomes unstable, disable Force 2-channel, select Preserve source channels, disable StereoStage and reconnect to voice. Fully exit and restart Phoenix if needed.

## Diagnostics

Native status is written to the Sunbird console. Check `phoenix.ready` and the Phoenix/WASAPI/Opus hooks before relying on the stereo send path.

Useful fields:

| Field | Meaning |
|---|---|
| `opusCreateHook`, `opusEncodeFloatHook` | Embedded Opus hooks are installed. |
| `opusCreate48kStereo` | Successful creation of 48 kHz two-channel Opus encoders. |
| `opusStereoTocPackets` | Returned packets with the local Opus stereo TOC bit. |
| `opusDistinctLrPackets` | Packets whose encoder input had measurable L/R difference. |
| `opusPseudoStereoPackets` | Packets modified by encoder-boundary pseudo-stereo. |
| `opusDspStateCacheHits` / `Misses` / `Evictions` | Per-thread DSP cache behavior; evictions should normally remain zero. |
| `opusCtl.setFailures` / `getFailures` | Failed Opus control calls; expected to remain zero. |
| `opusCtl.lastGetSuccessMask` | `2047` means all eleven GET readbacks succeeded. |
| `opusCtl.lastReadbackMatchMask` | `511` means all nine requested control groups match their policy-specific readbacks. |
| `opusCtl.liveApplyCalls` | Settings updates applied to existing encoders before their next frame. |
| `opusAveragePayloadBitrateBps` | Local Opus payload-rate estimate, not Discord network bitrate. |
| `capturePacketChannels` | Actual WASAPI capture packet channel count. |
| `captureMonoPassthroughPackets` | Mono-origin capture packets passed through untouched. |
| `initializeStereoRewriteApplied` | Expected to remain `0`; WASAPI format rewriting is disabled. |

### Opus bandwidth readbacks

`lastRequested.bandwidthPolicy` identifies the selected policy: `0` is automatic and `1` is fixed fullband. In automatic mode the requested maximum bandwidth is compared with `lastReadback.maxBandwidth`. `lastReadback.bandwidth` is the bandpass value reported by Opus at readback time; it may show FULLBAND (`1105`) while the policy remains automatic. Do not infer the policy from the current-bandwidth readback alone.

### Local payload rate

`opusAveragePayloadBitrateBps` is calculated from returned Opus payload bytes and the encoded audio duration. It excludes returns of two bytes or fewer, which Opus treats as frames that do not need to be transmitted. It does not include RTP/UDP/IP overhead, transport repacketization or prove that Phoenix sent each payload.

### Privacy

Before sharing diagnostics, redact endpoint GUIDs, local usernames, private logs, crash dumps, unredacted runtime paths and recordings containing private conversations.

## Project details

- Repository: https://github.com/Xyqc/StereoStage
- Current plugin release: 0.8.7
- Native core: 0.8.4
- Platform: Windows x64
- Integration: Discord Phoenix + Sunbird
- Native module: Rust
- Plugin: JavaScript

## License

StereoStage is released under the [MIT License](LICENSE).

You may use, modify, and redistribute the project, including in commercial projects, provided the copyright and license notice are included with copies or substantial portions of the software. The license is provided without warranty. See the [full license text](LICENSE) for the exact terms.

This license applies to the original StereoStage project files. Third-party software, SDKs, APIs and trademarks remain subject to their own licenses and terms.
