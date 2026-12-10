//! Simoder v0.4 native mod (host ABI v2): fixes SimCity 2013's EAWebKit clock, the cause of the 0-512 s city-load stall.
//!
//! EAWebKit's `WTF::currentTime` (EAWebkit.dll+0x67e680) returns `max(lastTime, appTimeCallback())`; `lastTime` is a
//! double at EAWebkit.dll+0x8b4328 and the callback pointer is at EAWebkit.dll+0x8b2f44. SimCity's callback
//! (SimCity.exe+0x6419a0) reads the system time at 64-bit x87 precision but restores the caller's precision before it
//! computes `ft * 1e-7 - 11644473600`. Direct3D 9 runs the main thread at 24-bit precision, so the time is rounded to
//! 1024-s steps; in the upper half of each step it is rounded up, the clamp latches that future value, and every
//! EAWebKit timer (RESUME's 0.5 s `loadGame` timer among them) waits until real time reaches it: 0-512 s.
//!
//! The module copies the callback to a new page with the arithmetic moved before the precision restore, swaps the
//! callback pointer to the copy (one aligned dword), and puts a latched `lastTime` back on real time (letting overdue
//! timers fire first). It checks every byte it relies on first and does nothing on any other build. A worker thread
//! started in `AdmitV2` waits for EAWebKit and the callback, installs the fix, then watches it once a second;
//! `QuiesceV2` stops it and puts the stock callback pointer back (the new page is never freed).
//!
//! Status: `OutputDebugStringA` lines starting `[stuck-load-fix]`, and the extra export `StuckLoadFix_Status`.
#![no_std]
#![allow(non_snake_case, clippy::missing_safety_doc)]

use core::ffi::c_void;
use core::ptr::{null, null_mut, read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn VirtualAlloc(addr: *mut c_void, size: usize, ty: u32, prot: u32) -> *mut c_void;
    fn VirtualProtect(addr: *mut c_void, size: usize, prot: u32, old: *mut u32) -> i32;
    fn VirtualQuery(addr: *const c_void, buf: *mut MemInfo, len: usize) -> usize;
    fn FlushInstructionCache(process: *mut c_void, addr: *const c_void, size: usize) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
    fn GetSystemTimeAsFileTime(ft: *mut [u32; 2]);
    fn CreateThread(
        attr: *mut c_void,
        stack: usize,
        start: extern "system" fn(*mut c_void) -> u32,
        param: *mut c_void,
        flags: u32,
        tid: *mut u32,
    ) -> *mut c_void;
    fn CloseHandle(h: *mut c_void) -> i32;
    fn Sleep(ms: u32);
    fn OutputDebugStringA(s: *const u8);
}

#[repr(C)]
struct MemInfo {
    base: usize,
    alloc_base: usize,
    alloc_protect: u32,
    region_size: usize,
    state: u32,
    protect: u32,
    ty: u32,
}

// ---------------------------------------------------------------- Simoder host ABI v2 (Simoder-SDK/Native/native.h)
const SD_OK: u32 = 0;
const SD_INVALID: u32 = 1;
const SD_VERSION: u32 = 2;
const SD_BUSY: u32 = 6;
const SD_OPERATION_FAILED: u32 = 14;
const SD_HOST_VERSION: u32 = 2;
const SD_BASE_CONTRACT_VERSION: u32 = 1;
const SD_DESCRIPTOR_V2_SIZE: u32 = 56;
/// `SD_CONTRACT_SHA256_HEX` of Simoder alpha-v0.4.0 (`crates/simoder-mods/src/native_host/mod.rs`).
const SD_CONTRACT_SHA256: [u8; 32] = [
    0x00, 0xc9, 0x8e, 0x36, 0xf6, 0x69, 0xc6, 0xc4, 0xf1, 0x6f, 0x7f, 0xfd, 0x90, 0x73, 0x13, 0x0a,
    0xe9, 0x79, 0x85, 0x43, 0xb3, 0xd0, 0x75, 0x9d, 0x7c, 0x19, 0x37, 0xf4, 0x43, 0xe6, 0xe2, 0x36,
];

#[repr(C)]
pub struct SdHeader {
    size: u32,
    version: u32,
}

