//! WASAPI observer and opt-in Initialize-format adapter for StereoStage.
//!
//! Preserve mode is read-only. Force-stereo mode targets only the user's
//! configured capture endpoint, only for shared/non-RAW/AutoConvertPCM streams,
//! and only when the same IAudioClient reports S_OK for a guarded 48 kHz
//! WAVEFORMATEXTENSIBLE stereo PCM16 candidate. The actual GetMixFormat result,
//! stream flags, endpoint configuration, and Windows APO registrations remain
//! unchanged. Windows performs the channel matrixing between the two-channel
//! client stream and the mono endpoint mix format. The optional PCM processor
//! gives Phoenix a thread-local owned copy of validated capture packets; it
//! never writes into the borrowed endpoint buffer.

#![cfg(windows)]

use super::SunbirdApi;
use core::ffi::c_void;
use std::collections::HashMap;
use std::mem::transmute;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

const IID_IMM_DEVICE_ENUMERATOR: [u8; 16] = [
    0xD2, 0x64, 0x56, 0xA9, 0x14, 0x96, 0x35, 0x4F, 0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6,
];
const IID_IMM_ENDPOINT: [u8; 16] = [
    0x88, 0x97, 0xE0, 0x1B, 0x94, 0x68, 0x89, 0x40, 0x85, 0x86, 0x9A, 0x2A, 0x6C, 0x26, 0x5A, 0xC5,
];
const IID_IAUDIO_CLIENT: [u8; 16] = [
    0x4C, 0xAD, 0xB9, 0x1C, 0xFA, 0xDB, 0x32, 0x4C, 0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2,
];
const IID_IAUDIO_CLIENT2: [u8; 16] = [
    0xCD, 0x78, 0x67, 0x72, 0x0A, 0xF6, 0xDA, 0x4E, 0x82, 0xDE, 0xE4, 0x76, 0x10, 0xCD, 0x78, 0xAA,
];
const IID_IAUDIO_CLIENT3: [u8; 16] = [
    0x07, 0xEE, 0xD4, 0x7E, 0x67, 0x8E, 0xD4, 0x4C, 0x8C, 0x1A, 0x2B, 0x7A, 0x59, 0x87, 0xAD, 0x42,
];
const IID_IAUDIO_CAPTURE_CLIENT: [u8; 16] = [
    0x64, 0xBD, 0xAD, 0xC8, 0x1E, 0xE7, 0xA0, 0x48, 0xA4, 0xDE, 0x18, 0x5C, 0x39, 0x5C, 0xD3, 0x17,
];
const AUDCLNT_STREAMOPTIONS_RAW: u32 = 0x0000_0001;
const AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM: u32 = 0x8000_0000;
const AUDCLNT_SHAREMODE_SHARED: u32 = 0;
const AUDCLNT_SHAREMODE_EXCLUSIVE: u32 = 1;
const AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY: u32 = 0x0000_0001;
const AUDCLNT_BUFFERFLAGS_SILENT: u32 = 0x0000_0002;
const AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR: u32 = 0x0000_0004;
const TARGET_CAPTURE_ENDPOINT: &str = "{91c8cf5c-0c32-4bed-9ffc-10c595e09d01}";
const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00,
    0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

static API: Mutex<Option<SunbirdApi>> = Mutex::new(None);
// Diagnostic isolation build: do not alter Phoenix's mono WASAPI capture format.
const ENABLE_FORCE_STEREO_WASAPI_FORMAT_REWRITE: bool = false;
static HOOK_LOCK: Mutex<()> = Mutex::new(());
static CO_CREATE_HOOKED: AtomicBool = AtomicBool::new(false);
static ACTIVATE_ASYNC_HOOKED: AtomicBool = AtomicBool::new(false);
static ENUM_HOOKED: AtomicBool = AtomicBool::new(false);
static ENUM_AUDIO_HOOKED: AtomicBool = AtomicBool::new(false);
static ENUM_DEFAULT_HOOKED: AtomicBool = AtomicBool::new(false);
static ENUM_GET_DEVICE_HOOKED: AtomicBool = AtomicBool::new(false);
static COLLECTION_ITEM_HOOKED: AtomicBool = AtomicBool::new(false);
static DEVICE_ACTIVATE_HOOKED: AtomicBool = AtomicBool::new(false);
static CLIENT_INITIALIZE_HOOKED: AtomicBool = AtomicBool::new(false);
static CLIENT_MIX_FORMAT_HOOKED: AtomicBool = AtomicBool::new(false);
static CLIENT_FORMAT_SUPPORTED_HOOKED: AtomicBool = AtomicBool::new(false);
static CLIENT_GET_SERVICE_HOOKED: AtomicBool = AtomicBool::new(false);
static CLIENT2_PROPERTIES_HOOKED: AtomicBool = AtomicBool::new(false);
static CLIENT3_SHARED_INIT_HOOKED: AtomicBool = AtomicBool::new(false);
static CAPTURE_GET_BUFFER_HOOKED: AtomicBool = AtomicBool::new(false);
static FORCE_STEREO_MODE: AtomicBool = AtomicBool::new(false);
static INIT_STEREO_REWRITE_ATTEMPTS: AtomicU64 = AtomicU64::new(0);
static INIT_STEREO_REWRITE_APPLIED: AtomicU64 = AtomicU64::new(0);
static INIT_STEREO_SUPPORT_HR: AtomicU32 = AtomicU32::new(u32::MAX);
static INIT_STEREO_ORIGINAL_CHANNELS: AtomicU32 = AtomicU32::new(0);
static INIT_STEREO_SUBMITTED_CHANNELS: AtomicU32 = AtomicU32::new(0);
static CAPTURE_PACKET_CHANNELS: AtomicU32 = AtomicU32::new(0);
static STEREO_CAPTURE_PACKETS: AtomicU64 = AtomicU64::new(0);
static CAPTURE_DSP_ACTIVE: AtomicBool = AtomicBool::new(false);
static CAPTURE_DSP_PACKETS: AtomicU64 = AtomicU64::new(0);
static CAPTURE_DSP_FRAMES: AtomicU64 = AtomicU64::new(0);
static CAPTURE_DSP_MONO_PACKETS: AtomicU64 = AtomicU64::new(0);
static CAPTURE_DSP_STEREO_PACKETS: AtomicU64 = AtomicU64::new(0);
static CAPTURE_MONO_PASSTHROUGH_PACKETS: AtomicU64 = AtomicU64::new(0);

static CO_CREATE_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static ACTIVATE_ASYNC_ORIGINAL: AtomicUsize = AtomicUsize::new(0);

// COM implementations may expose different vtable method addresses for
// render and capture clients. Keep one trampoline per unique target instead
// of treating the first observed implementation as process-wide.
const VTABLE_HOOK_CAPACITY: usize = 256;
struct VTableHookRecord {
    target: AtomicUsize,
    detour: AtomicUsize,
    original: AtomicUsize,
}
impl VTableHookRecord {
    const fn new() -> Self {
        Self {
            target: AtomicUsize::new(0),
            detour: AtomicUsize::new(0),
            original: AtomicUsize::new(0),
        }
    }
}
static VTABLE_HOOKS: [VTableHookRecord; VTABLE_HOOK_CAPACITY] =
    [const { VTableHookRecord::new() }; VTABLE_HOOK_CAPACITY];
static VTABLE_HOOKS_LOCK: Mutex<()> = Mutex::new(());

static CLIENT_INITIALIZE_DETOUR_CALLS: AtomicU64 = AtomicU64::new(0);
static CLIENT3_SHARED_INIT_DETOUR_CALLS: AtomicU64 = AtomicU64::new(0);
static CAPTURE_GET_BUFFER_DETOUR_CALLS: AtomicU64 = AtomicU64::new(0);

static CO_CREATE_CALLS: AtomicU64 = AtomicU64::new(0);
static ASYNC_ACTIVATE_CALLS: AtomicU64 = AtomicU64::new(0);
static ENUMERATOR_CALLS: AtomicU64 = AtomicU64::new(0);
static DEVICE_ACTIVATIONS: AtomicU64 = AtomicU64::new(0);
static CAPTURE_DEVICE_ACTIVATIONS: AtomicU64 = AtomicU64::new(0);
static RENDER_DEVICE_ACTIVATIONS: AtomicU64 = AtomicU64::new(0);
static CLIENT_INIT_CALLS: AtomicU64 = AtomicU64::new(0);
static CAPTURE_PACKETS: AtomicU64 = AtomicU64::new(0);
static CAPTURE_SILENT_PACKETS: AtomicU64 = AtomicU64::new(0);
static CAPTURE_DISCONTINUITY_PACKETS: AtomicU64 = AtomicU64::new(0);
static CAPTURE_TIMESTAMP_ERROR_PACKETS: AtomicU64 = AtomicU64::new(0);
static LAST_CAPTURE_FRAMES: AtomicU32 = AtomicU32::new(0);
static LAST_CAPTURE_FLAGS: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Default)]
struct DeviceContext {
    id: String,
    flow: i32, // 0 render, 1 capture, -1 unknown
    client_options: Option<u32>,
    channels: u32,
    source_channels: u32,
    sample_rate: u32,
    bits_per_sample: u32,
    block_align: u32,
    is_pcm: bool,
}

