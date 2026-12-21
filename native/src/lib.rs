#![allow(non_snake_case)]

use core::ffi::c_void;
use std::mem::transmute;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

#[cfg(windows)]
mod wasapi;
#[cfg(windows)]
mod phoenix;

const SUNBIRD_ABI_VERSION: u32 = 1;
const OPUS_APPLICATION_VOIP: i32 = 2048;
const OPUS_APPLICATION_AUDIO: i32 = 2049;
const OPUS_SET_BITRATE_REQUEST: i32 = 4002;
const OPUS_SET_VBR_REQUEST: i32 = 4006;
const OPUS_SET_BANDWIDTH_REQUEST: i32 = 4008;
const OPUS_SET_COMPLEXITY_REQUEST: i32 = 4010;
const OPUS_SET_DTX_REQUEST: i32 = 4016;
const OPUS_SET_FORCE_CHANNELS_REQUEST: i32 = 4022;
const OPUS_SET_SIGNAL_REQUEST: i32 = 4024;
const OPUS_GET_APPLICATION_REQUEST: i32 = 4001;
const OPUS_GET_BITRATE_REQUEST: i32 = 4003;
const OPUS_GET_VBR_REQUEST: i32 = 4007;
const OPUS_GET_BANDWIDTH_REQUEST: i32 = 4009;
const OPUS_GET_COMPLEXITY_REQUEST: i32 = 4011;
const OPUS_GET_DTX_REQUEST: i32 = 4017;
const OPUS_GET_FORCE_CHANNELS_REQUEST: i32 = 4023;
const OPUS_GET_SIGNAL_REQUEST: i32 = 4025;
const OPUS_OK: i32 = 0;
const OPUS_BANDWIDTH_FULLBAND: i32 = 1105;
const OPUS_SIGNAL_MUSIC: i32 = 3002;
const MAX_FRAME_SAMPLES: usize = 5760;
const ENABLE_OPUS_BOUNDARY_PSEUDO_STEREO: bool = true;
const ENCODER_SLOTS: usize = 128;
const OPUS_DSP_STATE_CACHE_SLOTS: usize = 4;

// Final-stage fallback for Phoenix pipelines that accept a stereo encoder but
// hand it dual-mono PCM after their own voice-processing stage. The owned
// interleaved scratch buffer lives on the encode thread and is passed to Opus
// only for the duration of opus_encode_float. Genuine stereo input is untouched.
#[cfg(windows)]
const OPUS_PSEUDO_DELAY_FRAMES: usize = 336; // 7 ms at 48 kHz

const DIFFUSER_STAGE_LENGTHS: [usize; 4] = [149, 211, 263, 293];
const DIFFUSER_STAGE_GAINS: [f32; 4] = [0.65, -0.65, 0.65, -0.65];
const DIFFUSER_MAX_DELAY: usize = 293;
const TRANSIENT_DIFFUSER_STAGE_LENGTHS: [usize; 4] = [11, 17, 23, 31];
const TRANSIENT_BLOCK_SAMPLES: usize = 40; // 0.833 ms at 48 kHz
const TRANSIENT_FRAME_BLOCKS: usize = MAX_FRAME_SAMPLES / TRANSIENT_BLOCK_SAMPLES;
const TRANSIENT_HOLD_BLOCKS: usize = 10; // 8.33 ms
const TRANSIENT_INHIBIT_BLOCKS: usize = 16; // 13.33 ms
const TRANSIENT_MIN_RMS: f32 = 0.003;
const TRANSIENT_ENERGY_RATIO: f32 = 2.8;
const DIFFUSE_MODE_FADE_SAMPLES: usize = 480; // 10 ms at 48 kHz

/// Four serial Schroeder all-pass sections. Each stage has unity magnitude
/// response and a short incommensurate delay; the cascade turns the side path
/// into a diffuse reflection pattern instead of one discrete Haas echo.
struct AllpassDiffuser {
    delay_lines: [[f32; DIFFUSER_MAX_DELAY]; 4],
    cursors: [usize; 4],
}

impl AllpassDiffuser {
    fn new() -> Self {
        Self {
            delay_lines: [[0.0; DIFFUSER_MAX_DELAY]; 4],
            cursors: [0; 4],
        }
    }

    fn reset(&mut self) {
        for line in &mut self.delay_lines { line.fill(0.0); }
        self.cursors.fill(0);
    }

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        self.process_with_lengths(input, &DIFFUSER_STAGE_LENGTHS)
    }

    #[inline]
    fn process_with_lengths(&mut self, input: f32, lengths: &[usize; 4]) -> f32 {
        let mut value = input;
        for stage in 0..lengths.len() {
            let length = lengths[stage].min(DIFFUSER_MAX_DELAY);
            let gain = DIFFUSER_STAGE_GAINS[stage];
            let cursor = self.cursors[stage];
            let delayed = self.delay_lines[stage][cursor];
            let output = delayed - gain * value;
            self.delay_lines[stage][cursor] = value + gain * output;
            self.cursors[stage] = if cursor + 1 >= length { 0 } else { cursor + 1 };
            value = output;
        }
        value
    }
}

/// Lightweight time-domain transient detector for the short Diffuse mode.
/// It uses an energy-rise threshold and two bounded counters; it adds no block
/// buffering or look-ahead latency.
#[derive(Clone, Copy)]
struct TransientGate {
    smoothed_energy: f32,
    hold_blocks: usize,
    inhibit_blocks: usize,
    side_gain: f32,
}

impl TransientGate {
    fn new() -> Self {
        Self {
            smoothed_energy: 0.0,
            hold_blocks: 0,
            inhibit_blocks: 0,
            side_gain: 1.0,
        }
    }

    fn reset(&mut self) {
        self.smoothed_energy = 0.0;
        self.hold_blocks = 0;
        self.inhibit_blocks = 0;
        self.side_gain = 1.0;
    }

    /// Returns (mute_side_for_this_block, newly_detected_transient).
    fn process_block_energy(&mut self, mean_square: f32) -> (bool, bool) {
        let energy = if mean_square.is_finite() { mean_square.max(0.0) } else { 0.0 };
        let previous = self.smoothed_energy;
        let smoothed = 0.4 * energy + 0.6 * previous;
        self.smoothed_energy = smoothed;

        let transient = energy > TRANSIENT_MIN_RMS * TRANSIENT_MIN_RMS
            && smoothed > TRANSIENT_ENERGY_RATIO * previous.max(1.0e-9)
            && self.inhibit_blocks == 0;

        if transient {
            self.hold_blocks = TRANSIENT_HOLD_BLOCKS;
            self.inhibit_blocks = TRANSIENT_INHIBIT_BLOCKS;
            return (true, true);
        }

        if self.inhibit_blocks > 0 { self.inhibit_blocks -= 1; }
        if self.hold_blocks > 0 {
            self.hold_blocks -= 1;
            return (true, false);
        }
        (false, false)
    }

    /// Smooth side-channel muting and recovery over 0.833–1.667 ms.
    fn next_side_gain(&mut self, muted: bool) -> f32 {
        let target = if muted { 0.0 } else { 1.0 };
        let step = if muted {
            1.0 / TRANSIENT_BLOCK_SAMPLES as f32
        } else {
            1.0 / (TRANSIENT_BLOCK_SAMPLES * 2) as f32
        };
        if self.side_gain > target {
            self.side_gain = (self.side_gain - step).max(target);
        } else if self.side_gain < target {
            self.side_gain = (self.side_gain + step).min(target);
        }
        self.side_gain
    }
}

#[inline]
fn pseudo_stereo_pair(mid: f32, side: f32, width: f32) -> (f32, f32) {
    let scaled_side = side * 0.16 * width.clamp(0.0, 2.0);
    (mid + scaled_side, mid - scaled_side)
}

#[cfg(windows)]
struct OpusFloatDspState {
    encoder: usize,
    generation: u64,
    algorithm: i32,
    delay: [f32; OPUS_PSEUDO_DELAY_FRAMES],
    cursor: usize,
    previous_delayed: f32,
    highpass_state: f32,
    diffuse_previous_input: f32,
    diffuse_highpass_state: f32,
    diffuser: AllpassDiffuser,
    transient_gate: TransientGate,
    transient_side_input: Vec<f32>,
    diffuse_fade_remaining: usize,
    scratch: Vec<f32>,
}

#[cfg(windows)]
impl OpusFloatDspState {
    fn new() -> Self {
        Self {
            encoder: 0,
            generation: 0,
            algorithm: -1,
            delay: [0.0; OPUS_PSEUDO_DELAY_FRAMES],
            cursor: 0,
            previous_delayed: 0.0,
            highpass_state: 0.0,
            diffuse_previous_input: 0.0,
            diffuse_highpass_state: 0.0,
            diffuser: AllpassDiffuser::new(),
            transient_gate: TransientGate::new(),
            transient_side_input: Vec::with_capacity(MAX_FRAME_SAMPLES),
            diffuse_fade_remaining: 0,
            scratch: Vec::with_capacity(MAX_FRAME_SAMPLES * 2),
        }
    }

    fn reset_filter_state(&mut self, algorithm: i32) {
        self.algorithm = algorithm.clamp(0, 2);
        self.delay.fill(0.0);
        self.cursor = 0;
        self.previous_delayed = 0.0;
        self.highpass_state = 0.0;
        self.diffuse_previous_input = 0.0;
        self.diffuse_highpass_state = 0.0;
        self.diffuser.reset();
        self.transient_gate.reset();
        self.transient_side_input.clear();
        self.diffuse_fade_remaining = if self.algorithm == 1 || self.algorithm == 2 { DIFFUSE_MODE_FADE_SAMPLES } else { 0 };
    }

    fn reset_for(&mut self, encoder: usize, generation: u64, algorithm: i32) {
        self.encoder = encoder;
        self.generation = generation;
        self.reset_filter_state(algorithm);
        self.scratch.clear();
    }

    #[inline]
    fn diffuse_highpass_sample(&mut self, mid: f32, alpha: f32) -> f32 {
        let highpass = mid - self.diffuse_previous_input
            + alpha * self.diffuse_highpass_state;
        self.diffuse_previous_input = mid;
        self.diffuse_highpass_state = highpass;
        highpass
    }

    #[inline]
    fn diffuse_side_sample(&mut self, mid: f32, alpha: f32) -> f32 {
        let highpass = self.diffuse_highpass_sample(mid, alpha);
        self.diffuser.process(highpass)
    }