#[repr(C)]
pub struct SdModuleDescriptorV2 {
    header: SdHeader,
    host_version: u32,
    base_contract_version: u32,
    reserved0: u32,
    reserved1: u32,
    contract_sha256: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SdHandle {
    slot: u32,
    generation: u32,
}

#[repr(C)]
pub struct SdHostApiV2 {
    header: SdHeader,
    owner: SdHandle,
    lifecycle_api: usize,
    dispatch_api: usize,
    credential_api: usize,
    semantic_api: usize,
}

// ---------------------------------------------------------------- the game: SimCity 10.3.6.0, EAWebkit.dll 12.4.2.2
const EXE_BASE: usize = 0x40_0000;
const CB_VA: u32 = 0xa4_19a0; // SimCity.exe+0x6419a0, the time callback SimCity gives EAWebKit
const WK_PREF_BASE: u32 = 0x1000_0000;
const WK_CT_RVA: usize = 0x67_e680; // WTF::currentTime
const WK_CB_PTR_RVA: usize = 0x8b_2f44; // appTimeCallback pointer
const WK_LAST_RVA: usize = 0x8b_4328; // lastTime (double)
const EAWEBKIT: [u16; 13] = [
    b'E' as u16, b'A' as u16, b'W' as u16, b'e' as u16, b'b' as u16, b'k' as u16, b'i' as u16, b't' as u16,
    b'.' as u16, b'd' as u16, b'l' as u16, b'l' as u16, 0,
];

include!("bytes.rs");

// ---------------------------------------------------------------- state
const ST_IDLE: u32 = 0; // not admitted
const ST_WAITING: u32 = 1; // waiting for EAWebKit / the callback pointer
const ST_APPLIED: u32 = 2; // our callback is installed
const ST_ADOPTED: u32 = 3; // an identical fix was already installed by another tool
const ST_REFUSED: u32 = 4; // unexpected bytes: nothing written
const ST_STOPPED: u32 = 5; // quiesced; stock pointer restored

static STATE: AtomicU32 = AtomicU32::new(ST_IDLE);
static RESETS: AtomicU32 = AtomicU32::new(0);
static PAGE: AtomicU32 = AtomicU32::new(0);
static STOP: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);

#[no_mangle]
#[used]
pub static _fltused: i32 = 0;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        unsafe { Sleep(u32::MAX) }
    }
}

// ---------------------------------------------------------------- helpers
fn log(msg: &[u8]) {
    // "[stuck-load-fix] " + msg + NUL, built without the CRT
    let mut buf = [0u8; 160];
    let pre = b"[stuck-load-fix] ";
    let mut n = 0;
    for &b in pre.iter().chain(msg.iter()) {
        if n >= buf.len() - 2 {
            break;
        }
        unsafe { write_volatile(&mut buf[n], b) };
        n += 1;
    }
    buf[n] = b'\n';
    unsafe { OutputDebugStringA(buf.as_ptr()) };
}

fn log_hex(msg: &[u8], v: u32) {
    let mut buf = [0u8; 96];
    let mut n = 0;
    for &b in msg {
        if n >= 80 {
            break;
        }
        unsafe { write_volatile(&mut buf[n], b) };
        n += 1;
    }
    buf[n] = b'0';
    buf[n + 1] = b'x';
    n += 2;
    for i in (0..8).rev() {
        let d = ((v >> (i * 4)) & 0xf) as u8;
        buf[n] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
        n += 1;
    }
    log(&buf[..n]);
}

/// Seconds since 1970 as a double (SSE2 arithmetic: independent of the x87 precision setting).
fn now() -> f64 {
    let mut ft = [0u32; 2];
    unsafe { GetSystemTimeAsFileTime(&mut ft) };
    (ft[1] as f64 * 4_294_967_296.0 + ft[0] as f64) * 1e-7 - 11_644_473_600.0
}

/// True when `[addr, addr+len)` is committed and readable.
fn readable(addr: usize, len: usize) -> bool {
    let mut a = addr;
    let end = addr.wrapping_add(len);
    if addr == 0 || end < addr {
        return false;
    }
    while a < end {
        let mut mi = MemInfo { base: 0, alloc_base: 0, alloc_protect: 0, region_size: 0, state: 0, protect: 0, ty: 0 };
        if unsafe { VirtualQuery(a as *const c_void, &mut mi, core::mem::size_of::<MemInfo>()) } == 0 {
            return false;
        }
        let ok_prot = mi.protect & 0xee != 0; // R, RW, WC, X R, X RW, X WC (not NOACCESS / X only)
        if mi.state != 0x1000 || !ok_prot || mi.protect & 0x100 != 0 {
            return false; // not MEM_COMMIT, or no read access, or PAGE_GUARD
        }
        a = mi.base + mi.region_size;
    }
    true
}

unsafe fn eq_at(addr: usize, want: &[u8]) -> bool {
    for (i, &b) in want.iter().enumerate() {
        if read_volatile((addr + i) as *const u8) != b {
            return false;
        }
    }
    true
}

unsafe fn rd32(addr: usize) -> u32 {
    read_volatile(addr as *const u32)
}

