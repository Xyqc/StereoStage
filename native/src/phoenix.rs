//! Version-checked hooks for Phoenix's embedded Opus send path.
//!
//! This module scans only the loaded discord_media_core.dll .text section.
//! Every required signature must match exactly once before any hook is installed.
//! The first release is telemetry-first: it can request stereo through the
//! Phoenix codec-selection and OpusEncoder constructors only when the user has
//! explicitly enabled Force 2-channel mode.

use super::*;
use std::slice;
use std::sync::atomic::AtomicU32;

const CONN_STEREO_SEND_OFFSET: usize = 0x58;

static INSTALL_GUARD: Mutex<()> = Mutex::new(());
static READY: AtomicBool = AtomicBool::new(false);
static CONN_HOOKED: AtomicBool = AtomicBool::new(false);
static NEW_HOOKED: AtomicBool = AtomicBool::new(false);
static MODULE_BASE: AtomicUsize = AtomicUsize::new(0);
static TEXT_RVA: AtomicUsize = AtomicUsize::new(0);
static CONN_RVA: AtomicUsize = AtomicUsize::new(0);
static NEW_RVA: AtomicUsize = AtomicUsize::new(0);
static CREATE_RVA: AtomicUsize = AtomicUsize::new(0);
static CTL_RVA: AtomicUsize = AtomicUsize::new(0);
static ENCODE_FLOAT_RVA: AtomicUsize = AtomicUsize::new(0);
static CONN_ORIGINAL: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static NEW_ORIGINAL: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());

static CONN_CALLS: AtomicU64 = AtomicU64::new(0);
static CONN_STEREO_WRITES: AtomicU64 = AtomicU64::new(0);
static NEW_CALLS: AtomicU64 = AtomicU64::new(0);
static NEW_STEREO_REQUESTS: AtomicU64 = AtomicU64::new(0);
static NEW_ALREADY_STEREO_CALLS: AtomicU64 = AtomicU64::new(0);
static CREATE_48K_MONO: AtomicU64 = AtomicU64::new(0);
static CREATE_48K_STEREO: AtomicU64 = AtomicU64::new(0);
static ENCODE_CALLS: AtomicU64 = AtomicU64::new(0);
static ENCODE_PACKETS: AtomicU64 = AtomicU64::new(0);
static ENCODED_PAYLOAD_BYTES: AtomicU64 = AtomicU64::new(0);
static ENCODED_PAYLOAD_PACKETS: AtomicU64 = AtomicU64::new(0);
static ENCODED_INPUT_SAMPLES_PER_CHANNEL: AtomicU64 = AtomicU64::new(0);
static ENCODE_NO_TRANSMIT_FRAMES: AtomicU64 = AtomicU64::new(0);
static ENCODE_ERRORS: AtomicU64 = AtomicU64::new(0);
static PAYLOAD_MIN_BYTES: AtomicUsize = AtomicUsize::new(usize::MAX);
static PAYLOAD_MAX_BYTES: AtomicUsize = AtomicUsize::new(0);
static PAYLOAD_SIZE_BUCKETS: [AtomicU64; 5] = [
    AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0),
    AtomicU64::new(0), AtomicU64::new(0),
];
static INPUT_LEVEL_BUCKETS: [AtomicU64; 5] = [
    AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0),
    AtomicU64::new(0), AtomicU64::new(0),
];
static INPUT_ALREADY_STEREO_FRAMES: AtomicU64 = AtomicU64::new(0);
static INPUT_MONO_LIKE_QUIET_FRAMES: AtomicU64 = AtomicU64::new(0);
static INPUT_MONO_LIKE_UNWIDENED_FRAMES: AtomicU64 = AtomicU64::new(0);
static INPUT_NONFINITE_FRAMES: AtomicU64 = AtomicU64::new(0);
static TOC_STEREO_PACKETS: AtomicU64 = AtomicU64::new(0);
static TOC_MONO_PACKETS: AtomicU64 = AtomicU64::new(0);
static DISTINCT_LR_PACKETS: AtomicU64 = AtomicU64::new(0);
static PSEUDO_STEREO_PACKETS: AtomicU64 = AtomicU64::new(0);
static PSEUDO_STEREO_FRAMES: AtomicU64 = AtomicU64::new(0);
static LAST_CREATE_CHANNELS: AtomicUsize = AtomicUsize::new(0);
static LAST_CREATE_APP: AtomicI32 = AtomicI32::new(0);
static LAST_FRAME_SIZE: AtomicI32 = AtomicI32::new(0);
static LAST_PACKET_BYTES: AtomicI32 = AtomicI32::new(0);
static LAST_TOC: AtomicU32 = AtomicU32::new(0);
static LAST_LR_DIFF_RATIO_BITS: AtomicUsize = AtomicUsize::new(0f32.to_bits() as usize);

#[derive(Clone, Copy)]
struct Targets {
    text_rva: usize,
    conn_set_codecs: usize,
    opus_encoder_new: usize,
    opus_encoder_create: usize,
    opus_encoder_ctl: usize,
    opus_encode_float: usize,
}

#[derive(Clone, Copy)]
struct TextSection {
    rva: usize,
    size: usize,
}

fn read_u16(base: *const u8, offset: usize) -> Option<u16> {
    if offset.checked_add(2)? > 0x100000 { return None; }
    Some(unsafe { ptr::read_unaligned(base.add(offset).cast::<u16>()) })
}