    /// Convert one Opus frame into high-passed side-path input and decide which
    /// short blocks should keep the synthetic side centered. Opus frame sizes
    /// at 48 kHz are multiples of 40 samples; the final partial block is also
    /// handled defensively.
    unsafe fn prepare_transient_blocks(
        &mut self,
        pcm: *const f32,
        frames: usize,
        alpha: f32,
        record_metrics: bool,
    ) -> [bool; MAX_FRAME_SAMPLES / TRANSIENT_BLOCK_SAMPLES] {
        let mut muted_blocks = [false; MAX_FRAME_SAMPLES / TRANSIENT_BLOCK_SAMPLES];
        self.transient_side_input.resize(frames, 0.0);

        for (block_index, start) in (0..frames).step_by(TRANSIENT_BLOCK_SAMPLES).enumerate() {
            let end = (start + TRANSIENT_BLOCK_SAMPLES).min(frames);
            let mut energy = 0.0f64;
            for frame in start..end {
                let left = unsafe { *pcm.add(frame * 2) };
                let right = unsafe { *pcm.add(frame * 2 + 1) };
                let mid = (left + right) * 0.5;
                let highpass = self.diffuse_highpass_sample(mid, alpha);
                self.transient_side_input[frame] = highpass;
                energy += (highpass as f64) * (highpass as f64);
            }
            let sample_count = end.saturating_sub(start).max(1) as f64;
            let mean_square = (energy / sample_count) as f32;
            let (muted, detected) = self.transient_gate.process_block_energy(mean_square);
            if record_metrics {
                TRANSIENT_GUARD_BLOCKS.fetch_add(1, Ordering::Relaxed);
                if detected { TRANSIENT_GUARD_DETECTIONS.fetch_add(1, Ordering::Relaxed); }
                if muted { TRANSIENT_GUARD_MUTED_BLOCKS.fetch_add(1, Ordering::Relaxed); }
            }
            if block_index < muted_blocks.len() {
                muted_blocks[block_index] = muted;
            }
        }
        muted_blocks
    }
}

#[cfg(windows)]
struct OpusFloatDspStateCache {
    states: [OpusFloatDspState; OPUS_DSP_STATE_CACHE_SLOTS],
    last_used: [u64; OPUS_DSP_STATE_CACHE_SLOTS],
    clock: u64,
}

#[cfg(windows)]
impl OpusFloatDspStateCache {
    fn new() -> Self {
        Self {
            states: [
                OpusFloatDspState::new(),
                OpusFloatDspState::new(),
                OpusFloatDspState::new(),
                OpusFloatDspState::new(),
            ],
            last_used: [0; OPUS_DSP_STATE_CACHE_SLOTS],
            clock: 0,
        }
    }

    /// Return (slot, evicted-live-state, cache-hit). Each encode thread keeps
    /// independent histories for several interleaved Opus encoder instances.
    fn acquire(&mut self, encoder: usize, generation: u64, algorithm: i32) -> (usize, bool, bool) {
        self.clock = self.clock.wrapping_add(1);
        if self.clock == 0 {
            self.clock = 1;
            self.last_used.fill(0);
        }

        // Encoder addresses can be reused after opus_encoder_destroy. A new
        // generation at the same address must not inherit the previous stream.
        if let Some(index) = self.states.iter().position(|state| state.encoder == encoder) {
            self.last_used[index] = self.clock;
            if self.states[index].generation == generation {
                return (index, false, true);
            }
            self.states[index].reset_for(encoder, generation, algorithm);
            return (index, false, false);
        }

        let index = if let Some(empty) = self.states.iter().position(|state| state.encoder == 0) {
            empty
        } else {
            self.last_used
                .iter()
                .enumerate()
                .min_by_key(|entry| *entry.1)
                .map(|entry| entry.0)
                .unwrap_or(0)
        };
        let evicted = self.states[index].encoder != 0;
        self.states[index].reset_for(encoder, generation, algorithm);
        self.last_used[index] = self.clock;
        (index, evicted, false)
    }
}

#[cfg(windows)]
thread_local! {
    static OPUS_FLOAT_DSP_STATES: std::cell::RefCell<OpusFloatDspStateCache> =
        std::cell::RefCell::new(OpusFloatDspStateCache::new());
}

// This layout mirrors Sunbird's documented crates/runtime/src/native.rs Api v1.
type Reply = unsafe extern "C" fn(slot: *mut c_void, bytes: *const u8, len: usize);
type DrawCallback = unsafe extern "C" fn(renderer: usize, entering: i32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SunbirdApi {
    version: u32,
    context: usize,
    log: unsafe extern "C" fn(context: usize, level: u32, text: *const u8, len: usize),
    hook: unsafe extern "C" fn(context: usize, target: *mut c_void, detour: *mut c_void, original: *mut *mut c_void) -> i32,
    unhook: unsafe extern "C" fn(context: usize, target: *mut c_void) -> i32,
    query: unsafe extern "C" fn(context: usize, what: *const u8, len: usize, reply: Reply, slot: *mut c_void) -> i32,
    observe_draw: unsafe extern "C" fn(context: usize, callback: Option<DrawCallback>) -> i32,
    redraw: unsafe extern "C" fn(context: usize),
    index: unsafe extern "C" fn(context: usize) -> *const c_void,
    cached: unsafe extern "C" fn(context: usize, name: *const u8, len: usize, reply: Reply, slot: *mut c_void) -> i32,
    cache: unsafe extern "C" fn(context: usize, name: *const u8, len: usize, value: *const u8, value_len: usize) -> i32,
    keep_frames: unsafe extern "C" fn(context: usize, on: i32) -> i32,
    present_again: unsafe extern "C" fn(context: usize, pace_with_display: i32),
    backdrop: unsafe extern "C" fn(context: usize, drawing: i32, reason: *const u8, len: usize) -> i32,
}

static API: Mutex<Option<SunbirdApi>> = Mutex::new(None);
static WORKER_GUARD: Mutex<()> = Mutex::new(());
static STOP_WORKER: AtomicBool = AtomicBool::new(false);
static ENABLED: AtomicBool = AtomicBool::new(false);
static FORCE_STEREO: AtomicBool = AtomicBool::new(false);
static LIMITER: AtomicBool = AtomicBool::new(true);
static STEREO_ALGORITHM: AtomicI32 = AtomicI32::new(0);
static MUSIC_SIGNAL: AtomicBool = AtomicBool::new(true);
static GAIN_DB_BITS: AtomicUsize = AtomicUsize::new(0f32.to_bits() as usize);
static WIDTH_BITS: AtomicUsize = AtomicUsize::new(1.0f32.to_bits() as usize);
static BALANCE_BITS: AtomicUsize = AtomicUsize::new(0f32.to_bits() as usize);
static BITRATE: AtomicI32 = AtomicI32::new(256_000);
static COMPLEXITY: AtomicI32 = AtomicI32::new(10);
static CREATE_HOOKED: AtomicBool = AtomicBool::new(false);
static ENCODE_HOOKED: AtomicBool = AtomicBool::new(false); // opus_encode_float
static MONO_ENCODERS: AtomicU64 = AtomicU64::new(0);
static STEREO_ENCODERS: AtomicU64 = AtomicU64::new(0);
static PSEUDO_STEREO_LAYOUT_BYPASS_CALLS: AtomicU64 = AtomicU64::new(0);
static OPUS_DSP_STATE_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static OPUS_DSP_STATE_CACHE_MISSES: AtomicU64 = AtomicU64::new(0);
static OPUS_DSP_STATE_CACHE_EVICTIONS: AtomicU64 = AtomicU64::new(0);
static OPUS_DSP_ALGORITHM_RESETS: AtomicU64 = AtomicU64::new(0);
static OPUS_DSP_NONFINITE_RESETS: AtomicU64 = AtomicU64::new(0);
static TRANSIENT_GUARD_BLOCKS: AtomicU64 = AtomicU64::new(0);
static TRANSIENT_GUARD_DETECTIONS: AtomicU64 = AtomicU64::new(0);
static TRANSIENT_GUARD_MUTED_BLOCKS: AtomicU64 = AtomicU64::new(0);
static HOOK_ERROR: Mutex<String> = Mutex::new(String::new());
static CREATE_ORIGINAL: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ENCODE_ORIGINAL: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static CTL_ADDRESS: AtomicUsize = AtomicUsize::new(0);

// Checked Opus encoder-control diagnostics. Failure masks describe the last
// initialized encoder; counters aggregate the current session.
static OPUS_CTL_APPLY_CALLS: AtomicU64 = AtomicU64::new(0);
static OPUS_CTL_APPLY_SKIPPED: AtomicU64 = AtomicU64::new(0);
static OPUS_CTL_SET_CALLS: AtomicU64 = AtomicU64::new(0);
static OPUS_CTL_SET_FAILURES: AtomicU64 = AtomicU64::new(0);
static OPUS_CTL_GET_CALLS: AtomicU64 = AtomicU64::new(0);
static OPUS_CTL_GET_FAILURES: AtomicU64 = AtomicU64::new(0);
static OPUS_CTL_LAST_SET_FAILURE_MASK: AtomicUsize = AtomicUsize::new(0);
static OPUS_CTL_LAST_GET_FAILURE_MASK: AtomicUsize = AtomicUsize::new(0);
static OPUS_CTL_LAST_GET_SUCCESS_MASK: AtomicUsize = AtomicUsize::new(0);
static OPUS_CTL_LAST_FAILURE_CODE: AtomicI32 = AtomicI32::new(-999);
static OPUS_CTL_LAST_FAILURE_REQUEST: AtomicI32 = AtomicI32::new(-1);
static OPUS_CTL_LAST_ENCODER_CHANNELS: AtomicI32 = AtomicI32::new(-1);
static OPUS_CTL_LAST_READBACK_MATCH_MASK: AtomicUsize = AtomicUsize::new(0);
static OPUS_CTL_LAST_REQUESTED: [AtomicI32; 7] = [
    AtomicI32::new(-1), AtomicI32::new(-1), AtomicI32::new(-1),
    AtomicI32::new(-1), AtomicI32::new(-1), AtomicI32::new(-1),
    AtomicI32::new(-1),
];
static OPUS_CTL_LAST_READBACK: [AtomicI32; 8] = [
    AtomicI32::new(-1), AtomicI32::new(-1), AtomicI32::new(-1), AtomicI32::new(-1),
    AtomicI32::new(-1), AtomicI32::new(-1), AtomicI32::new(-1), AtomicI32::new(-1),
];
static HOOK_TARGET_CREATE: AtomicUsize = AtomicUsize::new(0);
static HOOK_TARGET_ENCODE: AtomicUsize = AtomicUsize::new(0);
static MODULE_NAME: Mutex<String> = Mutex::new(String::new());

// Phoenix's current media DLL exports dme_get_interface rather than libopus
// entry points. This observer records the interface IDs requested by Phoenix
// and the module-relative addresses returned. It intentionally does not call
// undocumented interface methods or modify audio.
static DME_HOOKED: AtomicBool = AtomicBool::new(false);
static DME_WORKER_STARTED: AtomicBool = AtomicBool::new(false);
static WORKER_GENERATION: AtomicU64 = AtomicU64::new(0);
static DME_HOOK_GUARD: Mutex<()> = Mutex::new(());
static DME_GET_INTERFACE_ORIGINAL: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static DME_MODULE_BASE: AtomicUsize = AtomicUsize::new(0);
static DME_CALLS: AtomicU64 = AtomicU64::new(0);
static DME_MODULE_NAME: Mutex<String> = Mutex::new(String::new());
const DME_OBSERVATION_SLOTS: usize = 32;
struct DmeObservation {
    state: AtomicUsize, // 0 empty, 1 being written, 2 ready
    id_low: AtomicU64,
    id_high: AtomicU64,
    result_rva: AtomicUsize,
    result_is_null: AtomicBool,
}
impl DmeObservation {
    const fn new() -> Self {
        Self {
            state: AtomicUsize::new(0),
            id_low: AtomicU64::new(0),
            id_high: AtomicU64::new(0),
            result_rva: AtomicUsize::new(0),
            result_is_null: AtomicBool::new(true),
        }
    }
}
static DME_OBSERVATIONS: [DmeObservation; DME_OBSERVATION_SLOTS] =
    [const { DmeObservation::new() }; DME_OBSERVATION_SLOTS];

struct EncoderSlot {
    encoder: AtomicUsize,
    generation: AtomicU64,
    channel_info: AtomicUsize, // low byte = source channels; next byte = encoded channels
}
impl EncoderSlot {
    const fn new() -> Self {
        Self {
            encoder: AtomicUsize::new(0),
            generation: AtomicU64::new(0),
            channel_info: AtomicUsize::new(0),
        }
    }
}
static ENCODERS: [EncoderSlot; ENCODER_SLOTS] = [const { EncoderSlot::new() }; ENCODER_SLOTS];
static NEXT_SLOT: AtomicUsize = AtomicUsize::new(0);
static NEXT_ENCODER_GENERATION: AtomicU64 = AtomicU64::new(0);

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(module_name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, proc_name: *const u8) -> *mut c_void;
}