/// EAWebKit's currentTime must match the known build; dwords pointing into the preferred image are relocated.
unsafe fn eawebkit_matches(wk: usize) -> bool {
    let nt = wk + rd32(wk + 0x3c) as usize;
    let size = rd32(nt + 0x50); // SizeOfImage
    let delta = (wk as u32).wrapping_sub(WK_PREF_BASE);
    let f = wk + WK_CT_RVA;
    if !readable(f, WK_CT_ORIG.len()) || !readable(wk + WK_LAST_RVA, 8) || !readable(wk + WK_CB_PTR_RVA, 4) {
        return false;
    }
    let mut i = 0;
    while i < WK_CT_ORIG.len() {
        if i + 4 <= WK_CT_ORIG.len() {
            let v = u32::from_le_bytes([WK_CT_ORIG[i], WK_CT_ORIG[i + 1], WK_CT_ORIG[i + 2], WK_CT_ORIG[i + 3]]);
            if v >= WK_PREF_BASE && v - WK_PREF_BASE < size {
                if rd32(f + i) != v.wrapping_add(delta) {
                    return false;
                }
                i += 4;
                continue;
            }
        }
        if read_volatile((f + i) as *const u8) != WK_CT_ORIG[i] {
            return false;
        }
        i += 1;
    }
    true
}

unsafe fn install_page() -> u32 {
    let p = VirtualAlloc(null_mut(), 0x1000, 0x3000, 0x04) as usize; // MEM_COMMIT|MEM_RESERVE, PAGE_READWRITE
    if p == 0 {
        return 0;
    }
    for (i, &b) in CB_NEW.iter().enumerate() {
        write_volatile((p + i) as *mut u8, b);
    }
    let mut old = 0u32;
    if VirtualProtect(p as *mut c_void, 0x1000, 0x20, &mut old) == 0 { // PAGE_EXECUTE_READ
        return 0;
    }
    FlushInstructionCache(GetCurrentProcess(), p as *const c_void, 0x1000);
    if !eq_at(p, &CB_NEW) {
        return 0;
    }
    p as u32
}

/// Puts a latched clock back on real time. The timers scheduled while it was latched are due at about
/// latched + their delay: let the clock pass latched + 1 s once so they fire, then return to real time.
unsafe fn unlatch(last: &AtomicU64) {
    let l = f64::from_bits(last.load(SeqCst));
    let t = now();
    if l > t + 1.0 {
        last.store((l + 1.0).to_bits(), SeqCst);
        sleep_unless_stopped(400);
        last.store(now().to_bits(), SeqCst);
        RESETS.fetch_add(1, SeqCst);
        log_hex(b"clock was latched ahead of real time; reset (seconds ahead): ", (l - t) as u32);
    }
}

fn sleep_unless_stopped(ms: u32) {
    let mut left = ms;
    while left > 0 && !STOP.load(SeqCst) {
        let s = if left > 50 { 50 } else { left };
        unsafe { Sleep(s) };
        left -= s;
    }
}

/// One pass. Returns false when the worker should stop (refused).
unsafe fn step(wk_checked: &mut usize) -> bool {
    let wk = GetModuleHandleW(EAWEBKIT.as_ptr()) as usize;
    if wk == 0 {
        return true; // not loaded yet
    }
    if *wk_checked != wk {
        if GetModuleHandleW(null()) as usize != EXE_BASE || !eawebkit_matches(wk) {
            log(b"refused: EAWebkit.dll is not the known 12.4.2.2 build (nothing written)");
            STATE.store(ST_REFUSED, SeqCst);
            return false;
        }
        *wk_checked = wk;
    }
    let ptr = &*((wk + WK_CB_PTR_RVA) as *const AtomicU32);
    let last = &*((wk + WK_LAST_RVA) as *const AtomicU64);
    let cur = ptr.load(SeqCst);
    let page = PAGE.load(SeqCst);
    if cur == 0 {
        return true; // SimCity has not set its callback yet
    }
    if cur == CB_VA {
        if !(readable(CB_VA as usize, CB_ORIG.len()) && eq_at(CB_VA as usize, &CB_ORIG)) {
            log(b"refused: SimCity's time callback is not the known 10.3.6.0 code (nothing written)");
            STATE.store(ST_REFUSED, SeqCst);
            return false;
        }
        let p = if page != 0 { page } else { install_page() };
        if p == 0 {
            log(b"refused: could not prepare the new callback page");
            STATE.store(ST_REFUSED, SeqCst);
            return false;
        }
        PAGE.store(p, SeqCst);
        // one aligned dword: the game calls either the stock callback or the copy, both valid
        if ptr.compare_exchange(CB_VA, p, SeqCst, SeqCst).is_ok() {
            if STATE.swap(ST_APPLIED, SeqCst) == ST_APPLIED {
                log(b"callback pointer was put back to the stock code; fix re-applied");
            } else {
                log_hex(b"applied: EAWebKit clock callback now at ", p);
            }
        }
    } else if cur != page {
        if !(readable(cur as usize, CB_NEW.len()) && eq_at(cur as usize, &CB_NEW)) {
            log_hex(b"refused: unknown callback pointer ", cur);
            STATE.store(ST_REFUSED, SeqCst);
            return false;
        }
        if STATE.swap(ST_ADOPTED, SeqCst) != ST_ADOPTED {
            log_hex(b"already fixed (identical callback installed by another tool) at ", cur);
        }
    }
    unlatch(last);
    true
}