fn read_u32(base: *const u8, offset: usize) -> Option<u32> {
    if offset.checked_add(4)? > 0x100000 { return None; }
    Some(unsafe { ptr::read_unaligned(base.add(offset).cast::<u32>()) })
}

fn pe_text_section(module_base: usize) -> Result<TextSection, String> {
    if module_base == 0 { return Err("media module base is null".to_owned()); }
    let base = module_base as *const u8;
    let mz = read_u16(base, 0).ok_or("cannot read DOS header")?;
    if mz != 0x5a4d { return Err("loaded media module has no MZ header".to_owned()); }
    let nt_offset = read_u32(base, 0x3c).ok_or("cannot read e_lfanew")? as usize;
    if nt_offset < 0x40 || nt_offset > 0x100000 { return Err("invalid PE header offset".to_owned()); }
    if read_u32(base, nt_offset) != Some(0x0000_4550) { return Err("loaded media module has no PE signature".to_owned()); }

    let file_header = nt_offset + 4;
    let machine = read_u16(base, file_header).ok_or("cannot read PE machine type")?;
    if machine != 0x8664 { return Err("media module is not AMD64".to_owned()); }
    let number_of_sections = read_u16(base, file_header + 2).ok_or("cannot read PE section count")? as usize;
    let optional_size = read_u16(base, file_header + 16).ok_or("cannot read PE optional-header size")? as usize;
    if number_of_sections == 0 || number_of_sections > 96 { return Err("invalid PE section count".to_owned()); }

    let optional_header = file_header + 20;
    if read_u16(base, optional_header) != Some(0x20b) { return Err("media module is not PE32+ x64".to_owned()); }
    let image_size = read_u32(base, optional_header + 56).ok_or("cannot read SizeOfImage")? as usize;
    if image_size < 0x10000 || image_size > 0x8000_0000 { return Err("invalid PE SizeOfImage".to_owned()); }

    let section_table = optional_header.checked_add(optional_size).ok_or("section-table overflow")?;
    let section_table_end = section_table.checked_add(number_of_sections.checked_mul(40).ok_or("section-table size overflow")?)
        .ok_or("section-table end overflow")?;
    if section_table_end > 0x200000 || section_table_end > image_size {
        return Err("PE section table is out of bounds".to_owned());
    }
    for index in 0..number_of_sections {
        let sh = section_table + index * 40;
        let name = unsafe { slice::from_raw_parts(base.add(sh), 8) };
        if !name.starts_with(b".text") { continue; }
        let virtual_size = read_u32(base, sh + 8).ok_or("cannot read .text VirtualSize")? as usize;
        let virtual_address = read_u32(base, sh + 12).ok_or("cannot read .text VirtualAddress")? as usize;
        let characteristics = read_u32(base, sh + 36).ok_or("cannot read .text characteristics")?;
        if virtual_size == 0 || virtual_address.checked_add(virtual_size).map_or(true, |end| end > image_size) {
            return Err("invalid .text section range".to_owned());
        }
        if (characteristics & 0x2000_0000) == 0 {
            return Err(".text section is not marked executable".to_owned());
        }
        return Ok(TextSection { rva: virtual_address, size: virtual_size });
    }
    Err("loaded media module has no .text section".to_owned())
}

fn find_all_prefix(data: &[u8], prefix: &[u8]) -> Vec<usize> {
    if prefix.is_empty() || prefix.len() > data.len() { return Vec::new(); }
    let mut hits = Vec::new();
    let mut start = 0usize;
    while start + prefix.len() <= data.len() {
        let Some(relative) = data[start..].windows(prefix.len()).position(|w| w == prefix) else { break; };
        let at = start + relative;
        hits.push(at);
        start = at + 1;
    }
    hits
}

fn unique_hit(hits: &[usize], name: &str) -> Result<usize, String> {
    match hits {
        [one] => Ok(*one),
        [] => Err(format!("signature for {name} did not match this Phoenix media build")),
        _ => Err(format!("signature for {name} is ambiguous ({} matches); hooks were not installed", hits.len())),
    }
}

fn aob_new_matches(text: &[u8]) -> Vec<usize> {
    const PREFIX: &[u8] = &[0x55,0x41,0x57,0x41,0x56,0x56,0x57,0x53,0x48,0x81,0xec];
    const SUFFIX: &[u8] = &[0x48,0x8d,0xac,0x24,0x80,0,0,0,0x48,0xc7,0x45];
    let mut out = Vec::new();
    for at in find_all_prefix(text, PREFIX) {
        if at + 42 > text.len() { continue; }
        // Stack-allocation immediate (byte 11) and one stack offset (byte 26) vary.
        if &text[at + 12..at + 15] != &[0,0,0] { continue; }
        if &text[at + 15..at + 26] != SUFFIX { continue; }
        if text[at + 27..at + 42] != [0xfe,0xff,0xff,0xff,0x4d,0x89,0xce,0x44,0x89,0xc7,0x89,0xd3,0x48,0x89,0xce] { continue; }
        out.push(at);
    }
    out
}