#[cfg(windows)]
fn module_handle(name: &str) -> *mut c_void {
    let mut wide: Vec<u16> = name.encode_utf16().collect();
    wide.push(0);
    unsafe { GetModuleHandleW(wide.as_ptr()) }
}

#[cfg(windows)]
fn proc_address(module: *mut c_void, name: &'static [u8]) -> *mut c_void {
    if module.is_null() { return ptr::null_mut(); }
    unsafe { GetProcAddress(module, name.as_ptr().cast()) }
}

fn log(level: u32, message: &str) {
    if let Some(api) = *API.lock().unwrap_or_else(|e| e.into_inner()) {
        unsafe { (api.log)(api.context, level, message.as_ptr(), message.len()); }
    }
}

fn f32_from_atomic(value: &AtomicUsize) -> f32 {
    f32::from_bits(value.load(Ordering::Relaxed) as u32)
}

#[derive(Clone, Copy)]
struct Config {
    enabled: bool,
    force_stereo: bool,
    gain_db: f32,
    width: f32,
    balance: f32,
    limiter: bool,
    bitrate: i32,
    complexity: i32,
    music: bool,
    stereo_algorithm: i32,
}

fn config() -> Config {
    Config {
        enabled: ENABLED.load(Ordering::Relaxed),
        force_stereo: FORCE_STEREO.load(Ordering::Relaxed),
        gain_db: f32_from_atomic(&GAIN_DB_BITS).clamp(-24.0, 24.0),
        width: f32_from_atomic(&WIDTH_BITS).clamp(0.0, 2.0),
        balance: f32_from_atomic(&BALANCE_BITS).clamp(-1.0, 1.0),
        limiter: LIMITER.load(Ordering::Relaxed),
        bitrate: BITRATE.load(Ordering::Relaxed).clamp(16_000, 512_000),
        complexity: COMPLEXITY.load(Ordering::Relaxed).clamp(1, 10),
        music: MUSIC_SIGNAL.load(Ordering::Relaxed),
        stereo_algorithm: STEREO_ALGORITHM.load(Ordering::Relaxed).clamp(0, 2),
    }
}

fn parse_bool(value: &str) -> bool { matches!(value, "1" | "true" | "on") }
fn parse_f32(value: Option<&&str>, fallback: f32) -> f32 {
    value.and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(fallback)
}
fn parse_i32(value: Option<&&str>, fallback: i32) -> i32 {
    value.and_then(|v| v.parse::<i32>().ok()).unwrap_or(fallback)
}

fn parse_width_percent(value: Option<&&str>) -> f32 {
    parse_f32(value, 100.0).clamp(0.0, 200.0) / 100.0
}

fn update_config(raw: &str) -> String {
    let fields: Vec<&str> = raw.split('|').collect();
    if fields.len() < 9 {
        return "Invalid config: expected 9 pipe-separated values.".to_owned();
    }
    ENABLED.store(parse_bool(fields[0]), Ordering::Relaxed);
    FORCE_STEREO.store(parse_bool(fields[1]), Ordering::Relaxed);
    GAIN_DB_BITS.store(parse_f32(fields.get(2), 0.0).clamp(-24.0, 24.0).to_bits() as usize, Ordering::Relaxed);
    WIDTH_BITS.store(parse_width_percent(fields.get(3)).to_bits() as usize, Ordering::Relaxed);
    BALANCE_BITS.store((parse_f32(fields.get(4), 0.0).clamp(-100.0, 100.0) / 100.0).to_bits() as usize, Ordering::Relaxed);
    LIMITER.store(parse_bool(fields[5]), Ordering::Relaxed);
    BITRATE.store(parse_i32(fields.get(6), 256_000).clamp(16_000, 512_000), Ordering::Relaxed);
    COMPLEXITY.store(parse_i32(fields.get(7), 10).clamp(1, 10), Ordering::Relaxed);
    MUSIC_SIGNAL.store(parse_bool(fields[8]), Ordering::Relaxed);
    STEREO_ALGORITHM.store(parse_i32(fields.get(9), 0).clamp(0, 2), Ordering::Relaxed);
    #[cfg(windows)]
    wasapi::set_force_stereo_mode(ENABLED.load(Ordering::Relaxed) && FORCE_STEREO.load(Ordering::Relaxed));
    wasapi::set_processing_enabled(ENABLED.load(Ordering::Relaxed));
    format!("Configuration stored. This diagnostic build preserves the original WASAPI microphone capture format even in Force 2-channel mode; stereo send is isolated to the Phoenix/Opus path. Mono-origin capture remains untouched. Mono-to-stereo algorithm {}: 0=Classic 7 ms delay, 1=Diffuse all-pass, 2=experimental transient-guarded Diffuse. Reconnect voice after changing channel mode. Equalizer APO settings are not changed.", STEREO_ALGORITHM.load(Ordering::Relaxed))
}

fn register_encoder(encoder: *mut c_void, source_channels: i32, encoded_channels: i32) {
    if encoder.is_null() { return; }
    let generation = NEXT_ENCODER_GENERATION.fetch_add(1, Ordering::Relaxed).wrapping_add(1).max(1);
    let start = NEXT_SLOT.fetch_add(1, Ordering::Relaxed) % ENCODER_SLOTS;
    for offset in 0..ENCODER_SLOTS {
        let slot = &ENCODERS[(start + offset) % ENCODER_SLOTS];
        let current = slot.encoder.load(Ordering::Acquire);
        if current == 0 || current == encoder as usize {
            // Temporarily clear the published pointer while replacing metadata.
            // A concurrent encode lookup will fail closed for this one frame.
            slot.encoder.store(0, Ordering::Release);
            slot.channel_info.store((source_channels as usize & 0xff) | ((encoded_channels as usize & 0xff) << 8), Ordering::Relaxed);
            slot.generation.store(generation, Ordering::Relaxed);
            slot.encoder.store(encoder as usize, Ordering::Release);
            return;
        }
    }
    let slot = &ENCODERS[start];
    slot.encoder.store(0, Ordering::Release);
    slot.channel_info.store((source_channels as usize & 0xff) | ((encoded_channels as usize & 0xff) << 8), Ordering::Relaxed);
    slot.generation.store(generation, Ordering::Relaxed);
    slot.encoder.store(encoder as usize, Ordering::Release);
}

fn encoder_metadata(encoder: *mut c_void) -> Option<(usize, usize, u64)> {
    let key = encoder as usize;
    for slot in &ENCODERS {
        if slot.encoder.load(Ordering::Acquire) == key {
            let generation_before = slot.generation.load(Ordering::Relaxed);
            let info = slot.channel_info.load(Ordering::Relaxed);
            let generation_after = slot.generation.load(Ordering::Relaxed);
            let encoder_after = slot.encoder.load(Ordering::Acquire);
            if generation_before == generation_after && encoder_after == key {
                return Some((info & 0xff, (info >> 8) & 0xff, generation_after));
            }
        }
    }
    None
}

fn encoder_channels(encoder: *mut c_void) -> Option<(usize, usize)> {
    encoder_metadata(encoder).map(|(source, encoded, _)| (source, encoded))
}

/// Only a natively-created stereo Opus layout is safe for interleaved stereo
/// pseudo-width processing. Never infer PCM layout from the UI setting alone.
fn stereo_pcm_layout_is_safe(source_channels: usize, encoded_channels: usize) -> bool {
    source_channels == 2 && encoded_channels == 2
}

fn is_supported_opus_channel_count(channels: i32) -> bool {
    channels == 1 || channels == 2
}

fn soft_limit(x: f32) -> f32 {
    if !x.is_finite() { return 0.0; }
    if x.abs() <= 0.8 { return x; }
    let sign = x.signum();
    let a = x.abs().min(8.0);
    let over = a - 0.8;
    sign * (0.8 + 0.2 * (over / (over + 0.2)))
}

#[cfg(test)]
fn process_stereo(samples: &mut [f32], cfg: Config) {
    if samples.len() < 2 { return; }
    let gain = 10.0f32.powf(cfg.gain_db / 20.0);
    let left_gain = if cfg.balance > 0.0 { 1.0 - cfg.balance } else { 1.0 };
    let right_gain = if cfg.balance < 0.0 { 1.0 + cfg.balance } else { 1.0 };
    for frame in samples.chunks_exact_mut(2) {
        let mid = (frame[0] + frame[1]) * 0.5;
        let side = (frame[0] - frame[1]) * 0.5 * cfg.width;
        let mut left = (mid + side) * gain * left_gain;
        let mut right = (mid - side) * gain * right_gain;
        if cfg.limiter {
            left = soft_limit(left);
            right = soft_limit(right);
        }
        frame[0] = left;
        frame[1] = right;
    }
}