#[derive(Default)]
struct WasapiSnapshot {
    last_endpoint_id: String,
    last_data_flow: String,
    last_share_mode: String,
    last_stream_flags: u32,
    last_auto_convert_pcm: bool,
    last_format_tag: u32,
    last_channels: u32,
    last_sample_rate: u32,
    last_bits_per_sample: u32,
    last_block_align: u32,
    last_avg_bytes_per_sec: u32,
    last_channel_mask: u32,
    last_client_options: i32,
    last_audio_category: i32,
    last_raw_processing: String,
    last_initialize_hr: i32,
    last_mix_channels: u32,
    last_mix_sample_rate: u32,
    last_format_query_channels: u32,
    last_format_query_share_mode: String,
    last_format_query_hr: i32,
    last_activation_path: String,
    last_activation_iid: String,
    stereo_rewrite_reason: String,
}

static SNAPSHOT: Mutex<WasapiSnapshot> = Mutex::new(WasapiSnapshot {
    last_endpoint_id: String::new(),
    last_data_flow: String::new(),
    last_share_mode: String::new(),
    last_stream_flags: 0,
    last_auto_convert_pcm: false,
    last_format_tag: 0,
    last_channels: 0,
    last_sample_rate: 0,
    last_bits_per_sample: 0,
    last_block_align: 0,
    last_avg_bytes_per_sec: 0,
    last_channel_mask: 0,
    last_client_options: -1,
    last_audio_category: -1,
    last_raw_processing: String::new(),
    last_initialize_hr: i32::MIN,
    last_mix_channels: 0,
    last_mix_sample_rate: 0,
    last_format_query_channels: 0,
    last_format_query_share_mode: String::new(),
    last_format_query_hr: i32::MIN,
    last_activation_path: String::new(),
    last_activation_iid: String::new(),
    stereo_rewrite_reason: String::new(),
});

static CLIENT_DEVICES: OnceLock<Mutex<HashMap<usize, DeviceContext>>> = OnceLock::new();

fn client_devices() -> &'static Mutex<HashMap<usize, DeviceContext>> {
    CLIENT_DEVICES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn api_copy() -> Option<SunbirdApi> {
    *API.lock().unwrap_or_else(|e| e.into_inner())
}

fn guid_matches(guid: *const c_void, expected: &[u8; 16]) -> bool {
    if guid.is_null() { return false; }
    unsafe { ptr::read_unaligned(guid.cast::<[u8; 16]>()) == *expected }
}

unsafe fn vtable_method(object: *mut c_void, slot: usize) -> *mut c_void {
    if object.is_null() { return ptr::null_mut(); }
    let table = unsafe { *(object as *const *const *mut c_void) };
    if table.is_null() { return ptr::null_mut(); }
    unsafe { *table.add(slot) }
}

fn install_target(
    api: SunbirdApi,
    target: *mut c_void,
    detour: *mut c_void,
    original: &AtomicUsize,
    installed: &AtomicBool,
    name: &str,
) -> bool {
    if target.is_null() || installed.load(Ordering::Acquire) { return installed.load(Ordering::Acquire); }
    let _guard = HOOK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if installed.load(Ordering::Acquire) { return true; }
    let original_slot = original as *const AtomicUsize as *mut *mut c_void;
    let status = unsafe { (api.hook)(api.context, target, detour, original_slot) };
    let original_value = original.load(Ordering::Acquire);
    if status == 0 && original_value != 0 {
        installed.store(true, Ordering::Release);
        super::log(2, &format!("StereoStage WASAPI observer installed: {name}."));
        true
    } else {
        super::log(1, &format!("StereoStage WASAPI observer could not hook {name} (status {status})."));
        false
    }
}

fn install_vtable_target(api: SunbirdApi, target: *mut c_void, detour: *mut c_void, name: &str) -> bool {
    if target.is_null() || detour.is_null() { return false; }
    let target_key = target as usize;
    let detour_key = detour as usize;
    let _guard = VTABLE_HOOKS_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    for record in &VTABLE_HOOKS {
        let existing_target = record.target.load(Ordering::Acquire);
        if existing_target == target_key {
            let existing_detour = record.detour.load(Ordering::Relaxed);
            if existing_detour == detour_key {
                return record.original.load(Ordering::Acquire) != 0;
            }
            super::log(1, &format!(
                "StereoStage refused conflicting COM vtable hook for {name}: target 0x{target_key:x} is already assigned to detour 0x{existing_detour:x}."
            ));
            return false;
        }
    }

    let Some(record) = VTABLE_HOOKS.iter().find(|entry| entry.target.load(Ordering::Acquire) == 0) else {
        super::log(1, &format!("StereoStage COM vtable hook registry is full; could not install {name}."));
        return false;
    };

    // Publish the trampoline slot before patching. Sunbird writes the original
    // function pointer through this slot as part of installing the detour.
    record.original.store(0, Ordering::Relaxed);
    record.detour.store(detour_key, Ordering::Relaxed);
    record.target.store(target_key, Ordering::Release);
    let original_slot = &record.original as *const AtomicUsize as *mut *mut c_void;
    let status = unsafe { (api.hook)(api.context, target, detour, original_slot) };
    let original_value = record.original.load(Ordering::Acquire);
    if status == 0 && original_value != 0 {
        super::log(2, &format!("StereoStage COM vtable hook installed: {name} at 0x{target_key:x}."));
        true
    } else {
        if status == 0 {
            let rollback = unsafe { (api.unhook)(api.context, target) };
            super::log(1, &format!("StereoStage hook API supplied no trampoline for {name}; detach status {rollback}."));
        } else {
            super::log(1, &format!("StereoStage COM vtable hook failed for {name} (status {status})."));
        }
        record.target.store(0, Ordering::Release);
        record.detour.store(0, Ordering::Relaxed);
        record.original.store(0, Ordering::Relaxed);
        false
    }
}

fn install_vtable_method(api: SunbirdApi, object: *mut c_void, slot: usize, detour: *mut c_void, installed: &AtomicBool, name: &str) -> bool {
    let target = unsafe { vtable_method(object, slot) };
    let success = install_vtable_target(api, target, detour, name);
    if success { installed.store(true, Ordering::Release); }
    success
}

fn resolve_vtable_original(this: *mut c_void, slot: usize, detour: *const ()) -> usize {
    let target = unsafe { vtable_method(this, slot) } as usize;
    if target == 0 { return 0; }
    let detour_key = detour as usize;
    for record in &VTABLE_HOOKS {
        if record.target.load(Ordering::Acquire) == target
            && record.detour.load(Ordering::Relaxed) == detour_key {
            return record.original.load(Ordering::Acquire);
        }
    }
    0
}

fn vtable_hook_target_count(detour: *const ()) -> usize {
    let detour_key = detour as usize;
    VTABLE_HOOKS.iter().filter(|record|
        record.target.load(Ordering::Acquire) != 0
            && record.detour.load(Ordering::Relaxed) == detour_key
    ).count()
}

pub(crate) fn set_api(api: SunbirdApi) {
    let mut api_slot = API.lock().unwrap_or_else(|e| e.into_inner());
    if api_slot.is_none() {
        // A new native generation starts only after Sunbird has completed the
        // previous generation's detach pass. It is then safe to discard the
        // old per-target trampoline table and re-arm installation state.
        for record in &VTABLE_HOOKS {
            record.target.store(0, Ordering::Release);
            record.detour.store(0, Ordering::Relaxed);
            record.original.store(0, Ordering::Relaxed);
        }
        CO_CREATE_HOOKED.store(false, Ordering::Release);
        ACTIVATE_ASYNC_HOOKED.store(false, Ordering::Release);
        ENUM_HOOKED.store(false, Ordering::Release);
        ENUM_AUDIO_HOOKED.store(false, Ordering::Release);
        ENUM_DEFAULT_HOOKED.store(false, Ordering::Release);
        ENUM_GET_DEVICE_HOOKED.store(false, Ordering::Release);
        COLLECTION_ITEM_HOOKED.store(false, Ordering::Release);
        DEVICE_ACTIVATE_HOOKED.store(false, Ordering::Release);
        CLIENT_INITIALIZE_HOOKED.store(false, Ordering::Release);
        CLIENT_MIX_FORMAT_HOOKED.store(false, Ordering::Release);
        CLIENT_FORMAT_SUPPORTED_HOOKED.store(false, Ordering::Release);
        CLIENT_GET_SERVICE_HOOKED.store(false, Ordering::Release);
        CLIENT2_PROPERTIES_HOOKED.store(false, Ordering::Release);
        CLIENT3_SHARED_INIT_HOOKED.store(false, Ordering::Release);
        CAPTURE_GET_BUFFER_HOOKED.store(false, Ordering::Release);
        CO_CREATE_ORIGINAL.store(0, Ordering::Release);
        ACTIVATE_ASYNC_ORIGINAL.store(0, Ordering::Release);
    }
    *api_slot = Some(api);
}