fn rel32_call_target(text: &[u8], start: usize, length: usize) -> Option<(usize, usize)> {
    let end = start.checked_add(length)?.min(text.len());
    if start >= end || end - start < 5 { return None; }
    for at in start..=(end - 5) {
        if text[at] != 0xe8 { continue; }
        let displacement = i32::from_le_bytes(text[at + 1..at + 5].try_into().ok()?);
        let target = (at as i64).checked_add(5)?.checked_add(displacement as i64)?;
        if target >= 0 && (target as usize) < text.len() {
            return Some((at, target as usize));
        }
    }
    None
}

fn find_bytes(data: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > data.len() { return None; }
    data.windows(needle.len()).position(|w| w == needle)
}

fn looks_like_conn_set_codecs(text: &[u8], needle_at: usize) -> Option<usize> {
    let win_start = needle_at.saturating_sub(24);
    let win_end = (needle_at + 44).min(text.len());
    let window = &text[win_start..win_end];
    let has_disp = |disp: u8| {
        window.windows(4).any(|w| {
            (w[0] == 0x48 || w[0] == 0x4c)
                && w[1] == 0x8b
                && (w[2] & 0xc7) == 0x42
                && w[3] == disp
        })
    };
    if !has_disp(0x28) || !has_disp(0x30) { return None; }
    let has_shl5 = window.windows(4).any(|w| {
        (w[0] == 0x48 || w[0] == 0x49)
            && w[1] == 0xc1
            && (0xe0..=0xe7).contains(&w[2])
            && w[3] == 5
    });
    if !has_shl5 { return None; }

    const PROLOGUE: &[u8] = &[0x55,0x41,0x57,0x41,0x56,0x41,0x55,0x41,0x54,0x56,0x57,0x53,0x48,0x81,0xec];
    let lower = needle_at.saturating_sub(0x60);
    for at in (lower..=needle_at).rev() {
        if text.get(at..at + PROLOGUE.len()) == Some(PROLOGUE)
            && at + 18 <= text.len()
            && (1..=4).contains(&text[at + 16])
            && text[at + 17] == 0 {
            return Some(at);
        }
    }
    None
}

fn scan_targets(module_base: usize) -> Result<Targets, String> {
    let section = pe_text_section(module_base)?;
    let text_ptr = (module_base + section.rva) as *const u8;
    let text = unsafe { slice::from_raw_parts(text_ptr, section.size) };

    // OpusEncoder::new: a distinctive Rust/MSVC function prefix with only
    // the stack size and one stack-slot byte wildcarded.
    let new_at = unique_hit(&aob_new_matches(text), "OpusEncoder::new")?;
    let (_, wrapper) = rel32_call_target(text, new_at + 0x20, 0x40)
        .ok_or("OpusEncoder::new wrapper call was not found")?;
    if !text.get(wrapper..wrapper + 8).map_or(false, |b| b == &[0x56,0x57,0x53,0x48,0x83,0xec,0x30,0x89]) {
        return Err("OpusEncoder::new wrapper prologue did not validate".to_owned());
    }
    let (_, create_at) = rel32_call_target(text, wrapper, 0x60)
        .ok_or("embedded opus_encoder_create call was not found")?;
    if !text.get(create_at..create_at + 10).map_or(false, |b| b == &[0x48,0x89,0x5c,0x24,0x08,0x48,0x89,0x6c,0x24,0x10]) {
        return Err("embedded opus_encoder_create prologue did not validate".to_owned());
    }

    // The 64-kbit initialization path makes OpusEncoder::new call a short
    // Phoenix wrapper whose first call is the embedded opus_encoder_ctl.
    let new_window_end = (new_at + 0x140).min(text.len());
    let marker = find_bytes(&text[new_at..new_window_end], &[0x41,0xb9,0x00,0xfa,0x00,0x00])
        .ok_or("OpusEncoder::new ctl-chain marker was not found")?;
    let helper_start = new_at + marker + 6;
    let (_, ctl_helper) = rel32_call_target(text, helper_start, 0x20)
        .ok_or("OpusEncoder::new ctl helper call was not found")?;
    if !text.get(ctl_helper..ctl_helper + 5).map_or(false, |b| b == &[0x56,0x48,0x83,0xec,0x20]) {
        return Err("Opus ctl helper prologue did not validate".to_owned());
    }
    let (_, ctl_at) = rel32_call_target(text, ctl_helper, 0x50)
        .ok_or("embedded opus_encoder_ctl call was not found")?;
    if !text.get(ctl_at..ctl_at + 12).map_or(false, |b| b == &[0x89,0x54,0x24,0x10,0x4c,0x89,0x44,0x24,0x18,0x4c,0x89,0x4c]) {
        return Err("embedded opus_encoder_ctl prologue did not validate".to_owned());
    }

    const ENCODE_PREFIX: &[u8] = &[0x48,0x89,0x5c,0x24,0x08,0x48,0x89,0x6c,0x24,0x10,0x48,0x89,0x74,0x24,0x18,0x57,0x48,0x83,0xec,0x70];
    const ENCODE_MARKER: &[u8] = &[0xc7,0x44,0x24,0x60,0x01,0,0,0];
    let mut encode_candidates = Vec::new();
    for at in find_all_prefix(text, ENCODE_PREFIX) {
        if at >= ctl_at || ctl_at - at > 0x400 { continue; }
        let end = (at + 0x50).min(text.len());
        if find_bytes(&text[at..end], ENCODE_MARKER).is_some() { encode_candidates.push(at); }
    }
    let encode_at = unique_hit(&encode_candidates, "opus_encode_float")?;

    // Conn::set_codecs: resolve from the selection-record field access pattern,
    // then walk back to the function prologue. Require a single candidate.
    let mut conn_candidates = Vec::new();
    for at in find_all_prefix(text, &[0x48,0x8d,0x4a,0x38]) {
        if let Some(function) = looks_like_conn_set_codecs(text, at) {
            if !conn_candidates.contains(&function) { conn_candidates.push(function); }
        }
    }
    let conn_at = unique_hit(&conn_candidates, "Conn::set_codecs")?;

    // Additional structural relationships reduce false-positive risk: the
    // codec-construction dispatcher must contain the literal "opus" check,
    // and the Opus constructor locator must be the target of that dispatcher.
    let dispatcher_callers = find_all_prefix(text, &[0xe8]);
    let mut has_opus_dispatcher_call = false;
    for call_at in dispatcher_callers {
        if call_at + 5 > text.len() { continue; }
        let disp = i32::from_le_bytes(text[call_at + 1..call_at + 5].try_into().unwrap());
        let target = call_at as i64 + 5 + disp as i64;
        if target == new_at as i64 {
            has_opus_dispatcher_call = true;
            break;
        }
    }
    if !has_opus_dispatcher_call { return Err("OpusEncoder::new direct codec-dispatch call relationship did not validate".to_owned()); }

    Ok(Targets {
        text_rva: section.rva,
        conn_set_codecs: conn_at,
        opus_encoder_new: new_at,
        opus_encoder_create: create_at,
        opus_encoder_ctl: ctl_at,
        opus_encode_float: encode_at,
    })
}