type OpusCtl = unsafe extern "C" fn(*mut c_void, i32, ...) -> i32;

unsafe fn opus_ctl_set(ctl: OpusCtl, encoder: *mut c_void, request: i32, value: i32, bit: usize) {
    let result = unsafe { ctl(encoder, request, value) };
    OPUS_CTL_SET_CALLS.fetch_add(1, Ordering::Relaxed);
    if result != OPUS_OK {
        OPUS_CTL_SET_FAILURES.fetch_add(1, Ordering::Relaxed);
        OPUS_CTL_LAST_SET_FAILURE_MASK.fetch_or(1usize << bit, Ordering::AcqRel);
        OPUS_CTL_LAST_FAILURE_CODE.store(result, Ordering::Release);
        OPUS_CTL_LAST_FAILURE_REQUEST.store(request, Ordering::Release);
    }
}

unsafe fn opus_ctl_get(ctl: OpusCtl, encoder: *mut c_void, request: i32, output: &AtomicI32, bit: usize) {
    let mut value = -1i32;
    let result = unsafe { ctl(encoder, request, &mut value as *mut i32) };
    OPUS_CTL_GET_CALLS.fetch_add(1, Ordering::Relaxed);
    if result == OPUS_OK {
        output.store(value, Ordering::Release);
        OPUS_CTL_LAST_GET_SUCCESS_MASK.fetch_or(1usize << bit, Ordering::AcqRel);
    } else {
        output.store(-1, Ordering::Release);
        OPUS_CTL_GET_FAILURES.fetch_add(1, Ordering::Relaxed);
        OPUS_CTL_LAST_GET_FAILURE_MASK.fetch_or(1usize << bit, Ordering::AcqRel);
        OPUS_CTL_LAST_FAILURE_CODE.store(result, Ordering::Release);
        OPUS_CTL_LAST_FAILURE_REQUEST.store(request, Ordering::Release);
    }
}

fn opus_ctl_readback_match_mask(requested: &[i32; 7], readback: &[i32; 8], get_success_mask: usize) -> usize {
    let mut match_mask = 0usize;
    for index in 0..7 {
        let readback_index = index + 1; // GET index zero is encoder application.
        if (get_success_mask & (1usize << readback_index)) != 0
            && requested[index] == readback[readback_index]
        {
            match_mask |= 1usize << index;
        }
    }
    match_mask
}

fn apply_opus_settings(encoder: *mut c_void, encoded_channels: i32, cfg: Config) {
    OPUS_CTL_APPLY_CALLS.fetch_add(1, Ordering::Relaxed);
    let requested_channels = if encoded_channels == 2 { 2 } else { 1 };
    OPUS_CTL_LAST_ENCODER_CHANNELS.store(encoded_channels, Ordering::Release);
    let requested = [
        cfg.bitrate, cfg.complexity, 1, 0, OPUS_BANDWIDTH_FULLBAND,
        if cfg.music { OPUS_SIGNAL_MUSIC } else { 3001 },
        requested_channels,
    ];
    for (index, value) in requested.iter().enumerate() {
        OPUS_CTL_LAST_REQUESTED[index].store(*value, Ordering::Release);
    }
    OPUS_CTL_LAST_READBACK_MATCH_MASK.store(0, Ordering::Release);
    OPUS_CTL_LAST_SET_FAILURE_MASK.store(0, Ordering::Release);
    OPUS_CTL_LAST_GET_FAILURE_MASK.store(0, Ordering::Release);
    OPUS_CTL_LAST_GET_SUCCESS_MASK.store(0, Ordering::Release);
    OPUS_CTL_LAST_FAILURE_CODE.store(-999, Ordering::Release);
    OPUS_CTL_LAST_FAILURE_REQUEST.store(-1, Ordering::Release);
    for value in &OPUS_CTL_LAST_READBACK { value.store(-1, Ordering::Relaxed); }

    let address = CTL_ADDRESS.load(Ordering::Acquire);
    if address == 0 || encoder.is_null() {
        OPUS_CTL_APPLY_SKIPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }

    // Preserve the current 0.7.7 audio settings. Check every SET result and
    // query the resulting encoder state; continue even if one CTL is rejected.
    let ctl: OpusCtl = unsafe { transmute(address) };

    unsafe {
        // SET failure mask bits: bitrate, complexity, VBR, DTX, bandwidth, signal, force channels.
        opus_ctl_set(ctl, encoder, OPUS_SET_BITRATE_REQUEST, cfg.bitrate, 0);
        opus_ctl_set(ctl, encoder, OPUS_SET_COMPLEXITY_REQUEST, cfg.complexity, 1);
        opus_ctl_set(ctl, encoder, OPUS_SET_VBR_REQUEST, 1, 2);
        opus_ctl_set(ctl, encoder, OPUS_SET_DTX_REQUEST, 0, 3);
        opus_ctl_set(ctl, encoder, OPUS_SET_BANDWIDTH_REQUEST, OPUS_BANDWIDTH_FULLBAND, 4);
        opus_ctl_set(ctl, encoder, OPUS_SET_SIGNAL_REQUEST, if cfg.music { OPUS_SIGNAL_MUSIC } else { 3001 }, 5);
        opus_ctl_set(ctl, encoder, OPUS_SET_FORCE_CHANNELS_REQUEST, if encoded_channels == 2 { 2 } else { 1 }, 6);

        // GET success/failure mask bits: application, bitrate, complexity, VBR,
        // DTX, bandwidth, signal, forced channel mode (bit 0 through bit 7).
        opus_ctl_get(ctl, encoder, OPUS_GET_APPLICATION_REQUEST, &OPUS_CTL_LAST_READBACK[0], 0);
        opus_ctl_get(ctl, encoder, OPUS_GET_BITRATE_REQUEST, &OPUS_CTL_LAST_READBACK[1], 1);
        opus_ctl_get(ctl, encoder, OPUS_GET_COMPLEXITY_REQUEST, &OPUS_CTL_LAST_READBACK[2], 2);
        opus_ctl_get(ctl, encoder, OPUS_GET_VBR_REQUEST, &OPUS_CTL_LAST_READBACK[3], 3);
        opus_ctl_get(ctl, encoder, OPUS_GET_DTX_REQUEST, &OPUS_CTL_LAST_READBACK[4], 4);
        opus_ctl_get(ctl, encoder, OPUS_GET_BANDWIDTH_REQUEST, &OPUS_CTL_LAST_READBACK[5], 5);
        opus_ctl_get(ctl, encoder, OPUS_GET_SIGNAL_REQUEST, &OPUS_CTL_LAST_READBACK[6], 6);
        opus_ctl_get(ctl, encoder, OPUS_GET_FORCE_CHANNELS_REQUEST, &OPUS_CTL_LAST_READBACK[7], 7);
    }

    // Compare requested values with readbacks only when the matching GET succeeded.
    let requested_snapshot = requested;
    let readback_snapshot = [
        OPUS_CTL_LAST_READBACK[0].load(Ordering::Acquire),
        OPUS_CTL_LAST_READBACK[1].load(Ordering::Acquire),
        OPUS_CTL_LAST_READBACK[2].load(Ordering::Acquire),
        OPUS_CTL_LAST_READBACK[3].load(Ordering::Acquire),
        OPUS_CTL_LAST_READBACK[4].load(Ordering::Acquire),
        OPUS_CTL_LAST_READBACK[5].load(Ordering::Acquire),
        OPUS_CTL_LAST_READBACK[6].load(Ordering::Acquire),
        OPUS_CTL_LAST_READBACK[7].load(Ordering::Acquire),
    ];
    let get_success = OPUS_CTL_LAST_GET_SUCCESS_MASK.load(Ordering::Acquire);
    let match_mask = opus_ctl_readback_match_mask(&requested_snapshot, &readback_snapshot, get_success);
    OPUS_CTL_LAST_READBACK_MATCH_MASK.store(match_mask, Ordering::Release);
}

fn reset_opus_ctl_stats() {
    OPUS_CTL_APPLY_CALLS.store(0, Ordering::Relaxed);
    OPUS_CTL_APPLY_SKIPPED.store(0, Ordering::Relaxed);
    OPUS_CTL_SET_CALLS.store(0, Ordering::Relaxed);
    OPUS_CTL_SET_FAILURES.store(0, Ordering::Relaxed);
    OPUS_CTL_GET_CALLS.store(0, Ordering::Relaxed);
    OPUS_CTL_GET_FAILURES.store(0, Ordering::Relaxed);
    OPUS_CTL_LAST_SET_FAILURE_MASK.store(0, Ordering::Relaxed);
    OPUS_CTL_LAST_GET_FAILURE_MASK.store(0, Ordering::Relaxed);
    OPUS_CTL_LAST_GET_SUCCESS_MASK.store(0, Ordering::Relaxed);
    OPUS_CTL_LAST_FAILURE_CODE.store(-999, Ordering::Relaxed);
    OPUS_CTL_LAST_FAILURE_REQUEST.store(-1, Ordering::Relaxed);
    OPUS_CTL_LAST_ENCODER_CHANNELS.store(-1, Ordering::Relaxed);
    OPUS_CTL_LAST_READBACK_MATCH_MASK.store(0, Ordering::Relaxed);
    for value in &OPUS_CTL_LAST_REQUESTED { value.store(-1, Ordering::Relaxed); }
    for value in &OPUS_CTL_LAST_READBACK { value.store(-1, Ordering::Relaxed); }
}