pub(crate) fn try_install(api: SunbirdApi) {
    set_api(api);
    #[cfg(windows)]
    {
        let ole32 = super::module_handle("ole32.dll");
        if !ole32.is_null() {
            let target = super::proc_address(ole32, b"CoCreateInstance\0");
            install_target(
                api,
                target,
                cocreate_instance_detour as *const () as *mut c_void,
                &CO_CREATE_ORIGINAL,
                &CO_CREATE_HOOKED,
                "ole32!CoCreateInstance",
            );
        }
        let mmdevapi = super::module_handle("Mmdevapi.dll");
        if !mmdevapi.is_null() {
            let target = super::proc_address(mmdevapi, b"ActivateAudioInterfaceAsync\0");
            install_target(
                api,
                target,
                activate_audio_interface_async_detour as *const () as *mut c_void,
                &ACTIVATE_ASYNC_ORIGINAL,
                &ACTIVATE_ASYNC_HOOKED,
                "mmdevapi!ActivateAudioInterfaceAsync",
            );
        }
    }
}

pub(crate) fn prepare_unload() {
    // Sunbird detaches all native hooks immediately after sunbird_native_unload.
    // Keep trampoline addresses intact until that detach pass has completed.
    client_devices().lock().unwrap_or_else(|e| e.into_inner()).clear();
    *API.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn remember_device(client: *mut c_void, context: DeviceContext) {
    if client.is_null() { return; }
    client_devices().lock().unwrap_or_else(|e| e.into_inner()).insert(client as usize, context);
}

fn client_context(client: *mut c_void) -> DeviceContext {
    client_devices().lock().unwrap_or_else(|e| e.into_inner()).get(&(client as usize)).cloned().unwrap_or_default()
}

fn update_client_options(client: *mut c_void, options: Option<u32>) {
    if client.is_null() { return; }
    let mut devices = client_devices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(source) = devices.get(&(client as usize)).cloned() else { return; };
    // IAudioClient and IAudioClient2 may have distinct interface pointers for
    // the same COM device. Propagate the client properties to its sibling
    // interfaces so Initialize can safely enforce the observed non-RAW policy.
    for context in devices.values_mut() {
        if context.flow == source.flow && context.id.eq_ignore_ascii_case(&source.id) {
            context.client_options = options;
        }
    }
}

fn update_client_format(client: *mut c_void, original: FormatInfo, submitted: FormatInfo, rewritten: bool) {
    if client.is_null() { return; }
    let mut devices = client_devices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(source) = devices.get(&(client as usize)).cloned() else { return; };
    // IAudioClient and IAudioClient2 may expose sibling COM pointers. Carry
    // the validated format metadata to the capture-service interface as well.
    for context in devices.values_mut() {
        if context.flow == source.flow && context.id.eq_ignore_ascii_case(&source.id) {
            context.channels = submitted.channels;
            context.source_channels = if rewritten { original.channels } else { submitted.channels };
            context.sample_rate = submitted.sample_rate;
            context.bits_per_sample = submitted.bits_per_sample;
            context.block_align = submitted.block_align;
            context.is_pcm = submitted.is_pcm;
        }
    }
}

fn is_target_capture(context: &DeviceContext) -> bool {
    context.flow == 1 && context.id.to_ascii_lowercase().ends_with(TARGET_CAPTURE_ENDPOINT)
}

pub(crate) fn set_force_stereo_mode(enabled: bool) {
    FORCE_STEREO_MODE.store(enabled, Ordering::Release);
    if !enabled { CAPTURE_DSP_ACTIVE.store(false, Ordering::Release); }
}

pub(crate) fn set_processing_enabled(enabled: bool) {
    if !enabled { CAPTURE_DSP_ACTIVE.store(false, Ordering::Release); }
}

pub(crate) fn status_capture_hook_installed() -> bool {
    CAPTURE_GET_BUFFER_HOOKED.load(Ordering::Relaxed)
}

/// Reset capture/Initialize activity counters for a controlled measurement.
/// Installed-hook flags and the last negotiated-format snapshot are retained.
pub(crate) fn reset_session_stats() {
    INIT_STEREO_REWRITE_ATTEMPTS.store(0, Ordering::Relaxed);
    INIT_STEREO_REWRITE_APPLIED.store(0, Ordering::Relaxed);
    INIT_STEREO_SUPPORT_HR.store(u32::MAX, Ordering::Relaxed);
    INIT_STEREO_ORIGINAL_CHANNELS.store(0, Ordering::Relaxed);
    INIT_STEREO_SUBMITTED_CHANNELS.store(0, Ordering::Relaxed);
    CAPTURE_PACKET_CHANNELS.store(0, Ordering::Relaxed);
    STEREO_CAPTURE_PACKETS.store(0, Ordering::Relaxed);
    CAPTURE_DSP_ACTIVE.store(false, Ordering::Release);
    CAPTURE_DSP_PACKETS.store(0, Ordering::Relaxed);
    CAPTURE_DSP_FRAMES.store(0, Ordering::Relaxed);
    CAPTURE_DSP_MONO_PACKETS.store(0, Ordering::Relaxed);
    CAPTURE_DSP_STEREO_PACKETS.store(0, Ordering::Relaxed);
    CAPTURE_MONO_PASSTHROUGH_PACKETS.store(0, Ordering::Relaxed);
    CLIENT_INIT_CALLS.store(0, Ordering::Relaxed);
    CLIENT_INITIALIZE_DETOUR_CALLS.store(0, Ordering::Relaxed);
    CLIENT3_SHARED_INIT_DETOUR_CALLS.store(0, Ordering::Relaxed);
    CAPTURE_GET_BUFFER_DETOUR_CALLS.store(0, Ordering::Relaxed);
    CAPTURE_PACKETS.store(0, Ordering::Relaxed);
    CAPTURE_SILENT_PACKETS.store(0, Ordering::Relaxed);
    CAPTURE_DISCONTINUITY_PACKETS.store(0, Ordering::Relaxed);
    CAPTURE_TIMESTAMP_ERROR_PACKETS.store(0, Ordering::Relaxed);
    LAST_CAPTURE_FRAMES.store(0, Ordering::Relaxed);
    LAST_CAPTURE_FLAGS.store(0, Ordering::Relaxed);
}

fn json_escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"").replace('\r', "\\r").replace('\n', "\\n")
}