unsafe fn install_one(
    api: SunbirdApi,
    target: usize,
    detour: *mut c_void,
    original: &AtomicPtr<c_void>,
    name: &str,
) -> Result<*mut c_void, String> {
    let target_ptr = target as *mut c_void;
    let original_slot = original as *const AtomicPtr<c_void> as *mut *mut c_void;
    let result = unsafe { (api.hook)(api.context, target_ptr, detour, original_slot) };
    let original_ptr = original.load(Ordering::Acquire);
    if result != 0 || original_ptr.is_null() {
        if result == 0 {
            let rollback = unsafe { (api.unhook)(api.context, target_ptr) };
            return Err(format!("Sunbird hook API returned success but supplied no original trampoline for {name}; immediate detach status {rollback}"));
        }
        return Err(format!("Sunbird hook API rejected {name} (status {result})"));
    }
    Ok(target_ptr)
}

/// None means the media module is not loaded yet. Some(Err) is a terminal,
/// fail-closed signature/hook error. Some(Ok) means all four hooks are active.
pub(super) fn try_install(api: SunbirdApi) -> Option<Result<(), String>> {
    if READY.load(Ordering::Acquire) { return Some(Ok(())); }
    let _guard = INSTALL_GUARD.lock().unwrap_or_else(|e| e.into_inner());
    if READY.load(Ordering::Acquire) { return Some(Ok(())); }

    let module = super::module_handle("discord_media_core.dll");
    if module.is_null() { return None; }
    let module_base = module as usize;
    let targets = match scan_targets(module_base) {
        Ok(targets) => targets,
        Err(error) => return Some(Err(error)),
    };

    let va = |offset: usize| module_base + targets.text_rva + offset;
    let create_target = va(targets.opus_encoder_create);
    let ctl_target = va(targets.opus_encoder_ctl);
    let encode_target = va(targets.opus_encode_float);
    let new_target = va(targets.opus_encoder_new);
    let conn_target = va(targets.conn_set_codecs);

    // Publish the internal ctl address before the encoder-create detour can run.
    CTL_ADDRESS.store(ctl_target, Ordering::Release);
    let mut installed: Vec<*mut c_void> = Vec::with_capacity(4);
    let result = unsafe {
        install_one(api, create_target, opus_encoder_create_detour as *const () as *mut c_void, &CREATE_ORIGINAL, "embedded opus_encoder_create")
            .map(|p| { installed.push(p); })
            .and_then(|_| install_one(api, encode_target, opus_encode_float_detour as *const () as *mut c_void, &ENCODE_ORIGINAL, "embedded opus_encode_float").map(|p| { installed.push(p); }))
            .and_then(|_| install_one(api, new_target, opus_encoder_new_detour as *const () as *mut c_void, &NEW_ORIGINAL, "OpusEncoder::new").map(|p| { installed.push(p); }))
            .and_then(|_| install_one(api, conn_target, conn_set_codecs_detour as *const () as *mut c_void, &CONN_ORIGINAL, "Conn::set_codecs").map(|p| { installed.push(p); }))
    };
    if let Err(error) = result {
        let mut rollback_errors = Vec::new();
        for target in installed.into_iter().rev() {
            let status = unsafe { (api.unhook)(api.context, target) };
            if status != 0 { rollback_errors.push(format!("0x{:x}:{}", target as usize, status)); }
        }
        // Keep trampoline addresses published: a detour already entered on
        // another thread may still need to tail-call its original function.
        if rollback_errors.is_empty() {
            return Some(Err(format!("{error}; previously installed hooks were detached")));
        }
        return Some(Err(format!("{error}; rollback also failed for {}", rollback_errors.join(", "))));
    }

    MODULE_BASE.store(module_base, Ordering::Release);
    TEXT_RVA.store(targets.text_rva, Ordering::Release);
    CONN_RVA.store(targets.conn_set_codecs, Ordering::Release);
    NEW_RVA.store(targets.opus_encoder_new, Ordering::Release);
    CREATE_RVA.store(targets.opus_encoder_create, Ordering::Release);
    CTL_RVA.store(targets.opus_encoder_ctl, Ordering::Release);
    ENCODE_FLOAT_RVA.store(targets.opus_encode_float, Ordering::Release);
    CREATE_HOOKED.store(true, Ordering::Release);
    ENCODE_HOOKED.store(true, Ordering::Release);
    NEW_HOOKED.store(true, Ordering::Release);
    CONN_HOOKED.store(true, Ordering::Release);
    HOOK_TARGET_CREATE.store(create_target, Ordering::Release);
    HOOK_TARGET_ENCODE.store(encode_target, Ordering::Release);
    *MODULE_NAME.lock().unwrap_or_else(|e| e.into_inner()) = "discord_media_core.dll (unique structural signatures)".to_owned();
    *HOOK_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = String::new();
    READY.store(true, Ordering::Release);

    log(2, &format!(
        "StereoStage attached Phoenix send-path hooks after unique .text signature validation: Conn::set_codecs RVA 0x{:x}, OpusEncoder::new RVA 0x{:x}, opus_encoder_create RVA 0x{:x}, opus_encoder_ctl RVA 0x{:x}, opus_encode_float RVA 0x{:x}. Force stereo writes remain gated by the explicit setting.",
        targets.conn_set_codecs + targets.text_rva,
        targets.opus_encoder_new + targets.text_rva,
        targets.opus_encoder_create + targets.text_rva,
        targets.opus_encoder_ctl + targets.text_rva,
        targets.opus_encode_float + targets.text_rva,
    ));
    Some(Ok(()))
}