fn opus_ctl_status_json() -> String {
    let requested = &OPUS_CTL_LAST_REQUESTED;
    let values = &OPUS_CTL_LAST_READBACK;
    format!(
        "{{\"available\":{},\"applyCalls\":{},\"applySkippedNoAddress\":{},\"setCalls\":{},\"setFailures\":{},\"getCalls\":{},\"getFailures\":{},\"lastSetFailureMask\":{},\"lastGetFailureMask\":{},\"lastGetSuccessMask\":{},\"lastReadbackMatchMask\":{},\"lastFailureCode\":{},\"lastFailureRequest\":{},\"lastEncoderChannels\":{},\"lastRequested\":{{\"bitrate\":{},\"complexity\":{},\"vbr\":{},\"dtx\":{},\"bandwidth\":{},\"signal\":{},\"forceChannels\":{}}},\"lastReadback\":{{\"application\":{},\"bitrate\":{},\"complexity\":{},\"vbr\":{},\"dtx\":{},\"bandwidth\":{},\"signal\":{},\"forceChannels\":{}}}}}",
        CTL_ADDRESS.load(Ordering::Acquire) != 0,
        OPUS_CTL_APPLY_CALLS.load(Ordering::Relaxed),
        OPUS_CTL_APPLY_SKIPPED.load(Ordering::Relaxed),
        OPUS_CTL_SET_CALLS.load(Ordering::Relaxed),
        OPUS_CTL_SET_FAILURES.load(Ordering::Relaxed),
        OPUS_CTL_GET_CALLS.load(Ordering::Relaxed),
        OPUS_CTL_GET_FAILURES.load(Ordering::Relaxed),
        OPUS_CTL_LAST_SET_FAILURE_MASK.load(Ordering::Acquire),
        OPUS_CTL_LAST_GET_FAILURE_MASK.load(Ordering::Acquire),
        OPUS_CTL_LAST_GET_SUCCESS_MASK.load(Ordering::Acquire),
        OPUS_CTL_LAST_READBACK_MATCH_MASK.load(Ordering::Acquire),
        OPUS_CTL_LAST_FAILURE_CODE.load(Ordering::Acquire),
        OPUS_CTL_LAST_FAILURE_REQUEST.load(Ordering::Acquire),
        OPUS_CTL_LAST_ENCODER_CHANNELS.load(Ordering::Acquire),
        requested[0].load(Ordering::Acquire), requested[1].load(Ordering::Acquire),
        requested[2].load(Ordering::Acquire), requested[3].load(Ordering::Acquire),
        requested[4].load(Ordering::Acquire), requested[5].load(Ordering::Acquire),
        requested[6].load(Ordering::Acquire),
        values[0].load(Ordering::Acquire), values[1].load(Ordering::Acquire),
        values[2].load(Ordering::Acquire), values[3].load(Ordering::Acquire),
        values[4].load(Ordering::Acquire), values[5].load(Ordering::Acquire),
        values[6].load(Ordering::Acquire), values[7].load(Ordering::Acquire),
    )
}

fn reply(reply_fn: Reply, slot: *mut c_void, value: &str) {
    unsafe { reply_fn(slot, value.as_ptr(), value.len()); }
}

fn start_discovery(api: SunbirdApi, early: bool) {
    *API.lock().unwrap_or_else(|e| e.into_inner()) = Some(api);
    #[cfg(windows)]
    {
        wasapi::set_api(api);
        // Try to attach before Phoenix initializes its Core Audio clients.
        // The discovery worker retries if system audio modules load later.
        wasapi::try_install(api);
    }
    STOP_WORKER.store(false, Ordering::Release);
    let description = if early {
        "StereoStage early native entry active; observing Phoenix media interfaces before Discord startup."
    } else {
        "StereoStage native component loaded. Installing Phoenix DME and WASAPI hooks. Force 2-channel mode is guarded; PCM processing is applied only to validated target-microphone PCM16 capture buffers."
    };
    log(2, description);
    if !DME_WORKER_STARTED.swap(true, Ordering::AcqRel) {
        let generation = WORKER_GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
        thread::spawn(move || hook_worker(api, generation));
    }
}

#[no_mangle]
pub unsafe extern "C" fn sunbird_native_init(api_ptr: *const SunbirdApi) -> i32 {
    if api_ptr.is_null() { return -1; }
    let api = unsafe { *api_ptr };
    if api.version != SUNBIRD_ABI_VERSION { return -2; }
    start_discovery(api, false);
    0
}

// Sunbird calls this from its constructor before Discord's own code on the
// next process start after a native library that exports this entry is loaded.
// That gives the observer a chance to attach before Phoenix requests DME APIs.
#[no_mangle]
pub unsafe extern "C" fn sunbird_native_early(api_ptr: *const SunbirdApi) -> i32 {
    if api_ptr.is_null() { return -1; }
    let api = unsafe { *api_ptr };
    if api.version != SUNBIRD_ABI_VERSION { return -2; }
    start_discovery(api, true);
    0
}