pub(crate) fn status_json() -> String {
    let snapshot = SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
    let raw = if snapshot.last_raw_processing.is_empty() { "unknown" } else { &snapshot.last_raw_processing };
    let endpoint = json_escape(&snapshot.last_endpoint_id);
    let flow = json_escape(if snapshot.last_data_flow.is_empty() { "unknown" } else { &snapshot.last_data_flow });
    let share = json_escape(if snapshot.last_share_mode.is_empty() { "unknown" } else { &snapshot.last_share_mode });
    let raw_text = json_escape(raw);
    let format_query_share = json_escape(if snapshot.last_format_query_share_mode.is_empty() { "unknown" } else { &snapshot.last_format_query_share_mode });
    let activation_path = json_escape(&snapshot.last_activation_path);
    let activation_iid = json_escape(&snapshot.last_activation_iid);
    let rewrite_reason = json_escape(&snapshot.stereo_rewrite_reason);
    format!(
        "{{\"coCreateHook\":{},\"activateAudioInterfaceAsyncHook\":{},\"enumeratorHook\":{},\"deviceActivateHook\":{},\"audioClientInitializeHook\":{},\"audioClientMixFormatHook\":{},\"audioClientIsFormatSupportedHook\":{},\"audioClientGetServiceHook\":{},\"audioClient2SetClientPropertiesHook\":{},\"audioClient3SharedInitHook\":{},\"captureGetBufferHook\":{},\"coCreateCalls\":{},\"asyncActivateCalls\":{},\"enumeratorCalls\":{},\"deviceActivations\":{},\"captureDeviceActivations\":{},\"renderDeviceActivations\":{},\"initializeCalls\":{},\"initializeDetourCalls\":{},\"initializeHookTargets\":{},\"initializeSharedDetourCalls\":{},\"initializeSharedHookTargets\":{},\"captureGetBufferDetourCalls\":{},\"captureGetBufferHookTargets\":{},\"capturePackets\":{},\"captureSilentPackets\":{},\"captureDiscontinuityPackets\":{},\"captureTimestampErrorPackets\":{},\"lastCaptureFrames\":{},\"lastCaptureFlags\":{},\"endpointId\":\"{}\",\"dataFlow\":\"{}\",\"shareMode\":\"{}\",\"streamFlags\":\"0x{:08x}\",\"autoConvertPcm\":{},\"formatTag\":{},\"channels\":{},\"sampleRate\":{},\"bitsPerSample\":{},\"blockAlign\":{},\"avgBytesPerSec\":{},\"channelMask\":\"0x{:08x}\",\"clientOptions\":{},\"audioCategory\":{},\"rawProcessing\":\"{}\",\"initializeHresult\":{},\"mixChannels\":{},\"mixSampleRate\":{},\"formatQueryChannels\":{},\"formatQueryShareMode\":\"{}\",\"formatQueryHresult\":{},\"activationPath\":\"{}\",\"activationIid\":\"{}\",\"forceStereoModeEnabled\":{},\"stereoFormatRewriteEnabled\":{},\"initializeStereoRewriteAttempts\":{},\"initializeStereoRewriteApplied\":{},\"initializeStereoSupportHresult\":{},\"initializeOriginalChannels\":{},\"initializeSubmittedChannels\":{},\"capturePacketChannels\":{},\"stereoCapturePackets\":{},\"captureDspActive\":{},\"captureDspUsesCopy\":true,\"captureDspPackets\":{},\"captureDspFrames\":{},\"captureDspMonoPackets\":{},\"captureDspStereoPackets\":{},\"captureMonoPassthroughPackets\":{},\"stereoRewriteReason\":\"{}\"}}",
        CO_CREATE_HOOKED.load(Ordering::Relaxed),
        ACTIVATE_ASYNC_HOOKED.load(Ordering::Relaxed),
        ENUM_HOOKED.load(Ordering::Relaxed),
        DEVICE_ACTIVATE_HOOKED.load(Ordering::Relaxed),
        CLIENT_INITIALIZE_HOOKED.load(Ordering::Relaxed),
        CLIENT_MIX_FORMAT_HOOKED.load(Ordering::Relaxed),
        CLIENT_FORMAT_SUPPORTED_HOOKED.load(Ordering::Relaxed),
        CLIENT_GET_SERVICE_HOOKED.load(Ordering::Relaxed),
        CLIENT2_PROPERTIES_HOOKED.load(Ordering::Relaxed),
        CLIENT3_SHARED_INIT_HOOKED.load(Ordering::Relaxed),
        CAPTURE_GET_BUFFER_HOOKED.load(Ordering::Relaxed),
        CO_CREATE_CALLS.load(Ordering::Relaxed),
        ASYNC_ACTIVATE_CALLS.load(Ordering::Relaxed),
        ENUMERATOR_CALLS.load(Ordering::Relaxed),
        DEVICE_ACTIVATIONS.load(Ordering::Relaxed),
        CAPTURE_DEVICE_ACTIVATIONS.load(Ordering::Relaxed),
        RENDER_DEVICE_ACTIVATIONS.load(Ordering::Relaxed),
        CLIENT_INIT_CALLS.load(Ordering::Relaxed),
        CLIENT_INITIALIZE_DETOUR_CALLS.load(Ordering::Relaxed),
        vtable_hook_target_count(audio_client_initialize_detour as *const ()),
        CLIENT3_SHARED_INIT_DETOUR_CALLS.load(Ordering::Relaxed),
        vtable_hook_target_count(audio_client3_initialize_shared_detour as *const ()),
        CAPTURE_GET_BUFFER_DETOUR_CALLS.load(Ordering::Relaxed),
        vtable_hook_target_count(capture_get_buffer_detour as *const ()),
        CAPTURE_PACKETS.load(Ordering::Relaxed),
        CAPTURE_SILENT_PACKETS.load(Ordering::Relaxed),
        CAPTURE_DISCONTINUITY_PACKETS.load(Ordering::Relaxed),
        CAPTURE_TIMESTAMP_ERROR_PACKETS.load(Ordering::Relaxed),
        LAST_CAPTURE_FRAMES.load(Ordering::Relaxed),
        LAST_CAPTURE_FLAGS.load(Ordering::Relaxed),
        endpoint, flow, share,
        snapshot.last_stream_flags,
        snapshot.last_auto_convert_pcm,
        snapshot.last_format_tag,
        snapshot.last_channels,
        snapshot.last_sample_rate,
        snapshot.last_bits_per_sample,
        snapshot.last_block_align,
        snapshot.last_avg_bytes_per_sec,
        snapshot.last_channel_mask,
        snapshot.last_client_options,
        snapshot.last_audio_category,
        raw_text,
        snapshot.last_initialize_hr,
        snapshot.last_mix_channels,
        snapshot.last_mix_sample_rate,
        snapshot.last_format_query_channels,
        format_query_share,
        snapshot.last_format_query_hr,
        activation_path,
        activation_iid,
        FORCE_STEREO_MODE.load(Ordering::Relaxed),
        ENABLE_FORCE_STEREO_WASAPI_FORMAT_REWRITE,
        INIT_STEREO_REWRITE_ATTEMPTS.load(Ordering::Relaxed),
        INIT_STEREO_REWRITE_APPLIED.load(Ordering::Relaxed),
        i32::from_ne_bytes(INIT_STEREO_SUPPORT_HR.load(Ordering::Relaxed).to_ne_bytes()),
        INIT_STEREO_ORIGINAL_CHANNELS.load(Ordering::Relaxed),
        INIT_STEREO_SUBMITTED_CHANNELS.load(Ordering::Relaxed),
        CAPTURE_PACKET_CHANNELS.load(Ordering::Relaxed),
        STEREO_CAPTURE_PACKETS.load(Ordering::Relaxed),
        CAPTURE_DSP_ACTIVE.load(Ordering::Acquire),
        CAPTURE_DSP_PACKETS.load(Ordering::Relaxed),
        CAPTURE_DSP_FRAMES.load(Ordering::Relaxed),
        CAPTURE_DSP_MONO_PACKETS.load(Ordering::Relaxed),
        CAPTURE_DSP_STEREO_PACKETS.load(Ordering::Relaxed),
        CAPTURE_MONO_PASSTHROUGH_PACKETS.load(Ordering::Relaxed),
        rewrite_reason,
    )
}

#[derive(Clone, Copy, Default)]
struct FormatInfo {
    tag: u32,
    channels: u32,
    sample_rate: u32,
    avg_bytes_per_sec: u32,
    block_align: u32,
    bits_per_sample: u32,
    channel_mask: u32,
    is_pcm: bool,
}

unsafe fn read_format(format: *const c_void) -> FormatInfo {
    if format.is_null() { return FormatInfo::default(); }
    let bytes = format.cast::<u8>();
    let tag = unsafe { ptr::read_unaligned(bytes.cast::<u16>()) } as u32;
    let channels = unsafe { ptr::read_unaligned(bytes.add(2).cast::<u16>()) } as u32;
    let sample_rate = unsafe { ptr::read_unaligned(bytes.add(4).cast::<u32>()) };
    let avg = unsafe { ptr::read_unaligned(bytes.add(8).cast::<u32>()) };
    let align = unsafe { ptr::read_unaligned(bytes.add(12).cast::<u16>()) } as u32;
    let bits = unsafe { ptr::read_unaligned(bytes.add(14).cast::<u16>()) } as u32;
    let cb_size = unsafe { ptr::read_unaligned(bytes.add(16).cast::<u16>()) };
    let extensible = tag == 0xFFFE && cb_size >= 22;
    let channel_mask = if extensible {
        unsafe { ptr::read_unaligned(bytes.add(20).cast::<u32>()) }
    } else { 0 };
    let is_pcm = if tag == 0x0001 {
        true
    } else if extensible {
        unsafe { ptr::read_unaligned(bytes.add(24).cast::<[u8; 16]>()) == KSDATAFORMAT_SUBTYPE_PCM }
    } else {
        false
    };
    FormatInfo { tag, channels, sample_rate, avg_bytes_per_sec: avg, block_align: align, bits_per_sample: bits, channel_mask, is_pcm }
}

#[cfg(windows)]
unsafe fn make_stereo_pcm16_variant(format: *const c_void) -> Option<[u8; 40]> {
    if format.is_null() { return None; }
    let info = unsafe { read_format(format) };
    let bytes = format.cast::<u8>();
    let cb_size = unsafe { ptr::read_unaligned(bytes.add(16).cast::<u16>()) };
    if info.tag != 0xFFFE || info.channels != 1 || info.sample_rate != 48_000
        || info.bits_per_sample != 16 || info.block_align != 2 || cb_size != 22
        || info.channel_mask != 0x4 {
        return None;
    }
    let valid_bits = unsafe { ptr::read_unaligned(bytes.add(18).cast::<u16>()) };
    let sub_format = unsafe { ptr::read_unaligned(bytes.add(24).cast::<[u8; 16]>()) };
    if valid_bits != 16 || sub_format != KSDATAFORMAT_SUBTYPE_PCM { return None; }

    let mut candidate = [0u8; 40];
    unsafe { ptr::copy_nonoverlapping(bytes, candidate.as_mut_ptr(), candidate.len()); }
    unsafe {
        ptr::write_unaligned(candidate.as_mut_ptr().add(2).cast::<u16>(), 2);
        ptr::write_unaligned(candidate.as_mut_ptr().add(8).cast::<u32>(), 48_000 * 2 * 2);
        ptr::write_unaligned(candidate.as_mut_ptr().add(12).cast::<u16>(), 4);
        ptr::write_unaligned(candidate.as_mut_ptr().add(20).cast::<u32>(), 0x3);
    }
    Some(candidate)
}

#[cfg(windows)]
unsafe fn query_stereo_format_support(client: *mut c_void, candidate: *const c_void) -> i32 {
    let original_ptr = resolve_vtable_original(client, 7, audio_client_is_format_supported_detour as *const ());
    if original_ptr == 0 { return -2147467261; }
    let original: AudioClientIsFormatSupportedFn = unsafe { transmute(original_ptr) };
    let mut closest: *mut c_void = ptr::null_mut();
    let hr = unsafe { original(client, AUDCLNT_SHAREMODE_SHARED, candidate, &mut closest) };
    if !closest.is_null() {
        type CoTaskMemFreeFn = unsafe extern "system" fn(*mut c_void);
        let ole32 = super::module_handle("ole32.dll");
        let free_address = super::proc_address(ole32, b"CoTaskMemFree\0");
        if !free_address.is_null() {
            let free: CoTaskMemFreeFn = unsafe { transmute(free_address) };
            unsafe { free(closest); }
        }
    }
    hr
}