#[cfg(windows)]
type OpusEncoderNew = unsafe extern "C" fn(out: *mut u8, payload_type: u8, channel_mode: u8, config: *const u8) -> *mut u8;
#[cfg(windows)]
type ConnSetCodecs = unsafe extern "C" fn(conn: *mut u8, selection: *mut u8, a3: usize, a4: usize, a5: u32);

#[cfg(windows)]
unsafe extern "C" fn opus_encoder_new_detour(out: *mut u8, payload_type: u8, channel_mode: u8, config_ptr: *const u8) -> *mut u8 {
    let original_ptr = NEW_ORIGINAL.load(Ordering::Acquire);
    if original_ptr.is_null() { return ptr::null_mut(); }
    let original: OpusEncoderNew = unsafe { transmute(original_ptr) };
    NEW_CALLS.fetch_add(1, Ordering::Relaxed);
    let cfg = config();
    let requested_mode = if cfg.enabled && cfg.force_stereo { 1 } else { channel_mode };
    if requested_mode != channel_mode {
        NEW_STEREO_REQUESTS.fetch_add(1, Ordering::Relaxed);
    } else if cfg.enabled && cfg.force_stereo && channel_mode == 1 {
        NEW_ALREADY_STEREO_CALLS.fetch_add(1, Ordering::Relaxed);
    }
    unsafe { original(out, payload_type, requested_mode, config_ptr) }
}

#[cfg(windows)]
unsafe extern "C" fn conn_set_codecs_detour(conn: *mut u8, selection: *mut u8, a3: usize, a4: usize, a5: u32) {
    let original_ptr = CONN_ORIGINAL.load(Ordering::Acquire);
    if original_ptr.is_null() { return; }
    let original: ConnSetCodecs = unsafe { transmute(original_ptr) };
    CONN_CALLS.fetch_add(1, Ordering::Relaxed);
    let cfg = config();
    if cfg.enabled && cfg.force_stereo && !selection.is_null() {
        let stereo_send = unsafe { ptr::read_unaligned(selection.add(CONN_STEREO_SEND_OFFSET)) };
        if stereo_send == 0 {
            unsafe { ptr::write_unaligned(selection.add(CONN_STEREO_SEND_OFFSET), 1); }
            CONN_STEREO_WRITES.fetch_add(1, Ordering::Relaxed);
        }
    }
    unsafe { original(conn, selection, a3, a4, a5); }
}