extern "system" fn worker(_: *mut c_void) -> u32 {
    let mut wk_checked = 0usize;
    log(b"started");
    while !STOP.load(SeqCst) {
        if !unsafe { step(&mut wk_checked) } {
            break;
        }
        let s = STATE.load(SeqCst);
        sleep_unless_stopped(if s == ST_APPLIED || s == ST_ADOPTED { 1000 } else { 100 });
    }
    if STOP.load(SeqCst) {
        // kill switch: put the stock callback back if ours is still installed
        let page = PAGE.load(SeqCst);
        if page != 0 && wk_checked != 0 {
            let ptr = unsafe { &*((wk_checked + WK_CB_PTR_RVA) as *const AtomicU32) };
            if ptr.compare_exchange(page, CB_VA, SeqCst, SeqCst).is_ok() {
                log(b"stopped: stock callback restored");
            }
        }
        STATE.store(ST_STOPPED, SeqCst);
    }
    RUNNING.store(false, SeqCst);
    0
}

// ---------------------------------------------------------------- exports (undecorated __cdecl)
#[no_mangle]
pub unsafe extern "C" fn SimoderModule_QueryV2(host_version: u32, d: *mut SdModuleDescriptorV2) -> u32 {
    if d.is_null() {
        return SD_INVALID;
    }
    if host_version != SD_HOST_VERSION || (*d).header.size < SD_DESCRIPTOR_V2_SIZE {
        return SD_VERSION;
    }
    write_volatile(
        d,
        SdModuleDescriptorV2 {
            header: SdHeader { size: SD_DESCRIPTOR_V2_SIZE, version: SD_HOST_VERSION },
            host_version: SD_HOST_VERSION,
            base_contract_version: SD_BASE_CONTRACT_VERSION,
            reserved0: 0,
            reserved1: 0,
            contract_sha256: SD_CONTRACT_SHA256,
        },
    );
    SD_OK
}

#[no_mangle]
pub unsafe extern "C" fn SimoderModule_PrepareV2(host: *const SdHostApiV2) -> u32 {
    if host.is_null() || (*host).header.version != SD_HOST_VERSION {
        return SD_INVALID;
    }
    SD_OK // nothing to register: the module uses no host facet
}

#[no_mangle]
pub unsafe extern "C" fn SimoderModule_AdmitV2(_owner: SdHandle) -> u32 {
    if RUNNING.swap(true, SeqCst) {
        return SD_OK;
    }
    STOP.store(false, SeqCst);
    STATE.store(ST_WAITING, SeqCst);
    let h = CreateThread(null_mut(), 64 * 1024, worker, null_mut(), 0, null_mut());
    if h.is_null() {
        RUNNING.store(false, SeqCst);
        STATE.store(ST_IDLE, SeqCst);
        return SD_OPERATION_FAILED;
    }
    CloseHandle(h);
    SD_OK
}

#[no_mangle]
pub extern "C" fn SimoderModule_QuiesceV2(_owner: SdHandle) -> u32 {
    STOP.store(true, SeqCst);
    SD_OK
}

#[no_mangle]
pub extern "C" fn SimoderModule_DrainV2(_owner: SdHandle) -> u32 {
    STOP.store(true, SeqCst);
    for _ in 0..10 {
        if !RUNNING.load(SeqCst) {
            return SD_OK;
        }
        unsafe { Sleep(25) };
    }
    if RUNNING.load(SeqCst) { SD_BUSY } else { SD_OK }
}

/// Not part of the Simoder ABI: `state | resets << 8 | running << 16`, states 0 idle, 1 waiting, 2 applied,
/// 3 already fixed by another tool, 4 refused, 5 stopped.
#[no_mangle]
pub extern "C" fn StuckLoadFix_Status() -> u32 {
    STATE.load(SeqCst) | (RESETS.load(SeqCst) & 0xff) << 8 | (RUNNING.load(SeqCst) as u32) << 16
}

// ---------------------------------------------------------------- no CRT: the few memory routines LLVM may call
// (volatile loops so the compiler cannot turn them back into calls to themselves)
#[no_mangle]
pub unsafe extern "C" fn memset(dst: *mut u8, c: i32, n: usize) -> *mut u8 {
    for i in 0..n {
        write_volatile(dst.add(i), c as u8);
    }
    dst
}

#[no_mangle]
pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    for i in 0..n {
        write_volatile(dst.add(i), read_volatile(src.add(i)));
    }
    dst
}