#[cfg(windows)]
unsafe fn get_device_id(device: *mut c_void) -> String {
    type GetId = unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32;
    type CoTaskMemFreeFn = unsafe extern "system" fn(*mut c_void);
    let method = unsafe { vtable_method(device, 5) };
    if method.is_null() { return String::new(); }
    let get_id: GetId = unsafe { transmute(method) };
    let mut wide: *mut u16 = ptr::null_mut();
    let hr = unsafe { get_id(device, &mut wide) };
    if hr < 0 || wide.is_null() { return String::new(); }
    let mut length = 0usize;
    while length < 1024 && unsafe { *wide.add(length) } != 0 { length += 1; }
    let value = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(wide, length) });
    let ole32 = super::module_handle("ole32.dll");
    let free_address = super::proc_address(ole32, b"CoTaskMemFree\0");
    if !free_address.is_null() {
        let free: CoTaskMemFreeFn = unsafe { transmute(free_address) };
        unsafe { free(wide.cast()); }
    }
    value
}

#[cfg(windows)]
unsafe fn get_data_flow(device: *mut c_void) -> i32 {
    type QueryInterface = unsafe extern "system" fn(*mut c_void, *const c_void, *mut *mut c_void) -> i32;
    type GetDataFlow = unsafe extern "system" fn(*mut c_void, *mut i32) -> i32;
    type Release = unsafe extern "system" fn(*mut c_void) -> u32;
    let qi_method = unsafe { vtable_method(device, 0) };
    if qi_method.is_null() { return -1; }
    let qi: QueryInterface = unsafe { transmute(qi_method) };
    let mut endpoint: *mut c_void = ptr::null_mut();
    let hr = unsafe { qi(device, IID_IMM_ENDPOINT.as_ptr().cast(), &mut endpoint) };
    if hr < 0 || endpoint.is_null() { return -1; }
    let get_flow_method = unsafe { vtable_method(endpoint, 3) };
    let mut flow = -1;
    if !get_flow_method.is_null() {
        let get_flow: GetDataFlow = unsafe { transmute(get_flow_method) };
        let _ = unsafe { get_flow(endpoint, &mut flow) };
    }
    let release_method = unsafe { vtable_method(endpoint, 2) };
    if !release_method.is_null() {
        let release: Release = unsafe { transmute(release_method) };
        unsafe { release(endpoint); }
    }
    flow
}

#[cfg(windows)]
unsafe fn query_interface(object: *mut c_void, iid: &[u8; 16]) -> *mut c_void {
    type QueryInterface = unsafe extern "system" fn(*mut c_void, *const c_void, *mut *mut c_void) -> i32;
    let method = unsafe { vtable_method(object, 0) };
    if method.is_null() { return ptr::null_mut(); }
    let qi: QueryInterface = unsafe { transmute(method) };
    let mut result: *mut c_void = ptr::null_mut();
    let hr = unsafe { qi(object, iid.as_ptr().cast(), &mut result) };
    if hr >= 0 { result } else { ptr::null_mut() }
}

#[cfg(windows)]
unsafe fn release_interface(object: *mut c_void) {
    type Release = unsafe extern "system" fn(*mut c_void) -> u32;
    if object.is_null() { return; }
    let method = unsafe { vtable_method(object, 2) };
    if !method.is_null() {
        let release: Release = unsafe { transmute(method) };
        unsafe { release(object); }
    }
}

#[cfg(windows)]
fn install_enumerator_hooks(api: SunbirdApi, enumerator: *mut c_void) {
    if enumerator.is_null() { return; }
    let a = install_vtable_method(api, enumerator, 3, enum_audio_endpoints_detour as *const () as *mut c_void, &ENUM_AUDIO_HOOKED, "IMMDeviceEnumerator::EnumAudioEndpoints");
    let b = install_vtable_method(api, enumerator, 4, get_default_audio_endpoint_detour as *const () as *mut c_void, &ENUM_DEFAULT_HOOKED, "IMMDeviceEnumerator::GetDefaultAudioEndpoint");
    let c = install_vtable_method(api, enumerator, 5, get_device_detour as *const () as *mut c_void, &ENUM_GET_DEVICE_HOOKED, "IMMDeviceEnumerator::GetDevice");
    ENUM_HOOKED.store(a || b || c, Ordering::Release);
}

#[cfg(windows)]
fn install_collection_hook(api: SunbirdApi, collection: *mut c_void) {
    let _ = install_vtable_method(api, collection, 4, collection_item_detour as *const () as *mut c_void, &COLLECTION_ITEM_HOOKED, "IMMDeviceCollection::Item");
}

#[cfg(windows)]
fn install_device_hook(api: SunbirdApi, device: *mut c_void) {
    let _ = install_vtable_method(api, device, 3, device_activate_detour as *const () as *mut c_void, &DEVICE_ACTIVATE_HOOKED, "IMMDevice::Activate");
}

#[cfg(windows)]
fn install_audio_client_hooks(api: SunbirdApi, client: *mut c_void, context: DeviceContext) {
    if client.is_null() { return; }
    remember_device(client, context.clone());
    let _ = install_vtable_method(api, client, 3, audio_client_initialize_detour as *const () as *mut c_void, &CLIENT_INITIALIZE_HOOKED, "IAudioClient::Initialize");
    let _ = install_vtable_method(api, client, 7, audio_client_is_format_supported_detour as *const () as *mut c_void, &CLIENT_FORMAT_SUPPORTED_HOOKED, "IAudioClient::IsFormatSupported");
    let _ = install_vtable_method(api, client, 8, audio_client_get_mix_format_detour as *const () as *mut c_void, &CLIENT_MIX_FORMAT_HOOKED, "IAudioClient::GetMixFormat");
    let _ = install_vtable_method(api, client, 14, audio_client_get_service_detour as *const () as *mut c_void, &CLIENT_GET_SERVICE_HOOKED, "IAudioClient::GetService");

    let client2 = unsafe { query_interface(client, &IID_IAUDIO_CLIENT2) };
    if !client2.is_null() {
        remember_device(client2, context.clone());
        let _ = install_vtable_method(api, client2, 16, audio_client2_set_properties_detour as *const () as *mut c_void, &CLIENT2_PROPERTIES_HOOKED, "IAudioClient2::SetClientProperties");
        unsafe { release_interface(client2); }
    }
    let client3 = unsafe { query_interface(client, &IID_IAUDIO_CLIENT3) };
    if !client3.is_null() {
        remember_device(client3, context);
        let _ = install_vtable_method(api, client3, 20, audio_client3_initialize_shared_detour as *const () as *mut c_void, &CLIENT3_SHARED_INIT_HOOKED, "IAudioClient3::InitializeSharedAudioStream");
        unsafe { release_interface(client3); }
    }
}

#[cfg(windows)]
fn install_capture_client_hook(api: SunbirdApi, capture_client: *mut c_void) {
    let _ = install_vtable_method(api, capture_client, 3, capture_get_buffer_detour as *const () as *mut c_void, &CAPTURE_GET_BUFFER_HOOKED, "IAudioCaptureClient::GetBuffer");
}

#[cfg(windows)]
type CoCreateInstanceFn = unsafe extern "system" fn(*const c_void, *mut c_void, u32, *const c_void, *mut *mut c_void) -> i32;
#[cfg(windows)]
unsafe extern "system" fn cocreate_instance_detour(clsid: *const c_void, outer: *mut c_void, context: u32, iid: *const c_void, output: *mut *mut c_void) -> i32 {
    let original_ptr = CO_CREATE_ORIGINAL.load(Ordering::Acquire);
    if original_ptr == 0 { return -2147467261; }
    let original: CoCreateInstanceFn = unsafe { transmute(original_ptr) };
    let hr = unsafe { original(clsid, outer, context, iid, output) };
    if hr >= 0 && guid_matches(iid, &IID_IMM_DEVICE_ENUMERATOR) && !output.is_null() {
        let enumerator = unsafe { *output };
        if !enumerator.is_null() {
            CO_CREATE_CALLS.fetch_add(1, Ordering::Relaxed);
            if let Some(api) = api_copy() { install_enumerator_hooks(api, enumerator); }
        }
    }
    hr
}

#[cfg(windows)]
type EnumAudioEndpointsFn = unsafe extern "system" fn(*mut c_void, i32, u32, *mut *mut c_void) -> i32;
#[cfg(windows)]
unsafe extern "system" fn enum_audio_endpoints_detour(this: *mut c_void, flow: i32, state_mask: u32, output: *mut *mut c_void) -> i32 {
    let original_ptr = resolve_vtable_original(this, 3, enum_audio_endpoints_detour as *const ());
    if original_ptr == 0 { return -2147467261; }
    let original: EnumAudioEndpointsFn = unsafe { transmute(original_ptr) };
    let hr = unsafe { original(this, flow, state_mask, output) };
    if hr >= 0 && !output.is_null() {
        ENUMERATOR_CALLS.fetch_add(1, Ordering::Relaxed);
        let collection = unsafe { *output };
        if !collection.is_null() { if let Some(api) = api_copy() { install_collection_hook(api, collection); } }
    }
    hr
}