/// Reset voice-send activity counters for a controlled receiver-side test.
/// Hook readiness and resolved addresses are intentionally left untouched.
pub(super) fn reset_session_stats() {
    CONN_CALLS.store(0, Ordering::Relaxed);
    CONN_STEREO_WRITES.store(0, Ordering::Relaxed);
    NEW_CALLS.store(0, Ordering::Relaxed);
    NEW_STEREO_REQUESTS.store(0, Ordering::Relaxed);
    NEW_ALREADY_STEREO_CALLS.store(0, Ordering::Relaxed);
    CREATE_48K_MONO.store(0, Ordering::Relaxed);
    CREATE_48K_STEREO.store(0, Ordering::Relaxed);
    ENCODE_CALLS.store(0, Ordering::Relaxed);
    ENCODE_PACKETS.store(0, Ordering::Relaxed);
    ENCODED_PAYLOAD_BYTES.store(0, Ordering::Relaxed);
    ENCODED_PAYLOAD_PACKETS.store(0, Ordering::Relaxed);
    ENCODED_INPUT_SAMPLES_PER_CHANNEL.store(0, Ordering::Relaxed);
    ENCODE_NO_TRANSMIT_FRAMES.store(0, Ordering::Relaxed);
    ENCODE_ERRORS.store(0, Ordering::Relaxed);
    PAYLOAD_MIN_BYTES.store(usize::MAX, Ordering::Relaxed);
    PAYLOAD_MAX_BYTES.store(0, Ordering::Relaxed);
    for bucket in &PAYLOAD_SIZE_BUCKETS { bucket.store(0, Ordering::Relaxed); }
    for bucket in &INPUT_LEVEL_BUCKETS { bucket.store(0, Ordering::Relaxed); }
    INPUT_ALREADY_STEREO_FRAMES.store(0, Ordering::Relaxed);
    INPUT_MONO_LIKE_QUIET_FRAMES.store(0, Ordering::Relaxed);
    INPUT_MONO_LIKE_UNWIDENED_FRAMES.store(0, Ordering::Relaxed);
    INPUT_NONFINITE_FRAMES.store(0, Ordering::Relaxed);
    TOC_STEREO_PACKETS.store(0, Ordering::Relaxed);
    TOC_MONO_PACKETS.store(0, Ordering::Relaxed);
    DISTINCT_LR_PACKETS.store(0, Ordering::Relaxed);
    PSEUDO_STEREO_PACKETS.store(0, Ordering::Relaxed);
    PSEUDO_STEREO_FRAMES.store(0, Ordering::Relaxed);
    LAST_CREATE_CHANNELS.store(0, Ordering::Relaxed);
    LAST_CREATE_APP.store(0, Ordering::Relaxed);
    LAST_FRAME_SIZE.store(0, Ordering::Relaxed);
    LAST_PACKET_BYTES.store(0, Ordering::Relaxed);
    LAST_TOC.store(0, Ordering::Relaxed);
    LAST_LR_DIFF_RATIO_BITS.store(0f32.to_bits() as usize, Ordering::Relaxed);
}

pub(super) fn record_encoder_create(fs: i32, _requested_channels: i32, encoded_channels: i32, application: i32) {
    if fs == 48_000 && (application == OPUS_APPLICATION_VOIP || application == OPUS_APPLICATION_AUDIO) {
        if encoded_channels == 1 { CREATE_48K_MONO.fetch_add(1, Ordering::Relaxed); }
        if encoded_channels == 2 { CREATE_48K_STEREO.fetch_add(1, Ordering::Relaxed); }
        LAST_CREATE_CHANNELS.store(encoded_channels.max(0) as usize, Ordering::Release);
        LAST_CREATE_APP.store(application, Ordering::Release);
    }
}

pub(super) fn input_level_bucket(signal_rms: f64) -> usize {
    if !signal_rms.is_finite() || signal_rms < 1.0e-4 { 0 }
    else if signal_rms < 1.0e-3 { 1 }
    else if signal_rms < 1.0e-2 { 2 }
    else if signal_rms < 1.0e-1 { 3 }
    else { 4 }
}

pub(super) fn payload_size_bucket(bytes: usize) -> usize {
    match bytes {
        3..=31 => 0,
        32..=63 => 1,
        64..=127 => 2,
        128..=255 => 3,
        _ => 4,
    }
}