#[no_mangle]
pub extern "C" fn sunbird_native_unload() {
    // Sunbird calls this immediately before detaching every hook owned by this
    // library. Disable processing first, stop the discovery worker, and leave
    // original trampoline pointers intact so an in-flight detour can finish
    // safely during the host's detach pass.
    STOP_WORKER.store(true, Ordering::Release);
    WORKER_GENERATION.fetch_add(1, Ordering::AcqRel);
    ENABLED.store(false, Ordering::Release);
    let _guard = WORKER_GUARD.lock().unwrap_or_else(|e| e.into_inner());
    let _dme_guard = DME_HOOK_GUARD.lock().unwrap_or_else(|e| e.into_inner());
    CREATE_HOOKED.store(false, Ordering::Release);
    ENCODE_HOOKED.store(false, Ordering::Release);
    DME_HOOKED.store(false, Ordering::Release);
    // Keep the original trampoline and module base intact through unload:
    // Sunbird detaches the hook immediately after sunbird_native_unload, and
    // an in-flight detour may still need to call the original function.
    DME_CALLS.store(0, Ordering::Release);
    DME_WORKER_STARTED.store(false, Ordering::Release);
    #[cfg(windows)]
    {
        wasapi::prepare_unload();
        phoenix::prepare_unload();
    }
    *DME_MODULE_NAME.lock().unwrap_or_else(|e| e.into_inner()) = String::new();
    for record in &DME_OBSERVATIONS {
        record.state.store(0, Ordering::Release);
        record.id_low.store(0, Ordering::Relaxed);
        record.id_high.store(0, Ordering::Relaxed);
        record.result_rva.store(0, Ordering::Relaxed);
        record.result_is_null.store(true, Ordering::Relaxed);
    }
    HOOK_TARGET_CREATE.store(0, Ordering::Release);
    HOOK_TARGET_ENCODE.store(0, Ordering::Release);
    CTL_ADDRESS.store(0, Ordering::Release);
    for slot in &ENCODERS {
        slot.encoder.store(0, Ordering::Release);
        slot.channel_info.store(0, Ordering::Relaxed);
    }
    *API.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

#[no_mangle]
pub unsafe extern "C" fn stereostage_configure(arg: *const u8, len: usize, reply_fn: Reply, slot: *mut c_void) {
    if arg.is_null() || len > 4096 {
        reply(reply_fn, slot, "Invalid configuration payload.");
        return;
    }
    let bytes = unsafe { std::slice::from_raw_parts(arg, len) };
    let raw = String::from_utf8_lossy(bytes);
    let message = update_config(&raw);
    reply(reply_fn, slot, &message);
}

#[no_mangle]
pub unsafe extern "C" fn stereostage_reset_session_stats(_arg: *const u8, _len: usize, reply_fn: Reply, slot: *mut c_void) {
    #[cfg(windows)]
    {
        wasapi::reset_session_stats();
        phoenix::reset_session_stats();
        PSEUDO_STEREO_LAYOUT_BYPASS_CALLS.store(0, Ordering::Relaxed);
        OPUS_DSP_STATE_CACHE_HITS.store(0, Ordering::Relaxed);
        OPUS_DSP_STATE_CACHE_MISSES.store(0, Ordering::Relaxed);
        OPUS_DSP_STATE_CACHE_EVICTIONS.store(0, Ordering::Relaxed);
        OPUS_DSP_ALGORITHM_RESETS.store(0, Ordering::Relaxed);
        OPUS_DSP_NONFINITE_RESETS.store(0, Ordering::Relaxed);
        TRANSIENT_GUARD_BLOCKS.store(0, Ordering::Relaxed);
        TRANSIENT_GUARD_DETECTIONS.store(0, Ordering::Relaxed);
        TRANSIENT_GUARD_MUTED_BLOCKS.store(0, Ordering::Relaxed);
        reset_opus_ctl_stats();
        reply(reply_fn, slot, "Session audio counters reset. Hook readiness and the last negotiated-format snapshot are retained; reconnect to voice for a fresh codec/capture window.");
    }
    #[cfg(not(windows))]
    reply(reply_fn, slot, "Session audio counter reset is available only on Windows.");
}

#[no_mangle]
pub unsafe extern "C" fn stereostage_get_status(_arg: *const u8, _len: usize, reply_fn: Reply, slot: *mut c_void) {
    let error = HOOK_ERROR.lock().unwrap_or_else(|e| e.into_inner()).replace('"', "'");
    let module = MODULE_NAME.lock().unwrap_or_else(|e| e.into_inner()).replace('"', "'");
    let dme_module = DME_MODULE_NAME.lock().unwrap_or_else(|e| e.into_inner()).replace('"', "'");
    let cfg = config();
    #[cfg(windows)]
    let wasapi_status = wasapi::status_json();
    #[cfg(not(windows))]
    let wasapi_status = "{}".to_owned();
    let mut observations = Vec::new();
    for record in &DME_OBSERVATIONS {
        if record.state.load(Ordering::Acquire) != 2 { continue; }
        let low = record.id_low.load(Ordering::Relaxed).to_le_bytes();
        let high = record.id_high.load(Ordering::Relaxed).to_le_bytes();
        let mut id_bytes = [0u8; 16];
        id_bytes[..8].copy_from_slice(&low);
        id_bytes[8..].copy_from_slice(&high);
        let id = id_bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let result_rva = record.result_rva.load(Ordering::Relaxed);
        let result_is_null = record.result_is_null.load(Ordering::Relaxed);
        observations.push(format!("{{\"idBytes\":\"{}\",\"resultRva\":\"0x{:x}\",\"resultIsNull\":{}}}", id, result_rva, result_is_null));
    }
    let dme_observations = observations.join(",");
    #[cfg(windows)]
    let capture_device_hook = wasapi::status_capture_hook_installed();
    #[cfg(not(windows))]
    let capture_device_hook = false;
    #[cfg(windows)]
    let phoenix_status = phoenix::status_json();
    #[cfg(not(windows))]
    let phoenix_status = "{}".to_owned();
    let opus_ctl_status = opus_ctl_status_json();
    let status = format!(
        "{{\"plugin\":\"StereoStage\",\"nativeVersion\":\"{}\",\"enabled\":{},\"opusCreateHook\":{},\"opusEncodeFloatHook\":{},\"opusEncodeInt16Hook\":false,\"opusDestroyHook\":false,\"module\":\"{}\",\"monoEncodersSeen\":{},\"stereoEncodersSeen\":{},\"forcedMonoToStereo\":0,\"pseudoStereoLayoutBypassCalls\":{},\"opusDspStateCacheSlots\":{},\"opusDspStateCacheHits\":{},\"opusDspStateCacheMisses\":{},\"opusDspStateCacheEvictions\":{},\"opusDspAlgorithmResets\":{},\"opusDspNonfiniteResets\":{},\"transientGuardBlocks\":{},\"transientGuardDetections\":{},\"transientGuardMutedBlocks\":{},\"forceStereoSetting\":{},\"pseudoStereoAlgorithm\":{},\"dmeGetInterfaceHook\":{},\"dmeModule\":\"{}\",\"dmeGetInterfaceCalls\":{},\"dmeInterfaceSampleLimit\":{},\"dmeInterfaceSamples\":[{}],\"captureDeviceHook\":{},\"warning\":\"Diagnostic 0.8.3 preserves the original WASAPI capture format. Force 2-channel is requested at the high-level Phoenix encoder wrapper; the low-level Opus constructor preserves its original channel count. Pseudo-stereo runs only for encoders registered with native stereo PCM layout. The phoenix status reports actual 48 kHz encoder channel arguments, encoded packet TOC stereo bits, and input L/R difference. TOC proof is local encoding evidence, not remote delivery confirmation. mono pseudo-stereo synthesis is applied only at the Opus encoder boundary when encoder input is mono-like. Algorithm 2 uses short all-pass sections and a transient guard that briefly centers sharp onsets.\",\"lastError\":\"{}\",\"wasapi\":{},\"phoenix\":{},\"opusCtl\":{}}}",
        env!("CARGO_PKG_VERSION"),
        cfg.enabled,
        CREATE_HOOKED.load(Ordering::Relaxed),
        ENCODE_HOOKED.load(Ordering::Relaxed),
        module,
        MONO_ENCODERS.load(Ordering::Relaxed),
        STEREO_ENCODERS.load(Ordering::Relaxed),
        PSEUDO_STEREO_LAYOUT_BYPASS_CALLS.load(Ordering::Relaxed),
        OPUS_DSP_STATE_CACHE_SLOTS,
        OPUS_DSP_STATE_CACHE_HITS.load(Ordering::Relaxed),
        OPUS_DSP_STATE_CACHE_MISSES.load(Ordering::Relaxed),
        OPUS_DSP_STATE_CACHE_EVICTIONS.load(Ordering::Relaxed),
        OPUS_DSP_ALGORITHM_RESETS.load(Ordering::Relaxed),
        OPUS_DSP_NONFINITE_RESETS.load(Ordering::Relaxed),
        TRANSIENT_GUARD_BLOCKS.load(Ordering::Relaxed),
        TRANSIENT_GUARD_DETECTIONS.load(Ordering::Relaxed),
        TRANSIENT_GUARD_MUTED_BLOCKS.load(Ordering::Relaxed),
        cfg.force_stereo,
        cfg.stereo_algorithm,
        DME_HOOKED.load(Ordering::Relaxed),
        dme_module,
        DME_CALLS.load(Ordering::Relaxed),
        DME_OBSERVATION_SLOTS,
        dme_observations,
        capture_device_hook,
        error,
        wasapi_status,
        phoenix_status,
        opus_ctl_status,
    );
    reply(reply_fn, slot, &status);
}

#[cfg(windows)]
fn hook_worker(api: SunbirdApi, generation: u64) {
    // Phoenix embeds Opus in discord_media_core.dll. The structural scanner
    // must resolve every required send-path function uniquely before hooks install.
    for _ in 0..600 {
        if STOP_WORKER.load(Ordering::Acquire) || WORKER_GENERATION.load(Ordering::Acquire) != generation { return; }
        wasapi::try_install(api);
        let _ = install_dme_interface_probe(api, generation);
        match phoenix::try_install(api) {
            Some(Ok(())) => return,
            Some(Err(error)) => {
                *HOOK_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = format!("Phoenix Opus structural hook scan failed closed: {error}. No internal function hooks were retained.");
                log(1, &format!("StereoStage: Phoenix Opus structural hook scan failed closed: {error}. No internal function hooks were retained."));
                return;
            }
            None => {}
        }
        thread::sleep(Duration::from_millis(100));
    }
    if DME_HOOKED.load(Ordering::Acquire) {
        *HOOK_ERROR.lock().unwrap_or_else(|e| e.into_inner()) =
            "Phoenix dme_get_interface observer installed, but the Phoenix .text signatures for the embedded Opus send path were not found before timeout. No internal Opus hooks were installed; outgoing Opus channel count is unverified.".to_owned();
        log(1, "StereoStage: DME observer is active; no verified embedded Opus hook set was found before timeout. No internal Opus hooks were installed and outgoing Opus is unverified.");
    } else {
        *HOOK_ERROR.lock().unwrap_or_else(|e| e.into_inner()) =
            "Phoenix dme_get_interface was not found in the active media module; no audio hooks were installed.".to_owned();
        log(1, "StereoStage: dme_get_interface was not found; no audio changes were made.");
    }
}

#[cfg(windows)]
fn install_dme_interface_probe(api: SunbirdApi, generation: u64) -> bool {
    if DME_HOOKED.load(Ordering::Acquire) { return true; }
    let _guard = DME_HOOK_GUARD.lock().unwrap_or_else(|e| e.into_inner());
    if STOP_WORKER.load(Ordering::Acquire)
        || WORKER_GENERATION.load(Ordering::Acquire) != generation
        || DME_HOOKED.load(Ordering::Acquire) {
        return DME_HOOKED.load(Ordering::Acquire);
    }
    for module_name in ["discord_media_core.dll", "discord_media.dll"] {
        let module = module_handle(module_name);
        if module.is_null() { continue; }
        let target = proc_address(module, b"dme_get_interface\0");
        if target.is_null() { continue; }
        let original_slot = &DME_GET_INTERFACE_ORIGINAL as *const AtomicPtr<c_void> as *mut *mut c_void;
        let result = unsafe {
            (api.hook)(api.context, target, dme_get_interface_detour as *const () as *mut c_void, original_slot)
        };
        if result == 0 && !DME_GET_INTERFACE_ORIGINAL.load(Ordering::Acquire).is_null() {
            DME_MODULE_BASE.store(module as usize, Ordering::Release);
            *DME_MODULE_NAME.lock().unwrap_or_else(|e| e.into_inner()) = module_name.to_owned();
            DME_HOOKED.store(true, Ordering::Release);
            *HOOK_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = String::new();
            log(2, &format!("StereoStage installed diagnostic observer on {module_name}!dme_get_interface. Audio is not modified."));
            return true;
        }
        *HOOK_ERROR.lock().unwrap_or_else(|e| e.into_inner()) =
            format!("Found {module_name}!dme_get_interface but Sunbird's hook API returned {result}; no audio changes were made.");
    }
    false
}

#[cfg(windows)]
type DmeGetInterface = unsafe extern "system" fn(interface_id: *const u8) -> *mut c_void;

#[cfg(windows)]
unsafe extern "system" fn dme_get_interface_detour(interface_id: *const u8) -> *mut c_void {
    let original_ptr = DME_GET_INTERFACE_ORIGINAL.load(Ordering::Acquire);
    if original_ptr.is_null() { return ptr::null_mut(); }
    let original: DmeGetInterface = unsafe { transmute(original_ptr) };
    if interface_id.is_null() {
        return unsafe { original(interface_id) };
    }
    // dme_get_interface itself reads exactly 16 bytes from this identifier.
    // Capture the same bytes before forwarding, then store only a bounded
    // sample and the returned address relative to the media module.
    let low = unsafe { ptr::read_unaligned(interface_id.cast::<u64>()) };
    let high = unsafe { ptr::read_unaligned(interface_id.add(8).cast::<u64>()) };
    let result = unsafe { original(interface_id) };
    let index = DME_CALLS.fetch_add(1, Ordering::Relaxed) as usize;
    if index < DME_OBSERVATION_SLOTS {
        let record = &DME_OBSERVATIONS[index];
        record.state.store(1, Ordering::Relaxed);
        record.id_low.store(low, Ordering::Relaxed);
        record.id_high.store(high, Ordering::Relaxed);
        let base = DME_MODULE_BASE.load(Ordering::Acquire);
        let result_rva = if !result.is_null() && (result as usize) >= base && base != 0 {
            (result as usize) - base
        } else {
            0
        };
        record.result_rva.store(result_rva, Ordering::Relaxed);
        record.result_is_null.store(result.is_null(), Ordering::Relaxed);
        record.state.store(2, Ordering::Release);
    }
    result
}

#[cfg(not(windows))]
fn hook_worker(_api: SunbirdApi, _generation: u64) {
    *HOOK_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = "This native component is built for Windows x64 only.".to_owned();
}

#[cfg(windows)]
type OpusEncoderCreate = unsafe extern "C" fn(fs: i32, channels: i32, application: i32, error: *mut i32) -> *mut c_void;
#[cfg(windows)]
type OpusEncodeFloat = unsafe extern "C" fn(encoder: *mut c_void, pcm: *const f32, frame_size: i32, data: *mut u8, max_data_bytes: i32) -> i32;

#[cfg(windows)]
unsafe extern "C" fn opus_encoder_create_detour(fs: i32, channels: i32, application: i32, error: *mut i32) -> *mut c_void {
    let original_ptr = CREATE_ORIGINAL.load(Ordering::Acquire);
    if original_ptr.is_null() { return ptr::null_mut(); }
    let original: OpusEncoderCreate = unsafe { transmute(original_ptr) };
    let cfg = config();
    let is_voice_encoder = fs == 48_000 && (application == OPUS_APPLICATION_VOIP || application == OPUS_APPLICATION_AUDIO);
    // Preserve the caller's channel count at the low-level Opus constructor.
    // Rewriting mono to stereo here can desynchronise an upstream wrapper that
    // still prepares mono PCM. The higher-level OpusEncoder::new hook requests
    // stereo before Phoenix chooses/allocates its PCM layout; this detour only
    // observes the channel layout Opus actually receives.
    let encoded_channels = channels;
    let encoder = unsafe { original(fs, channels, application, error) };
    if !encoder.is_null() {
        phoenix::record_encoder_create(fs, channels, encoded_channels, application);
    }
    if !encoder.is_null() && is_voice_encoder && is_supported_opus_channel_count(channels) {
        register_encoder(encoder, channels, encoded_channels);
        if channels == 1 { MONO_ENCODERS.fetch_add(1, Ordering::Relaxed); }
        if channels == 2 { STEREO_ENCODERS.fetch_add(1, Ordering::Relaxed); }
        if cfg.enabled { apply_opus_settings(encoder, encoded_channels, cfg); }
    }
    encoder
}

#[cfg(windows)]
unsafe extern "C" fn opus_encode_float_detour(encoder: *mut c_void, pcm: *const f32, frame_size: i32, data: *mut u8, max_data_bytes: i32) -> i32 {
    let original_ptr = ENCODE_ORIGINAL.load(Ordering::Acquire);
    if original_ptr.is_null() { return -1; }
    let original: OpusEncodeFloat = unsafe { transmute(original_ptr) };
    let cfg = config();
    let mut encoder_pcm = pcm;
    let mut used_pseudo_stereo = false;
    let encoder_identity = encoder_metadata(encoder);
    let encoder_layout = encoder_identity.map(|(source, encoded, _)| (source, encoded));
    let stereo_layout_safe = encoder_layout
        .map(|(source, encoded)| stereo_pcm_layout_is_safe(source, encoded))
        .unwrap_or(false);

    if cfg.enabled && cfg.force_stereo && cfg.width > 0.0
        && encoder_layout == Some((1, 1))
    {
        PSEUDO_STEREO_LAYOUT_BYPASS_CALLS.fetch_add(1, Ordering::Relaxed);
    }

    // Phoenix may create a true two-channel Opus encoder while its voice
    // processing stage still delivers dual-mono samples. Only in that case,
    // synthesize a restrained delayed/high-passed side at the final encoder
    // boundary. This does not recover independent microphone channels.
    let result = if cfg.enabled && cfg.force_stereo && !pcm.is_null()
        && frame_size > 0 && (frame_size as usize) <= MAX_FRAME_SAMPLES
        && stereo_layout_safe
        && ENABLE_OPUS_BOUNDARY_PSEUDO_STEREO
    {
        OPUS_FLOAT_DSP_STATES.with(|cell| {
            let Ok(mut cache) = cell.try_borrow_mut() else {
                return unsafe { original(encoder, pcm, frame_size, data, max_data_bytes) };
            };
            let generation = encoder_identity.map(|(_, _, generation)| generation).unwrap_or(0);
            let (state_index, evicted, hit) = cache.acquire(encoder as usize, generation, cfg.stereo_algorithm);
            if hit {
                OPUS_DSP_STATE_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
            } else {
                OPUS_DSP_STATE_CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
            }
            if evicted {
                OPUS_DSP_STATE_CACHE_EVICTIONS.fetch_add(1, Ordering::Relaxed);
            }
            let state = &mut cache.states[state_index];
            if state.algorithm != cfg.stereo_algorithm {
                // Switching synthesis modes clears only this encoder's filter
                // history and fades Diffuse back in to avoid a stale transient.
                state.reset_filter_state(cfg.stereo_algorithm);
                OPUS_DSP_ALGORITHM_RESETS.fetch_add(1, Ordering::Relaxed);
            }
            let frames = frame_size as usize;
            let mut difference_energy = 0.0f64;
            let mut signal_energy = 0.0f64;
            let mut all_samples_finite = true;
            for frame in 0..frames {
                let left = unsafe { *pcm.add(frame * 2) } as f64;
                let right = unsafe { *pcm.add(frame * 2 + 1) } as f64;
                if left.is_finite() && right.is_finite() {
                    let difference = left - right;
                    difference_energy += difference * difference;
                    signal_energy += (left * left + right * right) * 0.5;
                } else {
                    all_samples_finite = false;
                    break;
                }
            }
            let difference_rms = (difference_energy / frames.max(1) as f64).sqrt();
            let signal_rms = (signal_energy / frames.max(1) as f64).sqrt();
            let difference_ratio = if signal_rms > 1.0e-12 {
                difference_rms / signal_rms
            } else { 0.0 };

            // A low threshold avoids touching real stereo while also catching
            // exactly duplicated channels and tiny numerical differences.
            let mono_like = all_samples_finite && difference_ratio < 0.002;
            if mono_like && signal_rms > 1.0e-4 && cfg.width > 0.0 {
                let sample_count = frames * 2;
                if state.scratch.len() < sample_count { state.scratch.resize(sample_count, 0.0); }
                let alpha = (-2.0 * std::f32::consts::PI * 300.0 / 48_000.0).exp();
                let width = cfg.width.clamp(0.0, 2.0);
                let transient_muted_blocks = if cfg.stereo_algorithm == 2 {
                    Some(unsafe { state.prepare_transient_blocks(pcm, frames, alpha, true) })
                } else { None };
                for frame in 0..frames {
                    let left = unsafe { *pcm.add(frame * 2) };
                    let right = unsafe { *pcm.add(frame * 2 + 1) };
                    let mid = (left + right) * 0.5;

                    let side_source = if cfg.stereo_algorithm == 1 {
                        // Original Diffuse mode: 300 Hz high-pass plus the
                        // longer four-stage all-pass chain.
                        let diffuse = state.diffuse_side_sample(mid, alpha);
                        let fade = if state.diffuse_fade_remaining > 0 {
                            let remaining = state.diffuse_fade_remaining;
                            state.diffuse_fade_remaining -= 1;
                            1.0 - remaining as f32 / DIFFUSE_MODE_FADE_SAMPLES as f32
                        } else { 1.0 };
                        diffuse * fade
                    } else if cfg.stereo_algorithm == 2 {
                        // Transient-guarded Diffuse uses a shorter all-pass
                        // cascade. Sharp energy rises temporarily center the
                        // side channel; the all-pass state continues running.
                        let highpass = state.transient_side_input[frame];
                        let diffuse = state.diffuser.process_with_lengths(
                            highpass,
                            &TRANSIENT_DIFFUSER_STAGE_LENGTHS,
                        );
                        let block = (frame / TRANSIENT_BLOCK_SAMPLES)
                            .min(TRANSIENT_FRAME_BLOCKS - 1);
                        let muted = transient_muted_blocks
                            .as_ref()
                            .map(|blocks| blocks[block])
                            .unwrap_or(false);
                        let gate_gain = state.transient_gate.next_side_gain(muted);
                        let fade = if state.diffuse_fade_remaining > 0 {
                            let remaining = state.diffuse_fade_remaining;
                            state.diffuse_fade_remaining -= 1;
                            1.0 - remaining as f32 / DIFFUSE_MODE_FADE_SAMPLES as f32
                        } else { 1.0 };
                        diffuse * gate_gain * fade
                    } else {
                        // Compatibility mode: existing 7 ms delayed/high-passed side.
                        let cursor = state.cursor;
                        let delayed = state.delay[cursor];
                        state.delay[cursor] = mid;
                        state.cursor += 1;
                        if state.cursor >= OPUS_PSEUDO_DELAY_FRAMES { state.cursor = 0; }
                        let highpass = delayed - state.previous_delayed + alpha * state.highpass_state;
                        state.previous_delayed = delayed;
                        state.highpass_state = highpass;
                        highpass
                    };

                    let (mut out_left, mut out_right) = pseudo_stereo_pair(mid, side_source, width);
                    if cfg.limiter {
                        let peak = out_left.abs().max(out_right.abs());
                        if peak > 0.98 {
                            let linked_gain = 0.98 / peak;
                            out_left *= linked_gain;
                            out_right *= linked_gain;
                        }
                    }
                    let index = frame * 2;
                    // Do not silently hard-clip when the user's limiter is off.
                    state.scratch[index] = out_left;
                    state.scratch[index + 1] = out_right;
                }
                encoder_pcm = state.scratch.as_ptr();
                used_pseudo_stereo = true;
                unsafe { original(encoder, encoder_pcm, frame_size, data, max_data_bytes) }
            } else {
                // Keep diffuse filter history synchronized during quiet or
                // already-stereo frames, but always pass those PCM frames to
                // Opus byte-for-byte unchanged. Reset after non-finite input
                // so bad samples cannot poison recursive all-pass state.
                if all_samples_finite {
                    let alpha = (-2.0 * std::f32::consts::PI * 300.0 / 48_000.0).exp();
                    if cfg.stereo_algorithm == 1 {
                        for frame in 0..frames {
                            let left = unsafe { *pcm.add(frame * 2) };
                            let right = unsafe { *pcm.add(frame * 2 + 1) };
                            let mid = (left + right) * 0.5;
                            let _ = state.diffuse_side_sample(mid, alpha);
                        }
                    } else if cfg.stereo_algorithm == 2 {
                        let muted_blocks = unsafe { state.prepare_transient_blocks(pcm, frames, alpha, false) };
                        for frame in 0..frames {
                            let _ = state.diffuser.process_with_lengths(
                                state.transient_side_input[frame],
                                &TRANSIENT_DIFFUSER_STAGE_LENGTHS,
                            );
                            let block = (frame / TRANSIENT_BLOCK_SAMPLES)
                                .min(TRANSIENT_FRAME_BLOCKS - 1);
                            let _ = state.transient_gate.next_side_gain(muted_blocks[block]);
                        }
                    } else {
                        // Keep the Classic delay/high-pass history aligned too.
                        for frame in 0..frames {
                            let left = unsafe { *pcm.add(frame * 2) };
                            let right = unsafe { *pcm.add(frame * 2 + 1) };
                            let mid = (left + right) * 0.5;
                            let cursor = state.cursor;
                            let delayed = state.delay[cursor];
                            state.delay[cursor] = mid;
                            state.cursor += 1;
                            if state.cursor >= OPUS_PSEUDO_DELAY_FRAMES { state.cursor = 0; }
                            let highpass = delayed - state.previous_delayed + alpha * state.highpass_state;
                            state.previous_delayed = delayed;
                            state.highpass_state = highpass;
                        }
                    }
                } else {
                    state.reset_filter_state(cfg.stereo_algorithm);
                    OPUS_DSP_NONFINITE_RESETS.fetch_add(1, Ordering::Relaxed);
                }
                unsafe { original(encoder, pcm, frame_size, data, max_data_bytes) }
            }
        })
    } else {
        unsafe { original(encoder, pcm, frame_size, data, max_data_bytes) }
    };

    phoenix::record_encode(encoder, encoder_pcm, frame_size, result, data as *const u8, used_pseudo_stereo);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_native_stereo_pcm_layout_is_eligible_for_pseudo_stereo() {
        assert!(stereo_pcm_layout_is_safe(2, 2));
        assert!(!stereo_pcm_layout_is_safe(1, 1));
        assert!(!stereo_pcm_layout_is_safe(1, 2));
        assert!(!stereo_pcm_layout_is_safe(2, 1));
    }

    #[test]
    fn only_mono_and_stereo_encoders_are_registered() {
        assert!(is_supported_opus_channel_count(1));
        assert!(is_supported_opus_channel_count(2));
        assert!(!is_supported_opus_channel_count(0));
        assert!(!is_supported_opus_channel_count(3));
    }

    #[test]
    fn width_percent_defaults_to_100_and_normalizes() {
        assert!((parse_width_percent(None) - 1.0).abs() < 1e-6);
        let width_25 = "25";
        let width_100 = "100";
        let width_200 = "200";
        let width_over = "250";
        let width_under = "-10";
        let invalid = "not-a-number";
        assert!((parse_width_percent(Some(&width_25)) - 0.25).abs() < 1e-6);
        assert!((parse_width_percent(Some(&width_100)) - 1.0).abs() < 1e-6);
        assert!((parse_width_percent(Some(&width_200)) - 2.0).abs() < 1e-6);
        assert!((parse_width_percent(Some(&width_over)) - 2.0).abs() < 1e-6);
        assert!((parse_width_percent(Some(&width_under)) - 0.0).abs() < 1e-6);
        assert!((parse_width_percent(Some(&invalid)) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn center_balance_is_unchanged_at_unity() {
        let mut pcm = [0.25, -0.25, 0.5, -0.5];
        let cfg = Config { enabled: true, force_stereo: false, gain_db: 0.0, width: 1.0, balance: 0.0, limiter: false, bitrate: 256000, complexity: 10, music: true, stereo_algorithm: 0 };
        process_stereo(&mut pcm, cfg);
        assert!((pcm[0] - 0.25).abs() < 1e-6);
        assert!((pcm[1] + 0.25).abs() < 1e-6);
        assert!((pcm[2] - 0.5).abs() < 1e-6);
        assert!((pcm[3] + 0.5).abs() < 1e-6);
    }

    #[test]
    fn width_zero_collapses_side_to_mono() {
        let mut pcm = [1.0, -1.0];
        let cfg = Config { enabled: true, force_stereo: false, gain_db: 0.0, width: 0.0, balance: 0.0, limiter: false, bitrate: 256000, complexity: 10, music: true, stereo_algorithm: 0 };
        process_stereo(&mut pcm, cfg);
        assert!((pcm[0] - 0.0).abs() < 1e-6);
        assert!((pcm[1] - 0.0).abs() < 1e-6);
    }

    #[test]
    fn limiter_bounds_hot_samples() {
        let mut pcm = [5.0, -5.0];
        let cfg = Config { enabled: true, force_stereo: false, gain_db: 0.0, width: 1.0, balance: 0.0, limiter: true, bitrate: 256000, complexity: 10, music: true, stereo_algorithm: 0 };
        process_stereo(&mut pcm, cfg);
        assert!(pcm[0].abs() < 1.0);
        assert!(pcm[1].abs() < 1.0);
    }

    #[test]
    fn opus_get_request_ids_match_libopus_encoder_ctls() {
        assert_eq!(
            [
                OPUS_GET_APPLICATION_REQUEST,
                OPUS_GET_BITRATE_REQUEST,
                OPUS_GET_VBR_REQUEST,
                OPUS_GET_BANDWIDTH_REQUEST,
                OPUS_GET_COMPLEXITY_REQUEST,
                OPUS_GET_DTX_REQUEST,
                OPUS_GET_FORCE_CHANNELS_REQUEST,
                OPUS_GET_SIGNAL_REQUEST,
            ],
            [4001, 4003, 4007, 4009, 4011, 4017, 4023, 4025]
        );
    }

    #[test]
    fn opus_ctl_match_mask_requires_successful_matching_readbacks() {
        let requested = [256_000, 10, 1, 0, 1105, 3002, 2];
        let readback = [2049, 256_000, 10, 1, 0, 1105, 3002, 2];
        assert_eq!(opus_ctl_readback_match_mask(&requested, &readback, 0xff), 0x7f);

        let mut mismatch = readback;
        mismatch[3] = 0;
        assert_eq!(opus_ctl_readback_match_mask(&requested, &mismatch, 0xff), 0x7b);

        // If the bandwidth GET (bit 5) failed, its matching SET value is not
        // credited in the SET/GET match mask (bandwidth is match bit 4).
        assert_eq!(opus_ctl_readback_match_mask(&requested, &readback, 0xff & !(1 << 5)), 0x6f);
    }

    #[test]
    fn payload_bitrate_uses_48khz_per_channel_sample_duration() {
        // 1,280 bytes over a 20 ms frame at 48 kHz (960 samples/channel).
        assert_eq!(phoenix::payload_bitrate_bps(1_280, 960), 512_000);
        // 960 bytes over 40 ms (1,920 samples/channel).
        assert_eq!(phoenix::payload_bitrate_bps(960, 1_920), 192_000);
    }

    #[test]
    fn payload_bitrate_handles_empty_or_uninitialized_windows() {
        assert_eq!(phoenix::payload_bitrate_bps(0, 960), 0);
        assert_eq!(phoenix::payload_bitrate_bps(1_280, 0), 0);
    }

    #[test]
    fn opus_input_level_buckets_use_documented_dbfs_thresholds() {
        assert_eq!(phoenix::input_level_bucket(0.000099), 0); // below -80 dBFS
        assert_eq!(phoenix::input_level_bucket(0.0001), 1);   // -80 to -60 dBFS
        assert_eq!(phoenix::input_level_bucket(0.001), 2);    // -60 to -40 dBFS
        assert_eq!(phoenix::input_level_bucket(0.01), 3);     // -40 to -20 dBFS
        assert_eq!(phoenix::input_level_bucket(0.1), 4);      // at/above -20 dBFS
        assert_eq!(phoenix::input_level_bucket(f64::NAN), 0);
    }

    #[test]
    fn opus_payload_size_buckets_cover_packet_boundaries() {
        assert_eq!(phoenix::payload_size_bucket(3), 0);
        assert_eq!(phoenix::payload_size_bucket(31), 0);
        assert_eq!(phoenix::payload_size_bucket(32), 1);
        assert_eq!(phoenix::payload_size_bucket(63), 1);
        assert_eq!(phoenix::payload_size_bucket(64), 2);
        assert_eq!(phoenix::payload_size_bucket(127), 2);
        assert_eq!(phoenix::payload_size_bucket(128), 3);
        assert_eq!(phoenix::payload_size_bucket(255), 3);
        assert_eq!(phoenix::payload_size_bucket(256), 4);
    }

    #[cfg(windows)]
    #[test]
    fn opus_dsp_state_cache_preserves_interleaved_histories_and_handles_pointer_reuse() {
        let mut cache = OpusFloatDspStateCache::new();

        let (first, first_evicted, first_hit) = cache.acquire(0x1000, 1, 0);
        assert!(!first_evicted && !first_hit);
        cache.states[first].cursor = 17;

        let (second, second_evicted, second_hit) = cache.acquire(0x2000, 2, 0);
        assert!(!second_evicted && !second_hit);
        assert_ne!(first, second);
        cache.states[second].cursor = 29;

        let (first_again, evicted, hit) = cache.acquire(0x1000, 1, 0);
        assert_eq!(first_again, first);
        assert!(!evicted && hit);
        assert_eq!(cache.states[first_again].cursor, 17);

        // A newly-created Opus encoder may reuse an address after its old
        // encoder is destroyed; its new generation must start with clean DSP.
        let (recycled, evicted, hit) = cache.acquire(0x1000, 99, 0);
        assert_eq!(recycled, first);
        assert!(!evicted && !hit);
        assert_eq!(cache.states[recycled].generation, 99);
        assert_eq!(cache.states[recycled].cursor, 0);

        let _ = cache.acquire(0x3000, 3, 0);
        let _ = cache.acquire(0x4000, 4, 0);
        let (fifth, evicted, hit) = cache.acquire(0x5000, 5, 0);
        assert!(evicted && !hit);
        assert_eq!(fifth, second);
        assert_eq!(cache.states[fifth].encoder, 0x5000);

        let (first_after_eviction, evicted, hit) = cache.acquire(0x1000, 99, 0);
        assert_eq!(first_after_eviction, first);
        assert!(!evicted && hit);
        assert_eq!(cache.states[first_after_eviction].cursor, 0);
    }

    #[test]
    fn allpass_diffuser_preserves_impulse_energy() {
        let mut diffuser = AllpassDiffuser::new();
        let mut energy = 0.0f64;
        for index in 0..20_000 {
            let input = if index == 0 { 1.0 } else { 0.0 };
            let output = diffuser.process(input);
            energy += (output as f64) * (output as f64);
            assert!(output.is_finite());
        }
        assert!((energy - 1.0).abs() < 1.0e-4, "all-pass cascade energy = {energy}");
    }

    #[test]
    fn pseudo_stereo_pair_is_exactly_mono_compatible_before_limiting() {
        for (mid, side, width) in [(0.0, 0.5, 1.0), (0.37, -0.21, 1.0), (-0.8, 0.4, 2.0)] {
            let (left, right) = pseudo_stereo_pair(mid, side, width);
            let downmix = (left + right) * 0.5;
            assert!((downmix - mid).abs() < 1.0e-6);
        }
    }

    #[test]
    fn stereo_algorithm_parser_defaults_to_classic_and_clamps() {
        assert_eq!(parse_i32(None, 0).clamp(0, 2), 0);
        let classic = "0";
        let diffuse = "1";
        let transient_diffuse = "2";
        let invalid = "not-an-algorithm";
        let too_high = "3";
        assert_eq!(parse_i32(Some(&classic), 0).clamp(0, 2), 0);
        assert_eq!(parse_i32(Some(&diffuse), 0).clamp(0, 2), 1);
        assert_eq!(parse_i32(Some(&transient_diffuse), 0).clamp(0, 2), 2);
        assert_eq!(parse_i32(Some(&invalid), 0).clamp(0, 2), 0);
        assert_eq!(parse_i32(Some(&too_high), 0).clamp(0, 2), 2);
    }

    #[test]
    fn transient_gate_centers_rising_energy_and_recovers_smoothly() {
        let mut gate = TransientGate::new();
        assert_eq!(gate.process_block_energy(0.0), (false, false));
        assert_eq!(gate.process_block_energy(0.001), (true, true));

        for _ in 0..(TRANSIENT_HOLD_BLOCKS - 1) {
            assert_eq!(gate.process_block_energy(0.001), (true, false));
        }
        assert_eq!(gate.process_block_energy(0.2), (false, false));

        for _ in 0..TRANSIENT_BLOCK_SAMPLES { let _ = gate.next_side_gain(true); }
        assert!(gate.side_gain <= 1.0e-6);
        for _ in 0..(TRANSIENT_BLOCK_SAMPLES * 2) { let _ = gate.next_side_gain(false); }
        assert!((gate.side_gain - 1.0).abs() <= 1.0e-6);
    }

    #[test]
    fn transient_diffuser_spreads_impulse_energy_over_a_short_window() {
        let mut diffuser = AllpassDiffuser::new();
        let mut total_energy = 0.0f64;
        let mut early_energy = 0.0f64;
        for index in 0..5_000 {
            let input = if index == 0 { 1.0 } else { 0.0 };
            let output = diffuser.process_with_lengths(input, &TRANSIENT_DIFFUSER_STAGE_LENGTHS);
            let energy = (output as f64) * (output as f64);
            total_energy += energy;
            if index < 500 { early_energy += energy; }
            assert!(output.is_finite());
        }
        assert!((total_energy - 1.0).abs() < 1.0e-4);
        assert!(early_energy > 0.999, "energy in first 10.4 ms = {early_energy}");
    }

}