#[cfg(windows)]
type GetDefaultEndpointFn = unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> i32;
#[cfg(windows)]
unsafe extern "system" fn get_default_audio_endpoint_detour(this: *mut c_void, flow: i32, role: i32, output: *mut *mut c_void) -> i32 {
    let original_ptr = resolve_vtable_original(this, 4, get_default_audio_endpoint_detour as *const ());
    if original_ptr == 0 { return -2147467261; }
    let original: GetDefaultEndpointFn = unsafe { transmute(original_ptr) };
    let hr = unsafe { original(this, flow, role, output) };
    if hr >= 0 && !output.is_null() {
        ENUMERATOR_CALLS.fetch_add(1, Ordering::Relaxed);
        let device = unsafe { *output };
        if !device.is_null() { if let Some(api) = api_copy() { install_device_hook(api, device); } }
    }
    hr
}

#[cfg(windows)]
type GetDeviceFn = unsafe extern "system" fn(*mut c_void, *const u16, *mut *mut c_void) -> i32;
#[cfg(windows)]
unsafe extern "system" fn get_device_detour(this: *mut c_void, id: *const u16, output: *mut *mut c_void) -> i32 {
    let original_ptr = resolve_vtable_original(this, 5, get_device_detour as *const ());
    if original_ptr == 0 { return -2147467261; }
    let original: GetDeviceFn = unsafe { transmute(original_ptr) };
    let hr = unsafe { original(this, id, output) };
    if hr >= 0 && !output.is_null() {
        ENUMERATOR_CALLS.fetch_add(1, Ordering::Relaxed);
        let device = unsafe { *output };
        if !device.is_null() { if let Some(api) = api_copy() { install_device_hook(api, device); } }
    }
    hr
}

#[cfg(windows)]
type CollectionItemFn = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
#[cfg(windows)]
unsafe extern "system" fn collection_item_detour(this: *mut c_void, index: u32, output: *mut *mut c_void) -> i32 {
    let original_ptr = resolve_vtable_original(this, 4, collection_item_detour as *const ());
    if original_ptr == 0 { return -2147467261; }
    let original: CollectionItemFn = unsafe { transmute(original_ptr) };
    let hr = unsafe { original(this, index, output) };
    if hr >= 0 && !output.is_null() {
        ENUMERATOR_CALLS.fetch_add(1, Ordering::Relaxed);
        let device = unsafe { *output };
        if !device.is_null() { if let Some(api) = api_copy() { install_device_hook(api, device); } }
    }
    hr
}

#[cfg(windows)]
type DeviceActivateFn = unsafe extern "system" fn(*mut c_void, *const c_void, u32, *mut c_void, *mut *mut c_void) -> i32;
#[cfg(windows)]
unsafe extern "system" fn device_activate_detour(this: *mut c_void, iid: *const c_void, clsctx: u32, params: *mut c_void, output: *mut *mut c_void) -> i32 {
    let original_ptr = resolve_vtable_original(this, 3, device_activate_detour as *const ());
    if original_ptr == 0 { return -2147467261; }
    let original: DeviceActivateFn = unsafe { transmute(original_ptr) };
    let hr = unsafe { original(this, iid, clsctx, params, output) };
    let is_audio_client = guid_matches(iid, &IID_IAUDIO_CLIENT) || guid_matches(iid, &IID_IAUDIO_CLIENT2) || guid_matches(iid, &IID_IAUDIO_CLIENT3);
    if hr >= 0 && is_audio_client && !output.is_null() {
        let client = unsafe { *output };
        if !client.is_null() {
            DEVICE_ACTIVATIONS.fetch_add(1, Ordering::Relaxed);
            let id = unsafe { get_device_id(this) };
            let flow = unsafe { get_data_flow(this) };
            if flow == 1 {
                CAPTURE_DEVICE_ACTIVATIONS.fetch_add(1, Ordering::Relaxed);
            } else if flow == 0 {
                RENDER_DEVICE_ACTIVATIONS.fetch_add(1, Ordering::Relaxed);
            }
            // Keep the primary endpoint fields capture-specific. Phoenix also
            // opens render clients, and those must not overwrite the mic data.
            if flow == 1 {
                let mut snapshot = SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
                snapshot.last_endpoint_id = id.clone();
                snapshot.last_data_flow = "capture".to_owned();
            }
            if let Some(api) = api_copy() {
                install_audio_client_hooks(api, client, DeviceContext { id, flow, ..DeviceContext::default() });
            }
        }
    }
    hr
}

#[cfg(windows)]
type AudioClientInitializeFn = unsafe extern "system" fn(*mut c_void, u32, u32, i64, i64, *const c_void, *const c_void) -> i32;
#[cfg(windows)]
unsafe extern "system" fn audio_client_initialize_detour(this: *mut c_void, share_mode: u32, stream_flags: u32, buffer_duration: i64, periodicity: i64, format: *const c_void, session_guid: *const c_void) -> i32 {
    let original_ptr = resolve_vtable_original(this, 3, audio_client_initialize_detour as *const ());
    if original_ptr == 0 { return -2147467261; }
    CLIENT_INITIALIZE_DETOUR_CALLS.fetch_add(1, Ordering::Relaxed);
    let original: AudioClientInitializeFn = unsafe { transmute(original_ptr) };
    let original_fmt = unsafe { read_format(format) };
    let context = client_context(this);
    let mut rewrite_reason = "preserve mode; original Initialize format retained".to_owned();

    let target = is_target_capture(&context);
    let shared = share_mode == AUDCLNT_SHAREMODE_SHARED;
    let autoconvert = (stream_flags & AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM) != 0;
    let non_raw = context.client_options.map(|options| (options & AUDCLNT_STREAMOPTIONS_RAW) == 0).unwrap_or(false);

    // Keep candidate storage in this scope until Initialize returns because
    // selected_format points into this owned array.
    let candidate_storage = if ENABLE_FORCE_STEREO_WASAPI_FORMAT_REWRITE && FORCE_STEREO_MODE.load(Ordering::Acquire) && target {
        INIT_STEREO_REWRITE_ATTEMPTS.fetch_add(1, Ordering::Relaxed);
        INIT_STEREO_ORIGINAL_CHANNELS.store(original_fmt.channels, Ordering::Relaxed);
        if !shared {
            rewrite_reason = "target capture was not shared-mode; original Initialize format retained".to_owned();
            None
        } else if !autoconvert {
            rewrite_reason = "target capture did not request AUTOCONVERTPCM; original Initialize format retained".to_owned();
            None
        } else if !non_raw {
            rewrite_reason = "client properties were unavailable or RAW; original Initialize format retained".to_owned();
            None
        } else if let Some(candidate) = unsafe { make_stereo_pcm16_variant(format) } {
            let support_hr = unsafe { query_stereo_format_support(this, candidate.as_ptr().cast()) };
            INIT_STEREO_SUPPORT_HR.store(support_hr as u32, Ordering::Relaxed);
            if support_hr == 0 {
                rewrite_reason = "same IAudioClient accepted exact stereo PCM16 candidate with IsFormatSupported=S_OK; passing two-channel format to Initialize".to_owned();
                super::log(2, "StereoStage: exact stereo PCM16 capture format accepted by the target IAudioClient; passing a two-channel format to Initialize. Shared mode, AutoConvertPCM, non-RAW client properties, endpoint format, and Equalizer APO registration are preserved.");
                Some(candidate)
            } else {
                rewrite_reason = format!("same IAudioClient rejected exact stereo PCM16 candidate (HRESULT 0x{:08x}); original mono Initialize format retained", support_hr as u32);
                super::log(1, &format!("StereoStage: stereo PCM16 capture candidate rejected (HRESULT 0x{:08x}); retaining Phoenix's original mono format.", support_hr as u32));
                None
            }
        } else {
            rewrite_reason = "Initialize format did not match guarded mono 48 kHz 16-bit PCM WAVEFORMATEXTENSIBLE layout; original format retained".to_owned();
            None
        }
    } else {
        if FORCE_STEREO_MODE.load(Ordering::Acquire) && target && !ENABLE_FORCE_STEREO_WASAPI_FORMAT_REWRITE {
            rewrite_reason = "diagnostic isolation: preserving Phoenix's original mono WASAPI capture format; stereo send is tested only at the Phoenix/Opus boundary".to_owned();
        }
        None
    };
    let selected_format = candidate_storage
        .as_ref()
        .map(|candidate| candidate.as_ptr().cast::<c_void>())
        .unwrap_or(format);

    let submitted_fmt = if selected_format == format { original_fmt } else { unsafe { read_format(selected_format) } };
    let hr = unsafe { original(this, share_mode, stream_flags, buffer_duration, periodicity, selected_format, session_guid) };

    if context.flow == 1 {
        CLIENT_INIT_CALLS.fetch_add(1, Ordering::Relaxed);
        INIT_STEREO_SUBMITTED_CHANNELS.store(submitted_fmt.channels, Ordering::Relaxed);
        if hr >= 0 {
            update_client_format(this, original_fmt, submitted_fmt, selected_format != format);
            if selected_format != format { INIT_STEREO_REWRITE_APPLIED.fetch_add(1, Ordering::Relaxed); }
        } else if selected_format != format {
            rewrite_reason = format!("Phoenix Initialize rejected the stereo candidate (HRESULT 0x{:08x}); no stereo stream was created", hr as u32);
        }
        let mut snapshot = SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
        snapshot.last_endpoint_id = context.id.clone();
        snapshot.last_data_flow = "capture".to_owned();
        snapshot.last_share_mode = match share_mode { AUDCLNT_SHAREMODE_SHARED => "shared", AUDCLNT_SHAREMODE_EXCLUSIVE => "exclusive", _ => "unknown" }.to_owned();
        snapshot.last_stream_flags = stream_flags;
        snapshot.last_auto_convert_pcm = autoconvert;
        snapshot.last_format_tag = submitted_fmt.tag;
        snapshot.last_channels = submitted_fmt.channels;
        snapshot.last_sample_rate = submitted_fmt.sample_rate;
        snapshot.last_bits_per_sample = submitted_fmt.bits_per_sample;
        snapshot.last_block_align = submitted_fmt.block_align;
        snapshot.last_avg_bytes_per_sec = submitted_fmt.avg_bytes_per_sec;
        snapshot.last_channel_mask = submitted_fmt.channel_mask;
        snapshot.last_initialize_hr = hr;
        snapshot.stereo_rewrite_reason = rewrite_reason.clone();
    }
    super::log(2, &format!(
        "StereoStage WASAPI Initialize observed: endpoint='{}', flow={}, shareMode={}, flags=0x{:08x}, formatTag=0x{:04x}, channels={}, sampleRate={}, bits={}, blockAlign={}, HRESULT=0x{:08x}. {}",
        context.id,
        match context.flow { 0 => "render", 1 => "capture", _ => "unknown" },
        match share_mode { 0 => "shared", 1 => "exclusive", _ => "unknown" },
        stream_flags, submitted_fmt.tag, submitted_fmt.channels, submitted_fmt.sample_rate, submitted_fmt.bits_per_sample, submitted_fmt.block_align, hr as u32, rewrite_reason,
    ));
    hr
}