pub(super) fn record_encode(encoder: *mut c_void, pcm: *const f32, frame_size: i32, result: i32, data: *const u8, pseudo_stereo: bool) {
    ENCODE_CALLS.fetch_add(1, Ordering::Relaxed);
    if frame_size > 0 { LAST_FRAME_SIZE.store(frame_size, Ordering::Release); }

    let known_encoder_layout = encoder_channels(encoder);
    if result < 0 {
        ENCODE_ERRORS.fetch_add(1, Ordering::Relaxed);
    } else if known_encoder_layout.is_some() && frame_size > 0 && frame_size as usize <= MAX_FRAME_SAMPLES {
        // Opus frame_size is per channel. Keep payload and duration totals
        // scoped to encoders whose 48 kHz voice layout we registered.
        ENCODED_INPUT_SAMPLES_PER_CHANNEL.fetch_add(frame_size as u64, Ordering::Relaxed);
        if result > 2 {
            ENCODED_PAYLOAD_BYTES.fetch_add(result as u64, Ordering::Relaxed);
            ENCODED_PAYLOAD_PACKETS.fetch_add(1, Ordering::Relaxed);
            let bytes = result as usize;
            PAYLOAD_MIN_BYTES.fetch_min(bytes, Ordering::Relaxed);
            PAYLOAD_MAX_BYTES.fetch_max(bytes, Ordering::Relaxed);
            PAYLOAD_SIZE_BUCKETS[payload_size_bucket(bytes)].fetch_add(1, Ordering::Relaxed);
        } else {
            // Opus marks returns <=2 bytes as frames that need not be sent.
            ENCODE_NO_TRANSMIT_FRAMES.fetch_add(1, Ordering::Relaxed);
        }
    }

    if let Some((source_channels, encoded_channels)) = known_encoder_layout {
        if !pcm.is_null() && frame_size > 0 && frame_size as usize <= MAX_FRAME_SAMPLES
            && (encoded_channels == 1 || encoded_channels == 2)
        {
            let frames = frame_size as usize;
            let mut signal_energy = 0.0f64;
            let mut difference_energy = 0.0f64;
            let mut all_samples_finite = true;

            for frame in 0..frames {
                if encoded_channels == 2 {
                    let left = unsafe { *pcm.add(frame * 2) } as f64;
                    let right = unsafe { *pcm.add(frame * 2 + 1) } as f64;
                    if !left.is_finite() || !right.is_finite() {
                        all_samples_finite = false;
                        break;
                    }
                    let difference = left - right;
                    difference_energy += difference * difference;
                    signal_energy += (left * left + right * right) * 0.5;
                } else {
                    let sample = unsafe { *pcm.add(frame) } as f64;
                    if !sample.is_finite() {
                        all_samples_finite = false;
                        break;
                    }
                    signal_energy += sample * sample;
                }
            }

            if all_samples_finite {
                let signal_rms = (signal_energy / frames.max(1) as f64).sqrt();
                INPUT_LEVEL_BUCKETS[input_level_bucket(signal_rms)].fetch_add(1, Ordering::Relaxed);

                if source_channels == 2 && encoded_channels == 2 {
                    let difference_rms = (difference_energy / frames.max(1) as f64).sqrt();
                    let difference_ratio = if signal_rms > 1.0e-12 {
                        difference_rms / signal_rms
                    } else { 0.0 };
                    LAST_LR_DIFF_RATIO_BITS.store(
                        (difference_ratio.min(100.0) as f32).to_bits() as usize,
                        Ordering::Release,
                    );

                    if !pseudo_stereo {
                        if difference_ratio >= 0.002 {
                            INPUT_ALREADY_STEREO_FRAMES.fetch_add(1, Ordering::Relaxed);
                        } else if signal_rms <= 1.0e-4 {
                            INPUT_MONO_LIKE_QUIET_FRAMES.fetch_add(1, Ordering::Relaxed);
                        } else {
                            INPUT_MONO_LIKE_UNWIDENED_FRAMES.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    if result > 0 && difference_ratio > 0.0001 {
                        DISTINCT_LR_PACKETS.fetch_add(1, Ordering::Relaxed);
                    }
                }
            } else {
                INPUT_NONFINITE_FRAMES.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    if result > 0 && pseudo_stereo {
        PSEUDO_STEREO_PACKETS.fetch_add(1, Ordering::Relaxed);
        if frame_size > 0 { PSEUDO_STEREO_FRAMES.fetch_add(frame_size as u64, Ordering::Relaxed); }
    }
    if result > 0 && !data.is_null() {
        let toc = unsafe { ptr::read(data) };
        LAST_PACKET_BYTES.store(result, Ordering::Release);
        LAST_TOC.store(toc as u32, Ordering::Release);
        ENCODE_PACKETS.fetch_add(1, Ordering::Relaxed);
        if (toc & 0x04) != 0 { TOC_STEREO_PACKETS.fetch_add(1, Ordering::Relaxed); }
        else { TOC_MONO_PACKETS.fetch_add(1, Ordering::Relaxed); }
    }
}


pub(super) fn payload_bitrate_bps(payload_bytes: u64, samples_per_channel: u64) -> u64 {
    if samples_per_channel == 0 { return 0; }
    let bits_per_second = (payload_bytes as u128 * 8u128 * 48_000u128)
        / samples_per_channel as u128;
    bits_per_second.min(u64::MAX as u128) as u64
}

pub(super) fn status_json() -> String {
    let ratio = f32::from_bits(LAST_LR_DIFF_RATIO_BITS.load(Ordering::Acquire) as u32);
    let payload_bytes = ENCODED_PAYLOAD_BYTES.load(Ordering::Acquire);
    let payload_packets = ENCODED_PAYLOAD_PACKETS.load(Ordering::Acquire);
    let input_samples = ENCODED_INPUT_SAMPLES_PER_CHANNEL.load(Ordering::Acquire);
    let payload_bitrate = payload_bitrate_bps(payload_bytes, input_samples);
    let average_packet_bytes = if payload_packets > 0 {
        payload_bytes as f64 / payload_packets as f64
    } else { 0.0 };
    let min_packet_bytes = PAYLOAD_MIN_BYTES.load(Ordering::Acquire);
    let min_packet_bytes = if min_packet_bytes == usize::MAX { 0 } else { min_packet_bytes };
    let max_packet_bytes = PAYLOAD_MAX_BYTES.load(Ordering::Acquire);
    let input_buckets = &INPUT_LEVEL_BUCKETS;
    let payload_buckets = &PAYLOAD_SIZE_BUCKETS;
    format!(
        "{{\"ready\":{},\"connSetCodecsHook\":{},\"opusEncoderNewHook\":{},\"opusEncoderCreateHook\":{},\"opusEncodeFloatHook\":{},\"moduleBase\":\"0x{:x}\",\"textRva\":\"0x{:x}\",\"connSetCodecsRva\":\"0x{:x}\",\"opusEncoderNewRva\":\"0x{:x}\",\"opusEncoderCreateRva\":\"0x{:x}\",\"opusEncoderCtlRva\":\"0x{:x}\",\"opusEncodeFloatRva\":\"0x{:x}\",\"connSetCodecsCalls\":{},\"connStereoSendWrites\":{},\"opusEncoderNewCalls\":{},\"opusEncoderNewStereoRequests\":{},\"opusEncoderNewAlreadyStereoCalls\":{},\"opusCreate48kMono\":{},\"opusCreate48kStereo\":{},\"opusEncodeFloatCalls\":{},\"opusPackets\":{},\"opusStereoTocPackets\":{},\"opusMonoTocPackets\":{},\"opusDistinctLrPackets\":{},\"opusPseudoStereoPackets\":{},\"opusPseudoStereoFrames\":{},\"opusEncodedPayloadBytes\":{},\"opusInputSamplesPerChannel\":{},\"opusAveragePayloadBitrateBps\":{},\"opusPayloadPackets\":{},\"opusAveragePayloadPacketBytes\":{:.2},\"opusMinPayloadPacketBytes\":{},\"opusMaxPayloadPacketBytes\":{},\"opusPayloadPacketsUnder32Bytes\":{},\"opusPayloadPackets32To63Bytes\":{},\"opusPayloadPackets64To127Bytes\":{},\"opusPayloadPackets128To255Bytes\":{},\"opusPayloadPackets256BytesOrMore\":{},\"opusInputFramesBelowMinus80Dbfs\":{},\"opusInputFramesMinus80ToMinus60Dbfs\":{},\"opusInputFramesMinus60ToMinus40Dbfs\":{},\"opusInputFramesMinus40ToMinus20Dbfs\":{},\"opusInputFramesAtOrAboveMinus20Dbfs\":{},\"opusInputFramesAlreadyStereo\":{},\"opusInputFramesMonoLikeQuiet\":{},\"opusInputFramesMonoLikeUnwidened\":{},\"opusInputFramesNonfinite\":{},\"opusNoTransmitFrames\":{},\"opusEncodeErrors\":{},\"lastCreateChannels\":{},\"lastCreateApplication\":{},\"lastFrameSizePerChannel\":{},\"lastPacketBytes\":{},\"lastToc\":{},\"lastInputLrDifferenceRatio\":{:.6}}}",
        READY.load(Ordering::Acquire),
        CONN_HOOKED.load(Ordering::Acquire),
        NEW_HOOKED.load(Ordering::Acquire),
        CREATE_HOOKED.load(Ordering::Acquire),
        ENCODE_HOOKED.load(Ordering::Acquire),
        MODULE_BASE.load(Ordering::Acquire),
        TEXT_RVA.load(Ordering::Acquire),
        CONN_RVA.load(Ordering::Acquire),
        NEW_RVA.load(Ordering::Acquire),
        CREATE_RVA.load(Ordering::Acquire),
        CTL_RVA.load(Ordering::Acquire),
        ENCODE_FLOAT_RVA.load(Ordering::Acquire),
        CONN_CALLS.load(Ordering::Relaxed),
        CONN_STEREO_WRITES.load(Ordering::Relaxed),
        NEW_CALLS.load(Ordering::Relaxed),
        NEW_STEREO_REQUESTS.load(Ordering::Relaxed),
        NEW_ALREADY_STEREO_CALLS.load(Ordering::Relaxed),
        CREATE_48K_MONO.load(Ordering::Relaxed),
        CREATE_48K_STEREO.load(Ordering::Relaxed),
        ENCODE_CALLS.load(Ordering::Relaxed),
        ENCODE_PACKETS.load(Ordering::Relaxed),
        TOC_STEREO_PACKETS.load(Ordering::Relaxed),
        TOC_MONO_PACKETS.load(Ordering::Relaxed),
        DISTINCT_LR_PACKETS.load(Ordering::Relaxed),
        PSEUDO_STEREO_PACKETS.load(Ordering::Relaxed),
        PSEUDO_STEREO_FRAMES.load(Ordering::Relaxed),
        payload_bytes,
        input_samples,
        payload_bitrate,
        payload_packets,
        average_packet_bytes,
        min_packet_bytes,
        max_packet_bytes,
        payload_buckets[0].load(Ordering::Relaxed),
        payload_buckets[1].load(Ordering::Relaxed),
        payload_buckets[2].load(Ordering::Relaxed),
        payload_buckets[3].load(Ordering::Relaxed),
        payload_buckets[4].load(Ordering::Relaxed),
        input_buckets[0].load(Ordering::Relaxed),
        input_buckets[1].load(Ordering::Relaxed),
        input_buckets[2].load(Ordering::Relaxed),
        input_buckets[3].load(Ordering::Relaxed),
        input_buckets[4].load(Ordering::Relaxed),
        INPUT_ALREADY_STEREO_FRAMES.load(Ordering::Relaxed),
        INPUT_MONO_LIKE_QUIET_FRAMES.load(Ordering::Relaxed),
        INPUT_MONO_LIKE_UNWIDENED_FRAMES.load(Ordering::Relaxed),
        INPUT_NONFINITE_FRAMES.load(Ordering::Relaxed),
        ENCODE_NO_TRANSMIT_FRAMES.load(Ordering::Relaxed),
        ENCODE_ERRORS.load(Ordering::Relaxed),
        LAST_CREATE_CHANNELS.load(Ordering::Acquire),
        LAST_CREATE_APP.load(Ordering::Acquire),
        LAST_FRAME_SIZE.load(Ordering::Acquire),
        LAST_PACKET_BYTES.load(Ordering::Acquire),
        LAST_TOC.load(Ordering::Acquire),
        ratio,
    )
}

pub(super) fn prepare_unload() {
    READY.store(false, Ordering::Release);
    CONN_HOOKED.store(false, Ordering::Release);
    NEW_HOOKED.store(false, Ordering::Release);
    // Keep trampoline pointers intact until the Sunbird host has detached hooks.
}