#[cfg(windows)]
type AudioClientGetMixFormatFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
#[cfg(windows)]
unsafe extern "system" fn audio_client_get_mix_format_detour(this: *mut c_void, output: *mut *mut c_void) -> i32 {
    let original_ptr = resolve_vtable_original(this, 8, audio_client_get_mix_format_detour as *const ());
    if original_ptr == 0 { return -2147467261; }
    let original: AudioClientGetMixFormatFn = unsafe { transmute(original_ptr) };
    let hr = unsafe { original(this, output) };
    if hr < 0 || output.is_null() { return hr; }
    let format = unsafe { *output };
    if format.is_null() { return hr; }
    let context = client_context(this);
    if context.flow == 1 {
        let mix = unsafe { read_format(format) };
        let mut snapshot = SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
        snapshot.last_mix_channels = mix.channels;
        snapshot.last_mix_sample_rate = mix.sample_rate;
        // GetMixFormat is the actual engine mix format; never rewrite this
        // descriptor. The opt-in adapter works on the later Initialize call.
    }
    hr
}

#[cfg(windows)]
type AudioClientIsFormatSupportedFn = unsafe extern "system" fn(*mut c_void, u32, *const c_void, *mut *mut c_void) -> i32;
#[cfg(windows)]
unsafe extern "system" fn audio_client_is_format_supported_detour(this: *mut c_void, share_mode: u32, format: *const c_void, closest: *mut *mut c_void) -> i32 {
    let original_ptr = resolve_vtable_original(this, 7, audio_client_is_format_supported_detour as *const ());
    if original_ptr == 0 { return -2147467261; }
    let original: AudioClientIsFormatSupportedFn = unsafe { transmute(original_ptr) };
    let fmt = unsafe { read_format(format) };
    let context = client_context(this);
    let hr = unsafe { original(this, share_mode, format, closest) };
    if context.flow == 1 {
        let mut snapshot = SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
        snapshot.last_format_query_channels = fmt.channels;
        snapshot.last_format_query_share_mode = match share_mode { 0 => "shared", 1 => "exclusive", _ => "unknown" }.to_owned();
        snapshot.last_format_query_hr = hr;
    }
    hr
}

#[cfg(windows)]
type AudioClientGetServiceFn = unsafe extern "system" fn(*mut c_void, *const c_void, *mut *mut c_void) -> i32;
#[cfg(windows)]
unsafe extern "system" fn audio_client_get_service_detour(this: *mut c_void, iid: *const c_void, output: *mut *mut c_void) -> i32 {
    let original_ptr = resolve_vtable_original(this, 14, audio_client_get_service_detour as *const ());
    if original_ptr == 0 { return -2147467261; }
    let original: AudioClientGetServiceFn = unsafe { transmute(original_ptr) };
    let hr = unsafe { original(this, iid, output) };
    if hr >= 0 && guid_matches(iid, &IID_IAUDIO_CAPTURE_CLIENT) && !output.is_null() {
        let capture_client = unsafe { *output };
        if !capture_client.is_null() {
            let context = client_context(this);
            remember_device(capture_client, context);
            if let Some(api) = api_copy() { install_capture_client_hook(api, capture_client); }
        }
    }
    hr
}

#[repr(C)]
struct AudioClientProperties {
    cb_size: u32,
    is_offload: i32,
    category: i32,
    options: i32,
}

#[cfg(windows)]
type AudioClientSetPropertiesFn = unsafe extern "system" fn(*mut c_void, *const AudioClientProperties) -> i32;
#[cfg(windows)]
unsafe extern "system" fn audio_client2_set_properties_detour(this: *mut c_void, properties: *const AudioClientProperties) -> i32 {
    let original_ptr = resolve_vtable_original(this, 16, audio_client2_set_properties_detour as *const ());
    if original_ptr == 0 { return -2147467261; }
    let original: AudioClientSetPropertiesFn = unsafe { transmute(original_ptr) };
    let (options, category) = if properties.is_null() { (-1, -1) } else {
        let p = unsafe { ptr::read_unaligned(properties) };
        (p.options, p.category)
    };
    let hr = unsafe { original(this, properties) };
    let context = client_context(this);
    if hr >= 0 && context.flow == 1 && options >= 0 { update_client_options(this, Some(options as u32)); }
    if context.flow == 1 {
        let mut snapshot = SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
        snapshot.last_client_options = options;
        snapshot.last_audio_category = category;
        snapshot.last_raw_processing = if options < 0 { "unknown".to_owned() } else if (options as u32 & AUDCLNT_STREAMOPTIONS_RAW) != 0 { "raw (system signal processing bypassed except endpoint always-on effects)".to_owned() } else { "not raw (system signal processing remains eligible)".to_owned() };
    }
    super::log(2, &format!("StereoStage observed IAudioClient2::SetClientProperties: endpoint='{}', flow={}, category={}, options=0x{:08x}, raw={}, HRESULT=0x{:08x}. Properties were not modified.", context.id, match context.flow { 0 => "render", 1 => "capture", _ => "unknown" }, category, options as u32, (options as u32 & AUDCLNT_STREAMOPTIONS_RAW) != 0, hr as u32));
    hr
}

#[cfg(windows)]
type AudioClient3InitializeSharedFn = unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void, *const c_void) -> i32;
#[cfg(windows)]
unsafe extern "system" fn audio_client3_initialize_shared_detour(this: *mut c_void, flags: u32, period_frames: u32, format: *const c_void, session_guid: *const c_void) -> i32 {
    let original_ptr = resolve_vtable_original(this, 20, audio_client3_initialize_shared_detour as *const ());
    if original_ptr == 0 { return -2147467261; }
    CLIENT3_SHARED_INIT_DETOUR_CALLS.fetch_add(1, Ordering::Relaxed);
    let original: AudioClient3InitializeSharedFn = unsafe { transmute(original_ptr) };
    let fmt = unsafe { read_format(format) };
    let context = client_context(this);
    let hr = unsafe { original(this, flags, period_frames, format, session_guid) };
    if hr >= 0 && context.flow == 1 {
        update_client_format(this, fmt, fmt, false);
    }
    if context.flow == 1 {
        CLIENT_INIT_CALLS.fetch_add(1, Ordering::Relaxed);
        let mut snapshot = SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
        snapshot.last_endpoint_id = context.id.clone();
        snapshot.last_data_flow = "capture".to_owned();
        snapshot.last_share_mode = "shared (IAudioClient3)".to_owned();
        snapshot.last_stream_flags = flags;
        snapshot.last_auto_convert_pcm = (flags & AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM) != 0;
        snapshot.last_format_tag = fmt.tag;
        snapshot.last_channels = fmt.channels;
        snapshot.last_sample_rate = fmt.sample_rate;
        snapshot.last_bits_per_sample = fmt.bits_per_sample;
        snapshot.last_block_align = fmt.block_align;
        snapshot.last_avg_bytes_per_sec = fmt.avg_bytes_per_sec;
        snapshot.last_channel_mask = fmt.channel_mask;
        snapshot.last_initialize_hr = hr;
    }
    super::log(2, &format!("StereoStage observed IAudioClient3::InitializeSharedAudioStream: endpoint='{}', flow={}, flags=0x{:08x}, periodFrames={}, channels={}, sampleRate={}, bits={}, HRESULT=0x{:08x}. Stream was not modified.", context.id, match context.flow { 0 => "render", 1 => "capture", _ => "unknown" }, flags, period_frames, fmt.channels, fmt.sample_rate, fmt.bits_per_sample, hr as u32));
    hr
}

struct CaptureDspState {
    // Phoenix reads this owned copy; the borrowed WASAPI endpoint buffer is
    // never modified. Capacity covers the largest packet this detour accepts.
    scratch: Vec<i16>,
}

impl CaptureDspState {
    fn new() -> Self {
        Self { scratch: Vec::with_capacity(8192 * 2) }
    }
}

#[cfg(windows)]
thread_local! {
    // GetBuffer is consumed synchronously by the capture thread. Keep the
    // writable copy buffer thread-local to avoid locks and per-packet allocation.
    static CAPTURE_DSP_STATE: std::cell::RefCell<CaptureDspState> = std::cell::RefCell::new(CaptureDspState::new());
}

#[cfg(windows)]
unsafe fn process_capture_pcm16_copy(
    source_data: *mut u8,
    frames: u32,
    flags: u32,
    context: &DeviceContext,
) -> Option<*mut u8> {
    if frames == 0 || frames > 8192
        || context.channels != 2 || context.sample_rate != 48_000
        || context.bits_per_sample != 16 || context.block_align != 4 || !context.is_pcm
    {
        return None;
    }
    // Do not inspect the packet's data pointer when WASAPI marks it silent.
    if (flags & AUDCLNT_BUFFERFLAGS_SILENT) != 0 {
        return None;
    }
    if source_data.is_null() { return None; }

    let cfg = super::config();
    // Preserve source channels is deliberately read-only. Process only when
    // the user explicitly opted into Force 2-channel mode.
    if !cfg.enabled || !FORCE_STEREO_MODE.load(Ordering::Acquire) { return None; }
    let gain = 10.0f32.powf(cfg.gain_db / 20.0);
    let left_gain = if cfg.balance > 0.0 { 1.0 - cfg.balance } else { 1.0 };
    let right_gain = if cfg.balance < 0.0 { 1.0 + cfg.balance } else { 1.0 };
    let width = cfg.width.clamp(0.0, 2.0);
    let mono_source = context.source_channels == 1;
    // The endpoint mix format was mono before the guarded stereo request.
    // Leave every mono-origin capture packet completely untouched: Windows'
    // shared-mode AutoConvertPCM path owns the mono-to-stereo duplication,
    // while the optional side signal is generated only at the Opus boundary.
    // Do not average, quantize, copy, limit, or otherwise rewrite these samples.
    if mono_source {
        return None;
    }
    let sample_count = (frames as usize).saturating_mul(2);

    CAPTURE_DSP_STATE.with(|cell| {
        let Ok(mut state) = cell.try_borrow_mut() else { return None; };
        if state.scratch.len() < sample_count { state.scratch.resize(sample_count, 0); }
        // Copy the borrowed WASAPI packet to our own writable buffer. The
        // original endpoint buffer remains untouched and is released normally
        // when Phoenix later calls IAudioCaptureClient::ReleaseBuffer.
        unsafe {
            ptr::copy_nonoverlapping(source_data, state.scratch.as_mut_ptr().cast::<u8>(), sample_count * std::mem::size_of::<i16>());
        }

        for frame in 0..frames as usize {
            let sample_index = frame * 2;
            let left_in = state.scratch[sample_index] as f32 / 32768.0;
            let right_in = state.scratch[sample_index + 1] as f32 / 32768.0;
            let mid = (left_in + right_in) * 0.5;
            let input_side = (left_in - right_in) * 0.5;
            let side = if mono_source {
                0.0
            } else {
                input_side * width
            };
            let mut left = (mid + side) * gain * left_gain;
            let mut right = (mid - side) * gain * right_gain;
            if cfg.limiter {
                // Linked gain reduction keeps the L/R relationship intact.
                // With centred balance, the side component still cancels on
                // mono fold-down even when the limiter is active.
                let peak = left.abs().max(right.abs());
                if peak > 0.8 {
                    let linked_gain = super::soft_limit(peak) / peak;
                    left *= linked_gain;
                    right *= linked_gain;
                }
            }
            state.scratch[sample_index] = (left * 32768.0).round().clamp(-32768.0, 32767.0) as i16;
            state.scratch[sample_index + 1] = (right * 32768.0).round().clamp(-32768.0, 32767.0) as i16;
        }
        Some(state.scratch.as_mut_ptr().cast::<u8>())
    })
}

#[cfg(windows)]
type CaptureGetBufferFn = unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32, *mut u64, *mut u64) -> i32;
#[cfg(windows)]
unsafe extern "system" fn capture_get_buffer_detour(this: *mut c_void, data: *mut *mut u8, frames: *mut u32, flags: *mut u32, device_position: *mut u64, qpc_position: *mut u64) -> i32 {
    let original_ptr = resolve_vtable_original(this, 3, capture_get_buffer_detour as *const ());
    if original_ptr == 0 { return -2147467261; }
    CAPTURE_GET_BUFFER_DETOUR_CALLS.fetch_add(1, Ordering::Relaxed);
    let original: CaptureGetBufferFn = unsafe { transmute(original_ptr) };
    let hr = unsafe { original(this, data, frames, flags, device_position, qpc_position) };
    if hr >= 0 {
        let context = client_context(this);
        if context.flow == 1 && is_target_capture(&context) {
            CAPTURE_PACKETS.fetch_add(1, Ordering::Relaxed);
            // Count mono-source packets before the PCM16 stereo-only processor
            // rejects them, so the diagnostic passthrough counter covers the
            // intended source-preserving path.
            if context.channels == 1 && context.source_channels == 1 {
                CAPTURE_MONO_PASSTHROUGH_PACKETS.fetch_add(1, Ordering::Relaxed);
            }
            let frame_count = if frames.is_null() { 0 } else { unsafe { *frames } };
            let buffer_flags = if flags.is_null() { 0 } else { unsafe { *flags } };
            if (buffer_flags & AUDCLNT_BUFFERFLAGS_SILENT) != 0 {
                CAPTURE_SILENT_PACKETS.fetch_add(1, Ordering::Relaxed);
            }
            if (buffer_flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY) != 0 {
                CAPTURE_DISCONTINUITY_PACKETS.fetch_add(1, Ordering::Relaxed);
            }
            if (buffer_flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR) != 0 {
                CAPTURE_TIMESTAMP_ERROR_PACKETS.fetch_add(1, Ordering::Relaxed);
            }
            let buffer = if data.is_null() { ptr::null_mut() } else { unsafe { *data } };
            LAST_CAPTURE_FRAMES.store(frame_count, Ordering::Relaxed);
            LAST_CAPTURE_FLAGS.store(buffer_flags, Ordering::Relaxed);
            CAPTURE_PACKET_CHANNELS.store(context.channels, Ordering::Relaxed);
            if context.channels >= 2 { STEREO_CAPTURE_PACKETS.fetch_add(1, Ordering::Relaxed); }
            if !data.is_null() {
                if let Some(processed_copy) = unsafe { process_capture_pcm16_copy(buffer, frame_count, buffer_flags, &context) } {
                    // Replace only the pointer returned to Phoenix. The WASAPI
                    // endpoint buffer remains read-only and is released by the
                    // original IAudioCaptureClient::ReleaseBuffer implementation.
                    unsafe { *data = processed_copy; }
                    CAPTURE_DSP_ACTIVE.store(true, Ordering::Release);
                    CAPTURE_DSP_PACKETS.fetch_add(1, Ordering::Relaxed);
                    CAPTURE_DSP_FRAMES.fetch_add(frame_count as u64, Ordering::Relaxed);
                    if context.source_channels == 1 {
                        CAPTURE_DSP_MONO_PACKETS.fetch_add(1, Ordering::Relaxed);
                    } else {
                        CAPTURE_DSP_STEREO_PACKETS.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
    }
    hr
}

#[cfg(windows)]
type ActivateAudioInterfaceAsyncFn = unsafe extern "system" fn(*const u16, *const c_void, *const c_void, *mut c_void, *mut *mut c_void) -> i32;
#[cfg(windows)]
unsafe extern "system" fn activate_audio_interface_async_detour(path: *const u16, iid: *const c_void, params: *const c_void, callback: *mut c_void, operation: *mut *mut c_void) -> i32 {
    let original_ptr = ACTIVATE_ASYNC_ORIGINAL.load(Ordering::Acquire);
    if original_ptr == 0 { return -2147467261; }
    let original: ActivateAudioInterfaceAsyncFn = unsafe { transmute(original_ptr) };
    let hr = unsafe { original(path, iid, params, callback, operation) };
    ASYNC_ACTIVATE_CALLS.fetch_add(1, Ordering::Relaxed);
    let mut length = 0usize;
    if !path.is_null() { while length < 1024 && unsafe { *path.add(length) } != 0 { length += 1; } }
    let path_text = if path.is_null() { String::new() } else { String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(path, length) }) };
    let iid_text = if iid.is_null() { String::new() } else {
        let bytes = unsafe { ptr::read_unaligned(iid.cast::<[u8; 16]>()) };
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    {
        let mut snapshot = SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
        snapshot.last_activation_path = path_text.clone();
        snapshot.last_activation_iid = iid_text.clone();
    }
    super::log(2, &format!("StereoStage observed ActivateAudioInterfaceAsync: path='{}', iid={}, HRESULT=0x{:08x}. Activation was not modified.", path_text, iid_text, hr as u32));
    hr
}
